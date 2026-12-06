//! **A deck's track at a glance** — #426, `ui-direction.md` step 8.
//!
//! Drawn from the deck's overview (512 peaks, from the loader): in pixels with kitty's graphics
//! where the terminal has them, mirrored about a centre line as a DJ program draws one, and in
//! eighth-blocks rising from the bottom where it has not. In pixels the playhead is a line across
//! it, to the pixel: the waveform is sent once a load, and only the one cell the line is in is
//! sent again as it moves. In text a ruler beneath says where it is, to the column.

use std::hash::Hash;
#[cfg(test)]
use std::hash::Hasher;

use super::graphics::Picture;

/// How many rows a waveform takes.
pub const ROWS: usize = 2;

/// **A cell's size in the terminal's own pixels**, so a picture is drawn at the size it is shown
/// and never scaled. Scaling is what put a seam either side of the playhead: each image is
/// filtered on its own, and the playhead's cell is an image beside the waveform's, so its edges
/// were blended with nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Cell {
    pub across: usize,
    pub down: usize,
}

impl Default for Cell {
    /// For a terminal that will not say: small, and scaled up as before.
    fn default() -> Self {
        Cell {
            across: 8,
            down: 16,
        }
    }
}

impl Cell {
    /// The largest cell drawn at its own size; past it a picture is scaled, rather than a
    /// five-megabyte waveform sent for a terminal at an enormous font.
    const MOST: Cell = Cell {
        across: 48,
        down: 96,
    };

    /// **From the window's size in cells and in pixels**, or the default where the terminal
    /// says nothing of pixels (it reports 0).
    pub fn of_window(columns: u16, rows: u16, width: u16, height: u16) -> Cell {
        if columns == 0 || rows == 0 || width < columns || height < rows {
            return Cell::default();
        }
        Cell {
            across: usize::from(width / columns).min(Self::MOST.across),
            down: usize::from(height / rows).min(Self::MOST.down),
        }
    }

    /// **How wide the playhead's line is**: a fifth of a cell, and never under two pixels, so it
    /// reads at a glance on a high-density screen as well as a plain one.
    fn line(self) -> usize {
        (self.across / 5).max(2)
    }
}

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

