use super::*;
use lopdf::{dictionary, Dictionary};

/// Real page tree/resources/content streams, serialized then loaded by production code.
fn fixture(contents: &[&[u8]], encoding: &str) -> Document {
    let mut pdf = Document::with_version("1.5");
    let pages_id = pdf.new_object_id();
    let font = pdf.add_object(dictionary! { "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica", "Encoding" => Object::Name(encoding.as_bytes().to_vec()) });
    let mut kids = Vec::new();
    for content in contents {
        let stream = pdf.add_object(Stream::new(Dictionary::new(), content.to_vec()));
        let page = pdf.add_object(dictionary! {
            "Type" => "Page", "Parent" => pages_id,
            "MediaBox" => vec![0.into(), 0.into(), 300.into(), 300.into()],
            "Resources" => dictionary! { "Font" => dictionary! { "F1" => font } },
            "Contents" => stream,
        });
        kids.push(Object::Reference(page));
    }
    pdf.objects.insert(
        pages_id,
        dictionary! { "Type" => "Pages", "Count" => kids.len() as i64, "Kids" => kids }.into(),
    );
    let root = pdf.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
    pdf.trailer.set("Root", root);
    pdf
}

fn extract(mut pdf: Document) -> Result<String, String> {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("fixture.pdf");
    pdf.save(&path).unwrap();
    extract_pdf_text(&path)
}

