//! Pixel helpers for the keyframe pipeline: perceptual hash for dedup, downscale, JPEG encode.

use image::{codecs::jpeg::JpegEncoder, imageops::FilterType, Rgba, RgbaImage};

/// Cells per side of the grid [`average_hash`] averages a screenshot into first.
const GRID: u32 = 64;

/// 64-bit average-hash (aHash): downscale to 8×8, grayscale, threshold at mean.
/// Good enough to tell "screen changed" from noise, and cheap on a full screenshot:
/// one integer pass over the pixels, so unchanged screens never pay for a resize.
pub(super) fn average_hash(img: &RgbaImage) -> u64 {
    if img.width() > GRID && img.height() > GRID {
        hash_small(&grid(img))
    } else {
        hash_small(img)
    }
}

/// `img` averaged into [`GRID`]×[`GRID`] cells. Both sides must be at least that long.
fn grid(img: &RgbaImage) -> RgbaImage {
    let cells = GRID as usize;
    let (w, h) = (img.width() as usize, img.height() as usize);
    let mut sums = vec![[0u32; 3]; cells * cells];
    let mut rows = vec![0u32; cells];
    for (y, row) in img.as_raw().chunks_exact(w * 4).enumerate() {
        let r = y * cells / h;
        rows[r] += 1;
        for (c, sum) in sums[r * cells..][..cells].iter_mut().enumerate() {
            let (from, to) = (c * w / cells, (c + 1) * w / cells);
            for px in row[from * 4..to * 4].as_chunks::<4>().0 {
                sum[0] += u32::from(px[0]);
                sum[1] += u32::from(px[1]);
                sum[2] += u32::from(px[2]);
            }
        }
    }
    RgbaImage::from_fn(GRID, GRID, |x, y| {
        let (c, r) = (x as usize, y as usize);
        let count = rows[r] * ((c + 1) * w / cells - c * w / cells) as u32;
        let [red, green, blue] = sums[r * cells + c].map(|sum| (sum / count) as u8);
        Rgba([red, green, blue, 255])
    })
}

fn hash_small(img: &RgbaImage) -> u64 {
    let small = image::imageops::resize(img, 8, 8, FilterType::Triangle);
    let mut lumas = [0u16; 64];
    let mut sum: u32 = 0;
    for (i, px) in small.pixels().enumerate() {
        let [r, g, b, _] = px.0;
        // Integer Rec.601 luma.
        let l = (r as u32 * 299 + g as u32 * 587 + b as u32 * 114) / 1000;
        lumas[i] = l as u16;
        sum += l;
    }
    let mean = (sum / 64) as u16;
    let mut hash = 0u64;
    for (i, &l) in lumas.iter().enumerate() {
        if l >= mean {
            hash |= 1u64 << i;
        }
    }
    hash
}

#[inline]
pub(super) fn hamming(a: u64, b: u64) -> u32 {
    (a ^ b).count_ones()
}

/// Identifies a screenshot by its exact pixels, to recognise one already encoded.
pub(super) fn fingerprint(img: &RgbaImage) -> u64 {
    // Every step is reversible, so a change in one place always changes the result.
    let mix =
        |hash: u64, word: u64| (hash.rotate_left(5) ^ word).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    let (words, rest) = img.as_raw().as_chunks::<8>();
    let mut hash = mix(u64::from(img.width()), u64::from(img.height()));
    for word in words {
        hash = mix(hash, u64::from_le_bytes(*word));
    }
    for byte in rest {
        hash = mix(hash, u64::from(*byte));
    }
    hash
}

/// Downscale so the longest edge is at most `max_dim`, preserving aspect ratio.
pub(super) fn downscale(img: RgbaImage, max_dim: u32) -> RgbaImage {
    if max_dim == 0 {
        return img;
    }
    let (w, h) = (img.width(), img.height());
    let longest = w.max(h);
    if longest <= max_dim {
        return img;
    }
    let scale = max_dim as f32 / longest as f32;
    let nw = ((w as f32 * scale).round() as u32).max(1);
    let nh = ((h as f32 * scale).round() as u32).max(1);
    image::imageops::resize(&img, nw, nh, FilterType::Triangle)
}

