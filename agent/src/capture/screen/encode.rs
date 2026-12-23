//! Turns desktop pictures into what viewers receive: H.264 for browsers that can
//! decode it, JPEG for the rest.
//!
//! H.264 comes from Cisco's OpenH264, built from source by the `openh264` crate.

use anyhow::Context;
use image::{codecs::jpeg::JpegEncoder, ExtendedColorType, ImageBuffer, ImageEncoder, Rgba};
use openh264::{
    encoder::{
        BitRate, Complexity, Encoder, EncoderConfig, FrameRate, FrameType, QpRange,
        RateControlMode, UsageType, VuiConfig,
    },
    formats::{RGB8Source, RGBSource, YUVBuffer, YUVSlices, YUVSource},
    OpenH264API, Timestamp,
};

use super::source::{Picture, PixelOrder, Rows};

/// OpenH264 refuses anything larger; bigger desktops are scaled down to fit.
const MAX_LONG_SIDE: u32 = 3840;
const MAX_SHORT_SIDE: u32 = 2160;

/// The viewer's current wishes. A change applies from the next frame on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Tuning {
    pub quality: u8,
    pub interval_ms: u64,
}

pub(super) struct Encoded {
    pub width: u32,
    pub height: u32,
    /// Decodable without any earlier frame. Always true for JPEG.
    pub keyframe: bool,
    pub data: Vec<u8>,
}

pub(super) enum FrameEncoder {
    Jpeg(JpegFrames),
    Video(Box<VideoFrames>),
}

impl FrameEncoder {
    pub fn new(h264: bool) -> Self {
        if h264 {
            Self::Video(Box::default())
        } else {
            Self::Jpeg(JpegFrames::default())
        }
    }

    /// Take over a new picture; [`Self::encode`] can then be called repeatedly.
    pub fn load(&mut self, picture: Picture<'_>) {
        match self {
            Self::Jpeg(jpeg) => jpeg.load(picture),
            Self::Video(video) => video.load(picture),
        }
    }

    /// Encode the loaded picture. `keyframe` asks for one that stands alone.
    pub fn encode(&mut self, tuning: Tuning, keyframe: bool) -> anyhow::Result<Encoded> {
        match self {
            Self::Jpeg(jpeg) => jpeg.encode(tuning.quality),
            Self::Video(video) => video.encode(tuning, keyframe),
        }
    }
}

#[derive(Default)]
pub(super) struct JpegFrames {
    rgb: Vec<u8>,
    size: (u32, u32),
    /// The last result, reused while neither picture nor quality changes.
    encoded: Option<(u8, Vec<u8>)>,
}

impl JpegFrames {
    fn load(&mut self, picture: Picture<'_>) {
        let size = (picture.width, picture.height);
        let resized = self.size != size;
        let row_bytes = size.0 as usize * 3;
        if resized {
            self.size = size;
            self.rgb.resize(row_bytes * size.1 as usize, 0);
        }
        self.encoded = None;
        for y in picture.rows_to_load(resized).flatten() {
            let (from, _) = picture.row(y).as_chunks::<4>();
            let (to, _) = self.rgb[y as usize * row_bytes..][..row_bytes].as_chunks_mut::<3>();
            let pixels = to.iter_mut().zip(from);
            match picture.order {
                PixelOrder::Rgba => pixels.for_each(|(to, [r, g, b, _])| *to = [*r, *g, *b]),
                PixelOrder::Bgra => pixels.for_each(|(to, [b, g, r, _])| *to = [*r, *g, *b]),
            }
        }
    }

    fn encode(&mut self, quality: u8) -> anyhow::Result<Encoded> {
        let (width, height) = self.size;
        let data = match &self.encoded {
            Some((used, data)) if *used == quality => data.clone(),
            _ => {
                let mut data = Vec::new();
                JpegEncoder::new_with_quality(&mut data, quality).write_image(
                    &self.rgb,
                    width,
                    height,
                    ExtendedColorType::Rgb8,
                )?;
                self.encoded.insert((quality, data)).1.clone()
            }
        };
        Ok(Encoded {
            width,
            height,
            keyframe: true,
            data,
        })
    }
}

