//! **Level meters, as vimtracker draws its main one** — #426.
//!
//! Left and right bars rising from the bottom in eighths of a cell, coloured by how high they
//! reach: green, then yellow, then the hot colour toward full scale. In each bar the **solid
//! part is the average** — the power, followed over 0.3 s, which is how loud the sound seems —
//! and a **dimmer trail above it is the peak**, which jumps up at once and falls at 24 dB a
//! second; the **highest recent peak is held** as a `▔` for a second and a half. A scale runs
//! down the main column's side and the held peak is its readout.
//!
//! The engine sends a window's peak and RMS per side at most 30 times a second (#426); every
//! movement between — the fall, the hold, the following — is here, a frame at a time, so the
//! socket never carries more than levels. The tuning and the scale are vimtracker's
//! (`services/meter.rs`, `widgets/meter.rs`), copied rather than shared, as its DSP was.

use std::time::Duration;

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use crate::audio::meter::{FLOOR_DB, Level, Meters, db};

use super::theme::{Role, Theme};

/// How fast a bar falls, in dB per second.
const FALL_DB_PER_SECOND: f32 = 24.0;
/// How long the highest level stays marked, in seconds.
const HOLD_SECONDS: f32 = 1.5;
/// How long the average takes to follow the sound, in seconds. A VU meter uses 0.3.
const AVERAGE_SECONDS: f32 = 0.3;
/// The top of the scale, in dB. A level can go higher, and the readout still says so.
pub const TOP_DB: f32 = 6.0;

/// **The scale, as dB and height**, Ableton Live's shape by way of vimtracker: an even spread
/// above −20 for detail near full level, tightening below it.
const SCALE: [(f32, f32); 8] = [
    (FLOOR_DB, 0.0),
    (-60.0, 0.02),
    (-50.0, 0.07),
    (-40.0, 0.14),
    (-30.0, 0.28),
    (-20.0, 0.45),
    (0.0, 0.873),
    (TOP_DB, 1.0),
];

/// How high up the scale a level sits, from 0 to 1.
pub fn height_of(db: f32) -> f32 {
    let db = db.clamp(FLOOR_DB, TOP_DB);
    for pair in SCALE.windows(2) {
        let ((low_db, low), (high_db, high)) = (pair[0], pair[1]);
        if db <= high_db {
            return low + (db - low_db) / (high_db - low_db) * (high - low);
        }
    }
    1.0
}

/// The level at a height on the scale — the reverse of [`height_of`].
pub fn db_at(height: f32) -> f32 {
    let height = height.clamp(0.0, 1.0);
    for pair in SCALE.windows(2) {
        let ((low_db, low), (high_db, high)) = (pair[0], pair[1]);
        if height <= high {
            return low_db + (height - low) / (high - low) * (high_db - low_db);
        }
    }
    TOP_DB
}

/// A value that jumps up at once, falls slowly, and remembers its recent highest.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Held {
    /// Where the bar is now.
    pub now: f32,
    /// The recent highest.
    pub top: f32,
    left: f32,
}

impl Default for Held {
    fn default() -> Self {
        Self {
            now: FLOOR_DB,
            top: FLOOR_DB,
            left: 0.0,
        }
    }
}

impl Held {
    /// Move on by `seconds`, given what it is now.
    pub fn update(&mut self, value: f32, seconds: f32) {
        let fall = FALL_DB_PER_SECOND * seconds;
        self.now = (self.now - fall).max(value).max(FLOOR_DB);
        if self.now >= self.top {
            self.top = self.now;
            self.left = HOLD_SECONDS;
        } else if self.left > 0.0 {
            self.left -= seconds;
        } else {
            self.top = (self.top - fall).max(self.now);
        }
    }
}

/// One side's bar: its peak, held, and its average power.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Side {
    pub peak: Held,
    power: f32,
}

impl Side {
    /// The average, in dB.
    pub fn average(&self) -> f32 {
        if self.power > 0.0 {
            (10.0 * self.power.log10()).max(FLOOR_DB)
        } else {
            FLOOR_DB
        }
    }
}

