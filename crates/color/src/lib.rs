//! Avatar color, a line-for-line port of `dominant()` in Discribe's captions/app/src/avatar.rs,
//! so a speaker's stripe in Discord matches their caption color in the app.
//!
//! The app decodes the avatar (`.png?size=128`) to 64x64 *premultiplied* BGRA and divides by
//! alpha. This port takes *straight* RGBA (what the `image` crate gives), which is the same
//! thing after that division. Keep every constant and the tie-break exactly as in the app.

// chunks_exact mirrors the app line for line; keep it that way so diffs against avatar.rs stay readable
#![allow(clippy::chunks_exact_to_as_chunks)]

/// Pixels with less alpha than this are ignored.
const MIN_ALPHA: f32 = 0.5;
/// Color used when the image has no usable pixels.
pub const EMPTY: u32 = 0xdcdcdc;

fn rgb_to_hsv(r: f32, g: f32, b: f32) -> (f32, f32, f32) {
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let d = max - min;
    let h = if d == 0.0 {
        0.0
    } else if max == r {
        60.0 * (((g - b) / d) % 6.0)
    } else if max == g {
        60.0 * ((b - r) / d + 2.0)
    } else {
        60.0 * ((r - g) / d + 4.0)
    };
    let h = if h < 0.0 { h + 360.0 } else { h };
    let s = if max == 0.0 { 0.0 } else { d / max };
    (h, s, max)
}

fn hsl_to_rgb(h: f32, s: f32, l: f32) -> u32 {
    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let x = c * (1.0 - ((h / 60.0) % 2.0 - 1.0).abs());
    let m = l - c / 2.0;
    let (r, g, b) = match h as u32 / 60 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    let to = |v: f32| (((v + m) * 255.0).round().clamp(0.0, 255.0)) as u32;
    (to(r) << 16) | (to(g) << 8) | to(b)
}

/// Dominant colorful hue of a straight-alpha RGBA image (any size; the app uses 64x64),
/// made solid and readable on a dark background. Returns 0xRRGGBB.
pub fn dominant_rgba(px: &[u8]) -> u32 {
    const BINS: usize = 36;
    let mut weight = [0f32; BINS];
    let mut sum = [[0f32; 3]; BINS];
    let mut direct = [0f32; BINS];
    let mut avg = [0f32; 3];
    let mut n = 0f32;
    for p in px.chunks_exact(4) {
        let a = p[3] as f32 / 255.0;
        if a < MIN_ALPHA {
            continue;
        }
        let (r, g, b) = (p[0] as f32 / 255.0, p[1] as f32 / 255.0, p[2] as f32 / 255.0);
        avg[0] += r;
        avg[1] += g;
        avg[2] += b;
        n += 1.0;
        let (h, s, v) = rgb_to_hsv(r, g, b);
        if s < 0.25 || v < 0.2 {
            continue;
        }
        let bin = ((h / 360.0) * BINS as f32) as usize % BINS;
        // favor vivid pixels; neighbors share a little so near-hues pool together
        let w = s * v;
        weight[bin] += w;
        weight[(bin + 1) % BINS] += w * 0.3;
        weight[(bin + BINS - 1) % BINS] += w * 0.3;
        direct[bin] += w;
        sum[bin][0] += r * w;
        sum[bin][1] += g * w;
        sum[bin][2] += b * w;
    }
    // max_by keeps the LAST of equal maxima; the app relies on the same iterator
    let best = (0..BINS).max_by(|&a, &b| weight[a].total_cmp(&weight[b])).unwrap();
    let colorful = n > 0.0 && weight[best] > n * 0.04;
    let (r, g, b) = if colorful {
        let w = direct[best].max(1e-6);
        (sum[best][0] / w, sum[best][1] / w, sum[best][2] / w)
    } else if n > 0.0 {
        (avg[0] / n, avg[1] / n, avg[2] / n)
    } else {
        return EMPTY;
    };
    // convert to HSL, then clamp into a band that reads well on ~62% black
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let l = (max + min) / 2.0;
    let d = max - min;
    let s = if d == 0.0 { 0.0 } else { d / (1.0 - (2.0 * l - 1.0).abs()).max(1e-6) };
    let (h, _, _) = rgb_to_hsv(r, g, b);
    let (s, l) = if colorful { (s.clamp(0.55, 0.95), l.clamp(0.62, 0.78)) } else { (s.min(0.15), l.clamp(0.75, 0.88)) };
    hsl_to_rgb(h, s, l)
}

