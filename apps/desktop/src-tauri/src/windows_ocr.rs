//! The local OCR lane (2026-11-11 owner ask: "we should have ocr reader").
//!
//! Windows.Media.Ocr is bundled WITH the OS: recognition runs on-device,
//! contacts no service, and keeps the product's no-cloud core intact — the
//! same station llama.cpp/EmbeddingGemma hold on this surface. The lane is
//! honest by construction:
//! - `ocr_available()` answers whether the OS build can recognize ANY
//!   language at all; callers degrade to an explicit refusal, never to a
//!   fabricated empty read.
//! - An image with no printed text yields an EMPTY string, not an error —
//!   "no text" is a successful measurement the model must be able to state.
//! - The input is fully decoded by the OS codec chain (BMP/JPEG/PNG are the
//!   formats the document lane needs); an undecodable file is an honest
//!   refusal with the OS's reason.

pub(crate) const MAX_IMAGE_BYTES: usize = 20 * 1024 * 1024;
pub(crate) const MAX_OCR_TEXT_BYTES: usize = 8000;
const MAX_RENDERED_PDF_PAGE_BYTES: usize = 20 * 1024 * 1024;
const MAX_RENDERED_PDF_PAGE_DIMENSION: f64 = 2200.0;
const MAX_RENDERED_PDF_PIXELS: f64 = 4_000_000.0;

/// One OS-OCR word with its image-relative bounding box.  Keeping the box
/// beside the text lets the existing desktop-control lane target a visible
/// button without waiting for the multimodal model to describe the whole
/// screen.  The coordinates are pixels in the captured image, never screen
/// coordinates; the caller applies the capture's window origin.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct OcrTextBox {
    pub text: String,
    /// OCR line ordinal in reading order, used to match exact multi-word UI
    /// labels without accidentally joining text from adjacent rows.
    pub line_index: u32,
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

// Scoped to synchronous desktop tool execution. Capture, layout, native
// recognition, pack selection, and post-action reads share one deadline.
// Never carry this thread-local guard across an await or onto another thread.
#[cfg(any(windows, test))]
mod budget {
    use std::{
        cell::RefCell,
        time::{Duration, Instant},
    };
    struct Limits {
        end: Instant,
        stopped: Box<dyn Fn() -> bool>,
    }
    thread_local! { static CURRENT: RefCell<Vec<Limits>> = const { RefCell::new(Vec::new()) }; }
    #[must_use]
    pub(crate) struct Guard(std::marker::PhantomData<std::rc::Rc<()>>);
    impl Drop for Guard {
        fn drop(&mut self) {
            CURRENT.with_borrow_mut(|stack| {
                stack.pop();
            });
        }
    }
    pub(crate) fn enter(end: Instant, stopped: impl Fn() -> bool + 'static) -> Guard {
        let end = limit(end);
        CURRENT.with_borrow_mut(|stack| {
            stack.push(Limits {
                end,
                stopped: Box::new(stopped),
            })
        });
        Guard(std::marker::PhantomData)
    }
    pub(super) fn limit(end: Instant) -> Instant {
        CURRENT.with_borrow(|stack| stack.last().map_or(end, |l| end.min(l.end)))
    }
    pub(super) fn stopped() -> bool {
        CURRENT.with_borrow(|stack| {
            stack
                .iter()
                .any(|l| Instant::now() >= l.end || (l.stopped)())
        })
    }
    pub(super) fn check() -> Result<(), String> {
        if stopped() {
            Err("Local OCR cancelled or timed out; no reliable observation".into())
        } else {
            Ok(())
        }
    }
    // portable_ocr owns its own 15 s timer (including verification and retry).
    // Do not start that operation if it can outlive the remaining budget.
    pub(super) fn admit_pack() -> Result<(), String> {
        check()?;
        let needed = Instant::now() + Duration::from_secs(15);
        if limit(needed) < needed {
            return Err("Insufficient time left for local OCR pack".into());
        }
        Ok(())
    }
}
#[cfg(windows)]
pub(crate) use budget::enter as screen_budget;

