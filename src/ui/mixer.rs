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
use crate::audio::Mode;

/// A strip: the player, a deck, or what is shared by all of them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Strip {
    Player,
    Deck(DeckId),
}

impl Strip {
    /// **The strips a mode makes live** — #453: listening is the player; mixing is the two
    /// decks. The outputs — routing, cue mix, the recorder — are the settings' (#465): they
    /// are set once, not played.
    fn of(mode: Mode) -> &'static [Strip] {
        match mode {
            Mode::Listen => &[Strip::Player],
            Mode::Dj => &[Strip::Deck(DeckId::A), Strip::Deck(DeckId::B)],
        }
    }

    fn title(self) -> String {
        match self {
            Strip::Player => "player".into(),
            Strip::Deck(d) => format!("deck {}", d.label()),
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
                Knob::KeyLock,
            ],
            Strip::Deck(d) => vec![
                // **Where it is, first** (#467): the waveform's field, beside the waveform.
                Knob::Deck(d, DeckKnob::Position),
                // **A DJ mixer's channel, top to bottom** (#452): trim, the three bands, the
                // filter, then the fader — and the deck's own speed, cue and sync after.
                Knob::Deck(d, DeckKnob::Trim),
                Knob::Deck(d, DeckKnob::Eq(Band::High)),
                Knob::Deck(d, DeckKnob::Eq(Band::Mid)),
                Knob::Deck(d, DeckKnob::Eq(Band::Low)),
                Knob::Deck(d, DeckKnob::Filter),
                Knob::Deck(d, DeckKnob::Fader),
                Knob::Deck(d, DeckKnob::Speed),
                Knob::Deck(d, DeckKnob::Pfl),
                Knob::Deck(d, DeckKnob::Sync),
                Knob::Deck(d, DeckKnob::KeyLock),
                Knob::Deck(d, DeckKnob::Phrase),
            ],
        }
    }
}

/// **Every field, strip after strip** — the order `j` walks, so the cursor is one index the
/// way every other view's is.
pub(super) fn fields(mode: Mode) -> Vec<(Strip, Knob)> {
    Strip::of(mode)
        .iter()
        .flat_map(|s| s.knobs().into_iter().map(move |k| (*s, k)))
        .collect()
}

/// The field under the cursor.
pub(super) fn knob_at(mode: Mode, selected: usize) -> Option<Knob> {
    fields(mode).get(selected).map(|(_, k)| *k)
}

/// **The fields of the strip `selected` is in** — #496: `j`, `k`, `gg` and `G` keep to the
/// column they are in, as the strips are drawn side by side, and `h`/`l` cross between them.
pub(super) fn column(mode: Mode, selected: usize) -> std::ops::Range<usize> {
    let all = fields(mode);
    let Some((strip, _)) = all.get(selected) else {
        return 0..all.len();
    };
    let start = all.iter().position(|(s, _)| s == strip).unwrap_or(0);
    start..start + strip.knobs().len()
}

/// **`h` and `l`: the same row in the next strip over**, or its last row if it is shorter.
pub(super) fn across(mode: Mode, selected: usize, right: bool) -> usize {
    let strips = Strip::of(mode);
    let all = fields(mode);
    let Some((strip, _)) = all.get(selected) else {
        return selected;
    };
    let starts: Vec<usize> = strips
        .iter()
        .map(|s| all.iter().position(|(x, _)| x == s).unwrap_or(0))
        .collect();
    let here = strips.iter().position(|s| s == strip).unwrap_or(0);
    let row = selected - starts[here];
    let to = if right {
        (here + 1).min(strips.len() - 1)
    } else {
        here.saturating_sub(1)
    };
    let len = strips[to].knobs().len();
    starts[to] + row.min(len - 1)
}