/// The same as the app's `dominant()`: premultiplied BGRA in, 0xRRGGBB out.
/// Used by the golden test against colors exported from the app.
pub fn dominant_premul_bgra(px: &[u8]) -> u32 {
    let mut straight = Vec::with_capacity(px.len());
    for p in px.chunks_exact(4) {
        let a = p[3] as f32 / 255.0;
        if a < MIN_ALPHA {
            straight.extend_from_slice(&[0, 0, 0, p[3]]);
            continue;
        }
        let un = |c: u8| ((c as f32 / a).round().clamp(0.0, 255.0)) as u8;
        straight.extend_from_slice(&[un(p[2]), un(p[1]), un(p[0]), p[3]]);
    }
    dominant_rgba(&straight)
}

/// `#rrggbb`
pub fn hex(rgb: u32) -> String {
    format!("#{rgb:06x}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solid(r: u8, g: u8, b: u8, a: u8) -> Vec<u8> {
        [r, g, b, a].repeat(64 * 64)
    }

    #[test]
    fn transparent_is_empty_grey() {
        assert_eq!(dominant_rgba(&solid(255, 0, 0, 0)), EMPTY);
        assert_eq!(dominant_rgba(&[]), EMPTY);
    }

    #[test]
    fn grey_image_falls_back_to_light_grey() {
        // l clamps up to 0.75 and s to 0: #bfbfbf
        assert_eq!(dominant_rgba(&solid(128, 128, 128, 255)), 0xbfbfbf);
        // white clamps down to l = 0.88
        assert_eq!(dominant_rgba(&solid(255, 255, 255, 255)), 0xe0e0e0);
    }

    #[test]
    fn colorful_is_clamped_into_band() {
        // pure blue: s 1.0 -> 0.95, l 0.5 -> 0.62, h 240
        let c = dominant_rgba(&solid(0, 0, 255, 255));
        let (r, g, b) = ((c >> 16) & 0xff, (c >> 8) & 0xff, c & 0xff);
        assert!(b > r && b > g, "{}", hex(c));
        assert_eq!(c, hsl_to_rgb(240.0, 0.95, 0.62));
    }

    #[test]
    fn small_colorful_patch_wins_over_grey() {
        // 10% teal on mid grey: teal bin passes the 4% bar
        let mut px = solid(128, 128, 128, 255);
        for p in px.chunks_exact_mut(4).take(64 * 64 / 10) {
            p.copy_from_slice(&[46, 196, 182, 255]);
        }
        let c = dominant_rgba(&px);
        let (h, _, _) = rgb_to_hsv(((c >> 16) & 0xff) as f32 / 255.0, ((c >> 8) & 0xff) as f32 / 255.0, (c & 0xff) as f32 / 255.0);
        assert!((h - 174.0).abs() < 3.0, "{} h={h}", hex(c));
    }

    #[test]
    fn dark_pixels_do_not_count_as_colorful() {
        // very dark navy (v < 0.2) only: grey fallback of its average
        let c = dominant_rgba(&solid(10, 14, 40, 255));
        let ch = [c >> 16 & 0xff, c >> 8 & 0xff, c & 0xff];
        let spread = ch.iter().max().unwrap() - ch.iter().min().unwrap();
        // grey path: s <= 0.15 at l >= 0.75 keeps the channels within ~19 of each other
        assert!(spread <= 20, "{} spread {spread}", hex(c));
        assert!(ch.iter().all(|&v| v >= 0xb0), "{}", hex(c));
    }

    #[test]
    fn premultiplied_matches_straight_for_opaque() {
        let straight = solid(240, 138, 36, 255);
        let bgra: Vec<u8> = straight.chunks_exact(4).flat_map(|p| [p[2], p[1], p[0], p[3]]).collect();
        assert_eq!(dominant_premul_bgra(&bgra), dominant_rgba(&straight));
    }
}
