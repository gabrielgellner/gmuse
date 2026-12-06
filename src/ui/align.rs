//! **Decks in time, side by side** — #468: both decks' waveforms zoomed in, scrolling past a
//! fixed playhead in the middle, with each one's beats and bars ticked from its grid, as
//! Traktor draws them. Two decks in time show their ticks one above the other; a slip is a
//! gap between them that can be seen before it is heard.
//!
//! **One time scale for both**, in seconds of the room's clock rather than of either track:
//! a deck playing at +2% moves 1.02 s of its track a second, so its waveform is drawn that
//! much tighter, and a beat on one deck and the same beat on the other sit in one column
//! when they will be heard together.
//!
//! Text, from the detail overview the engine cuts at fifty peaks a second (#468): two rows of
//! eighth blocks a deck, its ticks between them and the other deck's.
//!
//! **In pixels where the terminal draws images** (#525, #526): each deck's waveform and its
//! ticks are painted into **tiles** fixed in the track, sent once each as the playhead nears
//! them, and scrolled by changing which tile column each screen cell names — text, no pixels.
//! The centre line is a one-cell image cut from the tile under it, held in the middle of its
//! cell while the picture steps under it (#567).
//!
//! **Both decks step a column at the same moment**: a deck's columns are anchored beside the
//! other deck's when the other plays — the same column number, so the same fraction of a
//! column — and on the view's clock only when it plays alone ([`place`], #571). So a beat heard
//! together on both sits in the same pixel. Anchored to each deck's own playhead, or to the
//! view's clock at different moments, each would be off by its own fraction of a column, and
//! two decks in time could look a column apart — the one thing this panel is for reading.

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use crate::audio::deck::{DETAIL_PER_SECOND, DeckId, Grid};
use crate::audio::mixing::Mixing;

use super::graphics::Picture;
use super::waveform::Cell;
use super::{Context, Ui, pane_block, theme};

/// How much of the room's time the view shows either side of the playhead, in seconds.
pub const SPAN_SECONDS: f64 = 3.0;

/// How tall the view is, its border included: two decks of two rows and a tick row each.
pub const HEIGHT: u16 = 8;

const EIGHTHS: [char; 9] = [' ', '▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];

/// **The track time a column stands for** — the start of it, in seconds — on a deck at
/// `at` seconds playing at `rate`, `offset` columns from the playhead at `per_column` seconds
/// of the room a column.
fn time_at(at: f64, rate: f64, offset: i64, per_column: f64) -> f64 {
    at + offset as f64 * per_column * rate
}

/// **A deck's peak over one column**, 0 to 255: the loudest detail bin the column covers.
pub fn column_peak(detail: &[u8], from: f64, to: f64) -> u8 {
    if to <= 0.0 {
        return 0;
    }
    let bin = |t: f64| (t.max(0.0) * DETAIL_PER_SECOND as f64) as usize;
    let (a, b) = (bin(from), bin(to).max(bin(from) + 1));
    detail
        .get(a.min(detail.len())..b.min(detail.len()))
        .map_or(0, |bins| bins.iter().copied().max().unwrap_or(0))
}

/// **What a tick row has in a column**: a bar, a beat, or nothing — the first beat of `grid`
/// at or after `from` and before `to`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tick {
    None,
    Beat,
    Bar,
}

pub fn tick_in(grid: &Grid, from: f64, to: f64) -> Tick {
    let n = grid.beats_at(from).ceil() as i64;
    if grid.beat(n) >= to {
        return Tick::None;
    }
    if (n - i64::from(grid.bar_phase)).rem_euclid(4) == 0 {
        Tick::Bar
    } else {
        Tick::Beat
    }
}

/// **The two rows of one deck's waveform** around its playhead, bottom-up in eighths.
///
/// **Its columns are fixed in the track, not to the playhead** (#475): column `k` is always
/// the same stretch of track, and the playhead's column is the one it is in. Cut from the
/// playhead instead, each column's edges slid across the fiftieths a little every frame and
/// took a different loudest one, so every bar changed height as it went by. Cut this way the
/// picture moves a whole column at a time and holds its shape. The ticks are still cut from
/// the playhead, because two decks' ticks are compared with each other and must not be
/// snapped to different columns; the waveform is at most a column from its own.
fn wave_rows(detail: &[u8], at: f64, rate: f64, columns: usize, per_column: f64) -> [String; 2] {
    let centre = (columns / 2) as i64;
    let width = per_column * rate;
    let here = (at / width).floor() as i64;
    let mut rows = [String::new(), String::new()];
    for c in 0..columns as i64 {
        let k = here + c - centre;
        let (from, to) = (k as f64 * width, (k + 1) as f64 * width);
        let peak = column_peak(detail, from, to);
        let eighths = (usize::from(peak) * 16 + 127) / 255;
        rows[0].push(EIGHTHS[eighths.saturating_sub(8).min(8)]);
        rows[1].push(EIGHTHS[eighths.min(8)]);
    }
    rows
}

/// **One deck's tick row**, with its playhead marked in the middle.
fn tick_row(
    grid: Option<&Grid>,
    at: f64,
    rate: f64,
    columns: usize,
    per_column: f64,
    mark: char,
) -> Vec<(char, Tick)> {
    let centre = columns / 2;
    (0..columns)
        .map(|c| {
            let offset = c as i64 - centre as i64;
            // **Each column is centred on its moment** (#477), the playhead's on the playhead:
            // a deck sitting on a beat has that beat in the middle column, not straddling
            // its edge, which a rounding off either way would move a column.
            let tick = grid.map_or(Tick::None, |g| {
                tick_in(
                    g,
                    time_at(at, rate, offset, per_column) - per_column * rate / 2.0,
                    time_at(at, rate, offset + 1, per_column) - per_column * rate / 2.0,
                )
            });
            // **A beat on the playhead takes its place** (#477): the middle line shows `┃` on
            // a 1 and `│` on another beat, in its own colour, so a deck cued on the 1 says so.
            let glyph = match tick {
                Tick::Bar => '┃',
                Tick::Beat => '│',
                Tick::None if c == centre => mark,
                Tick::None => ' ',
            };
            (glyph, tick)
        })
        .collect()
}