/// The short name a field goes by inside its strip — the strip already says whose it is.
fn label(knob: Knob) -> &'static str {
    match knob {
        Knob::Volume | Knob::Deck(_, DeckKnob::Fader) => "fader",
        Knob::Speed | Knob::Deck(_, DeckKnob::Speed) => "speed",
        Knob::Tempo => "tempo",
        Knob::Eq(Band::High) | Knob::Deck(_, DeckKnob::Eq(Band::High)) => "high",
        Knob::Eq(Band::Mid) | Knob::Deck(_, DeckKnob::Eq(Band::Mid)) => "mid",
        Knob::Eq(Band::Low) | Knob::Deck(_, DeckKnob::Eq(Band::Low)) => "low",
        Knob::Filter | Knob::Deck(_, DeckKnob::Filter) => "filter",
        Knob::Deck(_, DeckKnob::Trim) => "trim",
        Knob::Deck(_, DeckKnob::Position) => "position",
        Knob::Pfl | Knob::Deck(_, DeckKnob::Pfl) => "pfl",
        Knob::Deck(_, DeckKnob::Sync) => "sync",
        Knob::KeyLock | Knob::Deck(_, DeckKnob::KeyLock) => "key lock",
        Knob::Deck(_, DeckKnob::Phrase) => "phrase",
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
    // **The main meter down the right**, as vimtracker's is, when there is room for it.
    let (area, main) = if area.width >= 80 {
        let [left, right] = Layout::horizontal([
            Constraint::Min(1),
            Constraint::Length(super::meter::MAIN_WIDTH),
        ])
        .areas(area);
        (left, Some(right))
    } else {
        (area, None)
    };
    let board = &ui.meter_board;
    if let Some(main) = main {
        super::meter::draw_main(frame, main, theme, board);
    }
    // **Mixing, the decks in time across the top** (#468), where there is room for it and
    // for the strips beneath.
    let strips = if ui.live == Mode::Dj && area.height >= super::align::HEIGHT + 16 {
        let [top, rest] =
            Layout::vertical([Constraint::Length(super::align::HEIGHT), Constraint::Min(1)])
                .areas(area);
        super::align::draw(frame, top, ui, ctx, &mixing);
        rest
    } else {
        area
    };
    // **Deck mode's surface, in the strips' place** (#544, deck-editor E-3): the focused
    // deck's track up close. Leaving deck mode brings the strips back.
    if ui.context() == crate::cmd::Context::Deck {
        super::editor::draw(frame, strips, ui, ctx, &mixing);
        return;
    }
    // **One column a live strip** (#453): the player alone, or the two decks.
    let mode = ui.live;
    let live: Vec<Strip> = Strip::of(mode).to_vec();
    let columns =
        Layout::horizontal(vec![Constraint::Ratio(1, live.len() as u32); live.len()]).split(strips);
    let selected = ui.mixer_sel;
    let all = fields(mode);
    let text = theme.get(theme::Role::StatusText);
    let dim = theme.get(theme::Role::StatusDim);
    let playing = theme.get(theme::Role::StatusPlaying);

    let placed: Vec<(Rect, Strip)> = live
        .iter()
        .enumerate()
        .map(|(i, s)| (columns[i], *s))
        .collect();
    for (place, strip) in placed {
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
                    false,
                    length.map(|l| (at.as_secs_f64(), l.as_secs_f64())),
                ))
            }
            Strip::Deck(d) => {
                let deck = mixing.decks[d.index()];
                let (glyph, mut said, loaded) =
                    head_line(deck.playing, deck.armed, deck.at.zip(deck.length));
                // **And where its ghost is** (#514), beside where the room is, with its own
                // play state: it has its own transport.
                if let Some(at) = deck.ghost {
                    let glyph = if deck.ghost_playing { "▶" } else { "⏸" };
                    said.push_str(&format!("  ghost {glyph} {}", signed_clock(at)));
                }
                Some((glyph, said, loaded))
            }
        };
        // **A strip's meter and its fader, down its inner edge** — #426, #465. Deck b's is
        // on its left, so the two decks' meters meet in the middle, as a DJ mixer's do.
        let motion = match strip {
            Strip::Player => Some(&board.player),
            Strip::Deck(d) => Some(&board.decks[d.index()]),
        };
        let mirrored = strip == Strip::Deck(DeckId::B);
        // **The fader beside it, on the meter's scale** (#465), as vimtracker draws one:
        // where the channel's level is set, against what it is doing.
        let (fader_position, fader_knob) = match strip {
            Strip::Player => (ctx.player.map_or(1.0, |p| p.volume()), Knob::Volume),
            Strip::Deck(d) => (
                mixing.decks[d.index()].fader,
                Knob::Deck(d, DeckKnob::Fader),
            ),
        };
        let fader = super::meter::Fader {
            db: 20.0 * crate::audio::gain_for(fader_position).max(1e-9).log10(),
            here: all
                .get(selected)
                .is_some_and(|(s, k)| *s == strip && *k == fader_knob),
        };
        let wide = super::meter::STRIP_WIDTH + super::meter::FADER_WIDTH;
        let (fields_width, meter_place) = match motion {
            Some(_) if place.width > 30 && place.height > 2 => {
                let inside = Rect {
                    x: if mirrored {
                        place.x + 1
                    } else {
                        place.x + place.width - 1 - wide
                    },
                    y: place.y + 1,
                    width: wide,
                    height: place.height - 2,
                };
                (place.width - wide, Some(inside))
            }
            _ => (place.width, None),
        };
        let inner = usize::from(fields_width.saturating_sub(2));
        let meter_width = inner.saturating_sub(2 + 9 + 9 + 4).min(16);
        if let Some((glyph, clock, loaded)) = head {
            lines.push(Line::from(vec![
                Span::styled(
                    format!("  {glyph} "),
                    if glyph == "▶" || glyph == "◌" {
                        playing
                    } else {
                        dim
                    },
                ),
                Span::styled(clock, if loaded { text } else { dim }),
            ]));
            if let Strip::Deck(d) = strip {
                // **What is on it, by name** (#464), above where it is.
                if let Some((_, name)) = &ui.deck_names[d.index()] {
                    lines.insert(
                        lines.len() - 1,
                        Line::from(Span::styled(
                            format!("  {}", super::clip(name, inner.saturating_sub(2))),
                            text,
                        )),
                    );
                }
                lines.push(beat_line(theme, &mixing.decks[d.index()]));
                let jogging = all
                    .get(selected)
                    .is_some_and(|(s, k)| *s == strip && *k == Knob::Deck(d, DeckKnob::Position))
                    && focused;
                lines.extend(waveform_lines(
                    ui,
                    ctx,
                    theme,
                    d,
                    &mixing,
                    fields_width,
                    jogging,
                ));
            }
            lines.push(Line::from(""));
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
            // **Being typed into** (#466): what has been typed so far, and a cursor.
            let typing = ui
                .typing
                .as_ref()
                .filter(|(k, _)| here && k == knob)
                .map(|(_, text)| format!("{text}_"));
            // **Where a deck is reads as a time** (#467); its bar is how far through it is.
            let clock = match knob {
                Knob::Deck(d, DeckKnob::Position) => mixing.decks[d.index()].at.map(signed_clock),
                _ => None,
            };
            let (value, unit) = match (&now, &param.kind) {
                _ if typing.is_some() => (typing.clone().unwrap_or_default(), ""),
                _ if clock.is_some() => (clock.clone().unwrap_or_default(), ""),
                // **A band is drawn as its travel, -100 to 100** (#503), as it is stepped and
                // typed; what that is in dB is the taper's business, not the reader's.
                (Some(Reading::Number(n)), Kind::Number(range)) => {
                    (written_reading(&Reading::Number(*n)), range.unit)
                }
                (Some(r), _) => (written_reading(r), ""),
                (None, _) => ("—".into(), ""),
            };
            let mut spans = vec![
                Span::styled(format!("  {:<9}", label(*knob)), row),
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

        // **The focused target, on its strip's title** (#516, deck-navigation N-7): `◆` on the
        // deck the deck keys move, and `◆ ghost` when it is the deck's ghost. Not the border,
        // which is the mixer's cursor.
        let title = match strip {
            Strip::Deck(d) if mixing.focus.deck() == d && mixing.focus.ghost() => {
                format!("{} ◆ ghost", strip.title())
            }
            Strip::Deck(d) if mixing.focus.deck() == d => format!("{} ◆", strip.title()),
            _ => strip.title(),
        };
        let mine = all.get(selected).is_some_and(|(s, _)| *s == strip);
        let block = pane_block(theme, &title, focused && mine);
        let inner = block.inner(place);
        frame.render_widget(block, place);
        // The fields beside the meter: to its right on a mirrored strip, to its left otherwise.
        let content = match meter_place {
            Some(at) if mirrored => Rect {
                x: inner.x + at.width,
                width: inner.width.saturating_sub(at.width),
                ..inner
            },
            Some(at) => Rect {
                width: inner.width.saturating_sub(at.width),
                ..inner
            },
            None => inner,
        };
        frame.render_widget(Paragraph::new(lines), content);
        if let (Some(motion), Some(at)) = (motion, meter_place) {
            super::meter::draw_strip(frame, at, theme, motion, fader, mirrored);
        }
    }
}