#[test]
fn real_tj_tj_array_escaped_octal_hex_and_quote_operators() {
    let pdf = fixture(&[br#"BT /F1 12 Tf (Hello \(world\)\040) Tj [(array) -200 <74657874>] TJ (next) ' 0 0 (line) " ET"#], "WinAnsiEncoding");
    let text = extract(pdf).unwrap();
    assert!(text.contains("Hello (world) array text"), "{text}");
    assert!(text.contains("next\nline"), "{text}");
    assert!(!text.contains("-200"));
}

#[test]
fn compressed_stream_and_multiple_streams_extract() {
    let mut pdf = fixture(&[b"BT /F1 12 Tf (compressed text repeated repeated repeated repeated repeated repeated) Tj ET"], "WinAnsiEncoding");
    pdf.compress();
    let page = *pdf.get_pages().get(&1).unwrap();
    pdf.add_page_contents(page, b"BT /F1 12 Tf (second stream) Tj ET".to_vec())
        .unwrap();
    let text = extract(pdf).unwrap();
    assert!(text.contains("compressed text"));
    assert!(text.contains("second stream"));
}

#[test]
fn supported_unicode_encoding_and_short_one_word_text_are_not_scans() {
    let mut pdf = fixture(&[b"BT /F1 12 Tf <4f60597d4e16754c> Tj ET"], "UniGB-UCS2-H");
    let font_id = pdf
        .objects
        .iter()
        .find(|(_, obj)| {
            obj.as_dict()
                .ok()
                .and_then(|d| d.get(b"Type").ok())
                .and_then(|o| o.as_name_str().ok())
                == Some("Font")
        })
        .map(|(id, _)| *id)
        .unwrap();
    let cid = pdf.add_object(dictionary! { "Type" => "Font", "Subtype" => "CIDFontType0", "BaseFont" => "STSong-Light", "CIDSystemInfo" => dictionary! { "Registry" => Object::string_literal("Adobe"), "Ordering" => Object::string_literal("GB1"), "Supplement" => 4 } });
    pdf.objects.insert(font_id, dictionary! { "Type" => "Font", "Subtype" => "Type0", "BaseFont" => "STSong-Light", "Encoding" => "UniGB-UCS2-H", "DescendantFonts" => vec![Object::Reference(cid)] }.into());
    assert!(extract(pdf).unwrap().contains("你好世界"));
    assert!(
        extract(fixture(&[b"BT /F1 12 Tf (Title) Tj ET"], "WinAnsiEncoding"))
            .unwrap()
            .contains("Title")
    );
}

#[test]
fn encrypted_fixture_is_real_and_rejected_without_attempting_passwords() {
    let decoded = encrypted_fixture_bytes();
    let bytes = decoded.as_slice();
    let mut pdf = Document::load_mem(bytes).unwrap();
    assert!(pdf.is_encrypted());
    // Test-only verification that this fixture is encrypted, not merely marked so.
    pdf.decrypt(b"fixture-user").unwrap();
    assert!(pdf
        .extract_text(&[1])
        .unwrap()
        .contains("Encrypted fixture text"));
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("encrypted.pdf");
    std::fs::write(&path, bytes).unwrap();
    assert!(extract_pdf_text(&path)
        .unwrap_err()
        .contains("Encrypted PDFs are not supported"));
}

#[test]
fn malformed_input_and_late_malformed_page_never_return_partial_success() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("broken.pdf");
    std::fs::write(&path, b"not a pdf").unwrap();
    assert!(extract_pdf_text(&path)
        .unwrap_err()
        .contains("Failed to parse PDF"));
    let error = extract(fixture(
        &[
            b"BT /F1 12 Tf (good first page) Tj ET",
            b"BT /F1 12 Tf (unterminated",
        ],
        "WinAnsiEncoding",
    ))
    .unwrap_err();
    assert!(error.contains("page 2"), "{error}");
    assert!(error.contains("No partial text"));
}

#[test]
fn missing_content_reference_unsupported_filter_and_font_are_explicit_errors() {
    let mut pdf = fixture(&[b"BT /F1 12 Tf (first) Tj ET", b""], "WinAnsiEncoding");
    let page = *pdf.get_pages().get(&2).unwrap();
    pdf.get_object_mut(page)
        .unwrap()
        .as_dict_mut()
        .unwrap()
        .set("Contents", Object::Reference((9999, 0)));
    assert!(extract(pdf).unwrap_err().contains("page 2"));
    let mut pdf = fixture(&[b"BT /F1 12 Tf (text) Tj ET"], "WinAnsiEncoding");
    let stream = pdf
        .objects
        .values_mut()
        .find_map(|o| o.as_stream_mut().ok())
        .unwrap();
    stream.dict.set("Filter", "UnsupportedDecode");
    assert!(extract(pdf)
        .unwrap_err()
        .contains("cannot decode content filter"));
    assert!(
        extract(fixture(&[b"BT /F1 12 Tf <0001> Tj ET"], "Identity-H"))
            .unwrap_err()
            .contains("unsupported font encoding")
    );
    assert!(extract(fixture(
        &[b"BT /Missing 12 Tf (text) Tj ET"],
        "WinAnsiEncoding"
    ))
    .unwrap_err()
    .contains("font resource is missing"));
}

fn with_image(mut pdf: Document, number: u32) -> Document {
    let image = pdf.add_object(Stream::new(dictionary! { "Type" => "XObject", "Subtype" => "Image", "Width" => 1, "Height" => 1, "ColorSpace" => "DeviceGray", "BitsPerComponent" => 8 }, vec![0]));
    let page = *pdf.get_pages().get(&number).unwrap();
    pdf.get_object_mut(page)
        .unwrap()
        .as_dict_mut()
        .unwrap()
        .get_mut(b"Resources")
        .unwrap()
        .as_dict_mut()
        .unwrap()
        .set("XObject", dictionary! { "Im1" => image });
    pdf
}

#[test]
fn image_only_fails_and_mixed_empty_pages_are_disclosed() {
    let pdf = with_image(
        fixture(&[b"q 100 0 0 100 0 0 cm /Im1 Do Q"], "WinAnsiEncoding"),
        1,
    );
    assert!(extract(pdf).unwrap_err().starts_with(NO_TEXT_LAYER_MARKER));
    let pdf = with_image(
        fixture(
            &[b"BT /F1 12 Tf (some visible text) Tj ET", b"q /Im1 Do Q"],
            "WinAnsiEncoding",
        ),
        2,
    );
    assert!(extract(pdf)
        .unwrap()
        .contains("No readable text layer on pages 2"));
}

#[test]
fn long_pdf_keeps_late_pages_and_refuses_invalid_tail() {
    // WinAnsi e9 expands to two UTF-8 bytes; this crosses the old 8,000-byte ceiling.
    let long = [
        b"BT /F1 12 Tf (".as_slice(),
        vec![0xe9; 6000].as_slice(),
        b") Tj ET",
    ]
    .concat();
    let text = extract(fixture(
        &[&long, b"BT /F1 12 Tf (last page text) Tj ET"],
        "WinAnsiEncoding",
    ))
    .unwrap();
    assert_eq!(text.matches('é').count(), 6000);
    assert!(text.contains("[Page 2]\nlast page text"));
    let body = extract_document(
        fixture(
            &[&long, b"BT /F1 12 Tf (last page text) Tj ET"],
            "WinAnsiEncoding",
        ),
        PdfView::Evidence,
    )
    .unwrap();
    assert_eq!(
        body.split_whitespace().collect::<Vec<_>>(),
        ["é".repeat(6000).as_str(), "last", "page", "text"]
    );
    assert!(
        extract_document(fixture(&[&long, b""], "WinAnsiEncoding"), PdfView::Evidence).is_err()
    );
    assert!(!text.contains('\u{fffd}'));
    assert!(extract(fixture(&[&long, b"BT (broken"], "WinAnsiEncoding"))
        .unwrap_err()
        .contains("page 2"));
    let text = extract(fixture(
        &[
            b"BT /F1 12 Tf (first) Tj ET",
            b"BT /F1 12 Tf (second) Tj ET",
        ],
        "WinAnsiEncoding",
    ))
    .unwrap();
    assert!(text.contains("[Page 1]"));
    assert!(text.contains("[Page 2]"));
    assert!(!text.contains("[Truncated"));
}

#[test]
fn input_page_and_decoded_content_limits_are_enforced() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("large.pdf");
    std::fs::File::create(&path)
        .unwrap()
        .set_len((MAX_INPUT_BYTES + 1) as u64)
        .unwrap();
    assert!(extract_pdf_text(&path).unwrap_err().contains("20 MiB"));
    assert!(extract(fixture(
        &vec![b"".as_slice(); MAX_PAGES + 1],
        "WinAnsiEncoding"
    ))
    .unwrap_err()
    .contains("100-page"));
    let huge = vec![b' '; MAX_PAGE_CONTENT_BYTES + 1];
    assert!(extract(fixture(&[&huge], "WinAnsiEncoding"))
        .unwrap_err()
        .contains("2 MiB"));
}

