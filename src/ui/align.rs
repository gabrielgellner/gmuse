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

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use crate::audio::deck::{DETAIL_PER_SECOND, DeckId, Grid};
use crate::audio::mixing::Mixing;

use super::{Context, pane_block, theme};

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

/// **Draw the view** over `area`, from what the engine said and each deck's detail.
pub fn draw(
    frame: &mut Frame,
    area: Rect,
    theme: &theme::Theme,
    ctx: &Context<'_>,
    mixing: &Mixing,
) {
    let block = pane_block(theme, "in time", false);
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let columns = usize::from(inner.width);
    if columns < 8 || inner.height < 6 {
        return;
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
    let mut lines: Vec<Line> = Vec::new();
    for (i, deck) in DeckId::ALL.into_iter().enumerate() {
        let d = &mixing.decks[i];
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
}

#[cfg(test)]
mod tests {
    use super::*;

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