/// Image ids: deck `i`'s tiles are `TILE_ID + 4i` and the next two, by the tile's number in
/// threes; its centre cell `TILE_ID + 4i + 3`.
pub const TILE_ID: u32 = 0x00_44_00;

/// **Whether a placeholder's colour names one of this panel's images** — for a test of
/// another surface's placeholders to leave these out.
#[cfg(test)]
pub fn is_in_time(fg: ratatui::style::Color) -> bool {
    (0..8).any(|k| fg == super::graphics::id_color(TILE_ID + k))
}

/// **The widest a tile is, in cells**: the placeholder's column marks run out at 297.
const TILE_MOST: usize = 290;

/// **How far a playing deck may move from where it was due before it counts as moved**, in
/// columns: a seek, a nudge. An extrapolated playhead wanders well under a hundredth of a
/// column frame to frame (measured), and anchoring again repaints its tiles.
const JUMP: f64 = 0.05;

/// **Where a deck's columns are fixed in its track** — `origin` the track's seconds at column
/// 0, `width` the track's seconds a column. Column `k` is always the same stretch of track while
/// the anchor holds, so a tile drawn for it is good until the deck is moved or its rate changes.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Anchor {
    pub origin: f64,
    pub width: f64,
}

impl Anchor {
    /// **A deck at `at` playing at `rate`, on a clock reading `room` seconds**: its column is
    /// the clock's, `room / per_column`.
    pub fn new(at: f64, rate: f64, room: f64, per_column: f64) -> Anchor {
        let width = per_column * rate;
        Anchor {
            origin: at - room / per_column * width,
            width,
        }
    }

    /// **Where `at` falls, in columns**, whole and fraction.
    pub fn column(self, at: f64) -> f64 {
        (at - self.origin) / self.width
    }

    /// **A deck at `at` playing at `rate`, on the columns of another deck at `column`**: the
    /// same column number, so the fraction of a column is the other's and the two step as one.
    pub fn beside(at: f64, rate: f64, column: f64, per_column: f64) -> Anchor {
        let width = per_column * rate;
        Anchor {
            origin: at - column * width,
            width,
        }
    }

    /// The track's seconds tile `j` of `tile` columns covers.
    fn tile(self, j: i64, tile: usize) -> (f64, f64) {
        let from = self.origin + (j * tile as i64) as f64 * self.width;
        (from, from + tile as f64 * self.width)
    }
}

/// **A deck as the panel last placed it**: its anchor, the column it was at, when, and whether
/// it was playing — enough to tell a deck moving on from a deck that was moved.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Placed {
    pub anchor: Anchor,
    pub column: f64,
    pub room: f64,
    pub playing: bool,
    /// **The speed it was last seen at, and when that last changed** (#527), in the view's
    /// seconds: a speed still moving keeps the tiles it has; one that has settled earns new ones.
    pub rate: f64,
    pub changed: f64,
}

/// **How far a deck's speed may part from its tiles' before they are cut again** (#527), as a
/// fraction: within it a moving speed is drawn by naming the tile column nearest each screen
/// column, a column skipped or named twice in fifty at most, and nothing is sent.
const STRETCH: f64 = 0.02;

/// **How long a speed must hold before its tiles are cut at it** (#527), in seconds: a drag
/// sends nothing until it stops.
const SETTLE: f64 = 0.5;

/// **Where a deck is, for placing**: its playhead, its rate, whether it plays.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Where {
    pub at: f64,
    pub rate: f64,
    pub playing: bool,
}

/// **Both decks placed for this frame** — #525, and #571 for what it turns on.
///
/// **Two decks in time must step a column at the same moment**, or for a stretch they are drawn
/// a whole column apart while heard together. That needs their columns to share one fraction,
/// and the view's clock cannot give it: the decks move by the audio clock, and the two clocks
/// part by a hundredth of a column a second (measured on the silent engine), so a deck anchored
/// to the view's clock at one moment and a deck anchored at another disagree by what the clocks
/// parted in between. Deck a playing for ten seconds before deck b started was 15% of frames a
/// column off.
///
/// So **a deck is anchored beside the other when the other plays** — the same column number, so
/// the same fraction, held for as long as both play since both move by one clock — and on the
/// view's clock only when it is alone. A deck keeps its anchor while it moves on as it was due
/// to, a column of the view's time a column, within [`JUMP`], or does not move at all; it is anchored again when it is
/// moved (a seek, a nudge), its rate changes, or it starts. A paused deck keeps its anchor
/// wherever it is moved, since nothing scrolls.
pub fn place(
    before: [Option<Placed>; 2],
    decks: [Option<Where>; 2],
    room: f64,
    per_column: f64,
) -> [Option<Placed>; 2] {
    let holds = |was: Option<Placed>, now: Option<Where>| -> Option<Anchor> {
        let (was, now) = (was?, now?);
        // **A speed moving keeps its tiles** (#527): a pitch drag re-cut them every frame, and
        // sent nineteen times the pixels of a steady deck. Within [`STRETCH`] of the tiles'
        // speed they are kept while the speed moves, and cut again once it has held for
        // [`SETTLE`] — so a steady deck is drawn a tile column a screen column, as #571 needs.
        let parted = (per_column * now.rate / was.anchor.width - 1.0).abs();
        if parted > 1e-9 {
            let settled = now.rate == was.rate && room - was.changed >= SETTLE;
            if parted > STRETCH || settled {
                return None;
            }
        }
        if !now.playing {
            return Some(was.anchor);
        }
        // **Moved on as due, or not moved at all.** A playhead that stands still while playing —
        // at the end of the track, or a snapshot not yet extrapolated — has not jumped, and
        // anchoring it again every frame would repaint its tiles every frame for nothing.
        let column = was.anchor.column(now.at);
        let due = was.column + (room - was.room) * now.rate / was.anchor.width;
        // **A speed change is not a seek** (#527): the view's playhead is extrapolated at the
        // speed it last heard, and a new one moves it a little — measured 0.08 to 0.17 of a
        // column in a drag — which at [`JUMP`] read as a seek and cut new tiles every change.
        let slack = if now.rate == was.rate { JUMP } else { 0.5 };
        let kept = (column - due).abs() <= slack || (column - was.column).abs() <= JUMP;
        (was.playing && kept).then_some(was.anchor)
    };
    let mut anchors = [holds(before[0], decks[0]), holds(before[1], decks[1])];
    for i in 0..2 {
        let Some(now) = decks[i] else { continue };
        if anchors[i].is_some() {
            continue;
        }
        let j = 1 - i;
        anchors[i] = Some(match (anchors[j], decks[j]) {
            (Some(other), Some(them)) if them.playing => {
                Anchor::beside(now.at, now.rate, other.column(them.at), per_column)
            }
            _ => Anchor::new(now.at, now.rate, room, per_column),
        });
    }
    [0, 1].map(|i| {
        let (anchor, now) = (anchors[i]?, decks[i]?);
        let changed = match before[i] {
            Some(was) if was.rate == now.rate => was.changed,
            _ => room,
        };
        Some(Placed {
            anchor,
            column: anchor.column(now.at),
            room,
            playing: now.playing,
            rate: now.rate,
            changed,
        })
    })
}

