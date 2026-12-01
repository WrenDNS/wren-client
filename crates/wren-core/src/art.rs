// SPDX-License-Identifier: AGPL-3.0-or-later
//! The tray icon's picture (design section 2.2). PLACEHOLDER: a simple original mark made from
//! basic shapes (a round body, a tail, a beak and an eye badge), drawn by this code at the size the
//! system asks for. The lead draws the final icon later; this file is replaced by that art, and
//! nothing else changes. No third-party art is used.
//!
//! The picture is made in unit coordinates and sampled 4 by 4 per pixel, so its edges are smooth.
//! It holds one colour, and the high-contrast form is white, so the shape stays clear on a dark
//! background in Windows high contrast.

/// The smallest and the largest picture side this module draws, in pixels.
pub const MIN_SIDE: u32 = 1;
/// See [`MIN_SIDE`].
pub const MAX_SIDE: u32 = 256;

/// The two looks of the placeholder mark.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Style {
    /// The one colour of the monitoring look (design 2.2).
    Colour,
    /// White, for Windows high contrast (design 2.6).
    HighContrast,
}

/// The colour of the monitoring look: a dark teal. Its RGB value, not a theme.
const COLOUR: [u8; 3] = [0x1b, 0x5e, 0x7a];
/// Samples per pixel side for the edges.
const SAMPLES: u32 = 4;

/// A circle in unit coordinates.
#[derive(Clone, Copy)]
struct Disc {
    x: f64,
    y: f64,
    r: f64,
}

impl Disc {
    fn holds(self, px: f64, py: f64) -> bool {
        let (dx, dy) = (px - self.x, py - self.y);
        dx * dx + dy * dy <= self.r * self.r
    }
}

/// A triangle in unit coordinates, by its three corners.
#[derive(Clone, Copy)]
struct Triangle([(f64, f64); 3]);

impl Triangle {
    fn holds(self, px: f64, py: f64) -> bool {
        let [a, b, c] = self.0;
        let side =
            |p: (f64, f64), q: (f64, f64)| (q.0 - p.0) * (py - p.1) - (q.1 - p.1) * (px - p.0);
        let (s1, s2, s3) = (side(a, b), side(b, c), side(c, a));
        let has_negative = s1 < 0.0 || s2 < 0.0 || s3 < 0.0;
        let has_positive = s1 > 0.0 || s2 > 0.0 || s3 > 0.0;
        !(has_negative && has_positive)
    }
}

const BODY: Disc = Disc {
    x: 0.46,
    y: 0.56,
    r: 0.34,
};
const TAIL: Triangle = Triangle([(0.22, 0.66), (0.02, 0.92), (0.40, 0.80)]);
const BEAK: Triangle = Triangle([(0.76, 0.44), (0.97, 0.52), (0.76, 0.60)]);
/// The eye badge: a hole in the body with a dot in it.
const EYE_HOLE: Disc = Disc {
    x: 0.58,
    y: 0.42,
    r: 0.09,
};
const EYE_DOT: Disc = Disc {
    x: 0.58,
    y: 0.42,
    r: 0.045,
};

/// Whether the mark covers the unit point (`px`, `py`).
fn covers(px: f64, py: f64) -> bool {
    let body = BODY.holds(px, py) || TAIL.holds(px, py) || BEAK.holds(px, py);
    let eye_hole = EYE_HOLE.holds(px, py) && !EYE_DOT.holds(px, py);
    body && !eye_hole
}

/// The picture as RGBA bytes, `side` by `side` pixels, row by row from the top, not premultiplied.
/// `None` when `side` is outside [`MIN_SIDE`]..=[`MAX_SIDE`].
pub fn mark(side: u32, style: Style) -> Option<Vec<u8>> {
    if !(MIN_SIDE..=MAX_SIDE).contains(&side) {
        return None;
    }
    let rgb = match style {
        Style::Colour => COLOUR,
        Style::HighContrast => [0xff, 0xff, 0xff],
    };
    let width = usize::try_from(side).ok()?;
    let mut out = vec![0_u8; width * width * 4];
    let scale = f64::from(side);
    for (index, pixel) in out.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let (column, row) = (index % width, index / width);
        let covered = coverage(column, row, scale);
        pixel[..3].copy_from_slice(&rgb);
        pixel[3] = covered;
    }
    Some(out)
}

