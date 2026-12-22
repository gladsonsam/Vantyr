//! Where desktop pictures come from. Each backend is one [`ScreenSource`]; the
//! shared loop in [`super`] paces it, encodes what changed and sends it.

use std::time::Duration;

use image::RgbaImage;

use crate::capture::geometry::DesktopRect;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PixelOrder {
    Rgba,
    #[cfg(windows)]
    Bgra,
}

/// One tightly packed 32-bit desktop picture.
#[derive(Clone, Copy)]
pub(super) struct Picture<'a> {
    pub pixels: &'a [u8],
    pub width: u32,
    pub height: u32,
    pub order: PixelOrder,
}

impl<'a> Picture<'a> {
    pub fn rgba(image: &'a RgbaImage) -> Self {
        Self {
            pixels: image.as_raw(),
            width: image.width(),
            height: image.height(),
            order: PixelOrder::Rgba,
        }
    }
}

/// What asking a source for its next picture led to.
pub(super) enum Next<'a> {
    Changed(Picture<'a>),
    /// The desktop looks exactly as it did last time.
    Unchanged,
    /// The source now shows another display: pointer positions taken from
    /// earlier pictures no longer apply. The next call returns its picture.
    Switched,
}

pub(super) trait ScreenSource {
    /// The next picture. Sources that are told about changes wait up to `wait`
    /// for one; the others look once and return.
    fn next(&mut self, wait: Duration) -> anyhow::Result<Next<'_>>;

    /// The monitor being captured and where it sits on the desktop, when known.
    fn place(&self) -> (Option<usize>, Option<DesktopRect>);

    /// Report the next picture as new even if it looks the same.
    fn forget(&mut self);

    /// Whether [`Self::next`] is told about changes. Asking costs next to nothing
    /// then; every other source takes a whole screenshot to find out.
    fn signals_changes(&self) -> bool {
        false
    }

    /// How often this source can reasonably be asked.
    fn min_interval(&self) -> Duration {
        Duration::ZERO
    }
}

/// Finds out whether a polled screenshot differs from the previous one, so an
/// idle desktop costs neither encoding nor bandwidth.
#[derive(Default)]
pub(super) struct Polled(Option<RgbaImage>);

impl Polled {
    pub fn next(&mut self, image: RgbaImage) -> Next<'_> {
        if self.0.as_ref() == Some(&image) {
            return Next::Unchanged;
        }
        Next::Changed(Picture::rgba(self.0.insert(image)))
    }

    pub fn forget(&mut self) {
        self.0 = None;
    }
}

/// `xcap` screenshots of one monitor: every X11 desktop, and Windows whenever
/// desktop duplication is unavailable.
pub(super) struct XcapSource {
    pub monitor: xcap::Monitor,
    pub index: usize,
    polled: Polled,
}

impl XcapSource {
    pub fn new(monitor: xcap::Monitor, index: usize) -> Self {
        Self {
            monitor,
            index,
            polled: Polled::default(),
        }
    }
}

impl ScreenSource for XcapSource {
    fn next(&mut self, _wait: Duration) -> anyhow::Result<Next<'_>> {
        Ok(self.polled.next(self.monitor.capture_image()?))
    }

    fn place(&self) -> (Option<usize>, Option<DesktopRect>) {
        (Some(self.index), super::imp::monitor_rect(&self.monitor))
    }

    fn forget(&mut self) {
        self.polled.forget();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_different_screenshot_counts_as_a_change() {
        let (dark, light) = (
            RgbaImage::from_pixel(4, 2, image::Rgba([0, 0, 0, 255])),
            RgbaImage::from_pixel(4, 2, image::Rgba([255, 255, 255, 255])),
        );
        let mut polled = Polled::default();
        let changed = |polled: &mut Polled, image: &RgbaImage| {
            matches!(polled.next(image.clone()), Next::Changed(_))
        };
        assert!(changed(&mut polled, &dark));
        assert!(!changed(&mut polled, &dark));
        assert!(changed(&mut polled, &light));
        polled.forget();
        assert!(changed(&mut polled, &light));
    }
}
