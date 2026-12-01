//! **View 4: the mixer** — #424, `ui-direction.md` step 6.
//!
//! The engine has had a mixer since #412 and two decks since #416, and nothing showed any of
//! it: a fader moved by `:deck b fader 30` was a number nobody could see again. This draws the
//! player and both decks as strips, side by side, with the routing and the recorder under
//! them, all from what the engine said (#419).
//!
//! **Every number on it is a field**, edited with view 5's keys — `=`/`-` nudge, `+`/`_` jump,
//! `x` resets, `K` picks, `enter` types — because each is a [`Knob`] and its edits are the
//! line's own commands (#422). `h` and `l` move between strips, keeping the row.

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use crate::audio::Band;
use crate::audio::deck::DeckId;
use crate::cmd::param::{DeckKnob, Kind, Knob, Reading, written_reading};

use super::{Context, Ui, pane_block, reading, theme};

/// A strip: the player, a deck, or what is shared by all of them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Strip {
    Player,
    Deck(DeckId),
    Master,
}

impl Strip {
    const ALL: [Strip; 4] = [
        Strip::Player,
        Strip::Deck(DeckId::A),
        Strip::Deck(DeckId::B),
        Strip::Master,
    ];

    fn title(self) -> String {
        match self {
            Strip::Player => "player".into(),
            Strip::Deck(d) => format!("deck {}", d.label()),
            Strip::Master => "out".into(),
        }
    }

    /// The fields down this strip, in the order the cursor visits them.
    fn knobs(self) -> Vec<Knob> {
        match self {
            Strip::Player => vec![
                Knob::Volume,
                Knob::Speed,
                Knob::Tempo,
                Knob::Eq(Band::High),
                Knob::Eq(Band::Mid),
                Knob::Eq(Band::Low),
                Knob::Filter,
                Knob::Pfl,
            ],
            Strip::Deck(d) => vec![
                Knob::Deck(d, DeckKnob::Fader),
                Knob::Deck(d, DeckKnob::Speed),
                Knob::Deck(d, DeckKnob::Pfl),
            ],
            Strip::Master => vec![
                Knob::Setting(crate::cmd::SettingKey::Routing),
                Knob::Setting(crate::cmd::SettingKey::CueMix),
            ],
        }
    }
}

/// **Every field, strip after strip** — the order `j` walks, so the cursor is one index the
/// way every other view's is.
pub(super) fn fields() -> Vec<(Strip, Knob)> {
    Strip::ALL
        .iter()
        .flat_map(|s| s.knobs().into_iter().map(move |k| (*s, k)))
        .collect()
}

/// The field under the cursor.
pub(super) fn knob_at(selected: usize) -> Option<Knob> {
    fields().get(selected).map(|(_, k)| *k)
}

/// **`h` and `l`: the same row in the next strip over**, or its last row if it is shorter.
pub(super) fn across(selected: usize, right: bool) -> usize {
    let all = fields();
    let Some((strip, _)) = all.get(selected) else {
        return selected;
    };
    let starts: Vec<usize> = Strip::ALL
        .iter()
        .map(|s| all.iter().position(|(x, _)| x == s).unwrap_or(0))
        .collect();
    let here = Strip::ALL.iter().position(|s| s == strip).unwrap_or(0);
    let row = selected - starts[here];
    let to = if right {
        (here + 1).min(Strip::ALL.len() - 1)
    } else {
        here.saturating_sub(1)
    };
    let len = Strip::ALL[to].knobs().len();
    starts[to] + row.min(len - 1)
}

/// The short name a field goes by inside its strip — the strip already says whose it is.
fn label(knob: Knob) -> &'static str {
    match knob {
        Knob::Volume | Knob::Deck(_, DeckKnob::Fader) => "fader",
        Knob::Speed | Knob::Deck(_, DeckKnob::Speed) => "speed",
        Knob::Tempo => "tempo",
        Knob::Eq(Band::High) => "high",
        Knob::Eq(Band::Mid) => "mid",
        Knob::Eq(Band::Low) => "low",
        Knob::Filter => "filter",
        Knob::Pfl | Knob::Deck(_, DeckKnob::Pfl) => "pfl",
        Knob::Setting(crate::cmd::SettingKey::Routing) => "routing",
        Knob::Setting(crate::cmd::SettingKey::CueMix) => "cue mix",
        Knob::Setting(_) => "setting",
    }
}

