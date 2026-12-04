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
/// A page with no grid, in seconds.
const SECONDS_A_PAGE: f64 = 16.0;

/// **The stretch of the track a page shows**: where it starts and how long it is, in seconds.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Window {
    pub start: f64,
    pub length: f64,
}

impl Window {
    /// **The page `at` is on** (E-2): a phrase of `grid`, starting on a phrase's first downbeat
    /// counted from the grid's first bar, or sixteen seconds with no grid. So a target walking
    /// across a page turns it at the next phrase, and a page always starts on a 1.
    pub fn of(grid: Option<&Grid>, phrase: u8, at: f64) -> Window {
        match grid {
            Some(grid) => {
                let beats = 4.0 * f64::from(phrase.max(1));
                let phase = f64::from(grid.bar_phase);
                let page = ((grid.beats_at(at) - phase) / beats).floor();
                Window {
                    start: grid.beat_seconds(page * beats + phase),
                    length: beats * grid.period(),
                }
            }
            None => Window {
                start: (at / SECONDS_A_PAGE).floor() * SECONDS_A_PAGE,
                length: SECONDS_A_PAGE,
            },
        }
    }

    /// **Where `at` falls across `width` pixels**, or `None` off the page.
    pub fn pixel(self, at: f64, width: usize) -> Option<usize> {
        let x = (at - self.start) / self.length * width as f64;
        (x >= 0.0 && x < width as f64).then_some(x as usize)
    }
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
}

/// What a page is drawn from, apart from the detail: enough to say when it must be drawn again.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Page {
    pub window: Window,
    pub grid: Option<Grid>,
    pub phrase: u8,
    pub cue: f64,
    pub marks: crate::audio::Marks,
    pub columns: usize,
    pub rows: usize,
    pub cell: Cell,
    pub ink: Ink,
}

impl Page {
    /// What the page shows, as one number, so the same page is not sent twice.
    pub fn key(&self, detail: &[u8]) -> u64 {
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        detail.hash(&mut hasher);
        self.window.start.to_bits().hash(&mut hasher);
        self.window.length.to_bits().hash(&mut hasher);
        self.grid.hash(&mut hasher);
        self.phrase.hash(&mut hasher);
        self.cue.to_bits().hash(&mut hasher);
        for at in self.marks.iter() {
            at.map(f32::to_bits).hash(&mut hasher);
        }
        (self.columns, self.rows, self.cell, self.ink).hash(&mut hasher);
        hasher.finish()
    }