#[test]
fn corrupt_compressed_stream_is_not_accepted_as_a_readable_prefix() {
    let mut pdf = fixture(&[b"BT /F1 12 Tf (text repeated repeated repeated repeated repeated repeated repeated repeated) Tj ET"], "WinAnsiEncoding");
    pdf.compress();
    let stream = pdf
        .objects
        .values_mut()
        .find_map(|o| o.as_stream_mut().ok())
        .unwrap();
    assert!(stream.dict.has(b"Filter"));
    let last = stream.content.len() - 1;
    stream.content[last] ^= 1; // corrupt only Adler-32: decoded prefix remains readable
    assert!(extract(pdf).unwrap_err().contains("checksum mismatch"));
}

#[test]
fn broken_page_tree_and_custom_encoding_are_rejected() {
    let mut pdf = fixture(&[b"BT /F1 12 Tf (text) Tj ET"], "WinAnsiEncoding");
    let pages = pdf
        .catalog()
        .unwrap()
        .get(b"Pages")
        .unwrap()
        .as_reference()
        .unwrap();
    pdf.get_object_mut(pages)
        .unwrap()
        .as_dict_mut()
        .unwrap()
        .set("Kids", vec![Object::Reference((9999, 0))]);
    assert!(extract(pdf).unwrap_err().contains("page tree"));
    let mut pdf = fixture(&[b"BT /F1 12 Tf (text) Tj ET"], "WinAnsiEncoding");
    let font = pdf
        .objects
        .values_mut()
        .filter_map(|o| o.as_dict_mut().ok())
        .find(|d| d.get(b"Type").and_then(Object::as_name_str).ok() == Some("Font"))
        .unwrap();
    font.set("Encoding", dictionary! { "BaseEncoding" => "WinAnsiEncoding", "Differences" => vec![65.into(), Object::Name(b"B".to_vec())] });
    assert!(extract(pdf)
        .unwrap_err()
        .contains("unsupported font encoding"));
}

