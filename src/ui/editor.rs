//! **The deck editor: a track up close** — #544, `deck-editor.md`.
//!
//! Deck mode's surface in view 4, in place of the strips: the focused target's track as a large
//! waveform, a page at a time (E-2), with the grid it is cued against drawn into it — beats as
//! ticks, bars as lines, phrases stronger — and the cue point and hot cues as lines. The
//! playhead and the ghost move, so each is a one-cell picture cut from the page and sent as it
//! moves (#511); the page itself is sent only when it turns or a mark moves.
//!
//! **A page is a phrase of the target's grid**, starting on a phrase's first downbeat, or
//! sixteen seconds without a grid. Zoom is #545.

use std::hash::{Hash, Hasher};

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use crate::audio::deck::{DETAIL_PER_SECOND, Grid};
use crate::audio::mixing::{Deck, Focus, Mixing};

use super::graphics::Picture;
use super::waveform::{self, Cell};
use super::{Context, Ui, pane_block, theme};

/// The page's picture; the playhead's cell is the next id, the ghost's the one after.
pub const PAGE_ID: u32 = 0x00_43_00;
/// The rows under the waveform that say where you are.
const ROWS_BELOW: u16 = 3;
/// **The whole track's rows**, under the page (#547).
const MAP_ROWS: u16 = 1;
/// The whole track's picture; its playhead cell is the next id.
pub const MAP_ID: u32 = PAGE_ID + 8;
/// **The two pages' rulers in pixels** (#529), while scrolling smooth: the even page's, and
/// the odd's next.
pub const RULER_ID: u32 = PAGE_ID + 4;
/// **The two pages again, for placing directly** (#529): the same pixels as `PAGE_ID`'s and
/// `PAGE_ID + 3`'s under ids of their own. Taking a direct placement away by its image took the
/// placeholder's with it (measured: the right page vanished once a picker opened over a smooth
/// scroll), so the two ways of showing a page never share an image.
pub const SMOOTH_ID: u32 = PAGE_ID + 6;
/// A page with no grid, in seconds.
const SECONDS_A_PAGE: f64 = 16.0;

/// **The stretch of the track a page shows**: where it starts and how long it is, in seconds.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Window {
    pub start: f64,
    pub length: f64,
}

pub use crate::cmd::Follow;

/// **How far in the editor is** — #545: a page halved or doubled from a phrase, or the whole
/// track. `By(0)` is a phrase; `By(1)` half of one, `By(-1)` two.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Zoom {
    #[default]
    Phrase,
    By(i32),
    Whole,
}

impl Zoom {
    /// How many times a phrase is halved: zoomed out is negative.
    fn halvings(self) -> i32 {
        match self {
            Zoom::Phrase | Zoom::Whole => 0,
            Zoom::By(k) => k,
        }
    }

    /// **`zi`**, by two, as far as a page a second long.
    pub fn zoomed_in(self, phrase_seconds: f64) -> Zoom {
        let k = match self {
            Zoom::Whole => (phrase_seconds / 1.0).log2().floor().min(0.0) as i32,
            other => other.halvings() + 1,
        };
        if phrase_seconds / 2f64.powi(k) < 1.0 {
            self
        } else {
            Zoom::By(k)
        }
    }

    /// **`zo`**, by two, to the whole track once a page would be longer than it.
    pub fn zoomed_out(self, phrase_seconds: f64, length: f64) -> Zoom {
        match self {
            Zoom::Whole => Zoom::Whole,
            other => {
                let k = other.halvings() - 1;
                if phrase_seconds / 2f64.powi(k) >= length {
                    Zoom::Whole
                } else {
                    Zoom::By(k)
                }
            }
        }
    }

    /// What the readouts call it.
    pub fn label(self, page: f64) -> String {
        match self {
            Zoom::Whole => "the whole track".into(),
            Zoom::Phrase | Zoom::By(0) => format!("a phrase, {page:.1} s"),
            Zoom::By(_) => format!("{page:.1} s"),
        }
    }
}

impl Window {
    /// **The page `at` is on** (E-2): a phrase of `grid` halved or doubled by `zoom` (#545),
    /// starting on a phrase's first downbeat counted from the grid's first bar — or sixteen
    /// seconds from the top with no grid. So a target walking across a page turns it at the next
    /// boundary, and a phrase's page starts on a 1. `Whole` is the track, top to end.
    pub fn of(
        grid: Option<&Grid>,
        phrase: u8,
        starts: &gmuse_ids::phrasing::Starts,
        at: f64,
        zoom: Zoom,
        length: f64,
    ) -> Window {
        if zoom == Zoom::Whole {
            return Window {
                start: 0.0,
                length: length.max(1.0),
            };
        }
        let scale = 2f64.powi(-zoom.halvings());
        let (origin, page) = match grid {
            Some(grid) => (
                // **A phrase or closer, from the phrase `at` is in** (#635), so a page starts on
                // a phrase start as on any other phrase's 1; zoomed out, from the first downbeat.
                if zoom.halvings() >= 0 {
                    let phrasing = gmuse_ids::phrasing::Phrasing::new(grid, phrase, starts);
                    grid.beat_seconds(phrasing.phrase_at(grid.beats_at(at)).start)
                } else {
                    grid.beat_seconds(f64::from(grid.bar_phase))
                },
                4.0 * f64::from(phrase.max(1)) * grid.period() * scale,
            ),
            None => (0.0, SECONDS_A_PAGE * scale),
        };
        Window {
            start: origin + ((at - origin) / page).floor() * page,
            length: page,
        }
    }

    /// **A phrase's length in seconds**, or the page with no grid: what zoom halves.
    pub fn phrase_seconds(grid: Option<&Grid>, phrase: u8) -> f64 {
        grid.map_or(SECONDS_A_PAGE, |grid| {
            4.0 * f64::from(phrase.max(1)) * grid.period()
        })
    }

    /// **Where `at` falls across `width` pixels**, or `None` off the page.
    pub fn pixel(self, at: f64, width: usize) -> Option<usize> {
        let x = (at - self.start) / self.length * width as f64;
        (x >= 0.0 && x < width as f64).then_some(x as usize)
    }
}

/// **What a window of peaks was asked with** (#545): the editor asks again only when one of
/// these changes — a page turn, a zoom, a resize, another track.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Asked {
    deck: usize,
    from: f64,
    to: f64,
    across: usize,
    length: f64,
}

/// **The colours a page is drawn in**, from the theme: the waveform, the grid's three
/// strengths, and the marks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Ink {
    pub wave: [u8; 3],
    pub beat: [u8; 3],
    pub bar: [u8; 3],
    pub phrase: [u8; 3],
    pub cue: [u8; 3],
    pub mark: [u8; 3],
    /// **A selection's ground** (#537), behind everything.
    pub select: [u8; 3],
    /// **A loop's ground while it is on, and its in and out** (#576): bright on, dim off.
    pub loop_ground: [u8; 3],
    pub loop_on: [u8; 3],
    pub loop_off: [u8; 3],
    /// **Every other phrase's ground** (#625), behind everything but a loop's and a selection's.
    pub ground: waveform::Ground,
}

/// What a page is drawn from, apart from the detail: enough to say when it must be drawn again.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Page {
    pub window: Window,
    pub grid: Option<Grid>,
    pub phrase: u8,
    /// **Where the phrase count restarts** (#635).
    pub phrase_starts: gmuse_ids::phrasing::Starts,
    pub cue: f64,
    pub marks: crate::audio::Marks,
    /// **Visual mode's selection** (#537), from and to in seconds, or `None`.
    pub selection: Option<(f64, f64)>,
    /// **The deck's loop** (#576): from and to in seconds, and whether it is on.
    pub looped: Option<(f64, f64, bool)>,
    pub columns: usize,
    pub rows: usize,
    pub cell: Cell,
    pub ink: Ink,
}

impl Page {
    /// What the page shows, as one number, so the same page is not sent twice.
    pub fn key(&self, peaks: &[u8]) -> u64 {
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        peaks.hash(&mut hasher);
        self.window.start.to_bits().hash(&mut hasher);
        self.window.length.to_bits().hash(&mut hasher);
        self.grid.hash(&mut hasher);
        self.phrase.hash(&mut hasher);
        for at in &self.phrase_starts {
            at.map(f32::to_bits).hash(&mut hasher);
        }
        self.cue.to_bits().hash(&mut hasher);
        self.selection
            .map(|(a, b)| (a.to_bits(), b.to_bits()))
            .hash(&mut hasher);
        self.looped
            .map(|(a, b, on)| (a.to_bits(), b.to_bits(), on))
            .hash(&mut hasher);
        for at in self.marks.iter() {
            at.map(f32::to_bits).hash(&mut hasher);
        }
        (self.columns, self.rows, self.cell, self.ink).hash(&mut hasher);
        hasher.finish()
    }