    /// **The page in pixels**: the grid behind — bars down the whole height, beats as ticks at
    /// the top and bottom — the waveform over it from the detail overview (#468), mirrored about
    /// its middle, and over that the phrase lines, the cue point and the hot cues.
    pub fn picture(&self, detail: &[u8]) -> Picture {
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
        // The grid, behind.
        let mut phrases = Vec::new();
        if let Some(grid) = self.grid {
            let phase = f64::from(grid.bar_phase);
            let first = grid.beats_at(self.window.start).ceil() as i64;
            let last = grid
                .beats_at(self.window.start + self.window.length)
                .floor() as i64;
            for beat in first..=last {
                let Some(x) = self.window.pixel(grid.beat(beat), width) else {
                    continue;
                };
                let in_bar = (beat as f64 - phase).rem_euclid(4.0) == 0.0;
                let in_phrase =
                    (beat as f64 - phase).rem_euclid(4.0 * f64::from(self.phrase.max(1))) == 0.0;
                if in_phrase {
                    phrases.push(x);
                } else if in_bar {
                    column(x, self.ink.bar, &mut (0..height));
                } else {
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
            let at = self.window.start + (x as f64 + 0.5) / width as f64 * self.window.length;
            let bin = (at * DETAIL_PER_SECOND as f64).floor();
            let peak = if bin >= 0.0 && (bin as usize) < detail.len() {
                f32::from(detail[bin as usize]) / 255.0
            } else {
                0.0
            };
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
        for at in self.marks.iter().flatten() {
            if let Some(x) = self.window.pixel(f64::from(*at), width) {
                column(x, self.ink.mark, &mut (0..height));
            }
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
    let [ruler_place, wave_place, rows_place] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Min(2),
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
    let window = Window::of(d.grid.as_ref(), d.phrase, target);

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
    };
    let page = Page {
        window,
        grid: d.grid,
        phrase: d.phrase,
        cue: d.cue,
        marks: d.marks,
        columns,
        rows,
        cell: ui.cell,
        ink,
    };

    let mut lines: Vec<Line<'static>> = Vec::with_capacity(rows);
    let width = columns * ui.cell.across;
    let head = window.pixel(at, width);
    let ghost = d.ghost.and_then(|g| window.pixel(g, width));
    if ui.graphics {
        use super::graphics::{id_color, placeholder_cells};
        let key = page.key(&detail);
        let picture = {
            let mut cached = ui.editor_page.borrow_mut();
            if cached.as_ref().is_none_or(|(k, _)| *k != key) {
                *cached = Some((key, page.picture(&detail)));
            }
            cached
                .as_ref()
                .map(|(_, p)| p.clone())
                .unwrap_or_else(|| page.picture(&detail))
        };
        let mut pictures = ui.pictures.borrow_mut();
        pictures.want(PAGE_ID, key, || picture.clone());
        // The moving lines: the ghost under, the playhead over, sharing a cell when they meet.
        let line_of = |role: theme::Role, x: usize| {
            (
                x / ui.cell.across,
                waveform::Line {
                    pixel: x % ui.cell.across,
                    line: rgb(role),
                    edge: edge(role),
                },
            )
        };
        let mut cells: Vec<(usize, Vec<waveform::Line>)> = Vec::with_capacity(2);
        for (column, mark) in ghost
            .map(|x| line_of(theme::Role::Ghost, x))
            .into_iter()
            .chain(head.map(|x| line_of(theme::Role::Playhead, x)))
        {
            match cells.iter_mut().find(|(c, _)| *c == column) {
                Some((_, marks)) => marks.push(mark),
                None => cells.push((column, vec![mark])),
            }
        }
        cells.sort_by_key(|(column, _)| *column);
        let ids = [PAGE_ID + 1, PAGE_ID + 2];
        for ((column, marks), id) in cells.iter().zip(ids) {
            let mut hasher = std::collections::hash_map::DefaultHasher::new();
            (key, column, marks).hash(&mut hasher);
            pictures.want(id, hasher.finish(), || {
                cell_of(&picture, ui.cell, *column, marks)
            });
        }
        let placed = Style::new().fg(id_color(PAGE_ID));
        for row in 0..rows {
            let mut spans = vec![Span::raw(" ")];
            let mut from = 0;
            for ((column, _), id) in cells.iter().zip(ids) {
                spans.push(Span::styled(placeholder_cells(row, from..*column), placed));
                spans.push(Span::styled(
                    placeholder_cells(row, 0..1),
                    Style::new().fg(id_color(id)),
                ));
                from = column + 1;
            }
            spans.push(Span::styled(placeholder_cells(row, from..columns), placed));
            lines.push(Line::from(spans));
        }
    } else {
        lines = text_page(
            &detail, window, columns, rows, &page, theme, head, ghost, width,
        );
    }
    frame.render_widget(Paragraph::new(ruler(&page, columns, theme)), ruler_place);
    frame.render_widget(Paragraph::new(lines), wave_place);
    frame.render_widget(
        Paragraph::new(readouts(&d, focus, window, length, theme)),
        rows_place,
    );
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
fn ruler(page: &Page, columns: usize, theme: &theme::Theme) -> Line<'static> {
    let mut row = vec![' '; columns + 2];
    let mut put = |at: f64, label: String| {
        if let Some(x) = page.window.pixel(at, columns) {
            let x = x + 1;
            if label.chars().count() + x <= row.len()
                && row[x..x + label.len()].iter().all(|c| *c == ' ')
            {
                for (i, c) in label.chars().enumerate() {
                    row[x + i] = c;
                }
            }
        }
    };
    match page.grid {
        Some(grid) => {
            let phase = f64::from(grid.bar_phase);
            let first = ((grid.beats_at(page.window.start) - phase) / 4.0).ceil() as i64;
            let last = ((grid.beats_at(page.window.start + page.window.length) - phase) / 4.0)
                .floor() as i64;
            for bar in first..=last {
                let at = grid.beat_seconds(bar as f64 * 4.0 + phase);
                put(at, format!("{}", bar + 1));
            }
        }
        None => {
            let mut at = page.window.start;
            while at < page.window.start + page.window.length {
                put(at, super::mixer::signed_clock(at));
                at += 4.0;
            }
        }
    }
    Line::from(Span::styled(
        row.into_iter().collect::<String>(),
        theme.get(theme::Role::StatusDim),
    ))
}

/// **In text**, for a terminal without images: a bar a column from the detail, the playhead
/// `┃` and the ghost `│` on their columns.
#[allow(clippy::too_many_arguments)]
fn text_page(
    detail: &[u8],
    window: Window,
    columns: usize,
    rows: usize,
    _page: &Page,
    theme: &theme::Theme,
    head: Option<usize>,
    ghost: Option<usize>,
    width: usize,
) -> Vec<Line<'static>> {
    const EIGHTHS: [char; 9] = [' ', '▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];
    let column_of = |x: Option<usize>| x.map(|x| x * columns / width.max(1));
    let (head, ghost) = (column_of(head), column_of(ghost));
    let heights: Vec<usize> = (0..columns)
        .map(|c| {
            let from = window.start + c as f64 / columns as f64 * window.length;
            let to = window.start + (c + 1) as f64 / columns as f64 * window.length;
            let (a, b) = (
                (from * DETAIL_PER_SECOND as f64).max(0.0) as usize,
                (to * DETAIL_PER_SECOND as f64).max(0.0) as usize,
            );
            let peak = detail
                .get(a.min(detail.len())..b.max(a + 1).min(detail.len()))
                .and_then(|s| s.iter().max())
                .copied()
                .unwrap_or(0);
            (f32::from(peak) / 255.0 * (rows * 8) as f32).round() as usize
        })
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
fn readouts(
    d: &Deck,
    focus: Focus,
    window: Window,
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
        let (beat, bar) = super::mixer::in_bar(&grid, at);
        first.push(Span::styled(
            format!(
                "   bar {bar}.{}   {:.1} bpm   phrase {}",
                beat + 1,
                grid.bpm() * d.rate,
                d.phrase
            ),
            dim,
        ));
    } else {
        first.push(Span::styled("   no beat grid", dim));
    }
    let ghost = match d.ghost {
        Some(g) => format!(
            "  ghost {} {}",
            if d.ghost_playing { "▶" } else { "⏸" },
            clock(g)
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
    let second = Line::from(vec![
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
    let third = Line::from(Span::styled(
        format!(
            "  page {page} of {pages}, {:.1} s   {}   tab the next · h l a beat · k j a bar · {{ }} a phrase",
            window.length,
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
            Window::of(Some(&GRID), 8, 10.0),
            Window {
                start: 0.5,
                length: 16.0
            }
        );
        assert_eq!(Window::of(Some(&GRID), 8, 16.4).start, 0.5);
        assert_eq!(
            Window::of(Some(&GRID), 8, 16.5).start,
            16.5,
            "the page turns"
        );
        assert_eq!(
            Window::of(Some(&GRID), 16, 20.0).length,
            32.0,
            "a phrase of sixteen"
        );
        assert_eq!(
            Window::of(Some(&GRID), 8, 0.2).start,
            -15.5,
            "the lead-in's page"
        );
        assert_eq!(
            Window::of(None, 8, 37.0),
            Window {
                start: 32.0,
                length: 16.0
            }
        );
    }

    /// **The grid is in the page where it falls, and the marks over the waveform.** A page of
    /// eight 8-pixel cells over 16 s: a pixel is 0.25 s. The bar at 2.5 s is column 8 (bar
    /// colour, full height); the beat at 1.0 s is column 2 (a tick, top and bottom only); the
    /// phrase at 0.5 s is column 0; the cue at 3.0 s is column 10 and hot cue a at 5.0 s
    /// column 18, both over the loud waveform. A silent track, so the grid is all there is
    /// below the marks.
    #[test]
    fn the_grid_and_the_marks_are_drawn_where_they_fall() {
        let ink = Ink {
            wave: [1, 1, 1],
            beat: [2, 2, 2],
            bar: [3, 3, 3],
            phrase: [4, 4, 4],
            cue: [5, 5, 5],
            mark: [6, 6, 6],
        };
        let mut marks = crate::audio::Marks::default();
        marks[0] = Some(5.0);
        let page = Page {
            window: Window::of(Some(&GRID), 8, 1.0),
            grid: Some(GRID),
            phrase: 8,
            cue: 3.0,
            marks,
            columns: 8,
            rows: 2,
            cell: Cell::default(),
            ink,
        };
        let loud = vec![255u8; 60 * DETAIL_PER_SECOND];
        let silent = vec![0u8; 60 * DETAIL_PER_SECOND];
        let at = |p: &Picture, x: usize, y: usize| p.rgba[(y * p.width + x) * 4..][..3].to_vec();
        let p = page.picture(&silent);
        assert_eq!((p.width, p.height), (64, 32));
        assert_eq!(at(&p, 0, 16), [4, 4, 4], "the phrase's 1, at its start");
        assert_eq!(at(&p, 8, 16), [3, 3, 3], "bar 2's 1, down the middle");
        assert_eq!(at(&p, 2, 0), [2, 2, 2], "a beat, at the top");
        assert_eq!(at(&p, 2, 16), [0, 0, 0], "a beat is a tick, not a line");
        let p = page.picture(&loud);
        assert_eq!(at(&p, 8, 16), [1, 1, 1], "the waveform over a bar line");
        assert_eq!(at(&p, 0, 16), [4, 4, 4], "the phrase over the waveform");
        assert_eq!(at(&p, 10, 16), [5, 5, 5], "the cue over the waveform");
        assert_eq!(at(&p, 18, 16), [6, 6, 6], "hot cue a over the waveform");
        assert_ne!(
            page.key(&loud),
            Page { cue: 3.5, ..page }.key(&loud),
            "a cue moved is a new page"
        );
        // **A cell is the page's own pixels with the line through it.**
        let line = waveform::Line {
            pixel: 4,
            line: [9, 9, 9],
            edge: [7, 7, 7],
        };
        let c = cell_of(&p, Cell::default(), 1, &[line]);
        assert_eq!((c.width, c.height), (8, 32));
        assert_eq!(at(&c, 4, 16), [9, 9, 9]);
        assert_eq!(at(&c, 0, 16), at(&p, 8, 16), "the rest is the page's");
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