/// The first of the two ids a deck's waveform is sent under; deck b's is the next.
const WAVEFORM_ID: u32 = 0x00_42_00;
/// The first of the two ids a deck's playhead cell is sent under, after the waveforms'.
const HEAD_ID: u32 = WAVEFORM_ID + 2;
/// **And its ghost's cell** (#514), when the ghost is in a cell the playhead is not.
const GHOST_ID: u32 = HEAD_ID + 2;

/// **A strip's whole-track picture, with its marks** — #530: the overview, the phrase lines
/// faint behind it, and each hot cue a tick over it in the marks' colour, where the editor puts
/// them. Its letter stays on the ruler under it.
#[derive(Debug, Clone, PartialEq)]
struct Overview {
    columns: usize,
    cell: super::waveform::Cell,
    wave: [u8; 3],
    marks: crate::audio::Marks,
    mark: [u8; 3],
    phrases: Vec<f64>,
    phrase: [u8; 3],
    length: f64,
}

impl Overview {
    fn key(&self, glance: &[u8]) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        (
            glance,
            self.columns,
            self.cell,
            self.wave,
            self.mark,
            self.phrase,
        )
            .hash(&mut h);
        for at in self.marks.iter() {
            at.map(f32::to_bits).hash(&mut h);
        }
        for at in &self.phrases {
            at.to_bits().hash(&mut h);
        }
        self.length.to_bits().hash(&mut h);
        h.finish()
    }

    fn picture(&self, glance: &[u8]) -> super::graphics::Picture {
        use super::waveform::{self, ROWS};
        let mut picture = waveform::picture(glance, self.columns, ROWS, self.cell, self.wave);
        let (width, height) = (picture.width, picture.height);
        let x_of = |at: f64| {
            (self.length > 0.0 && (0.0..self.length).contains(&at))
                .then(|| ((at / self.length) * width as f64) as usize)
        };
        let mut column = |x: usize, rgb: [u8; 3], behind: bool| {
            for y in 0..height {
                let at = (y * width + x) * 4;
                if behind && picture.rgba[at + 3] > 0 {
                    continue;
                }
                picture.rgba[at..at + 3].copy_from_slice(&rgb);
                picture.rgba[at + 3] = 255;
            }
        };
        // Phrases behind the waveform, and only where they are four pixels apart or more.
        if self.phrases.len() >= 2 && self.length > 0.0 {
            let gap = (self.phrases[1] - self.phrases[0]) / self.length * width as f64;
            if gap >= 4.0 {
                for at in &self.phrases {
                    if let Some(x) = x_of(*at) {
                        column(x, self.phrase, true);
                    }
                }
            }
        }
        for at in self.marks.iter().flatten() {
            if let Some(x) = x_of(f64::from(*at)) {
                column(x, self.mark, false);
            }
        }
        picture
    }
}