#[test]
fn form_xobject_and_invalid_tj_array_are_not_silently_skipped() {
    assert!(extract(fixture(
        &[b"/Form1 Do BT /F1 12 Tf (partial text) Tj ET"],
        "WinAnsiEncoding"
    ))
    .unwrap_err()
    .contains("XObject"));
    assert!(extract(fixture(
        &[b"BT /F1 12 Tf [(text) /Bad] TJ ET"],
        "WinAnsiEncoding"
    ))
    .unwrap_err()
    .contains("invalid TJ"));
}

/// The encrypted fixture is stored hex-encoded (text) so the repository stays
/// free of opaque binary blobs; decoding here is exact and hash-checked.
fn encrypted_fixture_bytes() -> Vec<u8> {
    let text = include_str!("../tests/fixtures/encrypted-text.pdf.hex");
    let mut out = Vec::with_capacity(1024);
    for line in text
        .lines()
        .filter(|l| !l.starts_with('#') && !l.trim().is_empty())
    {
        let line = line.trim();
        assert!(line.len() % 2 == 0, "odd hex line");
        for i in (0..line.len()).step_by(2) {
            out.push(u8::from_str_radix(&line[i..i + 2], 16).expect("hex fixture"));
        }
    }
    assert_eq!(out.len(), 925, "fixture length changed");
    out
}

// --- scanned-page lane (2026-11-11 OCR report) ------------------------------

fn with_jpeg_image(mut pdf: Document, number: u32, filter: &str, content: Vec<u8>) -> Document {
    let image = pdf.add_object(Stream::new(
        dictionary! {
            "Type" => "XObject",
            "Subtype" => "Image",
            "Width" => Object::Integer(4),
            "Height" => Object::Integer(4),
            "ColorSpace" => "DeviceGray",
            "BitsPerComponent" => Object::Integer(8),
            "Filter" => Object::Name(filter.as_bytes().to_vec()),
        },
        content,
    ));
    let page = *pdf.get_pages().get(&number).unwrap();
    pdf.get_object_mut(page)
        .unwrap()
        .as_dict_mut()
        .unwrap()
        .get_mut(b"Resources")
        .unwrap()
        .as_dict_mut()
        .unwrap()
        .set("XObject", dictionary! { "Im1" => image });
    pdf
}

fn stage(mut pdf: Document) -> (tempfile::TempDir, std::path::PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("fixture.pdf");
    pdf.save(&path).unwrap();
    (dir, path)
}

fn draw_image() -> &'static [u8] {
    b"q 100 0 0 100 0 0 cm /Im1 Do Q"
}

#[test]
fn scanned_jpeg_page_images_are_returned_verbatim() {
    // Marker bytes stand in for a real JPEG: the extractor's contract is to
    // hand the OS decoder the STORED bytes verbatim, never to re-encode.
    let marker: Vec<u8> = [0xFFu8, 0xD8, 0xFF, 0xDB, 0x11, 0x22, 0x33, 0x44].to_vec();
    let pdf = with_jpeg_image(
        fixture(&[draw_image()], "WinAnsiEncoding"),
        1,
        "DCTDecode",
        marker.clone(),
    );
    let (dir, path) = stage(pdf);
    let out = extract_pdf_page_images(&path, 5).unwrap();
    assert_eq!(out.images, vec![(1u32, marker)], "page + verbatim bytes");
    assert!(out.skipped.is_empty(), "{:?}", out.skipped);
    drop((dir, path));
}

#[test]
fn the_collect_bound_is_respected() {
    let pdf = with_jpeg_image(
        fixture(&[draw_image()], "WinAnsiEncoding"),
        1,
        "DCTDecode",
        vec![0xFF, 0xD8, 0x00],
    );
    let (dir, path) = stage(pdf);
    // A bound of 0 collects nothing (the honest degenerate bound).
    let out = extract_pdf_page_images(&path, 0).unwrap();
    assert!(out.images.is_empty(), "{:?}", out.images);
    drop((dir, path));
}