/// **What the panel keeps between frames** in pixels: each deck as placed, its tiles as drawn,
/// and the peaks they were drawn from.
#[derive(Debug, Default)]
pub struct Held {
    placed: [Option<Placed>; 2],
    tiles: Vec<(u64, Picture)>,
    peaks: Vec<(u64, crate::audio::deck::Overview)>,
}

/// **The colours a tile is drawn in.**
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Ink {
    pub wave: [u8; 3],
    pub beat: [u8; 3],
    pub bar: [u8; 3],
    pub phrase: [u8; 3],
    /// A bar's line behind the waveform, quieter than its tick.
    pub behind: [u8; 3],
    /// **A loop's band** (#576), along the tick row.
    pub looping: [u8; 3],
}

/// **One deck's tile**: three rows — the waveform two, the ticks one — `tile` columns across.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Tile {
    pub from: f64,
    pub to: f64,
    pub grid: Option<Grid>,
    pub phrase: u8,
    /// **Where the phrase count restarts** (#635), so a phrase's tick is on a start too.
    pub phrase_starts: gmuse_ids::phrasing::Starts,
    /// Deck a's waveform stands on its ticks, deck b's hangs from them, so the two tick rows
    /// meet in the middle as the text's do.
    pub upward: bool,
    /// **The deck's loop while it is on** (#576), from and to in seconds of the track.
    pub looped: Option<(f64, f64)>,
    pub columns: usize,
    pub cell: Cell,
    pub ink: Ink,
}

/// The rows a deck takes.
const DECK_ROWS: usize = 3;

impl Tile {
    pub fn key(&self, peaks: &[u8]) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        peaks.hash(&mut hasher);
        (self.from.to_bits(), self.to.to_bits()).hash(&mut hasher);
        (self.grid, self.phrase, self.upward).hash(&mut hasher);
        for at in &self.phrase_starts {
            at.map(f32::to_bits).hash(&mut hasher);
        }
        self.looped
            .map(|(a, b)| (a.to_bits(), b.to_bits()))
            .hash(&mut hasher);
        (self.columns, self.cell, self.ink).hash(&mut hasher);
        hasher.finish()
    }

    /// **The tile in pixels**: bars and phrases as lines behind the waveform; in the tick row a
    /// beat's short tick, a bar's longer, a phrase's the row's height; and the waveform from
    /// `peaks`, one a pixel across, standing on the tick row or hanging from it.
    pub fn picture(&self, peaks: &[u8]) -> Picture {
        let (width, height) = (self.columns * self.cell.across, DECK_ROWS * self.cell.down);
        let mut rgba = vec![0u8; width * height * 4];
        let mut paint = |x: usize, rgb: [u8; 3], ys: std::ops::Range<usize>| {
            for y in ys {
                let at = (y * width + x) * 4;
                rgba[at..at + 3].copy_from_slice(&rgb);
                rgba[at + 3] = 255;
            }
        };
        // **A tick a few pixels wide**, as the playhead's line is, so it reads at a glance; the
        // beat's own pixel is its left edge, as a column's is.
        let thick = (self.cell.across / 8).max(1);
        let down = self.cell.down;
        // Rows: the waveform's two and the tick row, which side depending on the deck.
        let (wave, ticks) = if self.upward {
            (0..2 * down, 2 * down..3 * down)
        } else {
            (down..3 * down, 0..down)
        };
        let seconds = self.to - self.from;
        let pixel = |t: f64| {
            let x = (t - self.from) / seconds * width as f64;
            (x >= 0.0 && x < width as f64).then_some(x as usize)
        };
        let mut lines: Vec<(usize, Tick, bool)> = Vec::new();
        if let Some(grid) = self.grid {
            let per_beat = grid.period() / seconds * width as f64;
            let first = grid.beats_at(self.from).ceil() as i64;
            let last = grid.beats_at(self.to).floor() as i64;
            let phase = i64::from(grid.bar_phase);
            let phrasing =
                gmuse_ids::phrasing::Phrasing::new(&grid, self.phrase, &self.phrase_starts);
            for beat in first..=last {
                let Some(x) = pixel(grid.beat(beat)) else {
                    continue;
                };
                let bar = (beat - phase).rem_euclid(4) == 0;
                let phrase = phrasing.is_boundary(beat as f64);
                // **Closer than four pixels is a wash**: beats go first.
                if !bar && per_beat < 4.0 || bar && per_beat * 4.0 < 4.0 {
                    continue;
                }
                lines.push((x, if bar { Tick::Bar } else { Tick::Beat }, phrase));
            }
        }
        for &(x, tick, phrase) in &lines {
            if tick == Tick::Bar {
                let ink = if phrase {
                    self.ink.bar
                } else {
                    self.ink.behind
                };
                for x in x..(x + thick).min(width) {
                    paint(x, ink, wave.clone());
                }
            }
        }
        // The waveform, over the lines behind it.
        let reach = wave.len() as f32;
        for x in 0..width {
            let peak = f32::from(peaks.get(x).copied().unwrap_or(0)) / 255.0;
            if peak <= 0.0 {
                continue;
            }
            let tall = ((peak * reach).round() as usize).clamp(1, wave.len());
            let ys = if self.upward {
                wave.end - tall..wave.end
            } else {
                wave.start..wave.start + tall
            };
            paint(x, self.ink.wave, ys);
        }
        // **A loop going round** (#576): a band along the tick row's meeting edge across its
        // stretch, under the ticks, so a looping deck reads as one at a glance.
        if let Some((from, to)) = self.looped {
            let band = (down / 6).max(2).min(down);
            let rows = if self.upward {
                ticks.end - band..ticks.end
            } else {
                ticks.start..ticks.start + band
            };
            let start = ((from - self.from) / seconds * width as f64).clamp(0.0, width as f64);
            let end = ((to - self.from) / seconds * width as f64).clamp(0.0, width as f64);
            for x in start as usize..end.ceil() as usize {
                paint(x, self.ink.looping, rows.clone());
            }
        }
        // The ticks, in their row, from the edge that meets the other deck's.
        for &(x, tick, phrase) in &lines {
            let (long, ink) = match (tick, phrase) {
                (_, true) => (down, self.ink.phrase),
                (Tick::Bar, false) => (down, self.ink.bar),
                _ => (down.div_ceil(2), self.ink.beat),
            };
            let ys = if self.upward {
                ticks.end - long..ticks.end
            } else {
                ticks.start..ticks.start + long
            };
            for x in x..(x + thick).min(width) {
                paint(x, ink, ys.clone());
            }
        }
        Picture {
            width,
            height,
            rgba,
            columns: self.columns,
            rows: DECK_ROWS,
        }
    }
}