/// **Where a deck's phrases start**, in seconds — #530: every phrase's 1 from the grid's first
/// downbeat, through the track; none with no grid.
fn phrase_lines(grid: Option<&crate::audio::deck::Grid>, phrase: u8, length: f64) -> Vec<f64> {
    let Some(grid) = grid else {
        return Vec::new();
    };
    let every = 4.0 * f64::from(phrase.max(1)) * grid.period();
    let first = grid.beat_seconds(f64::from(grid.bar_phase));
    if every <= 0.0 || length <= 0.0 {
        return Vec::new();
    }
    let back = (first / every).floor();
    (0..)
        .map(|k| first + (k as f64 - back) * every)
        .take_while(|at| *at < length)
        .filter(|at| *at >= 0.0)
        .collect()
}

/// **A deck's waveform and the ruler under it** — #426, or nothing with nothing on the deck.
///
/// In pixels where the terminal draws images — asked for here and sent by the loop between
/// frames, once a load — and in eighth-blocks where it does not. **In pixels the playhead is a
/// line across the waveform**, placed to the pixel: the cell it is in is an image of its own,
/// that cell's slice of the waveform with the line through it, so a playing track sends one
/// cell as the line moves and never the waveform again. In text it is the ruler's `▲`, to the
/// column; the ruler keeps the hot cues either way.
fn waveform_lines(
    ui: &Ui,
    ctx: &Context<'_>,
    theme: &theme::Theme,
    deck: DeckId,
    mixing: &crate::audio::mixing::Mixing,
    width: u16,
    jogging: bool,
) -> Vec<Line<'static>> {
    use super::waveform::{self, ROWS};
    let Some(glance) = ctx.player.and_then(|p| p.deck_overview(deck)) else {
        return Vec::new();
    };
    let columns = usize::from(width.saturating_sub(4));
    if columns < 4 {
        return Vec::new();
    }
    let style = theme.get(theme::Role::Waveform);
    let d = mixing.decks[deck.index()];
    let length = d.length.unwrap_or(0.0);
    let mut lines: Vec<Line<'static>> = Vec::with_capacity(ROWS + 1);
    if ui.graphics {
        use super::graphics::{id_color, placeholder_cells};
        // **The deck the keys move, set apart** (#530, deck-navigation N-7): mixing, the other
        // deck's waveform is a shade quieter — the strip's `◆` says it in words, this at a glance.
        let quiet = ui.live == Mode::Dj && mixing.focus.deck() != deck;
        let rgb = if quiet {
            super::theme::rgb_of(Some(super::theme::mix(
                super::theme::BASE,
                super::theme::rgb_of(style.fg),
                0.65,
            )))
        } else {
            super::theme::rgb_of(style.fg)
        };
        let id = WAVEFORM_ID + deck.index() as u32;
        let strip = Overview {
            columns,
            cell: ui.cell,
            wave: rgb,
            marks: d.marks,
            mark: super::theme::rgb_of(theme.get(theme::Role::StatusPlaying).fg),
            phrases: phrase_lines(d.grid.as_ref(), d.phrase, length),
            phrase: super::theme::rgb_of(Some(super::theme::mix(
                super::theme::BASE,
                super::theme::rgb_of(theme.get(theme::Role::StatusDim).fg),
                0.55,
            ))),
            length,
        };
        // A line in its role's foreground, edged in its background: the base where a theme
        // gives none, so the edge is always darker than the waveform it crosses.
        let line = |role: theme::Role, at: f64| {
            let style = theme.get(role);
            let (column, pixel) = waveform::playhead(at, length, columns, ui.cell);
            (
                column,
                waveform::Line {
                    pixel,
                    line: super::theme::rgb_of(style.fg),
                    edge: style
                        .bg
                        .map_or(super::theme::BASE, |bg| super::theme::rgb_of(Some(bg))),
                },
            )
        };
        // **The ghost first and the playhead over it** (#514): where the two share a cell,
        // the one the room hears is the one on top. **Each line keeps its own image** — the
        // playhead's cell the head's id, the ghost's the ghost's, one image where they share — as
        // the editor's do (#578): numbered left to right, the two swapped as a ghost passed.
        let (head_id, ghost_id) = (
            HEAD_ID + deck.index() as u32,
            GHOST_ID + deck.index() as u32,
        );
        let mut cells: Vec<(usize, Vec<waveform::Line>, u32)> = Vec::with_capacity(2);
        let ghost = d.ghost.map(|at| (line(theme::Role::Ghost, at), ghost_id));
        let head = (line(theme::Role::Playhead, d.at.unwrap_or(0.0)), head_id);
        for ((column, mark), id) in ghost.into_iter().chain([head]) {
            match cells.iter_mut().find(|(c, ..)| *c == column) {
                Some((_, marks, shared)) => {
                    marks.push(mark);
                    *shared = head_id;
                }
                None => cells.push((column, vec![mark], id)),
            }
        }
        cells.sort_by_key(|(column, ..)| *column);
        // **The strip as one picture, its marks in it** (#530), kept while it is what is shown,
        // so the line cells are cut from it — a hot cue under the playhead is still there.
        let key = strip.key(&glance);
        let picture = {
            let mut held = ui.strip_pictures.borrow_mut();
            let slot = &mut held[deck.index()];
            match slot.as_ref() {
                Some((k, p)) if *k == key => p.clone(),
                _ => {
                    let p = strip.picture(&glance);
                    *slot = Some((key, p.clone()));
                    p
                }
            }
        };
        let cell = ui.cell;
        let mut pictures = ui.pictures.borrow_mut();
        pictures.want(id, key, || picture.clone());
        for (column, marks, line_id) in &cells {
            use std::hash::{Hash, Hasher};
            let mut h = std::collections::hash_map::DefaultHasher::new();
            (key, column, marks).hash(&mut h);
            pictures.want(*line_id, h.finish(), || {
                super::editor::cell_of(&picture, cell, *column, marks)
            });
        }
        let placed = ratatui::style::Style::new().fg(id_color(id));
        for row in 0..ROWS {
            let mut spans = vec![Span::raw("  ")];
            let mut from = 0;
            for (column, _, id) in &cells {
                spans.push(Span::styled(placeholder_cells(row, from..*column), placed));
                spans.push(Span::styled(
                    placeholder_cells(row, 0..1),
                    ratatui::style::Style::new().fg(id_color(*id)),
                ));
                from = column + 1;
            }
            spans.push(Span::styled(placeholder_cells(row, from..columns), placed));
            lines.push(Line::from(spans));
        }
    } else {
        for row in waveform::text(&glance, columns, ROWS) {
            lines.push(Line::from(vec![Span::raw("  "), Span::styled(row, style)]));
        }
    }
    let mut ruler: Vec<char> = waveform::ruler(d.at.unwrap_or(0.0), length, columns)
        .chars()
        .map(|c| if c == '▲' && ui.graphics { '·' } else { c })
        .collect();
    // **The hot cues, by letter, where they are** (#467) — under the playhead's mark, which
    // stays the one thing on its column.
    for (slot, at) in d.marks.iter().enumerate() {
        if let Some(at) = at
            && length > 0.0
        {
            let column = ((f64::from(*at) / length) * columns as f64) as usize;
            let column = column.min(columns.saturating_sub(1));
            if ruler.get(column).is_some_and(|c| *c != '▲') {
                ruler[column] = char::from(b'a' + slot as u8);
            }
        }
    }
    let dim = theme.get(theme::Role::StatusDim);
    // **The waveform's field under the cursor lights its ruler** (#467): it is what `=` and
    // `-` move.
    let rest = if jogging {
        theme.get(theme::Role::SelectionFocused)
    } else {
        dim
    };
    let mut spans = vec![Span::raw("  ")];
    for c in ruler {
        spans.push(Span::styled(
            c.to_string(),
            if c == '▲' || c.is_ascii_lowercase() {
                style
            } else {
                rest
            },
        ));
    }
    lines.push(Line::from(spans));
    lines
}