    /// **The page in pixels**: the grid behind — bars down the whole height, beats as ticks at
    /// the top and bottom — the waveform over it from `peaks`, one a pixel across (#545),
    /// mirrored about its middle, and over that the phrase lines, the cue point and the hot cues.
    /// **A line closer than four pixels to the next of its kind is left out**, beats first: the
    /// whole track's bars would be a grey wash.
    pub fn picture(&self, peaks: &[u8]) -> Picture {
        let (width, height) = (self.columns * self.cell.across, self.rows * self.cell.down);
        let mut rgba = vec![0u8; width * height * 4];
        let mut column = |x: usize, rgb: [u8; 3], rows: &mut dyn Iterator<Item = usize>| {
            for y in rows {
                let at = (y * width + x) * 4;
                rgba[at..at + 3].copy_from_slice(&rgb);
                rgba[at + 3] = 255;
            }
        };
        let tick = (height / 6).max(1);
        let span = |from: f64, to: f64| {
            let start = ((from - self.window.start) / self.window.length * width as f64)
                .clamp(0.0, width as f64) as usize;
            let end = ((to - self.window.start) / self.window.length * width as f64)
                .clamp(0.0, width as f64)
                .ceil() as usize;
            start..end.max(start)
        };
        // **A loop that is on, behind everything** (#576): its stretch's ground, so the music
        // that goes round reads as one block. Off, it has only its lines.
        if let Some((from, to, true)) = self.looped {
            for x in span(from, to) {
                column(x, self.ink.loop_ground, &mut (0..height));
            }
        }
        // **The selection, behind everything** (#537): its stretch's whole height, so the
        // waveform and the grid read over it.
        if let Some((from, to)) = self.selection {
            let start = ((from - self.window.start) / self.window.length * width as f64)
                .clamp(0.0, width as f64) as usize;
            let end = ((to - self.window.start) / self.window.length * width as f64)
                .clamp(0.0, width as f64)
                .ceil() as usize;
            for x in start..end.max(start) {
                column(x, self.ink.select, &mut (0..height));
            }
        }
        // The grid, behind.
        let mut phrases = Vec::new();
        if let Some(grid) = self.grid {
            let phrasing =
                gmuse_ids::phrasing::Phrasing::new(&grid, self.phrase, &self.phrase_starts);
            let phase = f64::from(grid.bar_phase);
            let per_beat = grid.period() / self.window.length * width as f64;
            let (beats, bars) = (per_beat >= 4.0, per_beat * 4.0 >= 4.0);
            let first = grid.beats_at(self.window.start).ceil() as i64;
            let last = grid
                .beats_at(self.window.start + self.window.length)
                .floor() as i64;
            for beat in first..=last {
                let Some(x) = self.window.pixel(grid.beat(beat), width) else {
                    continue;
                };
                let in_bar = (beat as f64 - phase).rem_euclid(4.0) == 0.0;
                // Through the phrase starts (#635).
                let in_phrase = phrasing.is_boundary(beat as f64);
                if in_phrase {
                    phrases.push(x);
                } else if in_bar {
                    if bars {
                        column(x, self.ink.bar, &mut (0..height));
                    }
                } else if beats {
                    column(
                        x,
                        self.ink.beat,
                        &mut (0..tick).chain(height - tick..height),
                    );
                }
            }
        }
        // The waveform, over the grid.
        let middle = height as f32 / 2.0;
        for x in 0..width {
            let peak = f32::from(peaks.get(x).copied().unwrap_or(0)) / 255.0;
            if peak <= 0.0 {
                continue;
            }
            let reach = (peak * middle).max(0.5);
            let rows = (0..height).filter(|y| (*y as f32 + 0.5 - middle).abs() <= reach);
            column(x, self.ink.wave, &mut rows.collect::<Vec<_>>().into_iter());
        }
        // Over it: the phrases, the cue, the hot cues.
        for x in phrases {
            column(x, self.ink.phrase, &mut (0..height));
        }
        if let Some(x) = self.window.pixel(self.cue, width) {
            column(x, self.ink.cue, &mut (0..height));
        }
        // **The loop's in and out** (#576), over the waveform: bright on, dim kept for a reloop.
        if let Some((from, to, on)) = self.looped {
            let ink = if on {
                self.ink.loop_on
            } else {
                self.ink.loop_off
            };
            for at in [from, to] {
                if let Some(x) = self.window.pixel(at, width) {
                    let x = if at == to { x.saturating_sub(1) } else { x };
                    column(x, ink, &mut (0..height));
                }
            }
        }
        for at in self.marks.iter().flatten() {
            if let Some(x) = self.window.pixel(f64::from(*at), width) {
                column(x, self.ink.mark, &mut (0..height));
            }
        }
        // **Every other phrase, behind all of it** (#625) — only once the page is zoomed out past
        // a phrase, where the track reads as blocks to count. A page of one phrase or less would
        // be all band or none, turning grey and back at every page and saying nothing.
        let end = self.window.start + self.window.length;
        let phrase_seconds = self.grid.map_or(f64::INFINITY, |g| {
            4.0 * f64::from(self.phrase.max(1)) * g.period()
        });
        if self.window.length > phrase_seconds * 1.5 {
            waveform::paint_ground(
                &mut rgba,
                width,
                height,
                self.window.start,
                end,
                &waveform::phrase_bands(
                    self.grid.as_ref(),
                    self.phrase,
                    &self.phrase_starts,
                    self.window.start,
                    end,
                ),
                None,
                self.ink.ground,
            );
        }
        Picture {
            width,
            height,
            rgba,
            columns: self.columns,
            rows: self.rows,
        }
    }
}

/// **One cell of a page with lines through it** — the playhead's or the ghost's, cut from the
/// page's own pixels so it cannot disagree with the cells either side (#511).
pub fn cell_of(page: &Picture, cell: Cell, column: usize, lines: &[waveform::Line]) -> Picture {
    let height = page.height;
    let mut rgba = vec![0u8; cell.across * height * 4];
    for y in 0..height {
        let from = (y * page.width + column * cell.across) * 4;
        let to = y * cell.across * 4;
        rgba[to..to + cell.across * 4].copy_from_slice(&page.rgba[from..from + cell.across * 4]);
    }
    waveform::ink(&mut rgba, cell, height, lines);
    Picture {
        width: cell.across,
        height,
        rgba,
        columns: 1,
        rows: page.rows,
    }
}

/// **Digits, five pixels by seven** — #529, the ruler's numbers drawn as pixels so they glide
/// with the waveform: text moves a whole cell at a time and lurched against it. Each row of a
/// digit is five bits, the leftmost the highest.
const DIGITS: [[u8; 7]; 10] = [
    [
        0b01110, 0b10001, 0b10011, 0b10101, 0b11001, 0b10001, 0b01110,
    ],
    [
        0b00100, 0b01100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110,
    ],
    [
        0b01110, 0b10001, 0b00001, 0b00010, 0b00100, 0b01000, 0b11111,
    ],
    [
        0b11110, 0b00001, 0b00001, 0b01110, 0b00001, 0b00001, 0b11110,
    ],
    [
        0b00010, 0b00110, 0b01010, 0b10010, 0b11111, 0b00010, 0b00010,
    ],
    [
        0b11111, 0b10000, 0b11110, 0b00001, 0b00001, 0b10001, 0b01110,
    ],
    [
        0b00110, 0b01000, 0b10000, 0b11110, 0b10001, 0b10001, 0b01110,
    ],
    [
        0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b01000, 0b01000,
    ],
    [
        0b01110, 0b10001, 0b10001, 0b01110, 0b10001, 0b10001, 0b01110,
    ],
    [
        0b01110, 0b10001, 0b10001, 0b01111, 0b00001, 0b00010, 0b01100,
    ],
];

/// **A page's ruler in pixels** — #529: each bar's number over its downbeat, as the text ruler
/// says them (#450, #633), drawn into an image as wide as the page's and a row tall, to be
/// placed and cropped as the page is, so a number moves with its bar line to the pixel. Every
/// `step`th bar, the least power of two whose stretch holds a number and its gap, as the text
/// ruler's are. A number whose bar is before the page and runs into it is drawn too, clipped,
/// so one crossing the seam between two pages is whole across it.
pub fn ruler_picture(
    window: Window,
    grid: Option<Grid>,
    columns: usize,
    cell: Cell,
    ink: [u8; 3],
) -> Picture {
    let (width, height) = (columns * cell.across, cell.down);
    let mut rgba = vec![0u8; width * height * 4];
    let Some(grid) = grid else {
        return Picture {
            width,
            height,
            rgba,
            columns,
            rows: 1,
        };
    };
    let scale = (height * 13 / 20 / 7).max(1);
    let (glyph, gap) = (6 * scale, 3 * scale);
    let per_second = width as f64 / window.length.max(f64::MIN_POSITIVE);
    let per_bar = 4.0 * grid.period() * per_second;
    let phase = f64::from(grid.bar_phase);
    let last = ((grid.beats_at(window.start + window.length) - phase) / 4.0).floor() as i64;
    let widest = format!("{}", last.max(1) + 1).len();
    let mut step = 1i64;
    while per_bar * (step as f64) < (widest * glyph + gap) as f64 && step < 1 << 20 {
        step *= 2;
    }
    // From a label's width before the page, so one running into it from the last is drawn.
    let reach = (widest * glyph) as f64 / per_second;
    let first = ((grid.beats_at(window.start - reach) - phase) / 4.0).ceil() as i64;
    let top = height.saturating_sub(7 * scale) / 2;
    for bar in (first..=last).filter(|b| b.rem_euclid(step) == 0) {
        let at = grid.beat_seconds(bar as f64 * 4.0 + phase);
        let x0 = ((at - window.start) * per_second).round() as i64 + scale as i64 * 2;
        for (i, ch) in format!("{}", bar + 1).chars().enumerate() {
            let rows = DIGITS[ch.to_digit(10).unwrap_or(0) as usize];
            for (ry, bits) in rows.iter().enumerate() {
                for rx in 0..5 {
                    if bits & (0b10000 >> rx) == 0 {
                        continue;
                    }
                    for dy in 0..scale {
                        for dx in 0..scale {
                            let x = x0 + (i * glyph + rx * scale + dx) as i64;
                            let y = top + ry * scale + dy;
                            if x < 0 || x as usize >= width || y >= height {
                                continue;
                            }
                            let p = (y * width + x as usize) * 4;
                            rgba[p..p + 3].copy_from_slice(&ink);
                            rgba[p + 3] = 255;
                        }
                    }
                }
            }
        }
    }
    Picture {
        width,
        height,
        rgba,
        columns,
        rows: 1,
    }
}

/// **Where the screen cuts the two pages** (#529): `into`, how far into the left page the screen
/// starts as a fraction of it, as the pixel the left page's crop starts at — and, where the
/// right page shows at all, the cell its first pixel falls in and how far into that cell. A page
/// is as wide as the screen, so the right page shows exactly the left page's cut.
fn split(into: f64, width: usize, cell: usize) -> (usize, Option<(usize, usize)>) {
    let cut = ((into * width as f64).round().max(0.0) as usize).min(width);
    let edge = width - cut;
    (
        cut,
        (cut > 0).then(|| (edge / cell.max(1), edge % cell.max(1))),
    )
}

/// **How soon a smooth scroll asks for its next frame** (#529): sixty a second, the rate a
/// display refreshes at, so the waveform moves at every refresh rather than every few.
const SMOOTH_FRAME: f64 = 1.0 / 60.0;