/// **A deck's row as the panel shows it** — #528: **its ghost while the ghost plays**, the
/// ghost's place, transport and loop in the deck's; the deck otherwise. The same rule the other
/// deck's sync follows (#531), so in a rehearsal the panel lines up what is being lined up — the
/// ghost in the headphones against the incoming deck — and a beat heard together sits in one
/// column. The second is whether it is the ghost, for its line to be drawn in the ghost's colour.
pub fn shown(d: &crate::audio::mixing::Deck) -> (crate::audio::mixing::Deck, bool) {
    match d.ghost {
        Some(at) if d.ghost_playing => {
            let mut ghost = *d;
            ghost.at = Some(at);
            ghost.playing = true;
            ghost.looped = d.ghost_loop;
            (ghost, true)
        }
        _ => (*d, false),
    }
}

/// **The view's clock**, in seconds: what the decks' columns are anchored to.
fn room_clock() -> f64 {
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    START
        .get_or_init(std::time::Instant::now)
        .elapsed()
        .as_secs_f64()
}

/// **Draw the view** over `area`: in pixels where the terminal takes images, otherwise text.
pub fn draw(frame: &mut Frame, area: Rect, ui: &Ui, ctx: &Context<'_>, mixing: &Mixing) {
    if ui.graphics {
        draw_pixels(frame, area, ui, ctx, mixing);
    } else {
        if let Some(after) = draw_text(frame, area, &ui.theme, ctx, mixing) {
            ui.step_in(after);
        }
    }
}