/// A stereo meter as it moves.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Motion {
    pub sides: [Side; 2],
}

impl Motion {
    /// **Move on by `seconds`**, given a window's level.
    pub fn update(&mut self, level: Level, seconds: f32) {
        let follow = 1.0 - (-seconds / AVERAGE_SECONDS).exp();
        for (c, side) in self.sides.iter_mut().enumerate() {
            side.peak.update(db(level.peak[c]), seconds);
            let power = level.rms[c] * level.rms[c];
            side.power += (power - side.power) * follow;
        }
    }

    /// The highest recent peak of either side.
    pub fn top(&self) -> f32 {
        self.sides[0].peak.top.max(self.sides[1].peak.top)
    }
}

/// **Every meter the mixer draws, as they move.**
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Meterboard {
    pub player: Motion,
    pub decks: [Motion; 2],
    pub program: Motion,
    pub cue: Motion,
}

impl Meterboard {
    /// Move every meter on by `elapsed`, given what was read in it.
    pub fn update(&mut self, read: &Meters, elapsed: Duration) {
        // A long gap — the mixer just opened — is one frame's movement, not a fall to the floor
        // computed all at once and then shown.
        let seconds = elapsed.as_secs_f32().min(0.1);
        self.player.update(read.player, seconds);
        self.decks[0].update(read.decks[0], seconds);
        self.decks[1].update(read.decks[1], seconds);
        self.program.update(read.program, seconds);
        self.cue.update(read.cue, seconds);
    }
}

/// Partial blocks, from one eighth of a cell up to a whole one.
const EIGHTHS: [char; 9] = [' ', '▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];

/// **The colour of a level**: green to −18 dB, blending to yellow at −6 and the hot colour at
/// 0, and over beyond — vimtracker's stops. Blended in red, green and blue, with a named colour
/// taken as the Frappé one the default theme means by it ([`super::theme::rgb_of`]): a meter
/// that stepped between three named colours drew three bands where vimtracker draws a fade.
pub fn level_color(theme: &Theme, db: f32) -> Color {
    let rgb = |role| super::theme::rgb_of(theme.get(role).fg);
    if db > 0.0 {
        return Color::Rgb(
            rgb(Role::MeterOver)[0],
            rgb(Role::MeterOver)[1],
            rgb(Role::MeterOver)[2],
        );
    }
    let stops = [
        (-18.0, rgb(Role::MeterLow)),
        (-6.0, rgb(Role::MeterMid)),
        (0.0, rgb(Role::MeterHigh)),
    ];
    if db <= stops[0].0 {
        let [r, g, b] = stops[0].1;
        return Color::Rgb(r, g, b);
    }
    for pair in stops.windows(2) {
        let ((low_db, low), (high_db, high)) = (pair[0], pair[1]);
        if db <= high_db {
            return super::theme::mix(low, high, (db - low_db) / (high_db - low_db));
        }
    }
    let [r, g, b] = stops[2].1;
    Color::Rgb(r, g, b)
}

/// The trail's version of a colour: pushed back toward the background, as vimtracker's is.
fn dimmed(color: Color) -> Color {
    super::theme::mix(super::theme::rgb_of(Some(color)), super::theme::BASE, 0.55)
}

/// **One row of one side's bar**, counting rows up from the bottom, `width` cells wide.
///
/// The cell the average ends in is filled behind with the trail's colour when the peak runs on
/// past it, so the solid part and the trail above it meet with no gap — the cell's own glyph
/// can only draw the part from the bottom, and the background is the rest of it.
pub fn level_cell(
    theme: &Theme,
    row: usize,
    rows: usize,
    side: &Side,
    width: usize,
) -> Span<'static> {
    let eighths = |db: f32| (height_of(db) * (rows * 8) as f32).round() as usize;
    let start = row * 8;
    let solid = eighths(side.average()).saturating_sub(start).min(8);
    let light = eighths(side.peak.now).saturating_sub(start).min(8);
    let bright = level_color(theme, db_at((row as f32 + 0.5) / rows as f32));
    let held = eighths(side.peak.top);
    let style = Style::new();
    let (symbol, style) = if solid == 8 {
        ('█', style.fg(bright))
    } else if light == 0 {
        // Only the held top shows above the bar.
        let marked = side.peak.top > FLOOR_DB && held.saturating_sub(1) / 8 == row;
        (if marked { '▔' } else { ' ' }, style.fg(bright))
    } else if solid > 0 {
        let behind = if light == 8 {
            style.bg(dimmed(bright))
        } else {
            style
        };
        (EIGHTHS[solid], behind.fg(bright))
    } else {
        (EIGHTHS[light], style.fg(dimmed(bright)))
    };
    Span::styled(symbol.to_string().repeat(width), style)
}