/// **Lines across clear cells** — #529: a marker's cells with nothing behind its lines, for a
/// waveform placed below them to show through.
pub fn lines_alone(cells: usize, height: usize, cell: Cell, lines: &[waveform::Line]) -> Picture {
    let width = cells * cell.across;
    let mut rgba = vec![0u8; width * height * 4];
    waveform::ink_across(&mut rgba, width, cell, height, lines);
    Picture {
        width,
        height,
        rgba,
        columns: cells,
        rows: height / cell.down.max(1),
    }
}

/// **A marker's cells** (#640): the screen columns `from` to `to`, and each line in them — its
/// pixel on the screen, and whether it is the playhead, which is drawn over the ghost.
struct Marker {
    from: usize,
    to: usize,
    lines: Vec<(usize, waveform::Line, bool)>,
}

/// **Several cells of the screen with lines through them** — #640: each column cut from the
/// page it is a column of, side by side, and `lines` inked across the whole, so a capped line's
/// caps reach the cells either side of its own.
pub fn cells_of(columns: &[(&Picture, usize)], cell: Cell, lines: &[waveform::Line]) -> Picture {
    let height = columns.first().map_or(0, |(page, _)| page.height);
    let width = columns.len() * cell.across;
    let mut rgba = vec![0u8; width * height * 4];
    for (i, (page, column)) in columns.iter().enumerate() {
        for y in 0..height.min(page.height) {
            let from = (y * page.width + column * cell.across) * 4;
            let to = (y * width + i * cell.across) * 4;
            rgba[to..to + cell.across * 4]
                .copy_from_slice(&page.rgba[from..from + cell.across * 4]);
        }
    }
    waveform::ink_across(&mut rgba, width, cell, height, lines);
    Picture {
        width,
        height,
        rgba,
        columns: columns.len(),
        rows: columns.first().map_or(0, |(page, _)| page.rows),
    }
}

/// **The focused target's loop** (#578): the ghost's own while the ghost is focused, else the
/// deck's — the loop the keys change is the loop that is drawn.
fn target_loop(d: &Deck, focus: Focus) -> Option<crate::audio::mixing::Loop> {
    if focus.ghost() {
        d.ghost_loop
    } else {
        d.looped
    }
}