/// **The view in pixels** — #525, #526: tiles fixed in each track, scrolled by naming their
/// columns, and the centre line a cell cut from the tile under it.
fn draw_pixels(frame: &mut Frame, area: Rect, ui: &Ui, ctx: &Context<'_>, mixing: &Mixing) {
    use super::graphics::{id_color, placeholder_cells};
    let theme = &ui.theme;
    let block = pane_block(theme, "in time", false);
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let columns = usize::from(inner.width);
    if columns < 8 || inner.height < 6 {
        return;
    }
    let per_column = 2.0 * SPAN_SECONDS / columns as f64;
    let room = room_clock();
    let rgb = |role: theme::Role| theme::rgb_of(theme.get(role).fg);
    let quiet =
        |role: theme::Role, by: f32| theme::rgb_of(Some(theme::mix(theme::BASE, rgb(role), by)));
    let ink = Ink {
        wave: rgb(theme::Role::Waveform),
        beat: rgb(theme::Role::StatusDim),
        bar: rgb(theme::Role::StatusText),
        phrase: rgb(theme::Role::StatusPlaying),
        behind: quiet(theme::Role::StatusDim, 0.6),
        looping: rgb(theme::Role::Loop),
    };
    let head = super::waveform::Line {
        cap: false,
        pixel: 0,
        line: rgb(theme::Role::Playhead),
        edge: theme
            .get(theme::Role::Playhead)
            .bg
            .map_or(theme::BASE, |bg| theme::rgb_of(Some(bg))),
    };
    let tile_columns = columns.clamp(16, TILE_MOST);
    let centre = columns / 2;
    let dim = theme.get(theme::Role::StatusDim);
    let mut held = ui.in_time.borrow_mut();
    let details = DeckId::ALL.map(|deck| ctx.player.and_then(|p| p.deck_detail(deck)));
    let rows = [0, 1].map(|i| shown(&mixing.decks[i]));
    let wheres = [0, 1].map(|i| {
        let d = &rows[i].0;
        details[i].as_ref()?;
        Some(Where {
            at: d.at?,
            rate: d.rate.max(0.01),
            playing: d.playing,
        })
    });
    held.placed = place(held.placed, wheres, room, per_column);
    let mut lines: Vec<Line> = Vec::with_capacity(6);
    for (i, deck) in DeckId::ALL.into_iter().enumerate() {
        let (d, ghosted) = &rows[i];
        let (Some(at), Some(detail), Some(placed)) = (d.at, details[i].clone(), held.placed[i])
        else {
            let empty = Line::styled(format!(" {}: nothing loaded", deck.label()), dim);
            let blank = Line::from("");
            if i == 0 {
                lines.extend([empty, blank.clone(), blank]);
            } else {
                lines.extend([blank.clone(), blank, empty]);
            }
            continue;
        };
        let anchor = placed.anchor;
        let here = anchor.column(at);
        let here_column = here.floor() as i64;
        // **When it next steps** (#569): its column moves on a column of the room's time.
        if d.playing {
            ui.step_in((here_column as f64 + 1.0 - here) * per_column);
        }
        // **The tile column each screen column names** (#527): the nearest to the track time it
        // shows, at the deck's speed — one after another while the speed is the tiles', and now
        // and then one skipped or named twice while a drag has not yet earned new ones.
        let ratio = d.rate.max(0.01) * per_column / anchor.width;
        let named = |c: usize| (here + (c as f64 - centre as f64) * ratio).floor() as i64;
        let first = named(0);
        let last = named(columns - 1);
        let tile_of = |k: i64| k.div_euclid(tile_columns as i64);
        // Each tile shown, drawn once and kept.
        let mut drawn: Vec<(i64, u64, Picture, u32)> = Vec::with_capacity(3);
        for j in tile_of(first)..=tile_of(last) {
            let (from, to) = anchor.tile(j, tile_columns);
            let across = tile_columns * ui.cell.across;
            let asked = {
                use std::hash::{Hash, Hasher};
                let mut h = std::collections::hash_map::DefaultHasher::new();
                (i, d.recording, from.to_bits(), to.to_bits(), across).hash(&mut h);
                h.finish()
            };
            let peaks = match held.peaks.iter().find(|(k, _)| *k == asked) {
                Some((_, p)) => p.clone(),
                None => {
                    let p = ctx
                        .player
                        .and_then(|p| p.deck_peaks(deck, from, to, across))
                        .filter(|p| p.len() == across)
                        .unwrap_or_else(|| {
                            crate::audio::window_peaks(&detail, DETAIL_PER_SECOND, from, to, across)
                        });
                    held.peaks.insert(0, (asked, p.clone()));
                    held.peaks.truncate(6);
                    p
                }
            };
            let tile = Tile {
                from,
                to,
                grid: d.grid,
                phrase: d.phrase,
                phrase_starts: d.phrase_starts,
                upward: i == 0,
                looped: d.looped.filter(|l| l.on).map(|l| (l.from, l.to)),
                columns: tile_columns,
                cell: ui.cell,
                ink,
            };
            let key = tile.key(&peaks);
            let picture = match held.tiles.iter().find(|(k, _)| *k == key) {
                Some((_, p)) => p.clone(),
                None => {
                    let p = tile.picture(&peaks);
                    held.tiles.insert(0, (key, p.clone()));
                    held.tiles.truncate(6);
                    p
                }
            };
            let id = TILE_ID + 4 * i as u32 + j.rem_euclid(3) as u32;
            ui.pictures.borrow_mut().want(id, key, || picture.clone());
            drawn.push((j, key, picture, id));
        }
        // **The centre line in the middle of its cell**, cut from the tile under it. Not at the
        // playhead's own pixel (#567): the tiles step a whole column, so a line at its pixel
        // crept across the cell and snapped back at every step — a pulse. Held in the middle,
        // the waveform is up to half a column off it, the same half for both decks, so a beat
        // heard together still sits in one column.
        let centre_id = TILE_ID + 4 * i as u32 + 3;
        let j = tile_of(here_column);
        let in_tile = (here_column - j * tile_columns as i64) as usize;
        if let Some((_, key, picture, _)) = drawn.iter().find(|(t, ..)| *t == j) {
            let pixel = ui.cell.across / 2;
            // **The ghost's line in the ghost's colour** (#528), so a row showing it says so.
            let line = if *ghosted {
                super::waveform::Line {
                    cap: false,
                    pixel,
                    line: rgb(theme::Role::Ghost),
                    edge: theme
                        .get(theme::Role::Ghost)
                        .bg
                        .map_or(theme::BASE, |bg| theme::rgb_of(Some(bg))),
                }
            } else {
                super::waveform::Line { pixel, ..head }
            };
            use std::hash::{Hash, Hasher};
            let mut h = std::collections::hash_map::DefaultHasher::new();
            (key, in_tile, pixel).hash(&mut h);
            ui.pictures.borrow_mut().want(centre_id, h.finish(), || {
                super::editor::cell_of(picture, ui.cell, in_tile, &[line])
            });
        }
        for row in 0..DECK_ROWS {
            let mut spans = Vec::new();
            let mut c = 0;
            while c < columns {
                if c == centre {
                    spans.push(Span::styled(
                        placeholder_cells(row, 0..1),
                        Style::new().fg(id_color(centre_id)),
                    ));
                    c += 1;
                    continue;
                }
                let k = named(c);
                let j = tile_of(k);
                let from = (k - j * tile_columns as i64) as usize;
                let mut until = c + 1;
                while until < columns
                    && until != centre
                    && named(until) == k + (until - c) as i64
                    && tile_of(named(until)) == j
                {
                    until += 1;
                }
                let id = drawn
                    .iter()
                    .find(|(t, ..)| *t == j)
                    .map_or(TILE_ID, |(.., id)| *id);
                spans.push(Span::styled(
                    placeholder_cells(row, from..from + (until - c)),
                    Style::new().fg(id_color(id)),
                ));
                c = until;
            }
            lines.push(Line::from(spans));
        }
    }
    frame.render_widget(Paragraph::new(lines), inner);
}