// On a synchronous tool thread there may be no Tokio timer. A one-place
// channel retains a wake that races with Pending, and coalesces wake storms.
// No helper thread is left waiting on a hung OS operation.
#[cfg(any(windows, test))]
fn wait_until<F: std::future::Future>(
    future: F,
    deadline: std::time::Instant,
    cancel: impl FnOnce(),
) -> Option<F::Output> {
    use std::sync::{mpsc, Arc};
    use std::task::{Context, Poll, Wake, Waker};
    struct Signal(mpsc::SyncSender<()>);
    impl Wake for Signal {
        fn wake(self: Arc<Self>) {
            self.wake_by_ref();
        }
        fn wake_by_ref(self: &Arc<Self>) {
            let _ = self.0.try_send(());
        }
    }
    let (tx, rx) = mpsc::sync_channel(1);
    let waker = Waker::from(Arc::new(Signal(tx)));
    let mut cx = Context::from_waker(&waker);
    let mut future = std::pin::pin!(future);
    let deadline = budget::limit(deadline);
    while std::time::Instant::now() < deadline && !budget::stopped() {
        if let Poll::Ready(output) = future.as_mut().poll(&mut cx) {
            return (std::time::Instant::now() < deadline && !budget::stopped()).then_some(output);
        }
        let remaining = deadline.saturating_duration_since(std::time::Instant::now());
        if let Err(mpsc::RecvTimeoutError::Disconnected) =
            rx.recv_timeout(remaining.min(std::time::Duration::from_millis(50)))
        {
            break;
        }
    }
    cancel();
    None
}

#[cfg(test)]
mod deadline_tests {
    use super::wait_until;
    use std::future::{pending, poll_fn, ready};
    use std::task::Poll;
    use std::time::{Duration, Instant};

    #[test]
    fn screen_budget_does_not_rearm_for_layout_pack_or_second_read() {
        use super::budget;
        let end = Instant::now() + Duration::from_millis(10);
        let outer = budget::enter(end, || false);
        assert!(budget::admit_pack().is_err());
        let second = budget::enter(end + Duration::from_secs(30), || false);
        assert_eq!(budget::limit(end + Duration::from_secs(5)), end);
        drop(second);
        let mut cancelled = false;
        assert_eq!(
            wait_until(pending::<()>(), end + Duration::from_secs(5), || {
                cancelled = true
            }),
            None
        );
        assert!(cancelled && budget::check().is_err());
        drop(outer);
        assert!(budget::admit_pack().is_ok());
    }

    #[test]
    fn stop_cancels_pending_os_work_and_refuses_late_success() {
        let _guard = super::budget::enter(Instant::now() + Duration::from_secs(20), || true);
        let _nested = super::budget::enter(Instant::now() + Duration::from_secs(20), || false);
        let mut cancelled = false;
        assert_eq!(
            wait_until(ready(42), Instant::now() + Duration::from_secs(5), || {
                cancelled = true
            }),
            None
        );
        assert!(cancelled);
    }

    #[test]
    fn hung_operation_cancels_once_then_next_read_can_succeed() {
        let start = Instant::now();
        let mut cancellations = 0;
        assert_eq!(
            wait_until(pending::<()>(), start + Duration::from_millis(20), || {
                cancellations += 1
            }),
            None
        );
        assert_eq!(cancellations, 1);
        assert!(start.elapsed() < Duration::from_secs(2));
        assert_eq!(
            wait_until(
                ready(42),
                Instant::now() + Duration::from_secs(1),
                || panic!()
            ),
            Some(42)
        );
    }

    #[test]
    fn wake_storm_cannot_extend_deadline() {
        let start = Instant::now();
        let op = poll_fn(|cx| {
            cx.waker().wake_by_ref();
            Poll::<()>::Pending
        });
        let mut cancelled = false;
        assert_eq!(
            wait_until(op, start + Duration::from_millis(10), || cancelled = true),
            None
        );
        assert!(cancelled);
        assert!(start.elapsed() < Duration::from_secs(2));
    }

    #[test]
    fn shared_deadline_never_restarts_for_next_stage() {
        let expired = Instant::now();
        let mut cancelled = false;
        assert_eq!(wait_until(ready(42), expired, || cancelled = true), None);
        assert!(cancelled);
    }

    #[test]
    fn early_and_duplicate_wakes_preserve_original_error() {
        let mut first = true;
        let op = poll_fn(|cx| {
            if std::mem::take(&mut first) {
                cx.waker().wake_by_ref();
                cx.waker().wake_by_ref();
                Poll::Pending
            } else {
                Poll::Ready(Err::<(), _>("codec"))
            }
        });
        assert_eq!(
            wait_until(op, Instant::now() + Duration::from_secs(1), || panic!()),
            Some(Err("codec"))
        );
    }
}