/// `▶ 1:23 / 4:56`, or `⏸ empty` — the play state and the clock. A deck waiting for the
/// other's beat (#445) is `◌`, and says so.
/// **A deck's time, `-0:02` in its lead-in** (#475) — counted up to the top, so the second
/// before it is `-0:01` and not `-0:00`.
pub(super) fn signed_clock(at: f64) -> String {
    let clock = |s: f64| super::list::fmt_duration(std::time::Duration::from_secs_f64(s));
    if at < 0.0 {
        format!("-{}", clock((-at).ceil()))
    } else {
        clock(at)
    }
}

fn head_line(
    playing: bool,
    armed: bool,
    clock: Option<(f64, f64)>,
) -> (&'static str, String, bool) {
    let glyph = match (playing, armed) {
        (true, _) => "▶",
        (false, true) => "◌",
        (false, false) => "⏸",
    };
    match clock {
        Some((at, length)) => {
            let d = signed_clock;
            let waiting = if armed && !playing {
                "  waiting for the beat"
            } else {
                ""
            };
            (glyph, format!("{} / {}{waiting}", d(at), d(length)), true)
        }
        None => ("·", "empty".into(), false),
    }
}

/// **Where in its bar a deck is** — #450: the beat (0 to 3) and the bar, counting the first
/// whole bar as 1, from the grid and a time into the track. Before the first downbeat the
/// bar is 0 or less, which is what a count-in is.
pub(super) fn in_bar(grid: &crate::audio::deck::Grid, at: f64) -> (usize, i64) {
    let beat = grid.beats_at(at).floor() as i64 - i64::from(grid.bar_phase);
    (beat.rem_euclid(4) as usize, beat.div_euclid(4) + 1)
}

