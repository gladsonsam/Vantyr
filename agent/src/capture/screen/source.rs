//! Where desktop pictures come from. Each backend is one [`ScreenSource`]; the
//! shared loop in [`super`] paces it, encodes what changed and sends it.

use std::borrow::Cow;
use std::ops::Range;
use std::time::Duration;

use image::RgbaImage;

use crate::capture::geometry::DesktopRect;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PixelOrder {
    Rgba,
    Bgra,
}

/// Pixel rows of a picture, counted from the top.
pub(super) type Rows = Range<u32>;

/// One whole 32-bit desktop picture.
#[derive(Clone, Copy)]
pub(super) struct Picture<'a> {
    pub pixels: &'a [u8],
    /// Bytes from one row to the next, a multiple of 4. What is beyond the pixels
    /// is padding, which the last row may lack.
    pub stride: usize,
    pub width: u32,
    pub height: u32,
    pub order: PixelOrder,
    /// The rows that may differ from this source's previous picture, top to bottom
    /// and apart from each other; `None` when all of them may.
    pub changed: Option<&'a [Rows]>,
}

impl<'a> Picture<'a> {
    pub fn rgba(image: &'a RgbaImage) -> Self {
        Self {
            pixels: image.as_raw(),
            stride: image.width() as usize * 4,
            width: image.width(),
            height: image.height(),
            order: PixelOrder::Rgba,
            changed: None,
        }
    }

    /// The pixels of row `y`, without padding.
    pub fn row(&self, y: u32) -> &'a [u8] {
        &self.pixels[y as usize * self.stride..][..self.width as usize * 4]
    }

    /// The pixels without padding.
    pub fn packed(&self) -> Cow<'a, [u8]> {
        if self.stride == self.width as usize * 4 {
            return Cow::Borrowed(self.pixels);
        }
        let rows = (0..self.height).flat_map(|y| self.row(y));
        Cow::Owned(rows.copied().collect())
    }

    /// The rows to take over; every row for whoever does not have the previous
    /// picture (`all`).
    pub fn rows_to_load(&self, all: bool) -> impl Iterator<Item = Rows> + 'a {
        let height = self.height;
        let (whole, changed) = match self.changed {
            Some(changed) if !all => (None, changed),
            _ => (Some(0..height), &[] as &[Rows]),
        };
        whole
            .into_iter()
            .chain(changed.iter().map(move |r| r.start..r.end.min(height)))
    }
}

/// The span of rows in which two pictures of the same size differ.
pub(super) fn changed_rows(before: &[u8], after: &[u8], row_bytes: usize) -> Option<Rows> {
    let mut rows = before.chunks(row_bytes).zip(after.chunks(row_bytes));
    let first = rows.position(|(a, b)| a != b)?;
    let end = rows
        .rposition(|(a, b)| a != b)
        .map_or(first + 1, |after_first| first + after_first + 2);
    Some(first as u32..end as u32)
}

/// Put row spans in order and join those that touch.
#[cfg(any(windows, test))]
pub(super) fn merge_rows(rows: &mut Vec<Rows>) {
    rows.retain(|r| !r.is_empty());
    rows.sort_unstable_by_key(|r| r.start);
    rows.dedup_by(|next, kept| {
        let touches = next.start <= kept.end;
        if touches {
            kept.end = kept.end.max(next.end);
        }
        touches
    });
}

/// What asking a source for its next picture led to.
pub(super) enum Next<'a> {
    Changed(Picture<'a>),
    /// The desktop looks exactly as it did last time.
    Unchanged,
    /// The source now shows another display: pointer positions taken from
    /// earlier pictures no longer apply. The next call returns its picture.
    #[cfg_attr(windows, allow(dead_code))]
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
pub(super) struct Polled {
    last: Option<RgbaImage>,
    changed: Option<Rows>,
}

impl Polled {
    pub fn next(&mut self, image: RgbaImage) -> Next<'_> {
        self.changed = None;
        if let Some(last) = &self.last {
            if last.dimensions() == image.dimensions() {
                let row_bytes = image.width() as usize * 4;
                self.changed = changed_rows(last, &image, row_bytes.max(1));
                if self.changed.is_none() {
                    return Next::Unchanged;
                }
            }
        }
        Next::Changed(Picture {
            changed: self.changed.as_ref().map(std::slice::from_ref),
            ..Picture::rgba(self.last.insert(image))
        })
    }

    pub fn forget(&mut self) {
        self.last = None;
    }
}

/// `xcap` screenshots of one monitor, for when the backend's own way of getting at
/// its pixels is unavailable.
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

    #[test]
    fn a_change_names_the_rows_it_spans() {
        let mut image = RgbaImage::new(4, 8);
        let mut polled = Polled::default();
        let mut rows = |image: &RgbaImage| match polled.next(image.clone()) {
            Next::Changed(picture) => Some(picture.changed.map(|r| (r[0].start, r[0].end))),
            _ => None,
        };
        assert_eq!(rows(&image), Some(None), "nothing to compare it with");
        image.put_pixel(3, 2, image::Rgba([1, 0, 0, 0]));
        assert_eq!(rows(&image), Some(Some((2, 3))));
        image.put_pixel(0, 0, image::Rgba([1, 0, 0, 0]));
        image.put_pixel(0, 5, image::Rgba([1, 0, 0, 0]));
        assert_eq!(rows(&image), Some(Some((0, 6))));
        image.put_pixel(0, 6, image::Rgba([1, 0, 0, 0]));
        image.put_pixel(0, 7, image::Rgba([1, 0, 0, 0]));
        assert_eq!(rows(&image), Some(Some((6, 8))));
        assert_eq!(rows(&image), None);
        assert_eq!(rows(&RgbaImage::new(4, 6)), Some(None), "another size");
    }

    #[test]
    fn row_spans_are_ordered_and_joined() {
        let mut rows = vec![8..10, 2..4, 4..5, 20..20, 3..6, 0..1];
        merge_rows(&mut rows);
        assert_eq!(rows, [0..1, 2..6, 8..10]);
    }

    #[test]
    fn padding_is_not_part_of_the_picture() {
        let padded = [1, 2, 3, 4, 9, 9, 9, 9, 5, 6, 7, 8];
        let picture = Picture {
            pixels: &padded,
            stride: 8,
            width: 1,
            height: 2,
            order: PixelOrder::Bgra,
            changed: None,
        };
        assert_eq!(picture.row(1), [5, 6, 7, 8]);
        assert_eq!(*picture.packed(), [1, 2, 3, 4, 5, 6, 7, 8]);
    }
}