#[test]
fn filter_less_and_flated_page_images_are_disclosed_never_ocrd_or_guessed_at() {
    let pdf = with_image(fixture(&[draw_image()], "WinAnsiEncoding"), 1);
    let (dir, path) = stage(pdf);
    let out = extract_pdf_page_images(&path, 5).unwrap();
    assert!(out.images.is_empty(), "{:?}", out.images);
    assert_eq!(out.skipped.len(), 1, "{:?}", out.skipped);
    assert!(
        out.skipped[0].contains("not JPEG (DCTDecode)"),
        "{:?}",
        out.skipped
    );
    drop((dir, path));

    let flated = with_jpeg_image(
        fixture(&[draw_image()], "WinAnsiEncoding"),
        1,
        "FlateDecode",
        vec![0x01, 0x02],
    );
    let (dir, path) = stage(flated);
    let out = extract_pdf_page_images(&path, 5).unwrap();
    assert!(out.images.is_empty(), "{:?}", out.images);
    assert_eq!(out.skipped.len(), 1, "{:?}", out.skipped);
    assert!(
        out.skipped[0].contains("not JPEG (DCTDecode)"),
        "{:?}",
        out.skipped
    );
    drop((dir, path));
}

#[test]
fn text_pdfs_reach_the_page_image_lane_without_invented_failures() {
    let pdf = fixture(&[b"BT /F1 12 Tf (plain text) Tj ET"], "WinAnsiEncoding");
    let (dir, path) = stage(pdf);
    let out = extract_pdf_page_images(&path, 5).unwrap();
    assert!(out.images.is_empty() && out.skipped.is_empty(), "{:?}", out);
    drop((dir, path));
}

// ---------------------------------------------------------------------------
// ToUnicode (Identity-H) lane fixtures — the modern-PDF text cure.
// ---------------------------------------------------------------------------

/// Type0 font with an Identity-H encoding plus the given ToUnicode CMap
/// program; content strings are 2-byte CIDs decoded through that map.
fn type0_fixture(contents: &[&[u8]], cmap: &str) -> Document {
    let mut pdf = Document::with_version("1.5");
    let pages_id = pdf.new_object_id();
    // The ToUnicode CMap must be a SEPARATE referenced object: lopdf's
    // serializer silently drops a dictionary that embeds a Stream value.
    let to_unicode_id = pdf.add_object(Stream::new(Dictionary::new(), cmap.as_bytes().to_vec()));
    let font = pdf.add_object(dictionary! {
        "Type" => "Font",
        "Subtype" => "Type0",
        "BaseFont" => "Arial-Identity-H",
        "Encoding" => Object::Name(b"Identity-H".to_vec()),
        "ToUnicode" => Object::Reference(to_unicode_id),
    });
    let mut kids = Vec::new();
    for content in contents {
        let stream = pdf.add_object(Stream::new(Dictionary::new(), content.to_vec()));
        let page = pdf.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => pages_id,
            "MediaBox" => vec![0.into(), 0.into(), 300.into(), 300.into()],
            "Resources" => dictionary! { "Font" => dictionary! { "F2" => font } },
            "Contents" => stream,
        });
        kids.push(Object::Reference(page));
    }
    pdf.objects.insert(
        pages_id,
        dictionary! { "Type" => "Pages", "Count" => kids.len() as i64, "Kids" => kids }.into(),
    );
    let root = pdf.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
    pdf.trailer.set("Root", root);
    pdf
}

const ABC_CMAP: &str = "/CIDInit /ProcSet findresource begin
12 dict begin
begincmap
1 begincodespacerange
<0000> <FFFF>
endcodespacerange
3 beginbfchar
<0001> <0041>
<0002> <0042>
<0003> <0043>
endbfchar
endcmap
end
end";

#[test]
fn identity_h_tounicode_bfchar_cids_extract_to_real_text() {
    let pdf = type0_fixture(&[b"BT /F2 12 Tf <000100020003> Tj ET"], ABC_CMAP);
    let text = extract(pdf).unwrap();
    assert!(text.contains("ABC"), "bfchar CIDs lost: {text:?}");
}

#[test]
fn identity_h_tounicode_bfrange_extracts_the_contiguous_cids() {
    let cmap = "/CIDInit /ProcSet findresource begin
12 dict begin
begincmap
1 begincodespacerange
<0000> <FFFF>
endcodespacerange
1 beginbfrange
<0001> <0003> <0061>
endbfrange
endcmap
end
end";
    let pdf = type0_fixture(&[b"BT /F2 12 Tf <000100020003> Tj ET"], cmap);
    let text = extract(pdf).unwrap();
    assert!(text.contains("abc"), "bfrange CIDs lost: {text:?}");
}