/// Scale marks, most wanted first, since a short meter cannot fit them all.
const MARKS: [i32; 8] = [0, 6, -12, -24, -6, -48, -18, -36];

/// The scale's mark for each row, counting rows up from the bottom.
fn marks(rows: usize) -> Vec<Option<i32>> {
    let mut labels = vec![None; rows];
    for mark in MARKS {
        let row = ((height_of(mark as f32) * rows as f32) as usize).min(rows - 1);
        if labels[row].is_none() {
            labels[row] = Some(mark);
        }
    }
    labels
}

/// How wide the main column is: a scale, then L, R and C bars with gaps between.
pub const MAIN_WIDTH: u16 = 13;

/// **The main column** — the program's left and right, and the cue — with a scale down its
/// side and the held peak as its readout.
pub fn draw_main(frame: &mut Frame, area: Rect, theme: &Theme, board: &Meterboard) {
    let rows = usize::from(area.height.saturating_sub(3));
    if rows == 0 {
        return;
    }
    let top = board.program.top();
    let readout = if top > FLOOR_DB {
        let top = top.round() + 0.0;
        if top > 0.0 {
            format!("{top:+.0}")
        } else {
            format!("{top:.0}")
        }
    } else {
        "--".into()
    };
    let dim = theme.get(Role::StatusDim);
    let mut lines = vec![
        Line::styled(
            "     main",
            theme.get(Role::StatusText).add_modifier(Modifier::BOLD),
        ),
        Line::styled(
            format!("     {readout:>5}"),
            Style::new().fg(level_color(theme, top)),
        ),
    ];
    // The cue is one bar, the louder of its sides: it is what the headphones are fed, and a
    // pair would be the program's twice over in the common case.
    let cue = Side {
        peak: if board.cue.sides[0].peak.now >= board.cue.sides[1].peak.now {
            board.cue.sides[0].peak
        } else {
            board.cue.sides[1].peak
        },
        power: board.cue.sides[0].power.max(board.cue.sides[1].power),
    };
    let labels = marks(rows);
    for row in (0..rows).rev() {
        let label = labels[row].map_or(String::new(), |mark| mark.to_string());
        lines.push(Line::from(vec![
            Span::styled(format!(" {label:>3} "), dim),
            level_cell(theme, row, rows, &board.program.sides[0], 2),
            Span::raw(" "),
            level_cell(theme, row, rows, &board.program.sides[1], 2),
            Span::raw(" "),
            level_cell(theme, row, rows, &cue, 2),
        ]));
    }
    lines.push(Line::styled("     L  R  C", dim));
    frame.render_widget(Paragraph::new(lines), area);
}

/// How wide a strip's meter is: L and R, a cell each, with a gap.
pub const STRIP_WIDTH: u16 = 4;

/// How wide its fader is: a cell, and a gap from the meter.
pub const FADER_WIDTH: u16 = 2;

/// **A channel's fader, as drawn beside its meter** — #465: where it is, in dB on the meter's
/// own scale, so the level set and the level heard are read against one ruler; and whether
/// it is the field under the cursor.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Fader {
    pub db: f32,
    pub here: bool,
}