/// **Draw the view in text** over `area`, from what the engine said and each deck's detail —
/// and say how long until its waveform next steps a column, while a deck plays (#569).
pub fn draw_text(
    frame: &mut Frame,
    area: Rect,
    theme: &theme::Theme,
    ctx: &Context<'_>,
    mixing: &Mixing,
) -> Option<f64> {
    let block = pane_block(theme, "in time", false);
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let columns = usize::from(inner.width);
    if columns < 8 || inner.height < 6 {
        return None;
    }
    let per_column = 2.0 * SPAN_SECONDS / columns as f64;
    let wave = theme.get(theme::Role::Waveform);
    let dim = theme.get(theme::Role::StatusDim);
    let text = theme.get(theme::Role::StatusText);
    let here = theme.get(theme::Role::StatusPlaying);
    let ticks_line = |row: Vec<(char, Tick)>| -> Line<'static> {
        Line::from(
            row.into_iter()
                .enumerate()
                .map(|(c, (glyph, tick))| {
                    let style = if c == columns / 2 {
                        here
                    } else if tick == Tick::Bar {
                        text
                    } else {
                        dim
                    };
                    Span::styled(glyph.to_string(), style)
                })
                .collect::<Vec<_>>(),
        )
    };
    let mut next: Option<f64> = None;
    let mut lines: Vec<Line> = Vec::new();
    for (i, deck) in DeckId::ALL.into_iter().enumerate() {
        // **Its ghost while the ghost plays** (#528), as the pixels show it.
        let (row, _) = shown(&mixing.decks[i]);
        let d = &row;
        let detail = ctx.player.and_then(|p| p.deck_detail(deck));
        let (Some(at), Some(detail)) = (d.at, detail) else {
            let empty = Line::styled(format!(" {}: nothing loaded", deck.label()), dim);
            let blank = Line::from("");
            // Keep each deck's rows where they would be, so the other's do not move.
            if i == 0 {
                lines.extend([empty, blank.clone(), blank]);
            } else {
                lines.extend([blank.clone(), blank, empty]);
            }
            continue;
        };
        let rate = d.rate.max(0.01);
        // Its columns are fixed in the track (#475), a column of the room's time each.
        if d.playing {
            let column = at / (per_column * rate);
            let after = (column.floor() + 1.0 - column) * per_column;
            next = Some(next.map_or(after, |n: f64| n.min(after)));
        }
        let [top, bottom] = wave_rows(&detail, at, rate, columns, per_column);
        let row = tick_row(d.grid.as_ref(), at, rate, columns, per_column, '╋');
        // **Deck a above its ticks, deck b below its own**, so the two tick rows meet in the
        // middle and a slip between the decks is read across one line.
        if i == 0 {
            lines.push(Line::styled(top, wave));
            lines.push(Line::styled(bottom, wave));
            lines.push(ticks_line(row));
        } else {
            lines.push(ticks_line(row));
            lines.push(Line::styled(top, wave));
            lines.push(Line::styled(bottom, wave));
        }
    }
    frame.render_widget(Paragraph::new(lines).style(Style::new()), inner);
    next
}

#[cfg(test)]
mod tests {
    use super::*;

    /// **A row shows its ghost while the ghost plays** — #528: the ghost's place, a playing
    /// transport and the ghost's loop in the deck's, and said to be the ghost; a paused ghost
    /// leaves the row the deck's, as sync does (#531).
    #[test]
    fn a_row_shows_its_ghost_while_the_ghost_plays() {
        let mut d = crate::ui::tests::a_mixing().decks[0];
        d.at = Some(30.0);
        d.playing = false;
        d.looped = None;
        d.ghost = Some(60.0);
        d.ghost_loop = Some(crate::audio::mixing::Loop {
            from: 58.0,
            to: 62.0,
            on: true,
        });
        d.ghost_playing = true;
        let (row, ghosted) = shown(&d);
        assert!(ghosted, "a playing ghost is not shown");
        assert_eq!((row.at, row.playing), (Some(60.0), true));
        assert_eq!(
            row.looped, d.ghost_loop,
            "the ghost's loop is not the row's"
        );
        d.ghost_playing = false;
        let (row, ghosted) = shown(&d);
        assert!(!ghosted, "a paused ghost is shown");
        assert_eq!(row.at, Some(30.0), "a paused ghost took the row");
    }

    /// **Two decks playing step a column at the same moment** (#525): anchored on one clock,
    /// deck a at 30 s and deck b at 75.3 s playing 2% fast are at the same fraction of a column —
    /// the clock's — so a beat heard on both sits in one pixel. And a frame later still. The
    /// fraction is checked against the clock read on its own, and is not zero, so equal is not
    /// both being trivially on a column's edge.
    #[test]
    fn two_decks_playing_step_together() {
        let per_column = 0.05;
        let room = 1234.567;
        let a = Anchor::new(30.0, 1.0, room, per_column);
        let b = Anchor::new(75.3, 1.02, room, per_column);
        let fraction = |x: f64| x - x.floor();
        let clock = fraction(room / per_column);
        assert!(
            clock > 0.05 && clock < 0.95,
            "the clock sits on an edge: {clock}"
        );
        for later in [0.0, 0.0333, 1.7] {
            let (at_a, at_b) = (30.0 + later, 75.3 + later * 1.02);
            let now = fraction((room + later) / per_column);
            assert!(
                (fraction(a.column(at_a)) - now).abs() < 1e-6,
                "deck a off the clock"
            );
            assert!(
                (fraction(b.column(at_b)) - now).abs() < 1e-6,
                "deck b off the clock"
            );
        }
    }