/// **The editor, in `area`** — #544, on the focused target's deck.
pub(super) fn draw(frame: &mut Frame, area: Rect, ui: &Ui, ctx: &Context<'_>, mixing: &Mixing) {
    let theme = &ui.theme;
    let focus = mixing.focus;
    let deck = focus.deck();
    let d = mixing.decks[deck.index()];
    let name = ui.deck_names[deck.index()]
        .as_ref()
        .map(|(_, name)| format!(" — {name}"))
        .unwrap_or_default();
    let title = format!("{}{name}", title_of(focus));
    let block = pane_block(theme, &title, true);
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let dim = theme.get(theme::Role::StatusDim);
    let detail = ctx.player.and_then(|p| p.deck_detail(deck));
    let (Some(length), Some(detail)) = (d.length, detail) else {
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(
                format!("  nothing on deck {}", deck.label()),
                dim,
            ))),
            inner,
        );
        return;
    };
    if inner.height < ROWS_BELOW + 3 || inner.width < 12 {
        return;
    }
    let [ruler_place, wave_place, map_place, rows_place] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Min(2),
        Constraint::Length(MAP_ROWS),
        Constraint::Length(ROWS_BELOW),
    ])
    .areas(inner);
    let columns = usize::from(wave_place.width.saturating_sub(2));
    let rows = usize::from(wave_place.height);
    // **The page the target is on** — the ghost's when it is focused, the deck's otherwise.
    let at = d.at.unwrap_or(0.0);
    let target = if focus.ghost() {
        d.ghost.unwrap_or(at)
    } else {
        at
    };
    let zoom = ui.editor_zoom.get();
    let window = Window::of(
        d.grid.as_ref(),
        d.phrase,
        &d.phrase_starts,
        target,
        zoom,
        length,
    );
    let across = if ui.graphics {
        columns * ui.cell.across
    } else {
        columns
    };
    // **What the screen shows** (#548): the target's page, or — scrolling — a page's length
    // with the target at its middle, moved a whole column at a time so every screen column is
    // one column of a page already drawn.
    let column_seconds = window.length / columns.max(1) as f64;
    let scrolling = ui.editor_follow.get() == Follow::Scroll && zoom != Zoom::Whole;
    let moving = if focus.ghost() {
        d.ghost_playing
    } else {
        d.playing
    };
    // **Smooth, a pixel at a time** (#529): scrolling under a moving target the pages are placed
    // directly and cropped to where the screen is to the pixel, so the waveform glides under a
    // playhead held still — rather than stepping a whole column, nine times a second at a phrase
    // a page. Not under anything floating over the view: a direct placement is below the text,
    // and a menu's blank cells would show it through, so then the columns step as before.
    let covered =
        ui.picker.is_some() || ui.help.is_some() || ui.prompt.is_some() || !ui.pending.is_empty();
    let smooth = ui.graphics && scrolling && moving && !covered;
    let screen = if smooth {
        Window {
            start: target - window.length / 2.0,
            length: window.length,
        }
    } else if scrolling {
        let left = target - window.length / 2.0;
        let origin = window.start;
        Window {
            start: origin + ((left - origin) / column_seconds).round() * column_seconds,
            length: window.length,
        }
    } else {
        window
    };
    // **When the screen next steps** (#569), scrolling under a moving target: at each half
    // column, where the rounding above turns over — or, smooth, at the next frame.
    if smooth {
        ui.step_in(SMOOTH_FRAME);
    } else if scrolling && moving {
        let v = (target - window.length / 2.0 - window.start) / column_seconds;
        let next = (v + 0.5).floor() + 0.5;
        ui.step_in((next - v) * column_seconds / d.rate.max(0.01));
    }
    let rgb = |role: theme::Role| super::theme::rgb_of(theme.get(role).fg);
    let edge = |role: theme::Role| {
        theme
            .get(role)
            .bg
            .map_or(super::theme::BASE, |bg| super::theme::rgb_of(Some(bg)))
    };
    let ink = Ink {
        wave: rgb(theme::Role::Waveform),
        // A beat's tick: half way from the base to the bar's colour, quieter than a bar.
        beat: super::theme::rgb_of(Some(super::theme::mix(
            super::theme::BASE,
            rgb(theme::Role::StatusDim),
            0.5,
        ))),
        bar: rgb(theme::Role::StatusDim),
        phrase: rgb(theme::Role::StatusText),
        cue: rgb(theme::Role::BadgeTransport),
        mark: rgb(theme::Role::StatusPlaying),
        select: theme
            .get(theme::Role::SelectionFocused)
            .bg
            .map_or(super::theme::BASE, |bg| super::theme::rgb_of(Some(bg))),
        loop_ground: super::theme::rgb_of(Some(super::theme::mix(
            super::theme::BASE,
            rgb(theme::Role::Loop),
            0.22,
        ))),
        ground: super::mixer::ground(theme),
        loop_on: rgb(theme::Role::Loop),
        loop_off: super::theme::rgb_of(Some(super::theme::mix(
            super::theme::BASE,
            rgb(theme::Role::Loop),
            0.5,
        ))),
    };
    // **Visual mode's stretch**, on the target it was begun on (#537): from where `v` was
    // pressed to where the target is now, whichever way round.
    let selection = ui
        .visual
        // **On the deck it was begun on, deck or ghost** (#578): on a playing deck `v` is pressed
        // on the deck and the first motion moves the focus to its ghost, which the selection
        // follows.
        .filter(|(on, _)| on.deck() == focus.deck())
        .map(|(_, anchor)| (anchor.min(target), anchor.max(target)));
    let page_of = |window: Window| Page {
        window,
        grid: d.grid,
        phrase: d.phrase,
        phrase_starts: d.phrase_starts,
        cue: d.cue,
        marks: d.marks,
        selection,
        looped: target_loop(&d, focus).map(|l| (l.from, l.to, l.on)),
        columns,
        rows,
        cell: ui.cell,
        ink,
    };
    // **The peaks across a window, a pixel each** (#545): the engine's, from its fine
    // overview, or the detail's where nothing answers — one rule either way, and kept by what
    // was asked so a page drawn frame after frame is asked for once.
    let peaks_of = |window: Window| -> crate::audio::deck::Overview {
        let (from, to) = (window.start, window.start + window.length);
        let asked = Asked {
            deck: deck.index(),
            from,
            to,
            across,
            length,
        };
        if let Some((_, peaks)) = ui.editor_peaks.borrow().iter().find(|(a, _)| *a == asked) {
            return peaks.clone();
        }
        let peaks = ctx
            .player
            .and_then(|p| p.deck_peaks(deck, from, to, across))
            .filter(|peaks| peaks.len() == across)
            .unwrap_or_else(|| {
                crate::audio::window_peaks(&detail, DETAIL_PER_SECOND, from, to, across)
            });
        let mut held = ui.editor_peaks.borrow_mut();
        held.insert(0, (asked, peaks.clone()));
        held.truncate(3);
        peaks
    };

    let mut lines: Vec<Line<'static>> = Vec::with_capacity(rows);
    if ui.graphics {
        use super::graphics::{id_color, placeholder_cells};
        // **Which page each screen column is a column of**: one page, or two side by side.
        let first = ((screen.start - window.start) / window.length).floor();
        let offset = (((screen.start - window.start) - first * window.length) / column_seconds)
            .round() as usize;
        let page_at = |k: f64| Window {
            start: window.start + k * window.length,
            length: window.length,
        };
        let shown: Vec<(f64, usize)> = (0..columns)
            .map(|c| {
                let at = offset + c;
                if at < columns {
                    (first, at)
                } else {
                    (first + 1.0, at - columns)
                }
            })
            .collect();
        // Each page shown, drawn once and kept: its key, its picture, its id.
        let mut drawn: Vec<(f64, u64, Picture, u32)> = Vec::with_capacity(2);
        for k in [first, first + 1.0] {
            // Smooth, both pages are placed whatever the columns name: the right one's first
            // pixels show before a whole column of it would.
            if !smooth && !shown.iter().any(|(page, _)| *page == k) {
                continue;
            }
            let page = page_of(page_at(k));
            let peaks = peaks_of(page.window);
            let key = page.key(&peaks);
            let picture = {
                let mut cached = ui.editor_page.borrow_mut();
                match cached.iter().find(|(held, _)| *held == key) {
                    Some((_, p)) => p.clone(),
                    None => {
                        let p = page.picture(&peaks);
                        cached.insert(0, (key, p.clone()));
                        cached.truncate(3);
                        p
                    }
                }
            };
            // **By the page's place in the track**, not its place on the screen: a page keeps
            // its id as the screen scrolls past it, so crossing into the next is not a resend.
            let place = (page.window.start / page.window.length).round() as i64;
            let id = if place.rem_euclid(2) == 0 {
                PAGE_ID
            } else {
                PAGE_ID + 3
            };
            // Smooth, the placed copy is sent instead (#529); stepping, this one.
            if !smooth {
                ui.pictures.borrow_mut().want(id, key, || picture.clone());
            }
            drawn.push((k, key, picture, id));
        }
        // The moving lines: the ghost under, the playhead over, sharing a cell when they meet.
        // **Scrolling, the target holds still in the middle** (#567): the screen moves a whole
        // column at a time, so the target is up to half a column either side of the middle;
        // drawn at its own pixel it crept across the middle cell and snapped back at every step,
        // which reads as a pulse. Every line moves by the target's offset, so the target is the
        // middle and anything else is where it is against it.
        let drift = if scrolling && !smooth {
            screen
                .pixel(target, across)
                .map_or(0, |x| x as i64 - (across / 2) as i64)
        } else {
            0
        };
        let screen_px = |t: f64| {
            let x = screen.pixel(t, across)? as i64 - drift;
            (x >= 0 && (x as usize) < across).then_some(x as usize)
        };
        let line_of = |role: theme::Role| waveform::Line {
            pixel: 0,
            line: rgb(role),
            edge: edge(role),
            cap: true,
        };
        // **Each marker three cells wide** (#640), its own and one either side, so its caps are
        // wide enough to find and never cut at a cell's edge; markers whose cells overlap share
        // one picture. **Each picture keeps its own id** (#578): the playhead's `PAGE_ID + 1`,
        // the ghost's `+ 2`, one picture for both where they meet — handed out left to right, the
        // two swapped whenever a looping ghost passed the playhead, a flicker.
        let mut marks: Vec<(usize, waveform::Line, bool)> = Vec::with_capacity(2);
        if let Some(x) = d.ghost.and_then(screen_px) {
            marks.push((x, line_of(theme::Role::Ghost), false));
        }
        if let Some(x) = screen_px(at) {
            marks.push((x, line_of(theme::Role::Playhead), true));
        }
        // Drawn in that order, the playhead over the ghost; grouped by where they are.
        let mut groups: Vec<Marker> = Vec::new();
        let mut order: Vec<usize> = (0..marks.len()).collect();
        order.sort_by_key(|i| marks[*i].0);
        for i in order {
            let (x, line, head) = marks[i];
            let column = x / ui.cell.across;
            let (from, to) = (column.saturating_sub(1), (column + 1).min(columns - 1));
            match groups.last_mut() {
                Some(group) if from <= group.to => {
                    group.to = group.to.max(to);
                    group.lines.push((x, line, head));
                }
                _ => groups.push(Marker {
                    from,
                    to,
                    lines: vec![(x, line, head)],
                }),
            }
        }
        let mut overrides: Vec<(usize, u32, usize)> = Vec::with_capacity(6);
        {
            let mut pictures = ui.pictures.borrow_mut();
            for Marker { from, to, lines } in &groups {
                let id = if lines.iter().any(|(.., head)| *head) {
                    PAGE_ID + 1
                } else {
                    PAGE_ID + 2
                };
                let mut parts: Vec<(&Picture, usize)> = Vec::with_capacity(3);
                let mut hasher = std::collections::hash_map::DefaultHasher::new();
                smooth.hash(&mut hasher);
                for &(k, page_column) in &shown[*from..=*to] {
                    let Some((_, key, picture, _)) = drawn.iter().find(|(p, ..)| *p == k) else {
                        continue;
                    };
                    (key, page_column).hash(&mut hasher);
                    parts.push((picture, page_column));
                }
                if parts.len() != to - from + 1 {
                    continue;
                }
                // The ghost first, the playhead over it, each at its pixel in this picture.
                let mut inked: Vec<(waveform::Line, bool)> = lines
                    .iter()
                    .map(|(x, line, head)| {
                        let at = x - from * ui.cell.across;
                        (waveform::Line { pixel: at, ..*line }, *head)
                    })
                    .collect();
                inked.sort_by_key(|(_, head)| *head);
                let inked: Vec<waveform::Line> = inked.into_iter().map(|(l, _)| l).collect();
                inked.hash(&mut hasher);
                // **Smooth, only the lines** (#529): clear around them, so the waveform placed
                // below shows through and glides while they hold still.
                pictures.want(id, hasher.finish(), || {
                    if smooth {
                        lines_alone(to - from + 1, rows * ui.cell.down, ui.cell, &inked)
                    } else {
                        cells_of(&parts, ui.cell, &inked)
                    }
                });
                for c in *from..=*to {
                    overrides.push((c, id, c - from));
                }
            }
            // **The two pages, placed to the pixel** (#529): the left cropped from where the
            // screen starts in it, the right from its first pixel, where the left one ends.
            if smooth {
                let cell = ui.cell.across;
                let (width, height) = (columns * cell, rows * ui.cell.down);
                let (cut, seam) = split(
                    (screen.start - page_at(first).start) / window.length,
                    width,
                    cell,
                );
                let origin = wave_place.x + 1;
                // Each page, and its ruler on the row above cut the same way (#529).
                let ruler_ink = rgb(theme::Role::StatusDim);
                let mut place = |k: f64, column: u16, offset: u16, crop_x: usize, crop_w: usize| {
                    // The placed copy, even and odd as the pages are, sent here.
                    let Some((_, key, picture, page)) = drawn.iter().find(|(p, ..)| *p == k) else {
                        return;
                    };
                    let even = *page == PAGE_ID;
                    let id = if even { SMOOTH_ID } else { SMOOTH_ID + 1 };
                    pictures.want(id, *key, || picture.clone());
                    pictures.place(crate::ui::graphics::Placement {
                        id,
                        column,
                        row: wave_place.y,
                        offset,
                        crop_x: crop_x as u32,
                        crop_w: crop_w as u32,
                        crop_h: height as u32,
                    });
                    let ruler = if even { RULER_ID } else { RULER_ID + 1 };
                    let window = page_at(k);
                    let mut h = std::collections::hash_map::DefaultHasher::new();
                    (window.start.to_bits(), window.length.to_bits(), d.grid).hash(&mut h);
                    (columns, ui.cell, ruler_ink).hash(&mut h);
                    pictures.want(ruler, h.finish(), || {
                        ruler_picture(window, d.grid, columns, ui.cell, ruler_ink)
                    });
                    pictures.place(crate::ui::graphics::Placement {
                        id: ruler,
                        column,
                        row: ruler_place.y,
                        offset,
                        crop_x: crop_x as u32,
                        crop_w: crop_w as u32,
                        crop_h: ui.cell.down as u32,
                    });
                };
                place(first, origin, 0, cut, width - cut);
                if let Some((column, offset)) = seam {
                    place(first + 1.0, origin + column as u16, offset as u16, 0, cut);
                }
            }
        }
        // **Smooth, the cells are blank** (#529) but for the lines' own: the pages are placed
        // below the text, and a placeholder over them would cover what they show.
        if smooth {
            for row in 0..rows {
                let mut spans = vec![Span::raw(" ")];
                let mut blank = 0;
                for c in 0..columns {
                    match overrides.iter().find(|(at, ..)| *at == c) {
                        Some((_, id, within)) => {
                            if blank > 0 {
                                spans.push(Span::raw(" ".repeat(blank)));
                                blank = 0;
                            }
                            spans.push(Span::styled(
                                placeholder_cells(row, *within..*within + 1),
                                Style::new().fg(id_color(*id)),
                            ));
                        }
                        None => blank += 1,
                    }
                }
                if blank > 0 {
                    spans.push(Span::raw(" ".repeat(blank)));
                }
                lines.push(Line::from(spans));
            }
        }
        // **Runs of one image's columns, as text**: a page's placeholders name its own columns,
        // so a screen that scrolls only renames them.
        for row in (0..rows).filter(|_| !smooth) {
            let mut spans = vec![Span::raw(" ")];
            let mut c = 0;
            while c < columns {
                if let Some((_, id, within)) = overrides.iter().find(|(at, ..)| *at == c) {
                    spans.push(Span::styled(
                        placeholder_cells(row, *within..*within + 1),
                        Style::new().fg(id_color(*id)),
                    ));
                    c += 1;
                    continue;
                }
                let (k, from) = shown[c];
                let mut until = c + 1;
                while until < columns
                    && shown[until].0 == k
                    && !overrides.iter().any(|(at, ..)| *at == until)
                {
                    until += 1;
                }
                let id = drawn
                    .iter()
                    .find(|(p, ..)| *p == k)
                    .map_or(PAGE_ID, |(.., id)| *id);
                // **Under something floating, every cell says where it is**: a run names its
                // column only in its first cell (#567) and the terminal takes the rest from the
                // cell to its left — which a picker over the middle of the row replaces, and the
                // rest of the waveform drew from the wrong place (seen: everything right of the
                // picker's edge without its waveform). Spelled out only while covered.
                if covered {
                    for at in from..from + (until - c) {
                        spans.push(Span::styled(
                            placeholder_cells(row, at..at + 1),
                            Style::new().fg(id_color(id)),
                        ));
                    }
                } else {
                    spans.push(Span::styled(
                        placeholder_cells(row, from..from + (until - c)),
                        Style::new().fg(id_color(id)),
                    ));
                }
                c = until;
            }
            lines.push(Line::from(spans));
        }
    } else {
        let peaks = peaks_of(screen);
        let head = screen.pixel(at, across);
        let ghost = d.ghost.and_then(|g| screen.pixel(g, across));
        lines = text_page(&peaks, rows, theme, head, ghost);
    }
    let page = page_of(screen);
    // **Smooth, the ruler is the placed one** (#529), drawn in pixels below a blank row.
    let ruler_line = if smooth {
        Line::from(" ".repeat(columns + 1))
    } else {
        ruler(&page, columns, theme)
    };
    frame.render_widget(Paragraph::new(ruler_line), ruler_place);
    frame.render_widget(Paragraph::new(lines), wave_place);
    // **The whole track under it, the page lit on it** (#547): where you are, at a glance.
    if let Some(whole) = ctx.player.and_then(|p| p.deck_overview(deck)) {
        // **The lit stretch to whole cells of the map** (#548): scrolling moves the screen a
        // column at a time, and a lit edge moving a pixel would send the map again each time.
        let cells = columns.max(1) as f64;
        let map = Map {
            from: (screen.start / length * cells).floor() / cells,
            to: ((screen.start + screen.length) / length * cells).ceil() / cells,
            columns,
            cell: ui.cell,
            dim: super::theme::rgb_of(Some(super::theme::mix(
                super::theme::BASE,
                rgb(theme::Role::Waveform),
                0.35,
            ))),
            lit: rgb(theme::Role::Waveform),
            looped: target_loop(&d, focus)
                .filter(|l| l.on)
                .map(|l| (l.from / length, l.to / length)),
            loop_ink: rgb(theme::Role::Loop),
            grid: d.grid,
            phrase: d.phrase,
            phrase_starts: d.phrase_starts,
            length,
            runway: super::mixer::runway(&d, columns),
            ground: super::mixer::ground(theme),
        };
        let head = (at / length).clamp(0.0, 1.0);
        frame.render_widget(
            Paragraph::new(map_lines(
                ui,
                &map,
                &whole,
                head,
                rgb(theme::Role::Playhead),
                edge(theme::Role::Playhead),
                theme,
            )),
            map_place,
        );
    }
    frame.render_widget(
        Paragraph::new(readouts(
            &d,
            focus,
            window,
            ui.editor_zoom.get(),
            scrolling,
            selection,
            length,
            theme,
        )),
        rows_place,
    );
}