pub(super) fn encode_jpeg(img: &RgbaImage, quality: u8) -> anyhow::Result<Vec<u8>> {
    // The encoder reads the pixels block by block and ignores alpha itself.
    let mut out = Vec::new();
    JpegEncoder::new_with_quality(&mut out, quality).encode_image(img)?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Black on the left half, white on the right half.
    fn split_image(w: u32, h: u32) -> RgbaImage {
        RgbaImage::from_fn(w, h, |x, _| {
            if x < w / 2 {
                Rgba([0, 0, 0, 255])
            } else {
                Rgba([255, 255, 255, 255])
            }
        })
    }

    #[test]
    fn hamming_counts_differing_bits() {
        assert_eq!(hamming(0, 0), 0);
        assert_eq!(hamming(0b1010, 0b0110), 2);
        assert_eq!(hamming(u64::MAX, 0), 64);
    }

    #[test]
    fn average_hash_is_stable_and_tells_different_screens_apart() {
        let a = split_image(64, 64);
        assert_eq!(average_hash(&a), average_hash(&a.clone()));
        // The same layout at another resolution hashes the same.
        assert_eq!(average_hash(&a), average_hash(&split_image(128, 128)));
        // Mirroring the screen flips the bright half, so most bits differ.
        let mirrored = image::imageops::flip_horizontal(&a);
        assert!(hamming(average_hash(&a), average_hash(&mirrored)) >= 32);
    }

    /// A desktop-like picture: blocks of different brightness, not aligned to any grid.
    fn blocks(w: u32, h: u32) -> RgbaImage {
        RgbaImage::from_fn(w, h, |x, y| {
            let v = ((x / 137 * 71 + y / 93 * 113) % 256) as u8;
            Rgba([v, v, 255 - v, 255])
        })
    }

    #[test]
    fn hashing_a_full_screenshot_matches_a_real_resize() {
        let screen = blocks(1366, 768);
        assert!(hamming(average_hash(&screen), hash_small(&screen)) <= 4);
        // Sides that do not divide evenly keep every cell filled.
        average_hash(&blocks(65, 67));
    }

    #[test]
    fn a_fingerprint_changes_with_any_pixel_and_with_the_shape() {
        let screen = blocks(33, 21);
        assert_eq!(fingerprint(&screen), fingerprint(&screen.clone()));
        for (x, y) in [(0, 0), (16, 10), (32, 20)] {
            let mut other = screen.clone();
            other.get_pixel_mut(x, y).0[2] ^= 1;
            assert_ne!(fingerprint(&screen), fingerprint(&other));
        }
        assert_ne!(
            fingerprint(&RgbaImage::new(4, 2)),
            fingerprint(&RgbaImage::new(2, 4))
        );
    }

    #[test]
    fn jpeg_from_rgba_is_the_same_file_as_from_rgb() {
        let screen = blocks(203, 97);
        let rgb = image::DynamicImage::ImageRgba8(screen.clone()).into_rgb8();
        let mut expected = Vec::new();
        JpegEncoder::new_with_quality(&mut expected, 45)
            .encode_image(&rgb)
            .unwrap();
        assert_eq!(encode_jpeg(&screen, 45).unwrap(), expected);
    }

    #[test]
    fn downscale_keeps_the_aspect_ratio_and_never_upscales() {
        let img = split_image(400, 200);
        let small = downscale(img.clone(), 100);
        assert_eq!((small.width(), small.height()), (100, 50));
        let same = downscale(img.clone(), 400);
        assert_eq!((same.width(), same.height()), (400, 200));
        let zero = downscale(img, 0);
        assert_eq!((zero.width(), zero.height()), (400, 200));
        // A very thin image keeps at least one pixel on the short edge.
        let thin = downscale(split_image(1000, 2), 10);
        assert_eq!((thin.width(), thin.height()), (10, 1));
    }

    #[test]
    fn encode_jpeg_produces_a_jpeg() {
        let jpeg = encode_jpeg(&split_image(32, 32), 60).unwrap();
        assert!(jpeg.starts_with(&[0xff, 0xd8]));
        assert!(jpeg.ends_with(&[0xff, 0xd9]));
    }
}