    /// **An anchor goes when the deck leaves it** (#571): a playing deck moving on as it was
    /// due keeps it; a seek, a new rate, or starting from paused lose it. A paused deck keeps it
    /// wherever it is moved. Deck a alone, so each new anchor is on the view's clock.
    #[test]
    fn an_anchor_goes_when_the_deck_leaves_it() {
        let per_column = 0.05;
        let playing = |at: f64, rate: f64| {
            Some(Where {
                at,
                rate,
                playing: true,
            })
        };
        let first = place([None, None], [playing(30.0, 1.0), None], 100.0, per_column);
        let anchor = |p: [Option<Placed>; 2]| p[0].unwrap().anchor;
        let on = place(first, [playing(30.5, 1.0), None], 100.5, per_column);
        assert_eq!(
            anchor(on),
            anchor(first),
            "moving on as due lost the anchor"
        );
        let wobble = place(first, [playing(30.501, 1.0), None], 100.5, per_column);
        assert_eq!(
            anchor(wobble),
            anchor(first),
            "a millisecond's wobble lost it"
        );
        // **A playhead standing still is not a jump** — the end of a track, or a snapshot not yet
        // extrapolated; GitHub's slower runner found this as a strip test whose two frames were
        // far enough apart to call it one, and anchored the deck again every frame.
        let stalled = place(first, [playing(30.0, 1.0), None], 100.5, per_column);
        assert_eq!(
            anchor(stalled),
            anchor(first),
            "a playhead standing still lost it"
        );
        let seek = place(first, [playing(31.5, 1.0), None], 100.5, per_column);
        assert_ne!(anchor(seek), anchor(first), "a seek kept it");
        // **A speed moving keeps its tiles; one settled, or gone far, earns new ones** (#527).
        // The playhead moves at the speed it is at, so it is the speed that is tested and not a
        // jump: 1% faster for half a second is 30.505 s.
        let moving = place(first, [playing(30.505, 1.01), None], 100.5, per_column);
        assert_eq!(
            anchor(moving),
            anchor(first),
            "a speed still moving lost its tiles"
        );
        let held = place(
            moving,
            [playing(30.505 + 0.6 * 1.01, 1.01), None],
            101.1,
            per_column,
        );
        assert_ne!(
            anchor(held),
            anchor(first),
            "a speed held half a second kept the old tiles"
        );
        assert!(
            (anchor(held).width - per_column * 1.01).abs() < 1e-12,
            "the new tiles are not at the new speed"
        );
        // A speed change moves the extrapolated playhead a little — a tenth of a column here —
        // and that is not a seek; the same tenth with the speed unchanged is.
        let nudged = place(
            first,
            [playing(30.505 + 0.1 * per_column, 1.01), None],
            100.5,
            per_column,
        );
        assert_eq!(
            anchor(nudged),
            anchor(first),
            "a speed change read as a seek"
        );
        let jumped = place(
            first,
            [playing(30.5 + 0.1 * per_column, 1.0), None],
            100.5,
            per_column,
        );
        assert_ne!(
            anchor(jumped),
            anchor(first),
            "a tenth of a column off at one speed kept it"
        );
        let far = place(first, [playing(30.525, 1.05), None], 100.5, per_column);
        assert_ne!(anchor(far), anchor(first), "a speed 5% off kept the tiles");
        let paused = |at: f64| {
            Some(Where {
                at,
                rate: 1.0,
                playing: false,
            })
        };
        let still = place(first, [paused(95.0), None], 140.0, per_column);
        assert_eq!(anchor(still), anchor(first), "a paused deck let it go");
        let started = place(still, [playing(95.0, 1.0), None], 140.0, per_column);
        assert_ne!(
            anchor(started),
            anchor(first),
            "starting kept a paused deck's anchor"
        );
    }

    /// **A deck started beside a playing one steps with it** (#571), however far the view's
    /// clock has parted from the audio's. Deck a plays from the view's 0 s with the audio clock
    /// running 0.1% fast — a few hundredths of a column a second at this zoom, the order
    /// measured; deck b starts at 10.37 s at +3%. Over the next ten seconds at thirty frames,
    /// the two must move on to their next column on the same frames. The instrument is that
    /// deck a really did part from the view's clock, which is what made the two disagree.
    #[test]
    fn a_deck_started_beside_a_playing_one_steps_with_it() {
        let per_column = 0.04;
        let audio = |room: f64| room * 1.001;
        let a_at = |room: f64| 60.0 + audio(room);
        let b_at = |room: f64, from: f64| 12.3 + (audio(room) - audio(from)) * 1.03;
        let a = |room: f64| Where {
            at: a_at(room),
            rate: 1.0,
            playing: true,
        };
        let mut placed = place([None, None], [Some(a(0.0)), None], 0.0, per_column);
        let (start, mut frames, mut apart) = (10.37, 0, 0);
        let mut room = 0.0;
        let mut last: Option<(i64, i64)> = None;
        while room < 20.0 {
            room += 1.0 / 30.0;
            let b = (room >= start).then(|| Where {
                at: b_at(room, start),
                rate: 1.03,
                playing: true,
            });
            placed = place(placed, [Some(a(room)), b], room, per_column);
            let Some(pb) = placed[1] else { continue };
            let columns = (
                placed[0].unwrap().column.floor() as i64,
                pb.column.floor() as i64,
            );
            if let Some(was) = last {
                frames += 1;
                if columns.0 - was.0 != columns.1 - was.1 {
                    apart += 1;
                }
            }
            last = Some(columns);
        }
        let parted = placed[0].unwrap().column - room / per_column;
        assert!(
            parted.abs() > 0.1,
            "deck a never parted from the view's clock: {parted}"
        );
        assert!(frames > 250, "too few frames with both playing: {frames}");
        assert_eq!(
            apart, 0,
            "the decks stepped apart on {apart} of {frames} frames"
        );
    }

    /// **A tile puts a beat where it falls, on the edge that meets the other deck** (#526):
    /// a grid at 120 from 0 has a bar at 2.0 s, a quarter of the way across a tile from 1.0 to
    /// 5.0 s; deck a's tick runs up from the tick row's bottom, deck b's down from its top, and
    /// deck a's waveform stands on its ticks while deck b's hangs from them.
    #[test]
    fn a_tile_puts_a_beat_where_it_falls() {
        let cell = Cell {
            across: 10,
            down: 20,
        };
        let ink = Ink {
            wave: [1, 1, 1],
            beat: [2, 2, 2],
            bar: [3, 3, 3],
            phrase: [4, 4, 4],
            behind: [5, 5, 5],
            looping: [6, 6, 6],
        };
        let grid = Grid {
            bpm_milli: 120_000,
            first_beat_us: 0,
            bar_phase: 0,
            analyser: 1,
        };
        for upward in [true, false] {
            let tile = Tile {
                from: 1.0,
                to: 5.0,
                grid: Some(grid),
                phrase: 8,
                phrase_starts: Default::default(),
                upward,
                looped: None,
                columns: 8,
                cell,
                ink,
            };
            let peaks = vec![128u8; 80];
            let p = tile.picture(&peaks);
            let at = |x: usize, y: usize| {
                let i = (y * p.width + x) * 4;
                [p.rgba[i], p.rgba[i + 1], p.rgba[i + 2]]
            };
            let ticks_y = if upward { 59 } else { 0 };
            // **Anywhere in the tick row**, so it holds whichever edge a tick is drawn from.
            let row = if upward { 40..60 } else { 0..20 };
            let ticks = (0..p.width)
                .filter(|x| row.clone().any(|y| at(*x, y) != [0, 0, 0]))
                .count();
            assert!(ticks >= 8, "no ticks drawn at all: {ticks}");
            assert_eq!(
                at(20, ticks_y),
                [3, 3, 3],
                "the bar at 2.0 s is not at pixel 20"
            );
            assert_eq!(at(19, ticks_y), [0, 0, 0], "the bar is a pixel early");
            assert_eq!(
                at(30, ticks_y),
                [2, 2, 2],
                "the beat at 2.5 s is not at pixel 30"
            );
            // A beat's tick is half the row: from the meeting edge, not the far one.
            let far = if upward { 40 } else { 19 };
            assert_eq!(
                at(30, far),
                [0, 0, 0],
                "the beat's tick is on the wrong edge"
            );
            // The waveform at half its height, against the tick row.
            let (near, away) = if upward { (39, 0) } else { (20, 59) };
            assert_eq!(
                at(5, near),
                [1, 1, 1],
                "the waveform is not against its ticks"
            );
            assert_eq!(
                at(5, away),
                [0, 0, 0],
                "the waveform is not against its ticks"
            );
            // **A loop on is a band along the meeting edge** (#576): 3.0 s to 4.0 s is pixels
            // 40 to 60; between its beats the band, past its out nothing.
            let looping = Tile {
                looped: Some((3.0, 4.0)),
                ..tile
            };
            let p = looping.picture(&peaks);
            let at = |x: usize, y: usize| {
                let i = (y * p.width + x) * 4;
                [p.rgba[i], p.rgba[i + 1], p.rgba[i + 2]]
            };
            assert_eq!(at(45, ticks_y), [6, 6, 6], "no band across the loop");
            assert_eq!(at(65, ticks_y), [0, 0, 0], "the band ran past the out");
            assert_ne!(
                looping.key(&peaks),
                tile.key(&peaks),
                "a loop is a new tile"
            );
        }
    }