/// **A bar for a number** — vimtracker's `▕████▋   ▏`, in eighths. A knob whose range
/// straddles zero fills from the middle, so `speed -2` and `speed +2` lean opposite ways.
pub(super) fn bar(value: f64, min: f64, max: f64, width: usize) -> String {
    const EIGHTHS: [char; 9] = [' ', '▏', '▎', '▍', '▌', '▋', '▊', '▉', '█'];
    let span = (max - min).max(f64::EPSILON);
    let at = ((value.clamp(min, max) - min) / span * width as f64 * 8.0).round() as usize;
    if min < 0.0 && max > 0.0 {
        // Centred: a mark at zero, and whole cells from it out to the value.
        let cell = |v: f64| ((v - min) / span * width as f64).round() as usize;
        let (zero, to) = (cell(0.0), cell(value.clamp(min, max)));
        let cells: String = (0..width)
            .map(|i| {
                if (zero..to).contains(&i) || (to..zero).contains(&i) {
                    '█'
                } else if i == zero {
                    '│'
                } else {
                    ' '
                }
            })
            .collect();
        return format!("▕{cells}▏");
    }
    let cells: String = (0..width)
        .map(|i| {
            let filled = at.saturating_sub(i * 8).min(8);
            EIGHTHS[filled]
        })
        .collect();
    format!("▕{cells}▏")
}

pub(super) fn draw(frame: &mut Frame, area: Rect, ui: &Ui, ctx: &Context<'_>, focused: bool) {
    let theme = &ui.theme;
    let Some(mixing) = ctx.player.and_then(|p| p.mixing()) else {
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(
                "  nothing has said what the mixer is — no engine, or one from before #419",
                theme.get(theme::Role::StatusDim),
            )))
            .block(pane_block(theme, "mixer", focused)),
            area,
        );
        return;
    };
    let [strips, master] =
        Layout::vertical([Constraint::Min(8), Constraint::Length(5)]).areas(area);
    let columns = Layout::horizontal([Constraint::Ratio(1, 3); 3]).split(strips);
    let selected = ui.mixer_sel;
    let all = fields();
    // **Read once a frame** (#426): in a player that is its own, reading starts the next window.
    let meters = ctx.player.and_then(|p| p.meters()).unwrap_or_default();
    let text = theme.get(theme::Role::StatusText);
    let dim = theme.get(theme::Role::StatusDim);
    let playing = theme.get(theme::Role::StatusPlaying);

    for (place, strip) in [
        (columns[0], Strip::Player),
        (columns[1], Strip::Deck(DeckId::A)),
        (columns[2], Strip::Deck(DeckId::B)),
        (master, Strip::Master),
    ] {
        // **What is on it, and where** — read-only, above the fields.
        let mut lines: Vec<Line> = Vec::new();
        let head = match strip {
            Strip::Player => {
                let state = ctx.player.map(|p| p.state());
                let length = ui
                    .playback
                    .current
                    .and_then(|id| {
                        let rows: &dyn crate::model::rows::Listing = ctx.library;
                        rows.listed(id)
                    })
                    .map(|t| std::time::Duration::from_millis(t.duration_ms));
                let at = ctx.player.map(|p| p.position()).unwrap_or_default();
                Some(head_line(
                    state == Some(crate::audio::State::Playing),
                    length.map(|l| (at.as_secs_f64(), l.as_secs_f64())),
                ))
            }
            Strip::Deck(d) => {
                let deck = mixing.decks[d.index()];
                Some(head_line(deck.playing, deck.at.zip(deck.length)))
            }
            Strip::Master => None,
        };
        let inner = usize::from(place.width.saturating_sub(2));
        let meter_width = inner.saturating_sub(2 + 8 + 9 + 4).min(16);
        if let Some((glyph, clock, loaded)) = head {
            lines.push(Line::from(vec![
                Span::styled(
                    format!("  {glyph} "),
                    if glyph == "▶" { playing } else { dim },
                ),
                Span::styled(clock, if loaded { text } else { dim }),
            ]));
            let level = match strip {
                Strip::Player => meters.player,
                Strip::Deck(d) => meters.decks[d.index()],
                Strip::Master => meters.program,
            };
            lines.push(level_line("level", level, meter_width, theme));
            lines.push(Line::from(""));
        }
        if strip == Strip::Master {
            lines.push(level_line("program", meters.program, meter_width, theme));
            lines.push(level_line("cue", meters.cue, meter_width, theme));
            lines.push(Line::from(vec![
                Span::styled(format!("  {:<8}", "record"), text),
                if mixing.recording {
                    Span::styled("● recording the program", playing)
                } else {
                    Span::styled("off", dim)
                },
            ]));
        }

        let bar_width = meter_width;
        for (at, (s, knob)) in all.iter().enumerate() {
            if *s != strip {
                continue;
            }
            let here = at == selected;
            let row = match (here, focused) {
                (true, true) => theme.get(theme::Role::SelectionFocused),
                (true, false) => theme.get(theme::Role::SelectionUnfocused),
                _ => text,
            };
            let param = knob.param();
            let now = reading::now(ui, ctx, *knob);
            let at_default = now.is_some() && param.default == now;
            let (value, unit) = match (&now, &param.kind) {
                (Some(Reading::Number(n)), Kind::Number(range)) => {
                    (written_reading(&Reading::Number(*n)), range.unit)
                }
                (Some(r), _) => (written_reading(r), ""),
                (None, _) => ("—".into(), ""),
            };
            let mut spans = vec![
                Span::styled(format!("  {:<8}", label(*knob)), row),
                Span::styled(
                    format!("{:<9}", format!("{value}{unit}")),
                    if here || !at_default { row } else { dim },
                ),
            ];
            if let (Some(Reading::Number(n)), Kind::Number(range)) = (&now, &param.kind)
                && bar_width >= 4
            {
                spans.push(Span::styled(
                    format!(" {}", bar(*n, range.min, range.max, bar_width)),
                    if here { row } else { dim },
                ));
            }
            lines.push(Line::from(spans));
        }

        let title = match strip {
            Strip::Master => format!(
                "{} · {} output{}",
                strip.title(),
                mixing.outputs,
                if mixing.outputs == 1 { "" } else { "s" }
            ),
            _ => strip.title(),
        };
        let mine = all.get(selected).is_some_and(|(s, _)| *s == strip);
        frame.render_widget(
            Paragraph::new(lines).block(pane_block(theme, &title, focused && mine)),
            place,
        );
    }
}