/// **The fader's cell on one row**, counting up from the bottom: filled in eighths to its
/// height, over a track the height of the meter, as vimtracker draws one.
pub fn fader_cell(theme: &Theme, row: usize, rows: usize, fader: Fader) -> Span<'static> {
    let filled = if fader.db <= FLOOR_DB {
        0
    } else {
        (height_of(fader.db) * (rows * 8) as f32).round() as usize
    };
    let here = filled.saturating_sub(row * 8).min(8);
    let role = if fader.here {
        Role::SelectionFocused
    } else {
        Role::Fader
    };
    let track = theme.get(Role::FaderTrack);
    let style = theme.get(role);
    let style = match track.bg {
        Some(bg) => style.bg(bg),
        None => style,
    };
    Span::styled(EIGHTHS[here].to_string(), style)
}

/// **A strip's meter and its fader**: left and right, the full height of `area`, and the
/// fader beside them — outside them, so a mirrored strip's meter is still the inner edge.
pub fn draw_strip(
    frame: &mut Frame,
    area: Rect,
    theme: &Theme,
    motion: &Motion,
    fader: Fader,
    mirrored: bool,
) {
    let rows = usize::from(area.height);
    if rows == 0 {
        return;
    }
    let lines: Vec<Line> = (0..rows)
        .rev()
        .map(|row| {
            let meter = [
                level_cell(theme, row, rows, &motion.sides[0], 1),
                Span::raw(" "),
                level_cell(theme, row, rows, &motion.sides[1], 1),
            ];
            let fader = fader_cell(theme, row, rows, fader);
            let spans: Vec<Span> = if mirrored {
                meter
                    .into_iter()
                    .chain([Span::raw(" "), fader, Span::raw(" ")])
                    .collect()
            } else {
                [Span::raw(" "), fader, Span::raw(" ")]
                    .into_iter()
                    .chain(meter)
                    .collect()
            };
            Line::from(spans)
        })
        .collect();
    frame.render_widget(Paragraph::new(lines), area);
}

#[cfg(test)]
mod tests {
    use super::*;

    const FRAME: f32 = 0.033;

    fn level(peak: f32, rms: f32) -> Level {
        Level {
            peak: [peak; 2],
            rms: [rms; 2],
        }
    }

    /// **A fader fills its track in eighths to its height on the meter's scale** — #465. At
    /// 0 dB that is 0.873 of ten rows, 69.84 eighths, so 70: eight full rows, six eighths on
    /// the ninth, nothing on the tenth. Down at the floor it is empty.
    #[test]
    fn a_fader_fills_to_its_height_on_the_meters_scale() {
        let theme = Theme::default();
        let cells = |db: f32| -> String {
            (0..10)
                .map(|row| {
                    fader_cell(&theme, row, 10, Fader { db, here: false })
                        .content
                        .to_string()
                })
                .collect()
        };
        assert_eq!(
            cells(0.0),
            format!("{}{}{}", "█".repeat(8), EIGHTHS[6], " ")
        );
        assert_eq!(cells(FLOOR_DB), " ".repeat(10));
        // Under the cursor it is the selection's colour, so the field is seen on the widget.
        let theme = Theme::default();
        let here = fader_cell(
            &theme,
            0,
            10,
            Fader {
                db: 0.0,
                here: true,
            },
        );
        let not = fader_cell(
            &theme,
            0,
            10,
            Fader {
                db: 0.0,
                here: false,
            },
        );
        assert_ne!(here.style.fg, not.style.fg);
    }

    #[test]
    fn the_scale_and_its_reverse_agree() {
        for db in [-60.0, -30.0, -12.0, -6.0, 0.0, 3.0] {
            assert!((db_at(height_of(db)) - db).abs() < 1e-3, "{db}");
        }
        assert_eq!(height_of(FLOOR_DB - 10.0), 0.0);
        assert_eq!(height_of(TOP_DB + 10.0), 1.0);
    }

    #[test]
    fn a_peak_jumps_holds_then_falls() {
        let mut held = Held::default();
        held.update(-6.0, FRAME);
        assert_eq!((held.now, held.top), (-6.0, -6.0), "up at once");
        // A second of silence: the bar falls 24 dB, the top holds.
        for _ in 0..30 {
            held.update(FLOOR_DB, FRAME);
        }
        assert!(
            (held.now - (-6.0 - 24.0 * 30.0 * FRAME)).abs() < 0.01,
            "{held:?}"
        );
        assert_eq!(held.top, -6.0, "the top let go inside its hold");
        // Past the hold it falls too.
        for _ in 0..30 {
            held.update(FLOOR_DB, FRAME);
        }
        assert!(held.top < -6.0, "{held:?}");
    }