    /// **A column's peak is the loudest bin it covers**, the bins being fiftieths of a second;
    /// before the track's start and past its end there is nothing.
    #[test]
    fn a_columns_peak_is_the_loudest_bin_it_covers() {
        let detail = [10u8, 200, 30, 40];
        assert_eq!(column_peak(&detail, 0.0, 0.04), 200, "the first two bins");
        assert_eq!(column_peak(&detail, 0.04, 0.08), 40);
        assert_eq!(column_peak(&detail, -0.1, -0.01), 0, "before the start");
        assert_eq!(column_peak(&detail, 1.0, 1.1), 0, "past the end");
    }

    /// **A deck on a beat shows the beat on its playhead** (#477): the middle column is `┃` on
    /// a 1, `│` on another beat, and the plain mark between beats — and a playhead a hair
    /// past the beat, as one sought there comes back from frames, is still on it. The grid
    /// is 120 from 0 with bars on beats 0, 4, 8, so 2.0 s is a 1 and 2.5 s a beat.
    #[test]
    fn a_deck_on_a_beat_shows_the_beat_on_its_playhead() {
        let grid = Grid {
            bpm_milli: 120_000,
            first_beat_us: 0,
            bar_phase: 0,
            analyser: 1,
        };
        let (columns, per_column) = (61, 0.1);
        let centre =
            |at: f64| tick_row(Some(&grid), at, 1.0, columns, per_column, '╋')[columns / 2].0;
        assert_eq!(centre(2.0 + 1e-9), '┃', "a hair past the 1");
        assert_eq!(centre(2.0 - 1e-9), '┃', "a hair before the 1");
        assert_eq!(centre(2.5), '│', "on a beat");
        assert_eq!(centre(2.25), '╋', "between beats");
        // The row has ticks either side, so the middle is not the only thing it draws.
        let row = tick_row(Some(&grid), 2.25, 1.0, columns, per_column, '╋');
        assert!(
            row.iter().filter(|(g, _)| *g == '┃').count() >= 1,
            "no bars drawn at all"
        );
    }

    /// **The waveform holds its shape as it scrolls** (#475): a playhead a fraction of a
    /// column on draws the same columns, or the same ones moved over by one — never the
    /// same stretch of track at a different height. A detail of varied peaks, so the shapes
    /// could differ; checked first that a whole column on is not the same picture, which
    /// would make the comparison say nothing.
    #[test]
    fn the_waveform_holds_its_shape_as_it_scrolls() {
        let detail: Vec<u8> = (0..2000u32)
            .map(|i| ((i * 97 + i * i * 13) % 256) as u8)
            .collect();
        let (columns, per_column, rate) = (60, 0.05 * 1.03, 1.0);
        let at = 10.0;
        let base = wave_rows(&detail, at, rate, columns, per_column);
        let moved = wave_rows(&detail, at + per_column, rate, columns, per_column);
        assert_ne!(base, moved, "a column on must be a different picture");
        let shifted =
            |rows: &[String; 2]| rows.clone().map(|r| r.chars().skip(1).collect::<String>());
        let trimmed = |rows: &[String; 2]| {
            rows.clone()
                .map(|r| r.chars().take(columns - 1).collect::<String>())
        };
        assert_eq!(
            shifted(&base),
            trimmed(&moved),
            "a column on is the picture moved by one"
        );
        for step in 1..10 {
            let now = wave_rows(
                &detail,
                at + per_column * f64::from(step) / 10.0,
                rate,
                columns,
                per_column,
            );
            assert!(
                now == base || shifted(&base) == trimmed(&now),
                "{step}/10 of a column on, the picture changed shape"
            );
        }
    }

    /// **A tick is the beat that falls in the column**, a bar where the grid's bar opens: a
    /// 120 grid from 0 with its second beat a downbeat, so beats at 0.5 s and bars at 0.5,
    /// 2.5 — checked against the column a beat falls in and the one either side of it.
    #[test]
    fn a_tick_is_the_beat_that_falls_in_the_column() {
        let grid = Grid {
            bpm_milli: 120_000,
            first_beat_us: 0,
            bar_phase: 1,
            analyser: 1,
        };
        assert_eq!(tick_in(&grid, 0.45, 0.55), Tick::Bar, "beat 1 opens a bar");
        assert_eq!(tick_in(&grid, 0.95, 1.05), Tick::Beat, "beat 2");
        assert_eq!(tick_in(&grid, 1.05, 1.45), Tick::None, "between beats");
        assert_eq!(
            tick_in(&grid, 2.45, 2.55),
            Tick::Bar,
            "beat 5 opens the next"
        );
    }
}
