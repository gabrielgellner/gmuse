//! **A deck's track at a glance** — #426, `ui-direction.md` step 8.
//!
//! Drawn from the deck's overview (512 peaks, from the loader): in pixels with kitty's graphics
//! where the terminal has them, mirrored about a centre line as a DJ program draws one, and in
//! eighth-blocks rising from the bottom where it has not. Either way a ruler beneath says where
//! the playhead is, so the image never changes while the track plays and is sent once a load.

use std::hash::{Hash, Hasher};

use super::graphics::Picture;

/// How many rows a waveform takes.
pub const ROWS: usize = 2;
/// Pixels to a cell: enough that kitty's scaling to the real cell is smooth.
const ACROSS: usize = 8;
const DOWN: usize = 16;

/// The peak over the bins one of `parts` equal stretches covers, 0 to 1.
fn peak(overview: &[u8], part: usize, parts: usize) -> f32 {
    if overview.is_empty() || parts == 0 {
        return 0.0;
    }
    let from = part * overview.len() / parts;
    let to = ((part + 1) * overview.len() / parts)
        .max(from + 1)
        .min(overview.len());
    f32::from(overview[from..to].iter().copied().max().unwrap_or(0)) / 255.0
}

/// **The waveform in pixels**, `columns` by `rows` cells, mirrored about its middle, in `rgb`
/// on a clear background.
pub fn picture(overview: &[u8], columns: usize, rows: usize, rgb: [u8; 3]) -> Picture {
    let (width, height) = (columns * ACROSS, rows * DOWN);
    let mut rgba = vec![0u8; width * height * 4];
    let middle = height as f32 / 2.0;
    for x in 0..width {
        let reach = peak(overview, x, width) * middle;
        for y in 0..height {
            let from_middle = (y as f32 + 0.5 - middle).abs();
            if from_middle <= reach.max(0.5) && reach > 0.0 {
                let at = (y * width + x) * 4;
                rgba[at..at + 3].copy_from_slice(&rgb);
                rgba[at + 3] = 255;
            }
        }
    }
    Picture {
        width,
        height,
        rgba,
        columns,
        rows,
    }
}

/// What a picture shows, as one number, so the same waveform is not sent twice.
pub fn key(overview: &[u8], columns: usize, rows: usize, rgb: [u8; 3]) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    (overview, columns, rows, rgb).hash(&mut hasher);
    hasher.finish()
}

/// Partial blocks, from one eighth of a cell up to a whole one.
const EIGHTHS: [char; 9] = [' ', '▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];

/// **The waveform in text**, for a terminal without images: a bar a column, rising from the
/// bottom row in eighths. Rows top first.
pub fn text(overview: &[u8], columns: usize, rows: usize) -> Vec<String> {
    let heights: Vec<usize> = (0..columns)
        .map(|c| (peak(overview, c, columns) * (rows * 8) as f32).round() as usize)
        .collect();
    (0..rows)
        .rev()
        .map(|row| {
            heights
                .iter()
                .map(|h| EIGHTHS[h.saturating_sub(row * 8).min(8)])
                .collect()
        })
        .collect()
}

/// **Where the playhead is**, as a row under the waveform: `▲` at its column, dots elsewhere.
pub fn ruler(at: f64, length: f64, columns: usize) -> String {
    let mark = if length > 0.0 && columns > 0 {
        (((at / length) * columns as f64) as usize).min(columns - 1)
    } else {
        0
    };
    (0..columns)
        .map(|c| if c == mark { '▲' } else { '·' })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A track loud for its first half and silent for its second.
    fn half() -> Vec<u8> {
        (0..512).map(|i| if i < 256 { 255 } else { 0 }).collect()
    }

    #[test]
    fn the_picture_is_full_where_the_track_is_loud_and_clear_where_it_is_silent() {
        let p = picture(&half(), 4, 2, [1, 2, 3]);
        assert_eq!((p.width, p.height), (32, 32));
        let alpha = |x: usize, y: usize| p.rgba[(y * p.width + x) * 4 + 3];
        // The loud half reaches the top and the bottom; the silent half is clear throughout.
        assert_eq!((alpha(2, 0), alpha(2, 31)), (255, 255));
        assert!((0..32).all(|y| alpha(30, y) == 0));
        assert_eq!(&p.rgba[..3], &[1, 2, 3]);
    }

    #[test]
    fn half_a_track_draws_half_a_text_waveform() {
        let rows = text(&half(), 4, 2);
        assert_eq!(rows, ["██  ", "██  "]);
        // A quiet passage is a short bar: a quarter of full scale is half the bottom row.
        let quarter = vec![64u8; 512];
        assert_eq!(text(&quarter, 2, 2), ["  ", "▄▄"]);
    }

    #[test]
    fn the_ruler_marks_the_playhead() {
        assert_eq!(ruler(30.0, 300.0, 10), "·▲········");
        assert_eq!(ruler(300.0, 300.0, 4), "···▲", "the end is the last column");
        assert_eq!(ruler(0.0, 0.0, 3), "▲··");
    }

    #[test]
    fn the_key_changes_with_what_is_drawn() {
        let a = key(&half(), 4, 2, [1, 2, 3]);
        assert_eq!(a, key(&half(), 4, 2, [1, 2, 3]));
        assert_ne!(
            a,
            key(&half(), 5, 2, [1, 2, 3]),
            "a wider strip is a new picture"
        );
        assert_ne!(
            a,
            key(&[0; 512], 4, 2, [1, 2, 3]),
            "a new track is a new picture"
        );
    }
}