    #[test]
    fn the_average_follows_over_a_third_of_a_second() {
        let mut motion = Motion::default();
        // A steady RMS of 0.5 is −6 dB. After 0.3 s it has come ~63% of the way in power.
        for _ in 0..9 {
            motion.update(level(0.5, 0.5), 0.0333);
        }
        let power = motion.sides[0].power;
        let want = 0.25 * (1.0 - (-0.3f32 / AVERAGE_SECONDS).exp());
        assert!((power - want).abs() < 0.01, "{power} vs {want}");
        // And long enough, it is the level.
        for _ in 0..100 {
            motion.update(level(0.5, 0.5), FRAME);
        }
        assert!((motion.sides[0].average() - -6.02).abs() < 0.05);
    }

    #[test]
    fn one_side_is_its_own() {
        let mut motion = Motion::default();
        motion.update(
            Level {
                peak: [0.5, 0.0],
                rms: [0.3, 0.0],
            },
            FRAME,
        );
        assert!(motion.sides[0].peak.now > -7.0);
        assert_eq!(
            motion.sides[1].peak.now, FLOOR_DB,
            "the right read the left"
        );
    }

    /// **A bar's rows, top to bottom: the held top, the peak's dim trail, the average** —
    /// vimtracker's own case: an average of −30 dB, a peak of −12, a top held at −3, in four
    /// rows two cells wide.
    #[test]
    fn a_bar_is_its_average_with_the_peak_dimmer_above_and_the_top_marked() {
        let theme = Theme::default();
        let side = Side {
            peak: Held {
                now: -12.0,
                top: -3.0,
                left: 1.0,
            },
            power: 0.001,
        };
        assert!((side.average() - -30.0).abs() < 1e-3);
        let rows: Vec<Span> = (0..4)
            .rev()
            .map(|row| level_cell(&theme, row, 4, &side, 2))
            .collect();
        let text: Vec<&str> = rows.iter().map(|s| s.content.as_ref()).collect();
        assert_eq!(text, ["▔▔", "▄▄", "▁▁", "██"]);
        let at = |row: f32| level_color(&theme, db_at((row + 0.5) / 4.0));
        // The trail is the row's colour set back; the average is the row's own.
        assert_eq!(rows[1].style.fg, Some(dimmed(at(2.0))));
        assert_eq!(rows[3].style.fg, Some(at(0.0)));
        // **No gap**: where the average ends inside a cell and the peak runs past it, the rest
        // of the cell is the trail's colour.
        assert_eq!(rows[2].style.fg, Some(at(1.0)));
        assert_eq!(
            rows[2].style.bg,
            Some(dimmed(at(1.0))),
            "the average's top cell has a gap"
        );
        assert_ne!(dimmed(at(1.0)), at(1.0));
    }

    /// **A named palette blends as an exact one does**, through Frappé's colours.
    #[test]
    fn the_colour_fades_from_green_through_yellow() {
        let theme = Theme::default();
        let rgb = |db: f32| match level_color(&theme, db) {
            Color::Rgb(r, g, b) => [r, g, b],
            other => panic!("{other:?} is not a colour to blend"),
        };
        let low = super::super::theme::rgb_of(theme.get(Role::MeterLow).fg);
        let mid = super::super::theme::rgb_of(theme.get(Role::MeterMid).fg);
        assert_eq!(rgb(-30.0), low);
        assert_eq!(rgb(-6.0), mid);
        // Halfway between the stops is neither stop: a fade, not a step.
        let between = rgb(-12.0);
        assert_ne!(between, low);
        assert_ne!(between, mid);
        // And each channel lies between the two stops'.
        for c in 0..3 {
            let (lo, hi) = (low[c].min(mid[c]), low[c].max(mid[c]));
            assert!(
                (lo..=hi).contains(&between[c]),
                "{between:?} is not between {low:?} and {mid:?}"
            );
        }
    }
}