#[cfg(windows)]
pub(crate) mod engine {
    use super::{
        OcrTextBox, MAX_OCR_TEXT_BYTES, MAX_RENDERED_PDF_PAGE_BYTES,
        MAX_RENDERED_PDF_PAGE_DIMENSION, MAX_RENDERED_PDF_PIXELS,
    };
    use std::time::{Duration, Instant};
    use windows::core::Result as WinResult;
    use windows::core::{Interface, HSTRING};
    use windows::Data::Pdf::{PdfDocument, PdfPageRenderOptions};
    use windows::Foundation::IAsyncOperation;
    use windows::Graphics::Imaging::{BitmapDecoder, BitmapEncoder, SoftwareBitmap};
    use windows::Media::Ocr::OcrEngine;
    use windows::Storage::Streams::{
        DataReader, DataWriter, IOutputStream, InMemoryRandomAccessStream,
    };

    // Normalize specialized stream operations to IAsyncOperation<u32> at
    // the call sites; this also handles IAsyncAction for page rendering.
    // Keep a handle for best-effort cancellation; never await cancellation.
    macro_rules! wait {
        ($deadline:expr, $operation:expr $(,)?) => {{
            use std::future::IntoFuture;
            let operation = $operation;
            super::wait_until(operation.clone().into_future(), $deadline, || {
                let _ = operation.Cancel();
            })
            .ok_or("Local Windows read timed out; retry with a smaller region or fewer pages")?
        }};
    }

    fn engine() -> WinResult<OcrEngine> {
        // The user-profile languages first (their reading order is the OS's
        // own preference); an engine must be constructible from one of them,
        // otherwise the OS simply has no language pack and the lane refuses.
        if let Ok(engine) = OcrEngine::TryCreateFromUserProfileLanguages() {
            return Ok(engine);
        }
        let available = OcrEngine::AvailableRecognizerLanguages()?;
        if available.Size()? > 0 {
            return OcrEngine::TryCreateFromLanguage(&available.GetAt(0)?);
        }
        Err(windows::core::Error::from_hresult(windows::core::HRESULT(
            0x8000_4005u32 as i32, // E_FAIL: no recognizer language on this device
        )))
    }

    fn random_access_stream(
        bytes: &[u8],
        deadline: Instant,
    ) -> Result<InMemoryRandomAccessStream, String> {
        let stream = InMemoryRandomAccessStream::new()
            .map_err(|e| format!("PDF staging stream setup failed: {e}"))?;
        let output = stream
            .cast::<IOutputStream>()
            .map_err(|e| format!("PDF staging stream setup failed: {e}"))?;
        let writer = DataWriter::CreateDataWriter(&output)
            .map_err(|e| format!("PDF staging writer setup failed: {e}"))?;
        writer
            .WriteBytes(bytes)
            .map_err(|e| format!("PDF staging write failed: {e}"))?;
        let stored = wait!(
            deadline,
            writer
                .StoreAsync()
                .and_then(|op| op.cast::<IAsyncOperation<u32>>())
                .map_err(|e| format!("PDF staging store failed: {e}"))?,
        )
        .map_err(|e| format!("PDF staging store failed: {e}"))?;
        if stored as usize != bytes.len() {
            return Err(format!(
                "PDF staging stream stored {stored} of {} bytes",
                bytes.len()
            ));
        }
        let flushed = wait!(
            deadline,
            writer
                .FlushAsync()
                .map_err(|e| format!("PDF staging flush failed: {e}"))?,
        )
        .map_err(|e| format!("PDF staging flush failed: {e}"))?;
        if !flushed {
            return Err("PDF staging stream did not flush".to_owned());
        }
        writer.DetachStream().ok();
        drop(writer);
        stream
            .Seek(0)
            .map_err(|e| format!("PDF staging stream rewind failed: {e}"))?;
        Ok(stream)
    }