/// **The waveform in pixels**, `columns` by `rows` cells of `cell`, mirrored about its middle,
/// in `rgb` on a clear background.
pub fn picture(overview: &[u8], columns: usize, rows: usize, cell: Cell, rgb: [u8; 3]) -> Picture {
    let (width, height) = (columns * cell.across, rows * cell.down);
    Picture {
        width,
        height,
        rgba: paint(overview, width, 0..width, height, rgb),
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
pub fn playhead(at: f64, length: f64, columns: usize, cell: Cell) -> (usize, usize) {
    let width = columns * cell.across;
    if length <= 0.0 || width == 0 {
        return (0, 0);
    }
    let x = ((at / length).clamp(0.0, 1.0) * width as f64) as usize;
    let x = x.min(width - 1);
    (x / cell.across, x % cell.across)
}

/// **A line across the waveform**: the playhead's, or its ghost's (#514). At pixel `pixel` of
/// its cell, in `line`, edged a pixel each side in `edge` so it stands off what it crosses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Line {
    pub pixel: usize,
    pub line: [u8; 3],
    pub edge: [u8; 3],
    /// **Capped, and wider** — the editor's playhead and ghost (#640): a solid triangle at the
    /// top and the bottom, and a line a third of a cell wide, so a page full of bar lines does
    /// not hide where you are. The strips' small lines are not.
    pub cap: bool,
}

#[cfg(test)]
// **The strips cut their cells from their whole picture now** (#530), through
// `editor::cell_of`; this is how the tests here ask what `ink` puts in a cell.
/// **A cell with lines through it**: the slice of the waveform under cell `column`, and each
/// of `lines` the height of the cell, later ones over earlier. One cell across, so moving a
/// line is sending this rather than the whole waveform again.
///
/// A line is kept whole inside the cell: near an edge it sits up to half its width from its
/// pixel, where cutting it would make it thinner in the cells either side of a crossing.
#[allow(clippy::too_many_arguments)]
pub fn head_picture(
    overview: &[u8],
    columns: usize,
    rows: usize,
    cell: Cell,
    rgb: [u8; 3],
    column: usize,
    lines: &[Line],
) -> Picture {
    let (width, height) = (columns * cell.across, rows * cell.down);
    let from = column * cell.across;
    let mut rgba = paint(overview, width, from..from + cell.across, height, rgb);
    ink(&mut rgba, cell, height, lines);
    Picture {
        width: cell.across,
        height,
        rgba,
        columns: 1,
        rows,
    }
}

/// **Each of `lines` down a cell's pixels**, `height` tall, later over earlier — the playhead's
/// and the ghost's lines, on whatever the cell already shows: the overview's slice here, the
/// deck editor's page there (#544). A line is kept whole inside the cell.
pub fn ink(rgba: &mut [u8], cell: Cell, height: usize, lines: &[Line]) {
    ink_across(rgba, cell.across, cell, height, lines);
}

/// **Each of `lines` down a picture `width` pixels across** — [`ink`] for a picture of several
/// cells, as the editor's capped lines are (#640): each line's `pixel` counts from the
/// picture's left edge, and a cap spreads two cells wide, clipped only at the picture's edges.
pub fn ink_across(rgba: &mut [u8], width: usize, cell: Cell, height: usize, lines: &[Line]) {
    let mut set = |x: usize, y: usize, rgb: [u8; 3]| {
        let at = (y * width + x) * 4;
        rgba[at..at + 3].copy_from_slice(&rgb);
        rgba[at + 3] = 255;
    };
    for Line {
        pixel,
        line,
        edge,
        cap,
    } in lines
    {
        let wide = if *cap {
            (cell.across / 3).max(3)
        } else {
            cell.line()
        }
        .min(width);
        // Where a line may start: leaving a pixel each side for its edge, where there is room.
        let room = width - wide;
        let (first, last) = if room >= 2 { (1, room - 1) } else { (0, room) };
        let start = pixel.saturating_sub(wide / 2).clamp(first, last);
        // A capped line's edge is two pixels, so it stands off a pale waveform as well as a dark
        // ground.
        let rim = if *cap { 2 } else { 1 };
        for y in 0..height {
            for k in 1..=rim {
                if start >= k {
                    set(start - k, y, *edge);
                }
                if start + wide + k - 1 < width {
                    set(start + wide + k - 1, y, *edge);
                }
            }
            for x in start..start + wide {
                set(x, y, *line);
            }
        }
        // **The caps** (#640): a triangle two cells wide and a row tall, pointing in from the
        // top and the bottom, centred on the line and outlined — found at a glance, as a
        // cursor is.
        if *cap {
            let centre = start as f64 + wide as f64 / 2.0;
            let tall = cell.down.max(3).min(height / 3);
            for r in 0..tall {
                let half = cell.across as f64 * (tall - r) as f64 / tall as f64;
                let from = (centre - half).floor().max(0.0) as usize;
                let to = ((centre + half).ceil() as usize).min(width);
                for x in from..to {
                    let inside = x > from && x + 1 < to && r + 1 < tall;
                    let ink = if inside { *line } else { *edge };
                    set(x, r, ink);
                    set(x, height - 1 - r, ink);
                }
            }
        }
    }
}

#[cfg(test)]
// **The strips cut their cells from their whole picture now** (#530), through
// `editor::cell_of`; this is how the tests here ask what `ink` puts in a cell.
/// What a cell with lines shows, as one number: it changes as a line moves a pixel.
pub fn head_key(
    overview: &[u8],
    columns: usize,
    rows: usize,
    cell: Cell,
    rgb: [u8; 3],
    column: usize,
    lines: &[Line],
) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    (overview, columns, rows, cell, rgb, column, lines).hash(&mut hasher);
    hasher.finish()
}

#[cfg(test)]
// **The strips cut their cells from their whole picture now** (#530), through
// `editor::cell_of`; this is how the tests here ask what `ink` puts in a cell.
/// What a picture shows, as one number, so the same waveform is not sent twice.
pub fn key(overview: &[u8], columns: usize, rows: usize, cell: Cell, rgb: [u8; 3]) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    (overview, columns, rows, cell, rgb).hash(&mut hasher);
    hasher.finish()
}