/// **The whole track, small, with the page lit on it** — #547: the overview in a dim colour,
/// the stretch the editor shows (`from` to `to`, fractions of the track) in the waveform's own.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Map {
    pub from: f64,
    pub to: f64,
    pub columns: usize,
    pub cell: Cell,
    pub dim: [u8; 3],
    pub lit: [u8; 3],
    /// **The loop's stretch, as fractions of the track, while it is on** (#576), and its colour.
    pub looped: Option<(f64, f64)>,
    pub loop_ink: [u8; 3],
    /// **Every other phrase, and the runway** (#625): the deck's grid and phrase to band the
    /// track by, its length, and the playhead's cell to the out, in seconds.
    pub grid: Option<Grid>,
    pub phrase: u8,
    pub phrase_starts: gmuse_ids::phrasing::Starts,
    pub length: f64,
    pub runway: Option<(f64, f64)>,
    pub ground: waveform::Ground,
}

impl Map {
    pub fn key(&self, overview: &[u8]) -> u64 {
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        (overview, self.from.to_bits(), self.to.to_bits()).hash(&mut hasher);
        (self.columns, self.cell, self.dim, self.lit).hash(&mut hasher);
        (
            self.looped.map(|(a, b)| (a.to_bits(), b.to_bits())),
            self.loop_ink,
        )
            .hash(&mut hasher);
        (self.grid, self.phrase, self.length.to_bits(), self.ground).hash(&mut hasher);
        for at in &self.phrase_starts {
            at.map(f32::to_bits).hash(&mut hasher);
        }
        self.runway
            .map(|(a, b)| (a.to_bits(), b.to_bits()))
            .hash(&mut hasher);
        hasher.finish()
    }

    /// **In pixels**: the overview mirrored about its middle, lit across the page.
    pub fn picture(&self, overview: &[u8]) -> Picture {
        let rows = usize::from(MAP_ROWS);
        let mut picture = waveform::picture(overview, self.columns, rows, self.cell, self.dim);
        let width = picture.width;
        let lit = (self.from * width as f64).floor().max(0.0) as usize
            ..((self.to * width as f64).ceil().max(0.0) as usize).min(width);
        for y in 0..picture.height {
            for x in lit.clone() {
                let at = (y * width + x) * 4;
                if picture.rgba[at + 3] > 0 {
                    picture.rgba[at..at + 3].copy_from_slice(&self.lit);
                }
            }
        }
        // **The loop in its own colour** (#576), over the lit page: where in the track it goes
        // round, at a glance — at least a pixel, so a short loop on a long track still shows.
        if let Some((from, to)) = self.looped {
            let start = (from * width as f64).floor().max(0.0) as usize;
            let end = ((to * width as f64).ceil() as usize)
                .max(start + 1)
                .min(width);
            for y in 0..picture.height {
                for x in start..end {
                    let at = (y * width + x) * 4;
                    if picture.rgba[at + 3] > 0 {
                        picture.rgba[at..at + 3].copy_from_slice(&self.loop_ink);
                    }
                }
            }
        }
        let height = picture.height;
        waveform::paint_ground(
            &mut picture.rgba,
            width,
            height,
            0.0,
            self.length,
            &waveform::phrase_bands(
                self.grid.as_ref(),
                self.phrase,
                &self.phrase_starts,
                0.0,
                self.length,
            ),
            self.runway,
            self.ground,
        );
        picture
    }
}

/// **The map's rows**: its picture with the playhead's cell cut from it, or in text the page's
/// columns lit and the playhead `┃`.
fn map_lines(
    ui: &Ui,
    map: &Map,
    overview: &[u8],
    head: f64,
    line: [u8; 3],
    edge: [u8; 3],
    theme: &theme::Theme,
) -> Vec<Line<'static>> {
    let rows = usize::from(MAP_ROWS);
    if ui.graphics {
        use super::graphics::{id_color, placeholder_cells};
        let key = map.key(overview);
        let picture = {
            let mut cached = ui.editor_map.borrow_mut();
            if cached.as_ref().is_none_or(|(k, _)| *k != key) {
                *cached = Some((key, map.picture(overview)));
            }
            cached
                .as_ref()
                .map(|(_, p)| p.clone())
                .unwrap_or_else(|| map.picture(overview))
        };
        let width = picture.width;
        let x = ((head * width as f64) as usize).min(width.saturating_sub(1));
        let (column, pixel) = (x / map.cell.across, x % map.cell.across);
        let marks = [waveform::Line {
            pixel,
            line,
            edge,
            cap: false,
        }];
        let mut pictures = ui.pictures.borrow_mut();
        pictures.want(MAP_ID, key, || picture.clone());
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        (key, column, pixel).hash(&mut hasher);
        pictures.want(MAP_ID + 1, hasher.finish(), || {
            cell_of(&picture, map.cell, column, &marks)
        });
        (0..rows)
            .map(|row| {
                Line::from(vec![
                    Span::raw(" "),
                    Span::styled(
                        placeholder_cells(row, 0..column),
                        Style::new().fg(id_color(MAP_ID)),
                    ),
                    Span::styled(
                        placeholder_cells(row, 0..1),
                        Style::new().fg(id_color(MAP_ID + 1)),
                    ),
                    Span::styled(
                        placeholder_cells(row, column + 1..map.columns),
                        Style::new().fg(id_color(MAP_ID)),
                    ),
                ])
            })
            .collect()
    } else {
        let dim = theme.get(theme::Role::StatusDim);
        let lit = theme.get(theme::Role::Waveform);
        let playhead = theme.get(theme::Role::Playhead);
        let text = waveform::text(overview, map.columns, rows);
        let head = ((head * map.columns as f64) as usize).min(map.columns.saturating_sub(1));
        text.into_iter()
            .map(|row| {
                let mut spans = vec![Span::raw(" ")];
                for (c, glyph) in row.chars().enumerate() {
                    let at = (c as f64 + 0.5) / map.columns as f64;
                    let (glyph, style) = if c == head {
                        ('┃', playhead)
                    } else if at >= map.from && at < map.to {
                        (glyph, lit)
                    } else {
                        (glyph, dim)
                    };
                    spans.push(Span::styled(glyph.to_string(), style));
                }
                Line::from(spans)
            })
            .collect()
    }
}

/// `deck a ◆`, `deck a ◆ ghost` — the target, as the strips' titles say it (#516).
fn title_of(focus: Focus) -> String {
    if focus.ghost() {
        format!("deck {} ◆ ghost", focus.deck().label())
    } else {
        format!("deck {} ◆", focus.deck().label())
    }
}

/// **The ruler**: each bar's number over its downbeat, as the beat line counts them (#450), or
/// the time every four seconds with no grid.
///
/// **Never two labels touching** (#633): zoomed out, a bar is narrower than its number, and
/// labelling every bar that fitted ran them together — `232425`. So a label is put only with a
/// blank before it, and the bars labelled are every [`label_step`]th — 1, 2, 4, 8 … — counted from
/// the first, so they stay evenly spaced, and at 8 they are the phrases' first bars.
fn ruler(page: &Page, columns: usize, theme: &theme::Theme) -> Line<'static> {
    let mut row = vec![' '; columns + 2];
    let mut put = |at: f64, label: String| {
        if let Some(x) = page.window.pixel(at, columns) {
            let x = x + 1;
            let width = label.chars().count();
            if width + x <= row.len() && row[x - 1..x + width].iter().all(|c| *c == ' ') {
                for (i, c) in label.chars().enumerate() {
                    row[x + i] = c;
                }
            }
        }
    };
    let per_second = columns as f64 / page.window.length.max(f64::MIN_POSITIVE);
    match page.grid {
        Some(grid) => {
            let phase = f64::from(grid.bar_phase);
            let first = ((grid.beats_at(page.window.start) - phase) / 4.0).ceil() as i64;
            let last = ((grid.beats_at(page.window.start + page.window.length) - phase) / 4.0)
                .floor() as i64;
            let widest = format!("{}", last.max(first) + 1).len();
            let step = label_step(4.0 * grid.period() * per_second, widest);
            for bar in first..=last {
                if bar.rem_euclid(step) != 0 {
                    continue;
                }
                let at = grid.beat_seconds(bar as f64 * 4.0 + phase);
                put(at, format!("{}", bar + 1));
            }
        }
        None => {
            let widest = super::mixer::signed_clock(page.window.start + page.window.length)
                .chars()
                .count();
            let every = 4.0 * label_step(4.0 * per_second, widest) as f64;
            let mut at = (page.window.start / every).ceil() * every;
            while at < page.window.start + page.window.length {
                put(at, super::mixer::signed_clock(at));
                at += every;
            }
        }
    }
    Line::from(Span::styled(
        row.into_iter().collect::<String>(),
        theme.get(theme::Role::StatusDim),
    ))
}