    fn read_random_access_stream(
        stream: &InMemoryRandomAccessStream,
        max_bytes: usize,
        deadline: Instant,
    ) -> Result<Vec<u8>, String> {
        let size = stream
            .Size()
            .map_err(|e| format!("rendered PDF page size was unavailable: {e}"))?;
        if size == 0 || size > max_bytes as u64 || size > u32::MAX as u64 {
            return Err(format!(
                "rendered PDF page was empty or exceeded the {} MiB image limit",
                max_bytes / (1024 * 1024)
            ));
        }
        stream
            .Seek(0)
            .map_err(|e| format!("rendered PDF page rewind failed: {e}"))?;
        let input = stream
            .GetInputStreamAt(0)
            .map_err(|e| format!("rendered PDF page input stream failed: {e}"))?;
        let reader = DataReader::CreateDataReader(&input)
            .map_err(|e| format!("rendered PDF page reader setup failed: {e}"))?;
        let loaded = wait!(
            deadline,
            reader
                .LoadAsync(size as u32)
                .and_then(|op| op.cast::<IAsyncOperation<u32>>())
                .map_err(|e| format!("rendered PDF page read setup failed: {e}"))?
        )
        .map_err(|e| format!("rendered PDF page read failed: {e}"))?;
        if loaded as u64 != size {
            return Err(format!("rendered PDF page read {loaded} of {size} bytes"));
        }
        let mut bytes = vec![0u8; size as usize];
        reader
            .ReadBytes(&mut bytes)
            .map_err(|e| format!("rendered PDF page bytes were unreadable: {e}"))?;
        Ok(bytes)
    }

    fn bounded_page_dimensions(width: f64, height: f64) -> Result<(u32, u32), String> {
        if !width.is_finite() || !height.is_finite() || width <= 0.0 || height <= 0.0 {
            return Err("PDF page has invalid dimensions".to_owned());
        }
        // Render at up to 2x the PDF's nominal dimensions for small print,
        // while bounding both the longest edge and total pixel allocation.
        let scale = 2.0_f64
            .min(MAX_RENDERED_PDF_PAGE_DIMENSION / width.max(height))
            .min((MAX_RENDERED_PDF_PIXELS / (width * height)).sqrt());
        let rendered_width = (width * scale)
            .floor()
            .clamp(1.0, MAX_RENDERED_PDF_PAGE_DIMENSION);
        let rendered_height = (height * scale)
            .floor()
            .clamp(1.0, MAX_RENDERED_PDF_PAGE_DIMENSION);
        Ok((rendered_width as u32, rendered_height as u32))
    }

    /// Render and OCR the first bounded number of PDF pages using Windows'
    /// local PDF renderer. A page image is discarded immediately after OCR,
    /// keeping memory bounded to one rendered page; no temporary files or
    /// network services are used.
    pub(crate) fn render_and_ocr_pdf_pages(
        pdf_bytes: &[u8],
        max_pages: usize,
    ) -> Result<(u32, Vec<(u32, Result<String, String>)>), String> {
        if pdf_bytes.is_empty() || pdf_bytes.len() > crate::documents::MAX_INPUT_BYTES {
            return Err("PDF is empty or exceeds the 20 MiB input limit".to_owned());
        }
        if max_pages == 0 {
            return Err("PDF page render limit must be greater than zero".to_owned());
        }
        let end = super::budget::limit(Instant::now() + Duration::from_secs(30));
        let _document_budget = super::budget::enter(end, || false);
        let deadline = end.min(Instant::now() + Duration::from_secs(10));
        let stream = random_access_stream(pdf_bytes, deadline)?;
        let document = wait!(
            deadline,
            PdfDocument::LoadFromStreamAsync(&stream)
                .map_err(|e| format!("Windows PDF renderer could not open the PDF: {e}"))?,
        )
        .map_err(|e| format!("Windows PDF renderer could not open the PDF: {e}"))?;
        if document
            .IsPasswordProtected()
            .map_err(|e| format!("PDF protection state could not be read: {e}"))?
        {
            return Err("encrypted PDFs are not rendered or OCR'd".to_owned());
        }
        let page_count = document
            .PageCount()
            .map_err(|e| format!("PDF page count could not be read: {e}"))?;
        if page_count == 0 {
            return Err("PDF contains no pages to render".to_owned());
        }
        let render_count = (page_count as usize).min(max_pages);
        let mut pages = Vec::with_capacity(render_count);
        for index in 0..render_count {
            super::budget::check()?;
            let deadline = end.min(Instant::now() + Duration::from_secs(10));
            let page = document
                .GetPage(index as u32)
                .map_err(|e| format!("PDF page {} could not be opened: {e}", index + 1))?;
            let size = page
                .Size()
                .map_err(|e| format!("PDF page {} dimensions failed: {e}", index + 1))?;
            let (width, height) = bounded_page_dimensions(size.Width as f64, size.Height as f64)
                .map_err(|e| format!("PDF page {} render refused: {e}", index + 1))?;
            let options = PdfPageRenderOptions::new()
                .map_err(|e| format!("PDF page {} render options failed: {e}", index + 1))?;
            options
                .SetDestinationWidth(width)
                .map_err(|e| format!("PDF page {} render width failed: {e}", index + 1))?;
            options
                .SetDestinationHeight(height)
                .map_err(|e| format!("PDF page {} render height failed: {e}", index + 1))?;
            options
                .SetBitmapEncoderId(
                    BitmapEncoder::PngEncoderId().map_err(|e| {
                        format!("PDF page {} PNG encoder unavailable: {e}", index + 1)
                    })?,
                )
                .map_err(|e| format!("PDF page {} PNG encoder setup failed: {e}", index + 1))?;
            let rendered = InMemoryRandomAccessStream::new()
                .map_err(|e| format!("PDF page {} output stream failed: {e}", index + 1))?;
            wait!(
                deadline,
                page.RenderWithOptionsToStreamAsync(&rendered, &options)
                    .map_err(|e| format!("PDF page {} render setup failed: {e}", index + 1))?,
            )
            .map_err(|e| format!("PDF page {} render failed: {e}", index + 1))?;
            let png = read_random_access_stream(&rendered, MAX_RENDERED_PDF_PAGE_BYTES, deadline)
                .map_err(|e| format!("PDF page {} render output refused: {e}", index + 1))?;
            pages.push((index as u32 + 1, super::ocr_image_bytes(&png)));
            page.Close().ok();
        }
        super::budget::check()?;
        Ok((page_count, pages))
    }