/// Rows converted at a time.
const BAND_ROWS: u32 = 16;

/// Some rows of a [`Picture`], for the conversion of the `openh264` crate.
struct Band<'a> {
    pixels: &'a [u8],
    stride: usize,
    size: (usize, usize),
    order: PixelOrder,
}

impl RGBSource for Band<'_> {
    fn dimensions(&self) -> (usize, usize) {
        self.size
    }

    fn pixel_f32(&self, x: usize, y: usize) -> (f32, f32, f32) {
        let pixel = &self.pixels[y * self.stride + x * 4..];
        let (r, g, b) = self.rgb_channel_offsets();
        (pixel[r].into(), pixel[g].into(), pixel[b].into())
    }
}

impl RGB8Source for Band<'_> {
    fn dimensions_padded(&self) -> (usize, usize) {
        (self.stride / 4, self.size.1)
    }

    fn rgb8_data(&self) -> &[u8] {
        self.pixels
    }

    fn pixel_stride(&self) -> usize {
        4
    }

    fn rgb_channel_offsets(&self) -> (usize, usize, usize) {
        match self.order {
            PixelOrder::Rgba => (0, 1, 2),
            PixelOrder::Bgra => (2, 1, 0),
        }
    }
}

/// The picture as the encoder takes it (I420, even sides), kept between frames so
/// that only rows that changed are converted.
struct Planes {
    width: u32,
    height: u32,
    y: Vec<u8>,
    u: Vec<u8>,
    v: Vec<u8>,
    /// Where one band is converted before it goes into the planes.
    band: YUVBuffer,
    /// The last rows of a picture that ends without padding.
    tail: Vec<u8>,
}

impl Planes {
    fn new(width: u32, height: u32) -> Self {
        let pixels = width as usize * height as usize;
        Self {
            width,
            height,
            y: vec![0; pixels],
            u: vec![0; pixels / 4],
            v: vec![0; pixels / 4],
            band: YUVBuffer::new(width as usize, BAND_ROWS.min(height) as usize),
            tail: Vec::new(),
        }
    }

    /// Convert `rows`, widened to whole bands.
    fn load(&mut self, picture: &Picture<'_>, rows: Rows) {
        let band = BAND_ROWS.min(self.height);
        let mut next = rows.start & !1;
        while next < rows.end {
            let start = next.min(self.height - band);
            self.load_band(picture, start as usize, band as usize);
            next = start + band;
        }
    }

    fn load_band(&mut self, picture: &Picture<'_>, start: usize, rows: usize) {
        let width = self.width as usize;
        let pixels = &picture.pixels[start * picture.stride..];
        let (pixels, stride) = match pixels.get(..rows * picture.stride) {
            Some(pixels) => (pixels, picture.stride),
            None => {
                self.tail.clear();
                for row in start..start + rows {
                    self.tail.extend_from_slice(picture.row(row as u32));
                }
                (&self.tail[..], width * 4)
            }
        };
        self.band.read_rgb8(Band {
            pixels,
            stride,
            size: (width, rows),
            order: picture.order,
        });
        let (luma, chroma) = (start * width, start / 2 * (width / 2));
        let put = |plane: &mut [u8], at: usize, band: &[u8]| {
            plane[at..][..band.len()].copy_from_slice(band);
        };
        put(&mut self.y, luma, self.band.y());
        put(&mut self.u, chroma, self.band.u());
        put(&mut self.v, chroma, self.band.v());
    }

    fn yuv(&self) -> YUVSlices<'_> {
        let (width, height) = (self.width as usize, self.height as usize);
        YUVSlices::new(
            (&self.y, &self.u, &self.v),
            (width, height),
            (width, width / 2, width / 2),
        )
    }
}