/// **How many of a ruler's units to a label** (#633): the least power of two — 1, 2, 4, 8 … —
/// whose stretch is as many columns as the widest label and the blank before it.
fn label_step(columns_per_unit: f64, widest: usize) -> i64 {
    let wanted = (widest + 1) as f64;
    let mut step = 1i64;
    while columns_per_unit * (step as f64) < wanted && step < 1 << 20 {
        step *= 2;
    }
    step
}

/// **In text**, for a terminal without images: a bar a column from the peaks, one a column, the
/// playhead `┃` and the ghost `│` on their columns.
fn text_page(
    peaks: &[u8],
    rows: usize,
    theme: &theme::Theme,
    head: Option<usize>,
    ghost: Option<usize>,
) -> Vec<Line<'static>> {
    const EIGHTHS: [char; 9] = [' ', '▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];
    let heights: Vec<usize> = peaks
        .iter()
        .map(|p| (f32::from(*p) / 255.0 * (rows * 8) as f32).round() as usize)
        .collect();
    let wave = theme.get(theme::Role::Waveform);
    let playhead = theme.get(theme::Role::Playhead);
    let ghostly = theme.get(theme::Role::Ghost);
    (0..rows)
        .rev()
        .map(|row| {
            let mut spans = vec![Span::raw(" ")];
            for (c, h) in heights.iter().enumerate() {
                let (glyph, style) = if Some(c) == head {
                    ('┃', playhead)
                } else if Some(c) == ghost {
                    ('│', ghostly)
                } else {
                    (EIGHTHS[h.saturating_sub(row * 8).min(8)], wave)
                };
                spans.push(Span::styled(glyph.to_string(), style));
            }
            Line::from(spans)
        })
        .collect()
}

/// **The rows under it**: where the deck is and its grid; the ghost, the cue and the hot cues;
/// the page and the keys.
#[allow(clippy::too_many_arguments)]
fn readouts(
    d: &Deck,
    focus: Focus,
    window: Window,
    zoom: Zoom,
    scrolling: bool,
    selection: Option<(f64, f64)>,
    length: f64,
    theme: &theme::Theme,
) -> Vec<Line<'static>> {
    let text = theme.get(theme::Role::StatusText);
    let dim = theme.get(theme::Role::StatusDim);
    let clock = super::mixer::signed_clock;
    let at = d.at.unwrap_or(0.0);
    let mut first = vec![Span::styled(
        format!(
            "  {} {} / {}",
            if d.playing { "▶" } else { "⏸" },
            clock(at),
            clock(length)
        ),
        text,
    )];
    if let Some(grid) = d.grid {
        let (beat, _) = super::mixer::in_bar(&grid, at);
        first.push(Span::styled(
            format!(
                "   bar {}.{}/{}   {:.1} bpm   phrase {}",
                super::mixer::in_bar(&grid, at).1,
                beat + 1,
                super::mixer::in_bar(&grid, length).1,
                grid.bpm() * d.rate,
                super::mixer::phrase_at(&grid, at, d.phrase, &d.phrase_starts)
            ),
            dim,
        ));
    } else {
        first.push(Span::styled("   no beat grid", dim));
    }
    // **The distance to the mix out or the end** (#621), as the mixer's beat line says it.
    if let Some(out) = super::mixer::to_out(d) {
        first.push(Span::styled(format!("   {out}"), text));
    }
    let ghost = match d.ghost {
        Some(g) => format!(
            "  ghost {} {}{}",
            if d.ghost_playing { "▶" } else { "⏸" },
            clock(g),
            super::mixer::ghost_reach(d)
                .map(|reach| format!("  {reach}"))
                .unwrap_or_default()
        ),
        None => "  no ghost".into(),
    };
    let marks: String = d
        .marks
        .iter()
        .enumerate()
        .filter_map(|(i, at)| {
            at.map(|at| format!("  {} {}", char::from(b'a' + i as u8), clock(f64::from(at))))
        })
        .collect();
    // **Visual mode says what it has**: its stretch, and in bars where there is a grid (#537).
    let selected = selection.map(|(from, to)| {
        let bars = d
            .grid
            .map(|grid| format!(", {:.2} bars", (to - from) / (4.0 * grid.period())))
            .unwrap_or_default();
        format!(
            "  visual {} – {}{bars} — L loops it   ",
            clock(from),
            clock(to)
        )
    });
    // **And the loop** (#576): its stretch and its length in bars, or that it is kept, off.
    let looped = target_loop(d, focus)
        .filter(|_| selection.is_none())
        .map(|l| {
            let bars = d
                .grid
                .map(|grid| format!(" · {:.2} bars", (l.to - l.from) / (4.0 * grid.period())))
                .unwrap_or_default();
            format!(
                "  loop{} {} – {}{bars}   ",
                if l.on { "" } else { " off" },
                clock(l.from),
                clock(l.to)
            )
        });
    let loop_style = if target_loop(d, focus).is_some_and(|l| l.on) {
        theme.get(theme::Role::Loop)
    } else {
        dim
    };
    let second = Line::from(vec![
        Span::styled(selected.unwrap_or_default(), text),
        Span::styled(looped.unwrap_or_default(), loop_style),
        Span::styled(ghost, text),
        Span::styled(format!("   cue {}", clock(d.cue)), dim),
        Span::styled(
            if marks.is_empty() {
                String::new()
            } else {
                format!("   hot cues{marks}")
            },
            dim,
        ),
    ]);
    let pages = (length / window.length).ceil().max(1.0) as usize;
    let page = ((window.start.max(0.0) / window.length).floor() as usize + 1).min(pages);
    let place = if scrolling {
        "centred".to_string()
    } else {
        format!("page {page} of {pages}")
    };
    let third = Line::from(Span::styled(
        format!(
            "  {place}, {}   {}   zi zo zoom · zz centre · tab the next · h l a beat · k j a bar · {{ }} a phrase",
            zoom.label(window.length),
            if focus.ghost() {
                "on the ghost"
            } else {
                "on the deck"
            }
        ),
        dim,
    ));
    vec![Line::from(first), second, third]
}

#[cfg(test)]
mod tests {
    /// No phrase starts (#635): phrases from the first downbeat alone.
    const NO_STARTS: gmuse_ids::phrasing::Starts = [None; gmuse_ids::phrasing::MOST];

    use super::*;

    const GRID: Grid = Grid {
        bpm_milli: 120_000,
        first_beat_us: 0,
        bar_phase: 1,
        analyser: 1,
    };

    /// **A page is a phrase starting on a phrase's 1, and turns at the next** — E-2. At 120 a
    /// beat is half a second; with the 1 on beat 1 an eight-bar phrase starts at 0.5 s and is
    /// 16 s long, so 10 s is on the page from 0.5 s, 16.4 s still is, and 16.5 s turns it.
    #[test]
    fn a_page_is_a_phrase_from_its_first_downbeat() {
        assert_eq!(
            Window::of(Some(&GRID), 8, &NO_STARTS, 10.0, Zoom::Phrase, 300.0),
            Window {
                start: 0.5,
                length: 16.0
            }
        );
        assert_eq!(
            Window::of(Some(&GRID), 8, &NO_STARTS, 16.4, Zoom::Phrase, 300.0).start,
            0.5
        );
        assert_eq!(
            Window::of(Some(&GRID), 8, &NO_STARTS, 16.5, Zoom::Phrase, 300.0).start,
            16.5,
            "the page turns"
        );
        assert_eq!(
            Window::of(Some(&GRID), 16, &NO_STARTS, 20.0, Zoom::Phrase, 300.0).length,
            32.0,
            "a phrase of sixteen"
        );
        assert_eq!(
            Window::of(Some(&GRID), 8, &NO_STARTS, 0.2, Zoom::Phrase, 300.0).start,
            -15.5,
            "the lead-in's page"
        );
        assert_eq!(
            Window::of(None, 8, &NO_STARTS, 37.0, Zoom::Phrase, 300.0),
            Window {
                start: 32.0,
                length: 16.0
            }
        );
    }

    /// **A marker's caps reach the cells either side of its own** — #640. Three 8-pixel cells
    /// cut from a blank page, a capped line at pixel 12 — the middle cell: the cap's top row is
    /// lit from the first cell well into the third, where one cell could only ever hold its own
    /// eight; half way down only the line and its rims. The columns come from the page they are
    /// cut from, so a cell of the page's own colour shows through where nothing is inked.
    #[test]
    fn a_markers_caps_reach_the_cells_either_side() {
        let cell = Cell::default();
        let mut page = Picture {
            width: 8 * cell.across,
            height: 32,
            rgba: vec![0u8; 8 * cell.across * 32 * 4],
            columns: 8,
            rows: 2,
        };
        // The page's column 5 painted, to be seen at the picture's right edge where uncapped.
        for y in 0..32 {
            let x = 5 * cell.across + cell.across - 1;
            page.rgba[(y * page.width + x) * 4..][..4].copy_from_slice(&[3, 3, 3, 255]);
        }
        let line = waveform::Line {
            pixel: 12,
            line: [9, 9, 9],
            edge: [5, 5, 5],
            cap: true,
        };
        let p = cells_of(&[(&page, 3), (&page, 4), (&page, 5)], cell, &[line]);
        assert_eq!((p.width, p.columns), (24, 3));
        let lit = |row: usize| {
            (0..p.width)
                .filter(|x| p.rgba[(row * p.width + x) * 4..][..3] == [9, 9, 9])
                .collect::<Vec<_>>()
        };
        let top = lit(0);
        assert!(
            top.first().is_some_and(|x| *x < 8) && top.last().is_some_and(|x| *x >= 16),
            "the cap does not reach either side: {top:?}"
        );
        assert!(
            lit(16).len() <= 3,
            "half way down is more than the line: {:?}",
            lit(16)
        );
        assert_eq!(
            p.rgba[(16 * p.width + 23) * 4..][..3],
            [3, 3, 3],
            "the third cell is not cut from the page's column 5"
        );
    }