    fn recognize(image: &[u8]) -> Result<windows::Media::Ocr::OcrResult, String> {
        // Share one budget across store, flush, decoder, bitmap and recognition.
        super::budget::check()?;
        let deadline = super::budget::limit(Instant::now() + Duration::from_secs(5));
        let engine = engine().map_err(|e| format!("the local OCR engine is unavailable: {e}"))?;
        let stream = InMemoryRandomAccessStream::new()
            .map_err(|e| format!("OCR stream setup failed: {e}"))?;
        let over_stream = stream
            .cast::<IOutputStream>()
            .map_err(|e| format!("OCR stream setup failed: {e}"))?;
        let writer = DataWriter::CreateDataWriter(&over_stream)
            .map_err(|e| format!("OCR writer failed: {e}"))?;
        writer
            .WriteBytes(image)
            .map_err(|e| format!("OCR stream write failed: {e}"))?;
        let store_op = writer
            .StoreAsync()
            .and_then(|op| op.cast::<IAsyncOperation<u32>>())
            .map_err(|e| format!("OCR stream store failed: {e}"))?;
        let stored: u32 =
            wait!(deadline, store_op).map_err(|e| format!("OCR stream store failed: {e}"))?;
        if stored as usize != image.len() {
            return Err(format!(
                "the OCR staging stream stored {stored} of {} bytes; the read refused",
                image.len()
            ));
        }
        let flush_op = writer
            .FlushAsync()
            .map_err(|e| format!("OCR stream flush failed: {e}"))?;
        if !wait!(deadline, flush_op).map_err(|e| format!("OCR stream flush failed: {e}"))? {
            return Err("OCR image stream was not flushed; no image decoded".into());
        }
        writer.DetachStream().ok();
        drop(writer);
        stream
            .Seek(0)
            .map_err(|e| format!("OCR stream seek failed: {e}"))?;
        let create_op = BitmapDecoder::CreateAsync(&stream)
            .map_err(|e| format!("the OS image codec refused this file: {e}"))?;
        let decoder = wait!(deadline, create_op)
            .map_err(|e| format!("the OS image codec refused this file: {e}"))?;
        let width = decoder
            .PixelWidth()
            .map_err(|_| "Missing OCR image width")?;
        let height = decoder
            .PixelHeight()
            .map_err(|_| "Missing OCR image height")?;
        let limit = OcrEngine::MaxImageDimension().map_err(|_| "OCR engine dimension unknown")?;
        if width == 0
            || height == 0
            || width > limit
            || height > limit
            || u64::from(width) * u64::from(height) > 16_777_216
        {
            return Err("Image outside local OCR pixel budget. Use a cropped region.".into());
        }
        let decode_op = decoder
            .GetSoftwareBitmapAsync()
            .map_err(|e| format!("the OS image codec refused this file: {e}"))?;
        let bitmap: SoftwareBitmap = wait!(deadline, decode_op)
            .map_err(|e| format!("the OS image codec refused this file: {e}"))?;
        let recognize_op = engine
            .RecognizeAsync(&bitmap)
            .map_err(|e| format!("the local OCR engine failed on this image: {e}"))?;
        wait!(deadline, recognize_op)
            .map_err(|e| format!("the local OCR engine failed on this image: {e}"))
    }

