//! Windows screen-history OCR via the native `Windows.Media.Ocr` engine.

use image::RgbaImage;
use windows::Win32::System::Threading::{
    GetCurrentThread, SetThreadPriority, THREAD_PRIORITY, THREAD_PRIORITY_LOWEST,
    THREAD_PRIORITY_NORMAL,
};

use super::{OcrOutput, OcrWord};

/// Cap on stored word boxes per frame. A dense page of text runs to a few hundred
/// words; this bounds the payload for pathological screens (a wall of logs) without
/// truncating anything realistic.
const MAX_OCR_WORDS: usize = 1_500;

/// Lets everything else on the PC go first for as long as it exists.
pub(super) struct Background;

impl Background {
    pub(super) fn enter() -> Self {
        set_priority(THREAD_PRIORITY_LOWEST);
        Self
    }
}

impl Drop for Background {
    fn drop(&mut self) {
        set_priority(THREAD_PRIORITY_NORMAL);
    }
}

fn set_priority(priority: THREAD_PRIORITY) {
    // SAFETY: the pseudo handle always names the calling thread.
    let _ = unsafe { SetThreadPriority(GetCurrentThread(), priority) };
}

/// Extract text from a frame using the OS OCR engine. Windows uses the native
/// `Windows.Media.Ocr` engine (no model download, runs offline). Other platforms
/// return empty output for now (a later phase can wire Tesseract on Linux).
///
/// Word geometry is kept, not just the concatenated text: it is what lets the
/// dashboard lay invisible selectable spans over a replayed frame, so text on a
/// screen from three weeks ago can be selected and copied like a normal web page.
pub(super) fn ocr_rgba(mut img: RgbaImage) -> anyhow::Result<OcrOutput> {
    use windows::{
        Graphics::Imaging::{BitmapPixelFormat, SoftwareBitmap},
        Media::Ocr::OcrEngine,
        Storage::Streams::DataWriter,
    };

    let (w, h) = (img.width(), img.height());
    if w == 0 || h == 0 {
        return Ok(OcrOutput::default());
    }

    // Windows OCR wants BGRA8; `image` gives us RGBA8. Swizzle in place.
    for px in img.pixels_mut() {
        px.0.swap(0, 2);
    }

    let writer = DataWriter::new()?;
    writer.WriteBytes(img.as_raw())?;
    drop(img);
    let buffer = writer.DetachBuffer()?;
    let bitmap = SoftwareBitmap::CreateCopyFromBuffer(
        &buffer,
        BitmapPixelFormat::Bgra8,
        w as i32,
        h as i32,
    )?;

    let engine = OcrEngine::TryCreateFromUserProfileLanguages()?;
    // Sleeps until the engine reports completion, then returns the result or its error.
    let result = engine.RecognizeAsync(&bitmap)?.join()?;

    // Walk lines → words to keep each word's bounding box. `OcrResult::Text()` gives
    // only the flattened string, which is enough to search but not to point at.
    let (fw, fh) = (w as f32, h as f32);
    let mut words: Vec<OcrWord> = Vec::new();
    'outer: for line in result.Lines()? {
        for word in line.Words()? {
            if words.len() >= MAX_OCR_WORDS {
                break 'outer;
            }
            let text = word.Text()?.to_string_lossy();
            if text.trim().is_empty() {
                continue;
            }
            let r = word.BoundingRect()?;
            words.push(OcrWord {
                t: text,
                x: r.X / fw,
                y: r.Y / fh,
                w: r.Width / fw,
                h: r.Height / fh,
            });
        }
    }

    Ok(OcrOutput {
        text: result.Text()?.to_string_lossy(),
        words,
    })
}