/// **A meter**: the peak as a bar from the floor to full scale, and the peak in dB. Green, then
/// the notice colour within 6 dB of full scale, then the error colour at it — the colours a
/// hardware meter uses, from the roles a theme already sets.
fn level_line(
    label: &str,
    level: crate::audio::meter::Level,
    width: usize,
    theme: &theme::Theme,
) -> Line<'static> {
    use crate::audio::meter::FLOOR_DB;
    let db = level.peak_db();
    let role = if db >= -0.1 {
        theme::Role::StatusUnderrun
    } else if db >= -6.0 {
        theme::Role::StatusNotice
    } else {
        theme::Role::StatusPlaying
    };
    let said = if db <= FLOOR_DB {
        "—".to_string()
    } else {
        format!("{db:.0}dB")
    };
    let mut spans = vec![
        Span::styled(format!("  {label:<8}"), theme.get(theme::Role::StatusText)),
        Span::styled(format!("{said:<9}"), theme.get(theme::Role::StatusDim)),
    ];
    if width >= 4 {
        spans.push(Span::styled(
            format!(" {}", bar(f64::from(db), f64::from(FLOOR_DB), 0.0, width)),
            theme.get(role),
        ));
    }
    Line::from(spans)
}

/// `▶ 1:23 / 4:56`, or `⏸ empty` — the play state and the clock.
fn head_line(playing: bool, clock: Option<(f64, f64)>) -> (&'static str, String, bool) {
    let glyph = if playing { "▶" } else { "⏸" };
    match clock {
        Some((at, length)) => {
            let d =
                |s: f64| super::list::fmt_duration(std::time::Duration::from_secs_f64(s.max(0.0)));
            (glyph, format!("{} / {}", d(at), d(length)), true)
        }
        None => ("·", "empty".into(), false),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bar_fills_in_eighths_and_a_centred_one_from_the_middle() {
        assert_eq!(bar(0.0, 0.0, 100.0, 4), "▕    ▏");
        assert_eq!(bar(100.0, 0.0, 100.0, 4), "▕████▏");
        // Half of four cells is two full ones; a quarter of a cell more is two eighths.
        assert_eq!(bar(50.0, 0.0, 100.0, 4), "▕██  ▏");
        assert_eq!(bar(56.25, 0.0, 100.0, 4), "▕██▎ ▏");
        // Centred: zero is a mark, and a value leans from it.
        assert_eq!(bar(0.0, -16.0, 16.0, 8), "▕    │   ▏");
        assert_eq!(bar(16.0, -16.0, 16.0, 8), "▕    ████▏");
        assert_eq!(bar(-8.0, -16.0, 16.0, 8), "▕  ██│   ▏");
    }

    #[test]
    fn h_and_l_keep_the_row_and_stop_at_the_ends() {
        let all = fields();
        let at =
            |strip: Strip, row: usize| all.iter().position(|(s, _)| *s == strip).unwrap() + row;
        // The player's speed is its second row; deck a's second is its speed too.
        assert_eq!(
            across(at(Strip::Player, 1), true),
            at(Strip::Deck(DeckId::A), 1)
        );
        // Deck a has three rows, so the player's seventh lands on its last.
        assert_eq!(
            across(at(Strip::Player, 6), true),
            at(Strip::Deck(DeckId::A), 2)
        );
        assert_eq!(
            across(at(Strip::Player, 1), false),
            at(Strip::Player, 1),
            "past the left"
        );
        assert_eq!(
            across(at(Strip::Master, 0), true),
            at(Strip::Master, 0),
            "past the right"
        );
    }
}