    /// Whether this device can recognize text at all. Never spawns anything;
    /// cheap enough to probe per document read.
    pub(crate) fn ocr_available() -> bool {
        engine().is_ok()
    }

    /// Recognizes printed text in a fully-formed image file (JPG/PNG/BMP)
    /// through the OS codec + OCR chain. Empty output means "no text found" —
    /// that is a measurement, not a failure.
    pub(crate) fn ocr_image_bytes(image: &[u8]) -> Result<String, String> {
        let result = recognize(image)?;
        let text: HSTRING = result
            .Text()
            .map_err(|e| format!("the local OCR engine result was unreadable: {e}"))?;
        let plain = text.to_string().trim().to_string();
        Ok(unoone_text::truncate_bytes_with_notice(
            &plain,
            MAX_OCR_TEXT_BYTES,
        ))
    }

    /// Recognize words and their image-relative boxes using the same OS OCR
    /// engine as `ocr_image_bytes`.  This is intentionally a small structured
    /// extension of the existing OCR lane, not a second computer-use path.
    pub(crate) fn ocr_image_words(image: &[u8]) -> Result<Vec<OcrTextBox>, String> {
        let result = recognize(image)?;
        let lines = result
            .Lines()
            .map_err(|e| format!("the local OCR lines were unreadable: {e}"))?;
        let mut words = Vec::new();
        for line_index in 0..lines.Size().map_err(|_| "Unreadable OCR line count")? {
            let line = lines
                .GetAt(line_index)
                .map_err(|e| format!("the local OCR line was unreadable: {e}"))?;
            let line_words = line
                .Words()
                .map_err(|e| format!("the local OCR words were unreadable: {e}"))?;
            for word_index in 0..line_words.Size().map_err(|_| "Unreadable OCR word count")? {
                let word = line_words
                    .GetAt(word_index)
                    .map_err(|e| format!("the local OCR word was unreadable: {e}"))?;
                let text = word
                    .Text()
                    .map_err(|e| format!("the local OCR word text was unreadable: {e}"))?
                    .to_string()
                    .trim()
                    .to_owned();
                let rect = word
                    .BoundingRect()
                    .map_err(|e| format!("the local OCR word box was unreadable: {e}"))?;
                if !text.is_empty() && rect.Width > 0.0 && rect.Height > 0.0 {
                    words.push(OcrTextBox {
                        text,
                        line_index: line_index as u32,
                        x: rect.X,
                        y: rect.Y,
                        width: rect.Width,
                        height: rect.Height,
                    });
                }
            }
        }
        Ok(words)
    }

    #[cfg(test)]
    mod pdf_render_tests {
        use super::bounded_page_dimensions;

        #[test]
        fn page_dimensions_keep_ocr_resolution_with_hard_memory_bounds() {
            let (width, height) = bounded_page_dimensions(612.0, 792.0).unwrap();
            assert_eq!((width, height), (1224, 1584));

            let (width, height) = bounded_page_dimensions(10_000.0, 10_000.0).unwrap();
            assert!(width <= 2200 && height <= 2200);
            assert!(u64::from(width) * u64::from(height) <= 4_000_000);

            assert!(bounded_page_dimensions(f64::NAN, 100.0).is_err());
            assert!(bounded_page_dimensions(0.0, 100.0).is_err());
        }
    }
}

#[cfg(windows)]
pub(crate) use engine::render_and_ocr_pdf_pages;
#[cfg(windows)]
#[path = "portable_ocr.rs"]
mod portable;

