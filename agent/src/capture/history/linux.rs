//! Linux screen-history OCR: not implemented yet (a later phase can wire
//! Tesseract), so frames carry no text.

use image::RgbaImage;

use super::OcrOutput;

/// Marks the calling thread as background work.
pub(super) struct Background;

impl Background {
    /// Linux lets a thread give up priority but not take it back, so it stays lowered.
    pub(super) fn enter() -> Self {
        // SAFETY: a plain syscall; id 0 is the calling thread.
        unsafe { libc::setpriority(libc::PRIO_PROCESS, 0, 10) };
        Self
    }
}

/// No OCR engine on Linux yet; returns empty output.
pub(super) fn ocr_rgba(_img: RgbaImage) -> anyhow::Result<OcrOutput> {
    Ok(OcrOutput::default())
}