/// **Every other phrase** — #625, `phrasing.md` §6: the even-numbered phrases' stretches, in
/// seconds, that overlap `from..to`, so a track reads as blocks to be counted. Phrase 1 starts
/// on the grid's first downbeat (`bar_phase`), as the strip counts them, and is left plain; a
/// phrase start (#635) restarts the count, so a short phrase is a short block.
pub fn phrase_bands(
    grid: Option<&crate::audio::deck::Grid>,
    phrase: u8,
    starts: &gmuse_ids::phrasing::Starts,
    from: f64,
    to: f64,
) -> Vec<(f64, f64)> {
    let Some(grid) = grid else {
        return Vec::new();
    };
    if grid.period() <= 0.0 || to <= from {
        return Vec::new();
    }
    let phrasing = gmuse_ids::phrasing::Phrasing::new(grid, phrase, starts);
    let end = grid.beats_at(to);
    let mut bands = Vec::new();
    let mut p = phrasing.phrase_at(grid.beats_at(from));
    while p.start < end && bands.len() < 100_000 {
        if p.number.rem_euclid(2) == 0 {
            let (a, b) = (
                grid.beat_seconds(p.start).max(from),
                grid.beat_seconds(p.end).min(to),
            );
            if b > a {
                bands.push((a, b));
            }
        }
        p = phrasing.phrase_at(p.end);
    }
    bands
}

/// **The ground a picture is painted on** (#625): the shaded phrases, the runway — the playhead
/// to the out — and a shaded phrase inside the runway, each faint.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Ground {
    pub band: [u8; 3],
    pub runway: [u8; 3],
    pub runway_band: [u8; 3],
}