#[derive(Default)]
pub(super) struct VideoFrames {
    planes: Option<Planes>,
    /// Rebuilt when size or tuning changes, which starts over with a keyframe.
    encoder: Option<(Encoder, u32, u32, Tuning)>,
    clock_ms: u64,
}

impl VideoFrames {
    fn load(&mut self, picture: Picture<'_>) {
        let (width, height) = fitted_size(picture.width, picture.height);
        if (width, height) == (picture.width, picture.height) {
            self.convert(&picture);
            return;
        }
        let packed = picture.packed();
        let Some(source) =
            ImageBuffer::<Rgba<u8>, &[u8]>::from_raw(picture.width, picture.height, &packed)
        else {
            return;
        };
        // Channel order does not matter to scaling.
        let scaled = image::imageops::thumbnail(&source, width, height);
        self.convert(&Picture {
            order: picture.order,
            ..Picture::rgba(&scaled)
        });
    }

    fn convert(&mut self, picture: &Picture<'_>) {
        let size = (picture.width, picture.height);
        let kept = self
            .planes
            .take()
            .filter(|planes| (planes.width, planes.height) == size);
        let all = kept.is_none();
        let planes = self
            .planes
            .insert(kept.unwrap_or_else(|| Planes::new(size.0, size.1)));
        for rows in picture.rows_to_load(all) {
            planes.load(picture, rows);
        }
    }

    fn encode(&mut self, tuning: Tuning, keyframe: bool) -> anyhow::Result<Encoded> {
        let planes = self.planes.as_ref().context("no picture to encode")?;
        let (width, height) = (planes.width, planes.height);
        if !matches!(&self.encoder, Some((_, w, h, t)) if (*w, *h, *t) == (width, height, tuning)) {
            self.encoder = Some((open_encoder(tuning)?, width, height, tuning));
        } else if keyframe {
            if let Some((encoder, ..)) = self.encoder.as_mut() {
                encoder.force_intra_frame();
            }
        }
        let (encoder, ..) = self.encoder.as_mut().context("no encoder")?;
        // Rate control works on frame times; the viewer gets the real capture time.
        self.clock_ms += tuning.interval_ms;
        let stream = encoder.encode_at(&planes.yuv(), Timestamp::from_millis(self.clock_ms))?;
        let keyframe = matches!(stream.frame_type(), FrameType::IDR);
        let data = stream.to_vec();
        anyhow::ensure!(!data.is_empty(), "the encoder produced no frame");
        Ok(Encoded {
            width,
            height,
            keyframe,
            data,
        })
    }
}

/// The largest even size within the encoder's limits, keeping proportions.
fn fitted_size(width: u32, height: u32) -> (u32, u32) {
    let (long, short) = (width.max(height), width.min(height));
    let scale = (f64::from(MAX_LONG_SIDE) / f64::from(long.max(1)))
        .min(f64::from(MAX_SHORT_SIDE) / f64::from(short.max(1)))
        .min(1.0);
    let even = |side: u32| ((f64::from(side) * scale).round() as u32 & !1).max(2);
    (even(width), even(height))
}