/// **How far to the mix out** — #533: while the deck's hot cue `o` is ahead of its playhead, the
/// bars and beats to it — `out in 12.3`, twelve bars and three beats — or the time with no
/// grid; nothing once it is passed or with none. One rule for every beat line that says it.
pub(super) fn out_in(deck: &crate::audio::mixing::Deck) -> Option<String> {
    let slot = usize::from(gmuse_engine::audio::MIX_OUT as u8 - b'a');
    let out = f64::from((*deck.marks.get(slot)?)?);
    let at = deck.at?;
    if out <= at {
        return None;
    }
    Some(match deck.grid {
        Some(grid) => {
            let beats = (grid.beats_at(out) - grid.beats_at(at)).floor().max(0.0) as i64;
            format!("out in {}.{}", beats / 4, beats % 4)
        }
        None => format!("out in {}", signed_clock(out - at)),
    })
}

/// **A deck's beat, as a line** — #450: the tempo heard, which beat of the bar it is on, the
/// bar, and whether it is kept on the other's. `130.6 bpm  ○ ● ○ ○  bar 12  sync`. Two synced
/// decks' counters step together, which is what sync working looks like. A track with no
/// grid says so, where its tempo would be.
fn beat_line(theme: &theme::Theme, deck: &crate::audio::mixing::Deck) -> Line<'static> {
    let dim = theme.get(theme::Role::StatusDim);
    let text = theme.get(theme::Role::StatusText);
    let lit = theme.get(theme::Role::StatusPlaying);
    let Some(grid) = deck.grid else {
        let said = if deck.length.is_some() {
            "  no beat grid"
        } else {
            ""
        };
        return Line::from(Span::styled(said, dim));
    };
    let (beat, bar) = in_bar(&grid, deck.at.unwrap_or(0.0));
    let mut spans = vec![Span::styled(
        format!("  {:.1} bpm  ", grid.bpm() * deck.rate),
        text,
    )];
    for cell in 0..4 {
        spans.push(if cell == beat {
            Span::styled("● ", lit)
        } else {
            Span::styled("○ ", dim)
        });
    }
    spans.push(Span::styled(format!(" bar {bar}"), dim));
    // **A phrase not the default's is said** (#518, N-10): `:phrase 16` was heard, and the
    // braces move by it.
    if deck.phrase != crate::audio::deck::PHRASE_BARS {
        spans.push(Span::styled(format!("  phrase {}", deck.phrase), text));
    }
    if deck.sync {
        spans.push(Span::styled("  sync", lit));
    }
    // **And the bars to the mix out** (#533), the rehearsal kept as hot cue `o`.
    if let Some(out) = out_in(deck) {
        spans.push(Span::styled(format!("  {out}"), text));
    }
    Line::from(spans)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// **The bars to the mix out, counted down** — #533. At 120 with the 1 on 0 s, a beat is half
    /// a second: from 10.2 s, `o` at 35.5 s is 50.6 beats on — whole beats counted, so twelve bars
    /// and two beats, `out in 12.2`, not the next; passed, or with no `o`, nothing; with no grid,
    /// the time.
    #[test]
    fn the_bars_to_the_mix_out_are_counted_down() {
        let mut deck = crate::ui::tests::a_mixing().decks[0];
        deck.grid = Some(crate::audio::deck::Grid {
            bpm_milli: 120_000,
            first_beat_us: 0,
            bar_phase: 0,
            analyser: 1,
        });
        deck.at = Some(10.2);
        deck.marks = Default::default();
        assert_eq!(out_in(&deck), None, "a countdown with no mix out");
        deck.marks[usize::from(b'o' - b'a')] = Some(35.5);
        assert_eq!(out_in(&deck).as_deref(), Some("out in 12.2"));
        deck.at = Some(36.0);
        assert_eq!(out_in(&deck), None, "a countdown to a mix out passed");
        deck.at = Some(10.0);
        deck.grid = None;
        assert_eq!(out_in(&deck).as_deref(), Some("out in 0:25"));
    }

    /// **A phrase line at every phrase's 1** — #530. At 120 a phrase of eight bars is 16 s; with
    /// the 1 on beat 1 (0.5 s) the phrases start at 0.5, 16.5, 32.5 s through a 40 s track. No
    /// grid, no lines.
    #[test]
    fn a_phrase_line_at_every_phrases_one() {
        let grid = crate::audio::deck::Grid {
            bpm_milli: 120_000,
            first_beat_us: 0,
            bar_phase: 1,
            analyser: 1,
        };
        assert_eq!(phrase_lines(Some(&grid), 8, 40.0), [0.5, 16.5, 32.5]);
        assert!(phrase_lines(None, 8, 40.0).is_empty());
    }

    /// **The strip's marks are in its picture** — #530. Four 8-pixel cells over 40 s, the
    /// waveform at half scale, so it fills only the middle rows: a hot cue at 10 s is a tick at pixel 8 the
    /// height of the picture, over the waveform; a phrase line at 20 s is at pixel 16 only where
    /// the waveform is not; phrases closer than four pixels are not drawn.
    #[test]
    fn the_strips_marks_are_in_its_picture() {
        let cell = super::super::waveform::Cell {
            across: 8,
            down: 16,
        };
        let mut marks = crate::audio::Marks::default();
        marks[0] = Some(10.0);
        let strip = Overview {
            columns: 4,
            cell,
            wave: [1, 1, 1],
            marks,
            mark: [7, 7, 7],
            phrases: vec![0.0, 20.0],
            phrase: [5, 5, 5],
            length: 40.0,
        };
        let glance = vec![128u8; 512];
        let p = strip.picture(&glance);
        let at = |x: usize, y: usize| p.rgba[(y * p.width + x) * 4..][..3].to_vec();
        let waved = (0..p.height).filter(|y| at(3, *y) == [1, 1, 1]).count();
        assert!(
            waved > 0 && waved < p.height,
            "the fixture's waveform is not partial"
        );
        assert!(
            (0..p.height).all(|y| at(8, y) == [7, 7, 7]),
            "the hot cue is not a whole tick"
        );
        let wave_row = (0..p.height).find(|y| at(3, *y) == [1, 1, 1]).unwrap();
        let empty_row = (0..p.height).find(|y| at(3, *y) != [1, 1, 1]).unwrap();
        assert_eq!(
            at(16, wave_row),
            [1, 1, 1],
            "the phrase line is over the waveform"
        );
        assert_eq!(
            at(16, empty_row),
            [5, 5, 5],
            "the phrase line is not behind it"
        );
        let close = Overview {
            phrases: vec![0.0, 0.1, 20.0],
            ..strip.clone()
        };
        let p = close.picture(&glance);
        let at = |x: usize, y: usize| p.rgba[(y * p.width + x) * 4..][..3].to_vec();
        assert_ne!(
            at(16, empty_row),
            [5, 5, 5],
            "phrases a pixel apart were drawn"
        );
        assert_ne!(
            strip.key(&glance),
            close.key(&glance),
            "phrases are not in the key"
        );
    }

    /// **A deck's time in its lead-in reads negative, counted to the top** (#475): the second
    /// before it is `-0:01`, never `-0:00`; after the top it is the ordinary clock.
    #[test]
    fn a_time_before_the_top_reads_negative() {
        assert_eq!(signed_clock(-0.4), "-0:01");
        assert_eq!(signed_clock(-61.0), "-1:01");
        assert_eq!(signed_clock(0.0), "0:00");
        assert_eq!(signed_clock(75.5), "1:15");
    }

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

    /// **Where in its bar**, worked out by hand. A 120 grid's first beat at 0.5 s, with the
    /// second beat opening a bar: at 0.5 s it is the last beat of the count-in, bar 0; at
    /// 1.0 s the downbeat of bar 1; at 2.6 s (beat 4.2) the fourth of bar 1; at 3.0 s (beat
    /// 5) the downbeat of bar 2.
    #[test]
    fn where_in_its_bar_a_deck_is() {
        let grid = crate::audio::deck::Grid {
            bpm_milli: 120_000,
            first_beat_us: 500_000,
            bar_phase: 1,
            analyser: 1,
        };
        assert_eq!(in_bar(&grid, 0.5), (3, 0));
        assert_eq!(in_bar(&grid, 1.0), (0, 1));
        assert_eq!(in_bar(&grid, 2.6), (3, 1));
        assert_eq!(in_bar(&grid, 3.0), (0, 2));
    }

    /// **`h` and `l` keep the row and stop at the ends**, over the strips the mode makes live
    /// (#453): the player alone when listening, the two decks when mixing — the outputs are
    /// the settings' now (#465).
    #[test]
    fn h_and_l_keep_the_row_and_stop_at_the_ends() {
        for mode in [Mode::Listen, Mode::Dj] {
            let all = fields(mode);
            let at = |strip: Strip, row: usize| {
                all.iter()
                    .position(|(s, _)| *s == strip)
                    .unwrap_or_else(|| panic!("{strip:?} is not live in {mode:?}"))
                    + row
            };
            let strips = Strip::of(mode);
            let (first, last) = (strips[0], strips[strips.len() - 1]);
            assert_eq!(
                across(mode, at(first, 1), false),
                at(first, 1),
                "past the left"
            );
            assert_eq!(
                across(mode, at(last, 1), true),
                at(last, 1),
                "past the right"
            );
        }
        // Deck to deck, the same row — sync, the ninth — and back.
        let all = fields(Mode::Dj);
        let at =
            |strip: Strip, row: usize| all.iter().position(|(s, _)| *s == strip).unwrap() + row;
        let (a, b) = (Strip::Deck(DeckId::A), Strip::Deck(DeckId::B));
        assert_eq!(across(Mode::Dj, at(a, 8), true), at(b, 8));
        assert_eq!(across(Mode::Dj, at(b, 3), false), at(a, 3));
        // **And each mode is only its own**: no deck while listening, no player while mixing.
        assert!(
            !fields(Mode::Listen)
                .iter()
                .any(|(s, _)| matches!(s, Strip::Deck(_)))
        );
        assert!(!fields(Mode::Dj).iter().any(|(s, _)| *s == Strip::Player));
    }
}