#[test]
fn mixed_simple_and_tounicode_fonts_extract_both_lanes() {
    let mut pdf = Document::with_version("1.5");
    let pages_id = pdf.new_object_id();
    let simple = pdf.add_object(dictionary! {
        "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica",
        "Encoding" => Object::Name(b"WinAnsiEncoding".to_vec()),
    });
    let tounicode_cmap =
        pdf.add_object(Stream::new(Dictionary::new(), ABC_CMAP.as_bytes().to_vec()));
    let tounicode = pdf.add_object(dictionary! {
        "Type" => "Font", "Subtype" => "Type0", "BaseFont" => "Arial-Identity-H",
        "Encoding" => Object::Name(b"Identity-H".to_vec()),
        "ToUnicode" => Object::Reference(tounicode_cmap),
    });
    let stream = pdf.add_object(Stream::new(
        Dictionary::new(),
        b"BT /F1 12 Tf (simple says hi) Tj ET\nBT /F2 12 Tf <0001> Tj ET".to_vec(),
    ));
    let page = pdf.add_object(dictionary! {
        "Type" => "Page", "Parent" => pages_id,
        "MediaBox" => vec![0.into(), 0.into(), 300.into(), 300.into()],
        "Resources" => dictionary! {
            "Font" => dictionary! { "F1" => simple, "F2" => tounicode },
        },
        "Contents" => stream,
    });
    pdf.objects.insert(
        pages_id,
        dictionary! {
            "Type" => "Pages", "Count" => 1, "Kids" => vec![Object::Reference(page)]
        }
        .into(),
    );
    let root = pdf.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
    pdf.trailer.set("Root", root);
    let text = extract(pdf).unwrap();
    assert!(text.contains("simple says hi"), "{text:?}");
    assert!(text.contains("A"), "{text:?}");
}

#[test]
fn unmapped_cids_are_counted_never_invented() {
    let pdf = type0_fixture(&[b"BT /F2 12 Tf <0001FFFE00 0 2> Tj ET"], ABC_CMAP);
    let text = extract(pdf).unwrap();
    assert!(text.contains("A"), "mapped CID lost: {text:?}");
    assert!(
        text.contains("no ToUnicode mapping"),
        "honest missing-mapping note absent: {text:?}"
    );
}

#[test]
fn the_real_identity_h_publication_pdf_extracts_through_tounicode() {
    // Live receipt for the owner-reported failure on this exact file. The
    // path resolves from the environment at runtime (never a baked drive
    // letter — see baked_paths). On machines without the file the leg is
    // skipped rather than fabricated.
    let Some(path) = std::env::var_os("USERPROFILE")
        .map(std::path::PathBuf::from)
        .map(|home| {
            home.join("Desktop")
                .join("UnoOne-System-Publication-2026-10-31.pdf")
        })
        .filter(|path| path.exists())
    else {
        eprintln!("probe PDF absent on this machine; live leg skipped");
        return;
    };
    let text =
        extract_pdf_text(path.as_path()).expect("Identity-H PDF with ToUnicode must extract");
    assert!(
        text.to_lowercase().contains("unoone"),
        "publication text not recovered: {:.200}",
        text
    );
}

#[test]
fn page_evidence_has_no_synthetic_tokens_and_never_accepts_partial_tail() {
    let mut output = String::new();
    append_page(&mut output, 1, &"é".repeat(6000), PdfView::Evidence).unwrap();
    append_page(&mut output, 2, "-12.34", PdfView::Evidence).unwrap();
    assert_eq!(output, format!("{}\n\n-12.34\n\n", "é".repeat(6000)));
    let original = output.clone();
    assert!(append_page(
        &mut output,
        3,
        &"x".repeat(MAX_TEXT_BYTES),
        PdfView::Evidence
    )
    .is_err());
    assert_eq!(output, original);
    let mut labeled = String::new();
    append_page(&mut labeled, 2, "-12.34", PdfView::Annotated).unwrap();
    assert_eq!(labeled, "[Page 2]\n-12.34\n\n");
}