    /// **The screen splits between two pages to the pixel** — #529. A page of 160 pixels in
    /// cells of 8: starting on the left page's first pixel the right page does not show; a
    /// quarter in, the left is cropped from pixel 40 and the right begins at pixel 120 — cell 15,
    /// its first pixel — and at 0.3 from pixel 48, the right at 112, cell 14 exactly; at 0.31,
    /// pixel 50, the right at 110, two pixels into cell 13. The instrument is the left crop and
    /// the right start always summing to the page.
    #[test]
    fn the_screen_splits_between_two_pages_to_the_pixel() {
        assert_eq!(split(0.0, 160, 8), (0, None));
        assert_eq!(split(0.25, 160, 8), (40, Some((15, 0))));
        assert_eq!(split(0.3, 160, 8), (48, Some((14, 0))));
        assert_eq!(split(0.31, 160, 8), (50, Some((13, 6))));
        for into in [0.1, 0.37, 0.5, 0.99] {
            let (cut, seam) = split(into, 160, 8);
            let (column, offset) = seam.expect("a right page");
            assert_eq!(
                column * 8 + offset + cut,
                160,
                "at {into} the two pages do not meet"
            );
        }
    }

    /// **The ruler's numbers are drawn at their bars, and across the seam** — #529. A page of
    /// 16 s at 120 in sixteen 8-pixel cells: a bar every 16 pixels, each number two pixels after
    /// its line. Bar 2 (2 s) has its `2` from pixel 18; nothing is lit between bars 1's and 2's
    /// numbers. A page starting at 18.5 s still draws bar 10's `10`, which began half a second
    /// before it, from its first pixel: so a number crossing the seam between two pages is whole.
    #[test]
    fn the_rulers_numbers_are_drawn_at_their_bars_and_across_the_seam() {
        let grid = Some(Grid {
            bpm_milli: 120_000,
            first_beat_us: 0,
            bar_phase: 0,
            analyser: 1,
        });
        let cell = Cell::default();
        let lit =
            |p: &Picture, x: usize| (0..p.height).any(|y| p.rgba[(y * p.width + x) * 4 + 3] > 0);
        let page = ruler_picture(
            Window {
                start: 0.0,
                length: 16.0,
            },
            grid,
            16,
            cell,
            [9, 9, 9],
        );
        assert_eq!((page.width, page.height), (128, 16));
        assert!(
            lit(&page, 18) || lit(&page, 19),
            "bar 2's number is not at its line"
        );
        assert!(
            !(10..16).any(|x| lit(&page, x)),
            "between bar 1's number and bar 2's is lit"
        );
        let after = ruler_picture(
            Window {
                start: 18.5,
                length: 16.0,
            },
            grid,
            16,
            cell,
            [9, 9, 9],
        );
        assert!(
            (0..4).any(|x| lit(&after, x)),
            "bar 10's number, begun before the page, is cut off"
        );
    }

    /// **The ruler never runs two bar numbers together** — #633. 64 bars across 160 columns, two
    /// and a half a bar — room for a two-digit number but not for the blank before it: every label has a blank before it, and the bars labelled are evenly
    /// spaced from bar 1. The instrument is a phrase's page, where every bar has room and every
    /// bar is labelled — so the spacing is the zoom's doing, not a ruler that labels little.
    #[test]
    fn the_ruler_never_runs_bar_numbers_together() {
        let theme = theme::Theme::default();
        let page = |start: f64, length: f64| Page {
            window: Window { start, length },
            grid: Some(GRID),
            phrase: 8,
            phrase_starts: NO_STARTS,
            cue: -1.0,
            marks: crate::audio::Marks::default(),
            selection: None,
            looped: None,
            columns: 160,
            rows: 2,
            cell: Cell::default(),
            ink: Ink {
                wave: [0; 3],
                beat: [0; 3],
                bar: [0; 3],
                phrase: [0; 3],
                cue: [0; 3],
                mark: [0; 3],
                select: [0; 3],
                loop_ground: [0; 3],
                loop_on: [0; 3],
                loop_off: [0; 3],
                ground: waveform::Ground {
                    band: [0; 3],
                    runway: [0; 3],
                    runway_band: [0; 3],
                },
            },
        };
        let labels = |p: &Page| -> (String, Vec<i64>) {
            let line = ruler(p, 160, &theme);
            let text: String = line.spans.iter().map(|s| s.content.as_ref()).collect();
            let numbers = text
                .split_whitespace()
                .map(|w| w.parse::<i64>().expect(w))
                .collect();
            (text, numbers)
        };
        // A phrase: eight bars, each with room.
        let (_, one) = labels(&page(0.5, 16.0));
        assert_eq!(
            one,
            (1..=8).collect::<Vec<_>>(),
            "a phrase's page skips bars"
        );
        // 64 bars: the numbers each stand alone, and step evenly.
        let (text, many) = labels(&page(0.5, 128.0));
        assert!(many.len() >= 8, "next to nothing labelled: {text:?}");
        assert!(
            many.iter().all(|n| *n <= 64),
            "a label ran into the next: {text:?}"
        );
        let gaps: Vec<i64> = many.windows(2).map(|w| w[1] - w[0]).collect();
        assert!(
            gaps.iter().all(|g| *g == gaps[0]),
            "labels not evenly spaced: {many:?}"
        );
        assert_eq!(many[0], 1, "not counted from bar 1: {many:?}");
    }

    /// **Zoomed out, every other phrase is shaded** — #625. 64 s across 128 pixels, a 1 on beat 1
    /// (0.5 s): phrase 2 runs 16.5–32.5 s, so 20 s (pixel 40, between bars) is shaded and 10 s
    /// (pixel 20, phrase 1) is not. The instrument is the bar line beside it, still the bar's.
    #[test]
    fn zoomed_out_every_other_phrase_is_shaded() {
        let ground = waveform::Ground {
            band: [13, 13, 13],
            runway: [14, 14, 14],
            runway_band: [15, 15, 15],
        };
        let ink = Ink {
            wave: [1, 1, 1],
            beat: [2, 2, 2],
            bar: [3, 3, 3],
            phrase: [4, 4, 4],
            cue: [5, 5, 5],
            mark: [6, 6, 6],
            select: [8, 8, 8],
            loop_ground: [10, 10, 10],
            loop_on: [11, 11, 11],
            loop_off: [12, 12, 12],
            ground,
        };
        let page = Page {
            window: Window {
                start: 0.0,
                length: 64.0,
            },
            grid: Some(GRID),
            phrase: 8,
            phrase_starts: NO_STARTS,
            cue: -1.0,
            marks: crate::audio::Marks::default(),
            selection: None,
            looped: None,
            columns: 16,
            rows: 2,
            cell: Cell::default(),
            ink,
        };
        let p = page.picture(&[0u8; 128]);
        let at = |x: usize| p.rgba[(16 * p.width + x) * 4..][..3].to_vec();
        assert_eq!(at(41), [3, 3, 3], "the bar at 20.5 s is not drawn");
        assert_eq!(at(40), [13, 13, 13], "phrase 2 is not shaded");
        assert_eq!(at(20), [0, 0, 0], "phrase 1 is shaded");
        // **A phrase start draws as a phrase's line** (#635): bar 4's 1 is 6.5 s, pixel 13 — a
        // bar's line with no start, the phrase's with one.
        assert_eq!(at(13), [3, 3, 3], "bar 4 without a start is not a bar");
        let started = Page {
            phrase_starts: gmuse_ids::phrasing::starts_of(&[6_500]),
            ..page
        };
        let p = started.picture(&[0u8; 128]);
        assert_eq!(
            p.rgba[(16 * p.width + 13) * 4..][..3].to_vec(),
            [4, 4, 4],
            "a phrase start is not drawn as a phrase's 1"
        );
        // A page of phrase 2 alone is not: all of it would be band.
        let one = Page {
            window: Window {
                start: 16.5,
                length: 16.0,
            },
            ..page
        };
        let p = one.picture(&[0u8; 128]);
        let at = |x: usize| p.rgba[(16 * p.width + x) * 4..][..3].to_vec();
        assert_ne!(at(10), [13, 13, 13], "a page of one phrase is all band");
    }

    /// **The map washes the runway** — #625: an out at 50 s of 100, the playhead's cell from 25
    /// s, over 32 pixels — pixels 8 to 15 — and nothing past it.
    #[test]
    fn the_map_washes_the_runway() {
        let map = Map {
            from: 0.0,
            to: 0.1,
            columns: 4,
            cell: Cell::default(),
            dim: [1, 1, 1],
            lit: [9, 9, 9],
            looped: None,
            loop_ink: [3, 3, 3],
            grid: None,
            phrase: 8,
            phrase_starts: NO_STARTS,
            length: 100.0,
            runway: Some((25.0, 50.0)),
            ground: waveform::Ground {
                band: [13, 13, 13],
                runway: [14, 14, 14],
                runway_band: [15, 15, 15],
            },
        };
        let p = map.picture(&[0u8; 512]);
        let at = |x: usize| p.rgba[(4 * p.width + x) * 4..][..3].to_vec();
        assert_eq!(at(10), [14, 14, 14], "the runway is not washed");
        assert_eq!(at(7), [0, 0, 0], "before the playhead's cell is washed");
        assert_eq!(at(20), [0, 0, 0], "past the out is washed");
    }