fn open_encoder(tuning: Tuning) -> anyhow::Result<Encoder> {
    let quality = u32::from(tuning.quality.clamp(1, 100));
    // Lower is sharper. A still desktop settles at the sharp end; fast motion may
    // go as far as the soft end to stay within the bitrate.
    let sharpest = (40 - quality * 24 / 100) as u8;
    let config = EncoderConfig::new()
        // On desktops the camera profile costs a third to half of the CPU time of
        // the screen-content one, for a similar size except while scrolling.
        .usage_type(UsageType::CameraVideoRealTime)
        .complexity(Complexity::Low)
        .rate_control_mode(RateControlMode::Bitrate)
        .bitrate(BitRate::from_bps(2_000_000 + quality * 120_000))
        .max_frame_rate(FrameRate::from_hz(
            1000.0 / tuning.interval_ms.max(1) as f32,
        ))
        .qp(QpRange::new(sharpest, (sharpest + 16).min(51)))
        // Every picture handed over is one the viewer should see.
        .skip_frames(false)
        .adaptive_quantization(false)
        .background_detection(false)
        .scene_change_detect(false)
        .num_threads(1)
        .vui(VuiConfig::bt601());
    Ok(Encoder::with_api_config(
        OpenH264API::from_source(),
        config,
    )?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use openh264::decoder::Decoder;

    const TUNING: Tuning = Tuning {
        quality: 80,
        interval_ms: 33,
    };

    /// Text-like detail on a dark background, and a block that moves with `step`.
    fn desktop(width: u32, height: u32, step: u32) -> image::RgbaImage {
        image::RgbaImage::from_fn(width, height, |x, y| {
            if (step * 8..step * 8 + 40).contains(&x) && (20..60).contains(&y) {
                Rgba([240, 240, 240, 255])
            } else {
                let glyph = (x / 3).wrapping_mul(2_654_435_761) ^ (y / 3).wrapping_mul(40_503);
                let ink = if glyph >> 7 & 3 == 0 { 110 } else { 30 };
                Rgba([ink, ink, ink, 255])
            }
        })
    }

    fn nal_types(data: &[u8]) -> Vec<u8> {
        data.windows(4)
            .filter(|w| w[..3] == [0, 0, 1])
            .map(|w| w[3] & 31)
            .collect()
    }

    #[test]
    fn sends_changes_only_and_a_keyframe_on_request() {
        let mut encoder = FrameEncoder::new(true);
        let mut decoder = Decoder::new().unwrap();
        let mut first = 0;
        for step in 0..12 {
            encoder.load(Picture::rgba(&desktop(640, 360, step)));
            let frame = encoder.encode(TUNING, step == 8).unwrap();
            let types = nal_types(&frame.data);
            assert_eq!(frame.keyframe, step == 0 || step == 8, "step {step}");
            assert_eq!(types.contains(&5), frame.keyframe);
            assert_eq!(types.contains(&7) && types.contains(&8), frame.keyframe);
            if step == 0 {
                first = frame.data.len();
            } else if !frame.keyframe {
                assert!(frame.data.len() * 3 < first, "changes stay small");
            }
            // The decoded picture follows the desktop, not just the bitstream rules.
            let picture = decoder.decode(&frame.data).unwrap().expect("a picture");
            let (stride, ..) = picture.strides();
            let row = &picture.y()[40 * stride..40 * stride + 640];
            assert!(row[step as usize * 8 + 20] > 200, "step {step}");
            assert!(row[600] < 150);
        }
    }

    #[test]
    fn a_new_quality_or_size_starts_over() {
        let mut encoder = FrameEncoder::new(true);
        encoder.load(Picture::rgba(&desktop(320, 200, 0)));
        assert!(encoder.encode(TUNING, false).unwrap().keyframe);
        assert!(!encoder.encode(TUNING, false).unwrap().keyframe);
        let softer = Tuning {
            quality: 40,
            ..TUNING
        };
        assert!(encoder.encode(softer, false).unwrap().keyframe);
        encoder.load(Picture::rgba(&desktop(400, 200, 0)));
        let resized = encoder.encode(softer, false).unwrap();
        assert!(resized.keyframe);
        assert_eq!((resized.width, resized.height), (400, 200));
    }

    /// Only the named rows are converted, and the result is the same as converting
    /// all of them, whatever the channel order, the padding and the height.
    #[test]
    fn changed_rows_update_the_previous_picture() {
        for (width, height) in [(98, 70), (98, 6)] {
            let before = desktop(width, height, 0);
            let mut after = before.clone();
            let changed = [2..5, height - 1..height];
            for y in changed.clone().into_iter().flatten() {
                for x in 0..width {
                    after.put_pixel(x, y, Rgba([200, x as u8, y as u8, 255]));
                }
            }
            let mut whole = VideoFrames::default();
            whole.load(Picture::rgba(&after));

            // The same picture as BGRA, with padding after every row but the last.
            let row_bytes = width as usize * 4;
            let stride = row_bytes + 24;
            let mut padded = vec![0xaa; stride * (height as usize - 1) + row_bytes];
            for (target, row) in padded.chunks_mut(stride).zip(after.chunks(row_bytes)) {
                for (to, from) in target.chunks_mut(4).zip(row.chunks(4)) {
                    to.copy_from_slice(&[from[2], from[1], from[0], from[3]]);
                }
            }
            let mut partial = VideoFrames::default();
            partial.load(Picture::rgba(&before));
            partial.load(Picture {
                pixels: &padded,
                stride,
                width,
                height,
                order: PixelOrder::Bgra,
                changed: Some(&changed),
            });
            let (whole, partial) = (whole.planes.unwrap(), partial.planes.unwrap());
            assert!(whole.y == partial.y && whole.u == partial.u && whole.v == partial.v);
        }
    }

    #[test]
    fn rows_that_are_not_named_are_left_alone() {
        let (dark, light) = (
            image::RgbaImage::from_pixel(64, 64, Rgba([0, 0, 0, 255])),
            image::RgbaImage::from_pixel(64, 64, Rgba([255, 255, 255, 255])),
        );
        let changed: Rows = 16..20;
        let picture = Picture {
            changed: Some(std::slice::from_ref(&changed)),
            ..Picture::rgba(&light)
        };
        let mut video = VideoFrames::default();
        video.load(Picture::rgba(&dark));
        video.load(picture);
        let luma = |video: &VideoFrames, y: usize| video.planes.as_ref().unwrap().y[y * 64];
        assert!(luma(&video, 15) < 128 && luma(&video, 16) > 128);
        assert!(luma(&video, 31) > 128 && luma(&video, 32) < 128);
        // Without a previous picture of that size there is nothing to add to.
        let mut fresh = VideoFrames::default();
        fresh.load(picture);
        assert!(luma(&fresh, 0) > 128 && luma(&fresh, 63) > 128);

        let mut jpeg = JpegFrames::default();
        jpeg.load(Picture::rgba(&dark));
        jpeg.load(picture);
        let red = [15, 16, 19, 20].map(|y| jpeg.rgb[y * 64 * 3]);
        assert_eq!(red, [0, 255, 255, 0]);
    }

    #[test]
    fn odd_and_oversized_desktops_fit_the_encoder() {
        assert_eq!(fitted_size(1920, 1080), (1920, 1080));
        assert_eq!(fitted_size(1080, 1920), (1080, 1920));
        assert_eq!(fitted_size(1367, 769), (1366, 768));
        assert_eq!(fitted_size(5120, 1440), (3840, 1080));
        assert_eq!(fitted_size(5120, 2880), (3840, 2160));
        assert_eq!(fitted_size(1, 1), (2, 2));
        let mut encoder = FrameEncoder::new(true);
        encoder.load(Picture::rgba(&desktop(321, 201, 0)));
        let frame = encoder.encode(TUNING, false).unwrap();
        assert_eq!((frame.width, frame.height), (320, 200));
    }

    #[test]
    fn jpeg_is_encoded_once_per_picture_and_quality() {
        let mut encoder = FrameEncoder::new(false);
        encoder.load(Picture::rgba(&desktop(321, 201, 0)));
        let first = encoder.encode(TUNING, false).unwrap();
        assert_eq!((first.width, first.height), (321, 201));
        assert!(first.data.starts_with(&[0xff, 0xd8]));
        assert_eq!(encoder.encode(TUNING, false).unwrap().data, first.data);
        let softer = Tuning {
            quality: 20,
            ..TUNING
        };
        assert!(encoder.encode(softer, false).unwrap().data.len() < first.data.len());
    }
}