/// **Paint the ground behind what is drawn**: only pixels still clear, so it never covers the
/// waveform or a line already there. `width` pixels across cover seconds `from..to`.
#[allow(clippy::too_many_arguments)]
pub fn paint_ground(
    rgba: &mut [u8],
    width: usize,
    height: usize,
    from: f64,
    to: f64,
    bands: &[(f64, f64)],
    runway: Option<(f64, f64)>,
    ground: Ground,
) {
    if width == 0 || to <= from {
        return;
    }
    for x in 0..width {
        let t = from + (x as f64 + 0.5) / width as f64 * (to - from);
        let banded = bands.iter().any(|(a, b)| (*a..*b).contains(&t));
        let running = runway.is_some_and(|(a, b)| (a..b).contains(&t));
        let ink = match (running, banded) {
            (true, true) => ground.runway_band,
            (true, false) => ground.runway,
            (false, true) => ground.band,
            (false, false) => continue,
        };
        for y in 0..height {
            let at = (y * width + x) * 4;
            if rgba[at + 3] == 0 {
                rgba[at..at + 3].copy_from_slice(&ink);
                rgba[at + 3] = 255;
            }
        }
    }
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

    const CELL: Cell = Cell {
        across: 8,
        down: 16,
    };

    /// **The editor's playhead is capped and wider** — #640. In a 16 by 32 cell, a capped line at
    /// pixel 8 fills the cell's top and bottom rows nearly across — the triangles — and is five
    /// pixels wide in its middle; an uncapped one is its usual three in the middle (16 / 5) and
    /// nothing wider at the top. Counted on what the line's colour covers, row by row.
    #[test]
    fn the_editors_playhead_is_capped_and_wider() {
        let cell = Cell {
            across: 16,
            down: 32,
        };
        let lit = |cap: bool, row: usize| {
            let mut rgba = vec![0u8; 16 * 32 * 4];
            ink(
                &mut rgba,
                cell,
                32,
                &[Line {
                    pixel: 8,
                    line: [9, 9, 9],
                    edge: [5, 5, 5],
                    cap,
                }],
            );
            (0..16)
                .filter(|x| rgba[(row * 16 + x) * 4..][..3] == [9, 9, 9])
                .count()
        };
        assert_eq!(lit(false, 16), 3, "the plain line is not its usual width");
        assert_eq!(lit(false, 0), 3, "the plain line has a cap");
        assert_eq!(lit(true, 16), 5, "the capped line is not wider");
        assert!(lit(true, 0) >= 14, "no cap at the top: {}", lit(true, 0));
        assert!(
            lit(true, 31) >= 14,
            "no cap at the bottom: {}",
            lit(true, 31)
        );
    }
    #[test]
    fn the_picture_is_full_where_the_track_is_loud_and_clear_where_it_is_silent() {
        let p = picture(&half(), 4, 2, CELL, [1, 2, 3]);
        assert_eq!((p.width, p.height), (32, 32));
        let alpha = |x: usize, y: usize| p.rgba[(y * p.width + x) * 4 + 3];
        // The loud half reaches the top and the bottom; the silent half is clear throughout.
        assert_eq!((alpha(2, 0), alpha(2, 31)), (255, 255));
        assert!((0..32).all(|y| alpha(30, y) == 0));
        assert_eq!(&p.rgba[..3], &[1, 2, 3]);
    }

    /// **A picture is drawn at the cell's own size**, so the terminal never scales it: scaling
    /// filters each image on its own, which put a seam either side of the playhead's cell.
    #[test]
    fn a_picture_is_drawn_at_the_size_it_is_shown() {
        // 100 by 50 cells in 2000 by 2000 pixels is a 20 by 40 cell.
        let cell = Cell::of_window(100, 50, 2000, 2000);
        assert_eq!(
            cell,
            Cell {
                across: 20,
                down: 40
            }
        );
        let p = picture(&half(), 4, 2, cell, [1, 2, 3]);
        assert_eq!((p.width, p.height), (80, 80));
        assert_eq!(
            Cell::of_window(100, 50, 0, 0),
            Cell::default(),
            "a terminal that says nothing of pixels"
        );
        assert_eq!(
            Cell::of_window(10, 5, 10_000, 10_000),
            Cell::MOST,
            "an enormous font is scaled, not sent at size"
        );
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

    /// **The playhead is placed to the pixel**, the cell's own, where the ruler's `▲` had
    /// only the cell.
    #[test]
    fn the_playhead_is_placed_to_the_pixel() {
        // 10 cells is 80 pixels: 0:30 of 5:00 is pixel 8, cell 1's first.
        assert_eq!(playhead(30.0, 300.0, 10, CELL), (1, 0));
        // Three pixels on is the same cell as far as the ruler knows, and not the same line.
        assert_eq!(playhead(30.0 + 3.0 * 300.0 / 80.0, 300.0, 10, CELL), (1, 3));
        assert_eq!(
            playhead(300.0, 300.0, 10, CELL),
            (9, 7),
            "the end is the last pixel"
        );
        assert_eq!(
            playhead(-2.0, 300.0, 10, CELL),
            (0, 0),
            "a lead-in is the first"
        );
        assert_eq!(playhead(5.0, 0.0, 10, CELL), (0, 0));
        // A finer cell is a finer place: 20 pixels to it, so 0:30 is pixel 20.
        let fine = Cell {
            across: 20,
            down: 40,
        };
        assert_eq!(playhead(30.0, 300.0, 10, fine), (1, 0));
        assert_eq!(playhead(30.0 + 300.0 / 200.0, 300.0, 10, fine), (1, 1));
    }

    /// **The playhead's cell is the waveform's own slice with an edged line through it**: the
    /// line two pixels wide on an eight-pixel cell, an edge either side, and everything else
    /// the picture's own pixels.
    #[test]
    fn the_playheads_cell_is_its_slice_of_the_waveform_with_a_line() {
        let rgb = [1, 2, 3];
        let at = |pixel| {
            [Line {
                pixel,
                line: [9, 9, 9],
                edge: [5, 5, 5],
                cap: false,
            }]
        };
        let whole = picture(&half(), 4, 2, CELL, rgb);
        let pixel = |p: &Picture, x: usize, y: usize| {
            let at = (y * p.width + x) * 4;
            p.rgba[at..at + 4].to_vec()
        };
        // Cell 3 is in the silent half; cell 0 in the loud. Centred on 5, the line is 4 and 5.
        let quiet = head_picture(&half(), 4, 2, CELL, rgb, 3, &at(5));
        assert_eq!((quiet.width, quiet.height, quiet.columns), (8, 32, 1));
        for y in 0..32 {
            for x in [4, 5] {
                assert_eq!(pixel(&quiet, x, y), [9, 9, 9, 255], "the line, ({x}, {y})");
            }
            for x in [3, 6] {
                assert_eq!(pixel(&quiet, x, y), [5, 5, 5, 255], "its edge, ({x}, {y})");
            }
            for x in [0, 1, 2, 7] {
                assert_eq!(pixel(&quiet, x, y), pixel(&whole, 24 + x, y), "({x}, {y})");
            }
        }
        assert!(
            (0..32).all(|y| pixel(&quiet, 7, y)[3] == 0),
            "silence is clear"
        );
        // At the cell's first pixel the line stays whole inside it, its edge on pixel 0.
        let loud = head_picture(&half(), 4, 2, CELL, rgb, 0, &at(0));
        assert_eq!(pixel(&loud, 0, 0), [5, 5, 5, 255]);
        assert_eq!(pixel(&loud, 2, 0), [9, 9, 9, 255]);
        assert_eq!(pixel(&loud, 5, 0), pixel(&whole, 5, 0));
        assert_eq!(
            pixel(&loud, 5, 0),
            [1, 2, 3, 255],
            "the waveform is drawn beside it"
        );
        // **A fine cell's line is a fifth of it**, so it reads on a dense screen.
        let fine = Cell {
            across: 20,
            down: 40,
        };
        let wide = head_picture(&half(), 4, 2, fine, rgb, 0, &at(10));
        assert_eq!(
            (0..20)
                .filter(|x| pixel(&wide, *x, 0) == [9, 9, 9, 255])
                .count(),
            4
        );
        assert_ne!(
            head_key(&half(), 4, 2, CELL, rgb, 3, &at(5)),
            head_key(&half(), 4, 2, CELL, rgb, 3, &at(6)),
            "a pixel's move is a new cell"
        );
    }

    /// **Two lines in one cell, the later on top** (#514): a ghost and the playhead in the same
    /// cell are both drawn, and where they overlap the playhead — given last — is what shows.
    #[test]
    fn two_lines_in_a_cell_are_both_drawn_the_later_on_top() {
        let ghost = Line {
            pixel: 2,
            line: [7, 7, 7],
            edge: [5, 5, 5],
            cap: false,
        };
        let head = Line {
            pixel: 5,
            line: [9, 9, 9],
            edge: [5, 5, 5],
            cap: false,
        };
        let p = head_picture(&half(), 4, 2, CELL, [1, 2, 3], 3, &[ghost, head]);
        let at = |x: usize| p.rgba[x * 4..x * 4 + 3].to_vec();
        // The ghost is pixels 1 and 2, the playhead 4 and 5; the ghost's right edge, 3, is
        // the playhead's left edge too.
        assert_eq!((at(1), at(2)), (vec![7, 7, 7], vec![7, 7, 7]));
        assert_eq!((at(4), at(5)), (vec![9, 9, 9], vec![9, 9, 9]));
        let over = head_picture(
            &half(),
            4,
            2,
            CELL,
            [1, 2, 3],
            3,
            &[ghost, Line { pixel: 2, ..head }],
        );
        assert_eq!(
            over.rgba[2 * 4..2 * 4 + 3],
            [9, 9, 9],
            "the ghost drawn over the playhead"
        );
    }

    #[test]
    fn the_key_changes_with_what_is_drawn() {
        let a = key(&half(), 4, 2, CELL, [1, 2, 3]);
        assert_eq!(a, key(&half(), 4, 2, CELL, [1, 2, 3]));
        assert_ne!(
            a,
            key(&half(), 5, 2, CELL, [1, 2, 3]),
            "a wider strip is a new picture"
        );
        assert_ne!(
            a,
            key(&[0; 512], 4, 2, CELL, [1, 2, 3]),
            "a new track is a new picture"
        );
        assert_ne!(
            a,
            key(
                &half(),
                4,
                2,
                Cell {
                    across: 9,
                    down: 16
                },
                [1, 2, 3]
            ),
            "a new font size is a new picture"
        );
    }
}
