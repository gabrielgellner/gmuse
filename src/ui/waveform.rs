//! **A deck's track at a glance** — #426, `ui-direction.md` step 8.
//!
//! Drawn from the deck's overview (512 peaks, from the loader): in pixels with kitty's graphics
//! where the terminal has them, mirrored about a centre line as a DJ program draws one, and in
//! eighth-blocks rising from the bottom where it has not. In pixels the playhead is a line across
//! it, to the pixel: the waveform is sent once a load, and only the one cell the line is in is
//! sent again as it moves. In text a ruler beneath says where it is, to the column.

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
    Picture {
        width: columns * ACROSS,
        height: rows * DOWN,
        rgba: paint(
            overview,
            columns * ACROSS,
            0..columns * ACROSS,
            rows * DOWN,
            rgb,
        ),
        columns,
        rows,
    }
}

/// **Pixels `xs` of a waveform `width` pixels across**, `height` down — the one painter, so the
/// playhead's cell is cut from exactly the picture it sits in.
fn paint(
    overview: &[u8],
    width: usize,
    xs: std::ops::Range<usize>,
    height: usize,
    rgb: [u8; 3],
) -> Vec<u8> {
    let across = xs.len();
    let mut rgba = vec![0u8; across * height * 4];
    let middle = height as f32 / 2.0;
    for (i, x) in xs.enumerate() {
        let reach = peak(overview, x, width) * middle;
        for y in 0..height {
            let from_middle = (y as f32 + 0.5 - middle).abs();
            if from_middle <= reach.max(0.5) && reach > 0.0 {
                let at = (y * across + i) * 4;
                rgba[at..at + 3].copy_from_slice(&rgb);
                rgba[at + 3] = 255;
            }
        }
    }
    rgba
}

/// **Where the playhead is, to the pixel**: its cell, and which of that cell's pixels across.
/// Before the top (a lead-in, #475) is the first pixel and past the end is the last, so the
/// line never leaves the waveform.
pub fn playhead(at: f64, length: f64, columns: usize) -> (usize, usize) {
    let width = columns * ACROSS;
    if length <= 0.0 || width == 0 {
        return (0, 0);
    }
    let x = ((at / length).clamp(0.0, 1.0) * width as f64) as usize;
    let x = x.min(width - 1);
    (x / ACROSS, x % ACROSS)
}

/// **The playhead's cell**: the slice of the waveform under cell `column`, with a line the
/// height of the cell at pixel `pixel` of it, in `line`. One cell across, so moving the line is
/// sending this rather than the whole waveform again.
pub fn head_picture(
    overview: &[u8],
    columns: usize,
    rows: usize,
    rgb: [u8; 3],
    line: [u8; 3],
    (column, pixel): (usize, usize),
) -> Picture {
    let (width, height) = (columns * ACROSS, rows * DOWN);
    let from = column * ACROSS;
    let mut rgba = paint(overview, width, from..from + ACROSS, height, rgb);
    let pixel = pixel.min(ACROSS - 1);
    for y in 0..height {
        let at = (y * ACROSS + pixel) * 4;
        rgba[at..at + 3].copy_from_slice(&line);
        rgba[at + 3] = 255;
    }
    Picture {
        width: ACROSS,
        height,
        rgba,
        columns: 1,
        rows,
    }
}

/// What a playhead's cell shows, as one number: it changes as the line moves a pixel.
pub fn head_key(
    overview: &[u8],
    columns: usize,
    rows: usize,
    rgb: [u8; 3],
    line: [u8; 3],
    at: (usize, usize),
) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    (overview, columns, rows, rgb, line, at).hash(&mut hasher);
    hasher.finish()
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

    /// **The playhead is placed to the pixel**, eight to a cell, where the ruler's `▲` had
    /// only the cell.
    #[test]
    fn the_playhead_is_placed_to_the_pixel() {
        // 10 cells is 80 pixels: 0:30 of 5:00 is pixel 8, cell 1's first.
        assert_eq!(playhead(30.0, 300.0, 10), (1, 0));
        // Three pixels on is the same cell as far as the ruler knows, and not the same line.
        assert_eq!(playhead(30.0 + 3.0 * 300.0 / 80.0, 300.0, 10), (1, 3));
        assert_eq!(
            playhead(300.0, 300.0, 10),
            (9, 7),
            "the end is the last pixel"
        );
        assert_eq!(playhead(-2.0, 300.0, 10), (0, 0), "a lead-in is the first");
        assert_eq!(playhead(5.0, 0.0, 10), (0, 0));
    }

    /// **The playhead's cell is the waveform's own slice with the line through it**: the
    /// silent half stays clear except for the line, the loud half stays full around it.
    #[test]
    fn the_playheads_cell_is_its_slice_of_the_waveform_with_a_line() {
        let (rgb, line) = ([1, 2, 3], [9, 9, 9]);
        let whole = picture(&half(), 4, 2, rgb);
        let pixel = |p: &Picture, x: usize, y: usize| {
            let at = (y * p.width + x) * 4;
            p.rgba[at..at + 4].to_vec()
        };
        // Cell 3 is in the silent half; cell 0 in the loud.
        let quiet = head_picture(&half(), 4, 2, rgb, line, (3, 5));
        assert_eq!((quiet.width, quiet.height, quiet.columns), (8, 32, 1));
        for y in 0..32 {
            assert_eq!(pixel(&quiet, 5, y), [9, 9, 9, 255], "the line, row {y}");
            for x in (0..8).filter(|x| *x != 5) {
                assert_eq!(pixel(&quiet, x, y), pixel(&whole, 24 + x, y), "({x}, {y})");
            }
        }
        assert!(
            (0..32).all(|y| pixel(&quiet, 4, y)[3] == 0),
            "silence is clear"
        );
        let loud = head_picture(&half(), 4, 2, rgb, line, (0, 0));
        assert_eq!(pixel(&loud, 1, 0), pixel(&whole, 1, 0));
        assert_eq!(
            pixel(&loud, 1, 0),
            [1, 2, 3, 255],
            "the waveform is drawn beside it"
        );
        assert_ne!(
            head_key(&half(), 4, 2, rgb, line, (3, 5)),
            head_key(&half(), 4, 2, rgb, line, (3, 6)),
            "a pixel's move is a new cell"
        );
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