    /// **The grid is in the page where it falls, and the marks over the waveform.** A page of
    /// sixteen 8-pixel cells over 16 s from 0.5 s: a pixel is an eighth of a second, a beat four
    /// pixels — just enough to be drawn. The phrase at 0.5 s is column 0; the beat at 1.0 s
    /// column 4 (a tick, top and bottom only); the bar at 2.5 s column 16 (full height); the
    /// cue at 3.0 s column 20 and hot cue a at 5.0 s column 36, both over the loud waveform.
    #[test]
    fn the_grid_and_the_marks_are_drawn_where_they_fall() {
        let ink = Ink {
            wave: [1, 1, 1],
            beat: [2, 2, 2],
            bar: [3, 3, 3],
            phrase: [4, 4, 4],
            cue: [5, 5, 5],
            mark: [6, 6, 6],
            select: [8, 8, 8],
            loop_ground: [10, 10, 10],
            loop_on: [11, 11, 11],
            loop_off: [12, 12, 12],
            ground: waveform::Ground {
                band: [13, 13, 13],
                runway: [14, 14, 14],
                runway_band: [15, 15, 15],
            },
        };
        let mut marks = crate::audio::Marks::default();
        marks[0] = Some(5.0);
        let page = Page {
            window: Window::of(Some(&GRID), 8, &NO_STARTS, 1.0, Zoom::Phrase, 300.0),
            grid: Some(GRID),
            phrase: 8,
            phrase_starts: NO_STARTS,
            cue: 3.0,
            marks,
            selection: None,
            looped: None,
            columns: 16,
            rows: 2,
            cell: Cell::default(),
            ink,
        };
        // A peak a pixel across the page's 128 (#545).
        let loud = vec![255u8; 128];
        let silent = vec![0u8; 128];
        let at = |p: &Picture, x: usize, y: usize| p.rgba[(y * p.width + x) * 4..][..3].to_vec();
        let p = page.picture(&silent);
        assert_eq!((p.width, p.height), (128, 32));
        assert_eq!(at(&p, 0, 16), [4, 4, 4], "the phrase's 1, at its start");
        assert_eq!(at(&p, 16, 16), [3, 3, 3], "bar 2's 1, down the middle");
        assert_eq!(at(&p, 4, 0), [2, 2, 2], "a beat, at the top");
        assert_eq!(at(&p, 4, 16), [0, 0, 0], "a beat is a tick, not a line");
        let p = page.picture(&loud);
        assert_eq!(at(&p, 16, 16), [1, 1, 1], "the waveform over a bar line");
        assert_eq!(at(&p, 0, 16), [4, 4, 4], "the phrase over the waveform");
        assert_eq!(at(&p, 20, 16), [5, 5, 5], "the cue over the waveform");
        assert_eq!(at(&p, 36, 16), [6, 6, 6], "hot cue a over the waveform");
        assert_ne!(
            page.key(&loud),
            Page { cue: 3.5, ..page }.key(&loud),
            "a cue moved is a new page"
        );
        // **Zoomed out to the whole track a beat is under a pixel**, and only the bars and
        // phrases that are four pixels apart are drawn: here none of the beats.
        let whole = Page {
            window: Window::of(Some(&GRID), 8, &NO_STARTS, 1.0, Zoom::Whole, 300.0),
            ..page
        };
        let p = whole.picture(&silent);
        let ticks = (0..128).filter(|x| at(&p, *x, 0) == [2, 2, 2]).count();
        assert_eq!(ticks, 0, "beats drawn at the whole track's zoom");
        // **A selection is the ground behind its stretch** (#537): from 4.5 s to 6.5 s is
        // columns 32 to 48, the selection's colour where the silent page has nothing else, and
        // not outside it.
        let selected = Page {
            selection: Some((4.5, 6.5)),
            ..page
        };
        let p = selected.picture(&silent);
        assert_eq!(at(&p, 34, 10), [8, 8, 8], "inside the selection");
        assert_eq!(at(&p, 30, 10), [0, 0, 0], "before it");
        assert_eq!(at(&p, 50, 10), [0, 0, 0], "after it");
        assert_eq!(at(&p, 36, 16), [6, 6, 6], "a hot cue over the selection");
        assert_ne!(
            selected.key(&silent),
            page.key(&silent),
            "a selection is a new page"
        );
        // **A loop on is the ground behind its stretch, its in and out over the waveform**
        // (#576): 4.5 s to 6.5 s, columns 32 to 47 — the ground inside, the in at 32 and the out
        // at 47 bright, nothing past it. Off, only the lines, dim.
        let looping = Page {
            looped: Some((4.5, 6.5, true)),
            ..page
        };
        let p = looping.picture(&silent);
        assert_eq!(at(&p, 40, 10), [10, 10, 10], "inside the loop");
        assert_eq!(at(&p, 50, 10), [0, 0, 0], "after it");
        let p = looping.picture(&loud);
        assert_eq!(at(&p, 32, 16), [11, 11, 11], "the in, over the waveform");
        assert_eq!(at(&p, 47, 16), [11, 11, 11], "the out, over the waveform");
        let kept = Page {
            looped: Some((4.5, 6.5, false)),
            ..page
        };
        let p = kept.picture(&silent);
        assert_eq!(
            at(&p, 32, 10),
            [12, 12, 12],
            "a loop kept off has its lines, dim"
        );
        assert_eq!(at(&p, 40, 10), [0, 0, 0], "and no ground");
        assert_ne!(
            looping.key(&silent),
            kept.key(&silent),
            "on and off are two pages"
        );
        // **A cell is the page's own pixels with the line through it.**
        let p = page.picture(&loud);
        let line = waveform::Line {
            pixel: 4,
            line: [9, 9, 9],
            edge: [7, 7, 7],
            cap: false,
        };
        let c = cell_of(&p, Cell::default(), 2, &[line]);
        assert_eq!((c.width, c.height), (8, 32));
        assert_eq!(at(&c, 4, 16), [9, 9, 9]);
        assert_eq!(at(&c, 0, 16), at(&p, 16, 16), "the rest is the page's");
    }

    /// **Zoom halves and doubles a phrase's page, from the phrase's 1** — #545. A phrase at 120
    /// is 16 s from 0.5 s: zoomed in once a page is 8 s, so 10 s is on the page from 8.5 s; out
    /// once, 32 s from 0.5 s; the whole track is the track. With no grid, 16 s halved is 8.
    #[test]
    fn zoom_halves_and_doubles_the_page_from_the_phrase() {
        let at = |zoom| Window::of(Some(&GRID), 8, &NO_STARTS, 10.0, zoom, 300.0);
        assert_eq!(
            at(Zoom::By(1)),
            Window {
                start: 8.5,
                length: 8.0
            }
        );
        assert_eq!(
            at(Zoom::By(-1)),
            Window {
                start: 0.5,
                length: 32.0
            }
        );
        assert_eq!(
            at(Zoom::Whole),
            Window {
                start: 0.0,
                length: 300.0
            }
        );
        assert_eq!(
            Window::of(None, 8, &NO_STARTS, 10.0, Zoom::By(1), 300.0),
            Window {
                start: 8.0,
                length: 8.0
            }
        );
        // **In stops at a second, out goes to the whole track**, and each comes back.
        let mut zoom = Zoom::Phrase;
        for _ in 0..10 {
            zoom = zoom.zoomed_in(16.0);
        }
        assert_eq!(
            zoom,
            Zoom::By(4),
            "a page of a second is as far in as it goes"
        );
        let mut zoom = Zoom::Phrase;
        for want in [
            Zoom::By(-1),
            Zoom::By(-2),
            Zoom::By(-3),
            Zoom::By(-4),
            Zoom::Whole,
        ] {
            zoom = zoom.zoomed_out(16.0, 300.0);
            assert_eq!(zoom, want);
        }
        assert_eq!(
            Zoom::Whole.zoomed_in(16.0),
            Zoom::By(0),
            "in from the whole is a phrase"
        );
    }

    /// **The map lights the page's stretch of the whole track** — #547. A loud track across four
    /// 8-pixel cells, the page a quarter to a half of it: pixels 8 to 15 in the lit colour, the
    /// rest dim, and a silent track nothing at all.
    #[test]
    fn the_map_lights_the_pages_stretch() {
        let map = Map {
            from: 0.25,
            to: 0.5,
            columns: 4,
            cell: Cell::default(),
            dim: [1, 1, 1],
            lit: [9, 9, 9],
            looped: None,
            loop_ink: [3, 3, 3],
            grid: None,
            phrase: 8,
            phrase_starts: NO_STARTS,
            length: 100.0,
            runway: None,
            ground: waveform::Ground {
                band: [13, 13, 13],
                runway: [14, 14, 14],
                runway_band: [15, 15, 15],
            },
        };
        let p = map.picture(&[255; 512]);
        let at = |x: usize| p.rgba[(8 * p.width + x) * 4..][..3].to_vec();
        assert_eq!(p.width, 32);
        assert_eq!(at(7), [1, 1, 1], "before the page, dim");
        assert_eq!(
            (at(8), at(15)),
            (vec![9, 9, 9], vec![9, 9, 9]),
            "the page, lit"
        );
        assert_eq!(at(16), [1, 1, 1], "after the page, dim");
        let p = map.picture(&[0; 512]);
        assert!(p.rgba.chunks(4).all(|px| px[3] == 0), "silence lit");
        // **A loop on is marked in its colour** (#576), over the page's lit: 0.375 to 0.5 of
        // the track is pixels 12 to 15, and the lit page before it stays lit.
        let looping = Map {
            looped: Some((0.375, 0.5)),
            ..map
        };
        let p = looping.picture(&[255; 512]);
        let at = |x: usize| p.rgba[(8 * p.width + x) * 4..][..3].to_vec();
        assert_eq!(
            (at(12), at(15)),
            (vec![3, 3, 3], vec![3, 3, 3]),
            "the loop, marked"
        );
        assert_eq!(at(11), [9, 9, 9], "the page before it, lit");
        assert_ne!(
            looping.key(&[255; 512]),
            map.key(&[255; 512]),
            "a loop is a new map"
        );
    }

    /// **Where a time falls across a page**, and nothing off it.
    #[test]
    fn a_time_off_the_page_has_no_pixel() {
        let w = Window {
            start: 10.0,
            length: 20.0,
        };
        assert_eq!(w.pixel(10.0, 100), Some(0));
        assert_eq!(w.pixel(20.0, 100), Some(50));
        assert_eq!(w.pixel(30.0, 100), None);
        assert_eq!(w.pixel(9.9, 100), None);
    }
}