// Do not reinterpret an explicit pack request or a nonblank device read. An
// automatic document read may try one verified local alternative on a blank
// result or device failure, preserving the original result if that also fails.
// Action recognition deliberately does NOT switch engines on misses.
fn local_read(
    explicit: bool,
    native: impl FnOnce() -> Result<String, String>,
    pack: impl FnOnce() -> Result<String, String>,
) -> Result<String, String> {
    if explicit {
        return pack();
    }
    let first = native();
    if matches!(&first,Ok(text) if !text.trim().is_empty()) {
        return first;
    }
    match pack() {
        Ok(text) => Ok(text),
        Err(_) => first,
    }
}
#[cfg(test)]
#[test]
fn local_routing_keeps_explicit_choices_and_measurements() {
    assert_eq!(
        local_read(true, || panic!(), || Err("pin".into())),
        Err("pin".into())
    );
    assert_eq!(
        local_read(false, || Ok("device".into()), || panic!()),
        Ok("device".into())
    );
    assert_eq!(
        local_read(false, || Err("device".into()), || Ok("local".into())),
        Ok("local".into())
    );
    assert_eq!(
        local_read(false, || Ok(String::new()), || Ok("local".into())),
        Ok("local".into())
    );
    assert_eq!(
        local_read(false, || Ok(String::new()), || Err("absent".into())),
        Ok(String::new())
    );
    assert_eq!(
        local_read(false, || Err("device".into()), || Err("absent".into())),
        Err("device".into())
    );
}

// An explicit language selection is binding. Never silently substitute an
// unrelated Windows language or a generative transcription for that request.
#[cfg(windows)]
pub(crate) fn portable_selected() -> bool {
    std::env::var_os("UNOONE_OCR_LANG").is_some()
}
#[cfg(windows)]
pub(crate) fn ocr_available() -> bool {
    if portable_selected() {
        portable::available()
    } else {
        engine::ocr_available() || portable::available()
    }
}
#[cfg(windows)]
fn use_portable() -> bool {
    // Avoid hashing the full pack twice: read() itself verifies before spawn.
    portable_selected() || !engine::ocr_available()
}
#[cfg(windows)]
pub(crate) fn ocr_image_bytes(image: &[u8]) -> Result<String, String> {
    if image.is_empty() || image.len() > MAX_IMAGE_BYTES {
        return Err("Local OCR requires a nonempty image up to 20 MiB".into());
    }
    let _image = budget::enter(
        std::time::Instant::now() + std::time::Duration::from_secs(20),
        || false,
    );
    budget::check()?;
    let result = local_read(
        portable_selected(),
        || engine::ocr_image_bytes(image),
        || portable_text(image, None, false),
    );
    budget::check()?;
    result
}
#[cfg(windows)]
pub(crate) fn portable_text(
    image: &[u8],
    lang: Option<&str>,
    block: bool,
) -> Result<String, String> {
    budget::admit_pack()?;
    let words = portable::read_in(image, false, lang, block)?;
    budget::check()?;
    let mut result = String::new();
    let mut last = None;
    for word in words {
        if let Some(previous) = last {
            result.push(if previous == word.line_index {
                ' '
            } else {
                '\n'
            });
        }
        last = Some(word.line_index);
        result.push_str(&word.text);
        if result.len() > MAX_OCR_TEXT_BYTES {
            break;
        }
    }
    Ok(unoone_text::truncate_bytes_with_notice(
        &result,
        MAX_OCR_TEXT_BYTES,
    ))
}
#[cfg(windows)]
pub(crate) fn ocr_image_words(image: &[u8]) -> Result<Vec<OcrTextBox>, String> {
    if image.is_empty() || image.len() > MAX_IMAGE_BYTES {
        return Err("Local OCR requires a nonempty image up to 20 MiB".into());
    }
    let _image = budget::enter(
        std::time::Instant::now() + std::time::Duration::from_secs(20),
        || false,
    );
    budget::check()?;
    let result = if use_portable() {
        budget::admit_pack()?;
        portable::read(image, true)
    } else {
        engine::ocr_image_words(image)
    };
    budget::check()?;
    result
}

#[cfg(not(windows))]
pub(crate) fn ocr_image_words(_image: &[u8]) -> Result<Vec<OcrTextBox>, String> {
    Err("the local OCR engine is a Windows lane".to_owned())
}

#[cfg(not(windows))]
pub(crate) fn render_and_ocr_pdf_pages(
    _pdf_bytes: &[u8],
    _max_pages: usize,
) -> Result<(u32, Vec<(u32, Result<String, String>)>), String> {
    Err("local PDF page rendering is available only on Windows".to_owned())
}

// Template contexts that compile this tree's modules by path (no WinRT) keep
// the contract honest with stubs in their own test files.