/// The alpha of one pixel: the share of its samples the mark covers, out of 255.
fn coverage(column: usize, row: usize, scale: f64) -> u8 {
    let column = f64::from(u32::try_from(column).unwrap_or(0));
    let row = f64::from(u32::try_from(row).unwrap_or(0));
    let per_side = f64::from(SAMPLES);
    let mut hits: u32 = 0;
    for sy in 0..SAMPLES {
        for sx in 0..SAMPLES {
            let px = (column + (f64::from(sx) + 0.5) / per_side) / scale;
            let py = (row + (f64::from(sy) + 0.5) / per_side) / scale;
            if covers(px, py) {
                hits += 1;
            }
        }
    }
    let total = SAMPLES * SAMPLES;
    u8::try_from(hits * 255 / total).unwrap_or(255)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn alpha_at(pixels: &[u8], side: u32, x: u32, y: u32) -> u8 {
        let index = ((y * side + x) * 4 + 3) as usize;
        pixels[index]
    }

    #[test]
    fn sizes_outside_the_range_give_nothing() {
        assert!(mark(0, Style::Colour).is_none());
        assert!(mark(MAX_SIDE + 1, Style::Colour).is_none());
        assert_eq!(mark(16, Style::Colour).expect("16").len(), 16 * 16 * 4);
        assert_eq!(
            mark(MAX_SIDE, Style::HighContrast).expect("max").len(),
            256 * 256 * 4
        );
    }

    #[test]
    fn the_corners_are_clear_and_the_body_is_drawn() {
        let side = 32;
        let pixels = mark(side, Style::Colour).expect("picture");
        assert_eq!(alpha_at(&pixels, side, 0, 0), 0, "top left corner is clear");
        assert_eq!(
            alpha_at(&pixels, side, 31, 0),
            0,
            "top right corner is clear"
        );
        assert_eq!(alpha_at(&pixels, side, 14, 16), 255, "the body is solid");
    }

    #[test]
    fn the_eye_is_a_hole_with_a_dot_in_it() {
        let side = 128;
        let pixels = mark(side, Style::Colour).expect("picture");
        // The eye hole's centre is the dot, at unit (0.58, 0.42): solid.
        let dot = alpha_at(&pixels, side, 74, 54);
        assert_eq!(dot, 255, "the dot is drawn");
        // A point in the hole but off the dot, at unit (0.58 + 0.07, 0.42): clear.
        let hole = alpha_at(&pixels, side, 83, 54);
        assert!(hole < 255, "the hole is not solid: {hole}");
    }

    #[test]
    fn the_high_contrast_form_is_white_and_the_colour_form_is_the_teal() {
        let side = 64;
        let white = mark(side, Style::HighContrast).expect("picture");
        let idx = ((32 * side + 29) * 4) as usize;
        assert_eq!(&white[idx..idx + 3], &[0xff, 0xff, 0xff]);
        let teal = mark(side, Style::Colour).expect("picture");
        assert_eq!(&teal[idx..idx + 3], &COLOUR);
    }

    #[test]
    fn the_mark_is_the_same_shape_at_every_size() {
        // Each size covers about the same share of the square: the shape scales.
        let share = |side: u32| {
            let pixels = mark(side, Style::Colour).expect("picture");
            let drawn = pixels
                .as_chunks::<4>()
                .0
                .iter()
                .filter(|p| p[3] > 127)
                .count();
            drawn as f64 / f64::from(side * side)
        };
        let small = share(16);
        let large = share(128);
        assert!((small - large).abs() < 0.06, "{small} vs {large}");
    }

    #[test]
    fn the_triangle_test_takes_both_orientations() {
        let tri = Triangle([(0.0, 0.0), (1.0, 0.0), (0.0, 1.0)]);
        assert!(tri.holds(0.2, 0.2));
        assert!(!tri.holds(0.9, 0.9));
        let reversed = Triangle([(0.0, 0.0), (0.0, 1.0), (1.0, 0.0)]);
        assert!(reversed.holds(0.2, 0.2));
    }
}
