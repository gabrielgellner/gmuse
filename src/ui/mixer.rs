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

/// **Whether a knob is linked between the decks** — #677, drawn as `⇅` after its name on both
/// strips: two arrows going opposite ways, as the two knobs do.
fn linked(knob: Knob, links: crate::audio::mixing::Links) -> bool {
    use crate::audio::mixing::Linked;
    match knob {
        Knob::Deck(_, DeckKnob::Eq(band)) => links.has(Linked::of_band(band)),
        Knob::Deck(_, DeckKnob::Filter) => links.has(Linked::Filter),
        Knob::Deck(_, DeckKnob::Fader) => links.has(Linked::Fader),
        _ => false,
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
                // **Landing, not just waiting** (#623): its start is a phrase of the other deck.
                if deck.landing && !deck.playing {
                    said = said.replace("waiting for the beat", "landing on the other's phrase");
                }
                // **And where its ghost is** (#514), beside where the room is, with its own
                // play state: it has its own transport.
                // Its ghost has a line of its own, under the beat line (#621).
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
                lines.push(phrase_line(theme, &mixing.decks[d.index()]));
                lines.push(ghost_line(theme, &mixing.decks[d.index()]));
                // **Where its ghost would land on the other deck, and the plan** (#622,
                // `phrasing.md` §4): two rows, there whether or not they say anything, as the
                // ghost's own is, so the waveform under them never moves.
                let (land, plan) = landing_lines(theme, &mixing, d.index());
                lines.push(land);
                lines.push(plan);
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
                Span::styled(
                    format!(
                        "  {:<9}",
                        if linked(*knob, mixing.links) {
                            format!("{} ⇅", label(*knob))
                        } else {
                            label(*knob).to_string()
                        }
                    ),
                    row,
                ),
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
    /// **Every other phrase shaded, and the runway** (#625): from the playhead's cell to the out.
    bands: Vec<(f64, f64)>,
    runway: Option<(f64, f64)>,
    ground: super::waveform::Ground,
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
        for (a, b) in self.bands.iter().chain(self.runway.iter()) {
            (a.to_bits(), b.to_bits()).hash(&mut h);
        }
        self.ground.hash(&mut h);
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
        // **The ground behind all of it** (#625): bands and the runway, where nothing is yet.
        waveform::paint_ground(
            &mut picture.rgba,
            width,
            height,
            0.0,
            self.length,
            &self.bands,
            self.runway,
            self.ground,
        );
        picture
    }
}

/// **Where a deck's phrases start**, in seconds — #530: every phrase's 1 from the grid's first
/// downbeat, through the track; none with no grid.
fn phrase_lines(
    grid: Option<&crate::audio::deck::Grid>,
    phrase: u8,
    starts: &gmuse_ids::phrasing::Starts,
    length: f64,
) -> Vec<f64> {
    let Some(grid) = grid else {
        return Vec::new();
    };
    if grid.period() <= 0.0 || length <= 0.0 {
        return Vec::new();
    }
    // Through the phrase starts (#635): a start is a phrase's 1 like any other.
    gmuse_ids::phrasing::Phrasing::new(grid, phrase, starts)
        .boundaries(grid.beats_at(0.0), grid.beats_at(length))
        .into_iter()
        .map(|b| grid.beat_seconds(b))
        .filter(|at| (0.0..length).contains(at))
        .collect()
}

/// **The runway on a strip** — #625, `phrasing.md` §6: from the playhead to the out (hot cue
/// `o`), none without one. It starts at the playhead's cell rather than its pixel, so the strip's
/// picture is sent again once a column as the deck plays, not every frame; the playhead's own
/// line covers the rest.
pub(super) fn runway(d: &crate::audio::mixing::Deck, columns: usize) -> Option<(f64, f64)> {
    let length = d.length.filter(|l| *l > 0.0)?;
    let out = f64::from(d.marks[usize::from(b'o' - b'a')]?);
    let at = d.at?.clamp(0.0, length);
    let column = (at / length * columns as f64).floor();
    let start = column / columns as f64 * length;
    (start < out).then_some((start, out))
}

/// **The ground's colours** (#625), from the theme: the bands a breath off the base, the runway
/// a breath of the marks' colour — the out is a mark — and both together a little more.
pub(super) fn ground(theme: &theme::Theme) -> super::waveform::Ground {
    use super::theme::{BASE, mix, rgb_of};
    let dim = rgb_of(theme.get(theme::Role::StatusDim).fg);
    let mark = rgb_of(theme.get(theme::Role::StatusPlaying).fg);
    super::waveform::Ground {
        band: rgb_of(Some(mix(BASE, dim, 0.14))),
        runway: rgb_of(Some(mix(BASE, mark, 0.12))),
        runway_band: rgb_of(Some(mix(BASE, mark, 0.2))),
    }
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
            phrases: phrase_lines(d.grid.as_ref(), d.phrase, &d.phrase_starts, length),
            phrase: super::theme::rgb_of(Some(super::theme::mix(
                super::theme::BASE,
                super::theme::rgb_of(theme.get(theme::Role::StatusDim).fg),
                0.55,
            ))),
            length,
            bands: waveform::phrase_bands(d.grid.as_ref(), d.phrase, &d.phrase_starts, 0.0, length),
            runway: runway(&d, columns),
            ground: ground(theme),
        };
        // A line in its role's foreground, edged in its background: the base where a theme
        // gives none, so the edge is always darker than the waveform it crosses.
        let line = |role: theme::Role, at: f64| {
            let style = theme.get(role);
            let (column, pixel) = waveform::playhead(at, length, columns, ui.cell);
            (
                column,
                waveform::Line {
                    cap: false,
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
    // **On a beat is on it** (#642): a playhead put on beat 12 comes back from seconds as
    // 11.999999999999998 often enough — 13 of the first 400 beats of a 122 grid — and a plain
    // floor read it as the beat before, so stepping a beat at a time said `3.4` twice.
    let beat = (grid.beats_at(at) + 1e-6).floor() as i64 - i64::from(grid.bar_phase);
    (beat.rem_euclid(4) as usize, beat.div_euclid(4) + 1)
}

/// **A distance in phrases, bars and beats** — `phrasing.md` PH-1: `1 ph 2 bars`, `2 bars`,
/// `3 beats`. Phrases and bars once there is a bar to count, beats only under one, so the
/// figure is the size the mix is made in. `beats` is whole beats, its sign not said here.
pub(super) fn span(beats: i64, phrase: u8) -> String {
    let beats = beats.unsigned_abs();
    let (bars, beat) = (beats / 4, beats % 4);
    let per = u64::from(phrase.max(1));
    let (phrases, bar) = (bars / per, bars % per);
    let plural = |n: u64, one: &str| format!("{n} {one}{}", if n == 1 { "" } else { "s" });
    match (phrases, bar) {
        (0, 0) => plural(beat, "beat"),
        (0, b) => plural(b, "bar"),
        (p, 0) => format!("{p} ph"),
        (p, b) => format!("{p} ph {}", plural(b, "bar")),
    }
}

/// Whole beats from `from` on to `to`, on the grid; negative when `to` is behind. A hair over
/// before cutting, so sixteen beats that come out of the subtraction as 15.999… are sixteen.
fn beats_between(grid: &crate::audio::deck::Grid, from: f64, to: f64) -> i64 {
    let beats = grid.beats_at(to) - grid.beats_at(from);
    ((beats.abs() + 1e-6).floor() * beats.signum()) as i64
}

/// **The phrase a deck is in, and how far through it** — `phrasing.md` §3: its number, counted
/// from the grid's first downbeat at the deck's phrase length (N-10), and a pip a bar —
/// `11 ▮▮▮▯▯▯▯▯` — or, past eight bars, a count, `11/16`: sixteen pips did not fit a strip's
/// beat line at an ordinary width, and were cut at eight (2026-12-05).
pub(super) fn phrase_at(
    grid: &crate::audio::deck::Grid,
    at: f64,
    phrase: u8,
    starts: &gmuse_ids::phrasing::Starts,
) -> String {
    let (number, through) = phrase_parts(grid, at, phrase, starts);
    format!("{number} {through}")
}

/// The phrase's number, and how far through it — pips, or a count past eight bars. **Through
/// the phrase starts** (#635): a short phrase before one has as many pips as it has bars.
fn phrase_parts(
    grid: &crate::audio::deck::Grid,
    at: f64,
    phrase: u8,
    starts: &gmuse_ids::phrasing::Starts,
) -> (i64, String) {
    let here =
        gmuse_ids::phrasing::Phrasing::new(grid, phrase, starts).phrase_at(grid.beats_at(at));
    let per = here.bars().round().max(1.0) as i64;
    let number = here.number;
    let into = (((grid.beats_at(at) - here.start) / 4.0 + 1e-6).floor() as i64 + 1).clamp(1, per);
    let through = if per <= 8 {
        let done = usize::try_from(into).unwrap_or(0);
        let left = usize::try_from(per - into).unwrap_or(0);
        format!("{}{}", "▮".repeat(done), "▯".repeat(left))
    } else {
        format!("{into}/{per}")
    };
    (number, through)
}

/// **The bar a deck is in, over the track's last** — `bar 88/96`, so the bars left need no sum.
pub(super) fn bar_of_last(grid: &crate::audio::deck::Grid, at: f64, length: Option<f64>) -> String {
    let (_, bar) = in_bar(grid, at);
    match length {
        Some(length) => format!("{bar}/{}", in_bar(grid, length).1),
        None => bar.to_string(),
    }
}

/// **How far to the mix out, or the end** — `phrasing.md` §3: `→ out 1 ph 2 bars` while the
/// deck's hot cue `o` (#533) is ahead of its playhead, `→ end 4 ph` while it is not, in the
/// time on a deck with no grid. Nothing once the end is passed, or with nothing loaded.
pub(super) fn to_out(deck: &crate::audio::mixing::Deck) -> Option<String> {
    let at = deck.at?;
    let slot = usize::from(gmuse_engine::audio::MIX_OUT as u8 - b'a');
    let out = deck
        .marks
        .get(slot)
        .copied()
        .flatten()
        .map(f64::from)
        .filter(|o| *o > at);
    let (name, to) = match out {
        Some(out) => ("out", out),
        None => ("end", deck.length.filter(|l| *l > at)?),
    };
    Some(match deck.grid {
        Some(grid) => format!(
            "→ {name} {}",
            span(beats_between(&grid, at, to), deck.phrase)
        ),
        None => format!("→ {name} {}", signed_clock(to - at)),
    })
}

/// **Where a deck's ghost is against its playhead, and the room it has** — `phrasing.md` §4:
/// `+2 ph · → c 1 ph`, its room said as the out is, to the next hot cue past it or to the end.
/// In the time on a deck with no grid. Nothing without a ghost.
pub(super) fn ghost_reach(deck: &crate::audio::mixing::Deck) -> Option<String> {
    let ghost = deck.ghost?;
    let at = deck.at.unwrap_or(0.0);
    let next = deck
        .marks
        .iter()
        .enumerate()
        .filter_map(|(i, m)| m.map(|m| (char::from(b'a' + i as u8), f64::from(m))))
        .filter(|(_, m)| *m > ghost)
        .min_by(|x, y| x.1.total_cmp(&y.1));
    let (name, to) = match next {
        Some((letter, m)) => (letter.to_string(), Some(m)),
        None => ("end".to_string(), deck.length.filter(|l| *l > ghost)),
    };
    let ahead = |from: f64, to: f64| match deck.grid {
        Some(grid) => {
            let beats = beats_between(&grid, from, to);
            let sign = if beats < 0 { "−" } else { "+" };
            (sign, span(beats, deck.phrase))
        }
        None => (
            if to < from { "−" } else { "+" },
            signed_clock((to - from).abs()),
        ),
    };
    let (sign, by) = ahead(at, ghost);
    let mut said = format!("{sign}{by}");
    if let Some(to) = to {
        said.push_str(&format!(" · → {name} {}", ahead(ghost, to).1));
    }
    Some(said)
}

/// **Where a deck is in its phrase, and how far to go, as a line** — #621, `phrasing.md` §3:
///
/// ```text
///   120.0 bpm  ○ ○ ○ ●  bar 51/121  sync
///              ▮▮▮▯▯▯▯▯  phrase 7  → out 3 ph
/// ```
///
/// **Under the beat line, the phrase's pips under the beat's** (the author's, 2026-12-05):
/// the two are one meter at two scales and wanted at once, and eight pips a column each are as
/// wide as four a beat with a space between. Past eight bars a count, `11/16`, in their place.
/// The distance to the out or the end beside it, since it is a distance in phrases. With no grid
/// only the distance, in time.
fn phrase_line(theme: &theme::Theme, deck: &crate::audio::mixing::Deck) -> Line<'static> {
    let dim = theme.get(theme::Role::StatusDim);
    let text = theme.get(theme::Role::StatusText);
    let lit = theme.get(theme::Role::StatusPlaying);
    let mut spans = Vec::new();
    if let Some(grid) = deck.grid {
        let at = deck.at.unwrap_or(0.0);
        // Under the beat line's pips: as far in as its tempo says.
        let tempo = format!("  {:.1} bpm  ", grid.bpm() * deck.rate);
        let (number, through) = phrase_parts(&grid, at, deck.phrase, &deck.phrase_starts);
        spans.push(Span::raw(" ".repeat(tempo.chars().count())));
        spans.push(Span::styled(through, lit));
        spans.push(Span::styled(format!("  phrase {number}"), dim));
    }
    if let Some(out) = to_out(deck) {
        spans.push(Span::styled(format!("  {out}"), text));
    }
    Line::from(spans)
}

/// A deck's beats where it is, as the bar it is in counts them from its 1.
fn bar_beats(grid: &crate::audio::deck::Grid, at: f64) -> f64 {
    grid.beats_at(at) - f64::from(grid.bar_phase)
}

/// **Where deck `x`'s ghost would land on deck `y`, in `y`'s beats from its 1** — #622, PH-2.
///
/// If `x` were started now from its playhead: with sync, as the synced start does it (#445),
/// on `y`'s next beat at the same place in the bar as `x`'s cue (#509), or the next beat with
/// `sync_bars` off; without sync, now. From there `y` goes on as many beats as `x` takes to
/// reach its ghost, scaled by the two decks' tempos as they play — equal when synced. `y`'s
/// ghost stands in for `y` while it plays, as sync's leader does (#531). Nothing unless both
/// have grids, `x` a ghost, and `y` is moving.
pub(super) fn landing(
    x: &crate::audio::mixing::Deck,
    y: &crate::audio::mixing::Deck,
    sync_bars: bool,
) -> Option<f64> {
    let (gx, gy) = (x.grid?, y.grid?);
    let ghost = x.ghost?;
    let cue = x.at?;
    let y_at = if y.ghost_playing {
        y.ghost
    } else {
        y.at.filter(|_| y.playing)
    }?;
    let here = bar_beats(&gy, y_at);
    let start = if x.sync {
        let next = here.ceil();
        if sync_bars {
            // The next beat of y's at the same place in the bar as x's cue.
            let place = bar_beats(&gx, cue).round().rem_euclid(4.0);
            next + (place - next.rem_euclid(4.0)).rem_euclid(4.0)
        } else {
            next
        }
    } else {
        here
    };
    let tempo = |g: &crate::audio::deck::Grid, rate: f64| g.bpm() * rate;
    let ratio = tempo(&gy, y.rate) / tempo(&gx, x.rate).max(f64::MIN_POSITIVE);
    Some(start + (gx.beats_at(ghost) - gx.beats_at(cue)) * ratio)
}

/// **A landing as it reads** — `lands on b: bar 96 · phrase 12, on its 1 ✓`, or how far it is
/// from the nearest phrase start: `bar 94.3 · 1 bar 2 beats before phrase 12`.
pub(super) fn landing_said(
    beats: f64,
    phrasing: &gmuse_ids::phrasing::Phrasing,
    phase: f64,
    other: char,
) -> String {
    let whole = (beats + 1e-6).floor();
    let (bar, beat) = (
        whole.div_euclid(4.0) as i64 + 1,
        whole.rem_euclid(4.0) as i64 + 1,
    );
    // The nearest phrase start, through the phrase starts (#635), and how far from it.
    let here = phrasing.phrase_at(beats + phase);
    let (after, before) = (here.start - phase, here.end - phase);
    let (start, ahead) = if before - beats <= beats - after {
        (before, before - beats)
    } else {
        (after, beats - after)
    };
    let number = phrasing.phrase_at(start + phase).number;
    let per = (phrasing.every() / 4.0).round() as u8;
    let off = (ahead + 1e-6).floor() as i64;
    if off == 0 {
        return format!("lands on {other}: bar {bar} · phrase {number}, on its 1 ✓");
    }
    let side = if start > beats { "before" } else { "after" };
    format!(
        "lands on {other}: bar {bar}.{beat} · {} {side} phrase {number}",
        span(off, per)
    )
}

/// **The plan, for landing on the other deck's out** — #622, `phrasing.md` §4: with `y`'s mix
/// out `o` ahead, how much later to start `x` so its ghost lands there, or how far short `y`
/// is — the runway to loop. Nothing without an out.
pub(super) fn plan_said(
    landing: f64,
    y: &crate::audio::mixing::Deck,
    other: char,
) -> Option<String> {
    let grid = y.grid?;
    let slot = usize::from(gmuse_engine::audio::MIX_OUT as u8 - b'a');
    let out = f64::from((*y.marks.get(slot)?)?);
    let to_out = bar_beats(&grid, out) - landing;
    let beats = (to_out.abs() + 1e-6).floor() as i64 * to_out.signum() as i64;
    Some(match beats {
        0 => format!("on {other}'s out ✓"),
        b if b > 0 => format!("for {other}'s out: start {} later", span(b, y.phrase)),
        b => format!(
            "for {other}'s out: {} short — loop {other}",
            span(b, y.phrase)
        ),
    })
}

/// **The landing and the plan, as lines** for deck `x`'s strip: empty unless its ghost and
/// the other deck say something.
fn landing_lines(
    theme: &theme::Theme,
    mixing: &crate::audio::mixing::Mixing,
    x: usize,
) -> (Line<'static>, Line<'static>) {
    let y = 1 - x;
    let other = if y == 0 { 'a' } else { 'b' };
    let text = theme.get(theme::Role::StatusText);
    let dim = theme.get(theme::Role::StatusDim);
    let Some(at) = landing(&mixing.decks[x], &mixing.decks[y], mixing.sync_bars) else {
        return (Line::default(), Line::default());
    };
    let Some(grid) = mixing.decks[y].grid else {
        return (Line::default(), Line::default());
    };
    let phrasing = gmuse_ids::phrasing::Phrasing::new(
        &grid,
        mixing.decks[y].phrase,
        &mixing.decks[y].phrase_starts,
    );
    let land = Line::from(Span::styled(
        format!(
            "  {}",
            landing_said(at, &phrasing, f64::from(grid.bar_phase), other)
        ),
        text,
    ));
    let plan = plan_said(at, &mixing.decks[y], other)
        .map(|p| Line::from(Span::styled(format!("  {p}"), dim)))
        .unwrap_or_default();
    (land, plan)
}

/// **Where a deck's ghost is, and its room, as a line** — #514, #621 (`phrasing.md` §4):
/// `ghost ⏸ 3:12  +5 ph 4 bars · → end 3 ph`. Its own line, there whether or not the deck has
/// a ghost so nothing under it moves when one comes: on the time line, with a deck's distance
/// to its out, it did not fit a strip at an ordinary width, and the room was what was cut.
fn ghost_line(theme: &theme::Theme, deck: &crate::audio::mixing::Deck) -> Line<'static> {
    let Some(at) = deck.ghost else {
        return Line::default();
    };
    let glyph = if deck.ghost_playing { "▶" } else { "⏸" };
    let mut spans = vec![Span::styled(
        format!("  ghost {glyph} {}", signed_clock(at)),
        // The ghost's colour, and not the edge it has behind it on a waveform.
        ratatui::style::Style {
            fg: theme.get(theme::Role::Ghost).fg,
            ..Default::default()
        },
    )];
    if let Some(reach) = ghost_reach(deck) {
        spans.push(Span::styled(
            format!("  {reach}"),
            theme.get(theme::Role::StatusText),
        ));
    }
    Line::from(spans)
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
    let (beat, _) = in_bar(&grid, deck.at.unwrap_or(0.0));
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
    let at = deck.at.unwrap_or(0.0);
    // **The bar over the last** (#621, `phrasing.md` §3). The phrase is the next line down.
    spans.push(Span::styled(
        format!(" bar {}", bar_of_last(&grid, at, deck.length)),
        dim,
    ));
    if deck.sync {
        spans.push(Span::styled("  sync", lit));
    }
    Line::from(spans)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A deck at 120 with its 1 on 0 s — a beat half a second, a bar two, an eight-bar phrase
    /// sixteen — ten seconds in, five minutes long, no marks.
    fn at_120() -> crate::audio::mixing::Deck {
        let mut deck = crate::ui::tests::a_mixing().decks[0];
        deck.grid = Some(crate::audio::deck::Grid {
            bpm_milli: 120_000,
            first_beat_us: 0,
            bar_phase: 0,
            analyser: 1,
        });
        deck.at = Some(10.2);
        deck.length = Some(300.0);
        deck.phrase = 8;
        deck.marks = Default::default();
        deck
    }

    /// **A distance in the unit the mix is made in** — PH-1: beats only under a bar, phrases and
    /// bars over one, a phrase the deck's own length.
    #[test]
    fn a_distance_is_phrases_and_bars() {
        assert_eq!(span(3, 8), "3 beats");
        assert_eq!(span(1, 8), "1 beat");
        assert_eq!(span(4, 8), "1 bar");
        assert_eq!(
            span(30, 8),
            "7 bars",
            "beats under a bar are not said past one"
        );
        assert_eq!(span(32, 8), "1 ph");
        assert_eq!(span(40, 8), "1 ph 2 bars");
        assert_eq!(
            span(40, 16),
            "10 bars",
            "a sixteen-bar phrase is not reached by ten"
        );
        assert_eq!(span(-40, 8), "1 ph 2 bars", "the sign is not span's to say");
    }

    /// **A playhead on a beat reads as that beat** — #642. *After Dark*'s grid: 122 bpm, its first
    /// beat 0.260015 s in, its 1 on beat 3. Every one of its first 400 beats, put in seconds and
    /// read back, is the beat it was put on — counted, bar and beat, as one number. The
    /// instrument is the arithmetic itself: a plain floor of the same round trip is short on
    /// some of them, or this would test nothing.
    #[test]
    fn a_playhead_on_a_beat_reads_as_that_beat() {
        let grid = crate::audio::deck::Grid {
            bpm_milli: 122_000,
            first_beat_us: 260_015,
            bar_phase: 3,
            analyser: 1,
        };
        let short = (0..400)
            .filter(|n| grid.beats_at(grid.beat(*n)).floor() as i64 != *n)
            .count();
        assert!(
            short > 0,
            "the round trip is exact here, and the test is vacuous"
        );
        for n in 0..400i64 {
            let (beat, bar) = in_bar(&grid, grid.beat(n));
            let counted = (bar - 1) * 4 + beat as i64 + 3;
            assert_eq!(counted, n, "beat {n} read as bar {bar}.{}", beat + 1);
        }
    }

    /// **Where a deck is in its phrases** — #621. Ten seconds in at 120 is beat 20, bar 6 of
    /// phrase 1: six pips of eight lit; at a phrase of 32, `6/32`. Five minutes is bar 151.
    #[test]
    fn where_a_deck_is_in_its_phrases() {
        let deck = at_120();
        let grid = deck.grid.unwrap();
        assert_eq!(phrase_at(&grid, 10.2, 8, &Default::default()), "1 ▮▮▮▮▮▮▯▯");
        assert_eq!(phrase_at(&grid, 10.2, 32, &Default::default()), "1 6/32");
        assert_eq!(
            phrase_at(&grid, 10.2, 16, &Default::default()),
            "1 6/16",
            "past eight bars, a count"
        );
        assert_eq!(
            phrase_at(&grid, 16.1, 8, &Default::default()),
            "2 ▮▯▯▯▯▯▯▯",
            "bar 9 is the second phrase's first"
        );
        // **A short phrase before a start** (#635): a start on bar 4 (6 s) makes bars 1–3 a
        // phrase of three — three pips, full in bar 3 — and bar 4 phrase 2's first; bar 9 is
        // no longer a phrase's first.
        let started = gmuse_ids::phrasing::starts_of(&[6_000]);
        assert_eq!(
            phrase_at(&grid, 5.0, 8, &started),
            "1 ▮▮▮",
            "the short phrase"
        );
        assert_eq!(phrase_at(&grid, 7.0, 8, &started), "2 ▮▯▯▯▯▯▯▯");
        assert_eq!(phrase_at(&grid, 16.1, 8, &started), "2 ▮▮▮▮▮▮▯▯");
        assert_eq!(bar_of_last(&grid, 10.2, Some(300.0)), "6/151");
        assert_eq!(bar_of_last(&grid, 10.2, None), "6");
    }

    /// **The distance to the out, or the end** — #621, replacing #533's `out in 12.2`. From
    /// 10.2 s, `o` at 35.5 s is fifty whole beats, twelve bars and two: one phrase and four bars.
    /// With no `o`, or one passed, the end; with no grid, the time.
    #[test]
    fn the_distance_to_the_out_or_the_end() {
        let mut deck = at_120();
        assert_eq!(
            to_out(&deck).as_deref(),
            Some("→ end 18 ph"),
            "no out: the end"
        );
        deck.marks[usize::from(b'o' - b'a')] = Some(35.5);
        assert_eq!(to_out(&deck).as_deref(), Some("→ out 1 ph 4 bars"));
        deck.at = Some(36.0);
        assert!(
            to_out(&deck).is_some_and(|s| s.starts_with("→ end")),
            "an out passed"
        );
        deck.at = Some(10.0);
        deck.grid = None;
        assert_eq!(to_out(&deck).as_deref(), Some("→ out 0:25"));
        deck.at = Some(300.0);
        assert_eq!(to_out(&deck), None, "at the end, nothing to go");
    }

    /// **Where the ghost is, and its room** — #621, `phrasing.md` §4. A ghost at 42.2 s is
    /// sixty-four beats past the playhead at 10.2, two phrases; cue c at 60 s is thirty-five
    /// beats past it, one phrase. Behind the playhead it says so; with no cue past it, the end.
    #[test]
    fn the_ghost_says_how_far_it_is_and_its_room() {
        let mut deck = at_120();
        assert_eq!(ghost_reach(&deck), None, "no ghost, nothing to say");
        deck.ghost = Some(42.2);
        deck.marks[2] = Some(60.0);
        assert_eq!(ghost_reach(&deck).as_deref(), Some("+2 ph · → c 1 ph"));
        deck.ghost = Some(2.2);
        deck.marks = Default::default();
        assert_eq!(
            ghost_reach(&deck).as_deref(),
            Some("−4 bars · → end 18 ph 4 bars")
        );
    }

    /// Two decks at 120 for #622: `y`, deck a, playing from beat 60 (30 s, bar 16's 1); `x`,
    /// deck b, cued on a 1 at beat 20 (10 s) with its ghost `ahead` beats on, synced. Phrases of
    /// eight bars, so a's phrases start every 32 beats: 64, 96, 128.
    fn landing_pair(ahead: f64) -> (crate::audio::mixing::Deck, crate::audio::mixing::Deck) {
        let mut y = at_120();
        y.at = Some(30.0);
        y.playing = true;
        y.ghost = None;
        y.ghost_playing = false;
        let mut x = at_120();
        x.at = Some(10.0);
        x.playing = false;
        x.sync = true;
        x.ghost = Some(10.0 + ahead * 0.5);
        (x, y)
    }

    /// **Where a ghost would land on the other deck** — #622, PH-2. A ghost 36 beats past its
    /// cue, started 1 on 1 from a's beat 60, lands on beat 96: phrase 4's 1. A beat later on
    /// a's side, the synced start waits for the next 1, 64, and it lands a bar after phrase 4.
    /// The instrument is the tempo: with a at 124 the same ghost lands further on a, so the
    /// landing is a's beats and not b's restated.
    #[test]
    fn a_ghost_lands_where_the_other_deck_will_be() {
        let (x, y) = landing_pair(36.0);
        let at = landing(&x, &y, true).expect("a landing");
        assert!((at - 96.0).abs() < 1e-6, "{at}");
        let plain = gmuse_ids::phrasing::Phrasing::new(&y.grid.unwrap(), 8, &Default::default());
        assert_eq!(
            landing_said(at, &plain, 0.0, 'a'),
            "lands on a: bar 25 · phrase 4, on its 1 ✓"
        );
        // **Through a phrase start** (#635): one on a's bar 3 (beat 8) puts its phrases on 8,
        // 40, 72, 104 — so 96 is two bars before phrase 5, not on phrase 4's 1.
        let started = gmuse_ids::phrasing::Phrasing::new(
            &y.grid.unwrap(),
            8,
            &gmuse_ids::phrasing::starts_of(&[4_000]),
        );
        assert_eq!(
            landing_said(at, &started, 0.0, 'a'),
            "lands on a: bar 25.1 · 2 bars before phrase 5"
        );

        let (x, mut y) = landing_pair(36.0);
        y.at = Some(30.3);
        let at = landing(&x, &y, true).expect("a landing");
        assert!(
            (at - 100.0).abs() < 1e-6,
            "the synced start did not wait for a's 1: {at}"
        );
        assert_eq!(
            landing_said(at, &plain, 0.0, 'a'),
            "lands on a: bar 26.1 · 1 bar after phrase 4"
        );

        let (x, mut y) = landing_pair(36.0);
        y.grid.as_mut().unwrap().bpm_milli = 124_000;
        let at = landing(&x, &y, true).expect("a landing");
        // At 124, 30 s is a's beat 62; the synced start waits for its next 1, 64, and a goes
        // on 36 of b's beats scaled to its tempo.
        assert!((at - (64.0 + 36.0 * 124.0 / 120.0)).abs() < 1e-6, "{at}");

        let (x, mut y) = landing_pair(36.0);
        y.playing = false;
        assert_eq!(
            landing(&x, &y, true),
            None,
            "a stopped deck has nowhere to land"
        );
        y.ghost = Some(50.0);
        y.ghost_playing = true;
        assert!(
            landing(&x, &y, true).is_some_and(|at| at >= 100.0),
            "a's playing ghost"
        );
    }

    /// **The plan for landing on the other deck's out** — #622. a's out at beat 128: a landing
    /// on 96 starts a phrase later; on 130, two beats short; on 128, there.
    #[test]
    fn the_plan_says_how_to_land_on_the_other_decks_out() {
        let (_, mut y) = landing_pair(36.0);
        assert_eq!(plan_said(96.0, &y, 'a'), None, "no out, no plan");
        y.marks[usize::from(b'o' - b'a')] = Some(64.0);
        assert_eq!(
            plan_said(96.0, &y, 'a').as_deref(),
            Some("for a's out: start 1 ph later")
        );
        assert_eq!(
            plan_said(130.0, &y, 'a').as_deref(),
            Some("for a's out: 2 beats short — loop a")
        );
        assert_eq!(plan_said(128.0, &y, 'a').as_deref(), Some("on a's out ✓"));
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
        assert_eq!(
            phrase_lines(Some(&grid), 8, &Default::default(), 40.0),
            [0.5, 16.5, 32.5]
        );
        assert!(phrase_lines(None, 8, &Default::default(), 40.0).is_empty());
    }

    /// **Every other phrase is shaded, and the runway washed, behind the waveform** — #625. A
    /// strip of four 8-pixel cells over 64 s, the waveform at half scale: phrase 2 (16–32 s, pixels
    /// 8–15) and phrase 4 (48–64 s, 24–31) shaded; the runway from 20 s to an out at 40 s (pixels
    /// 10–19) washed, and where it crosses phrase 2 both. Only where the waveform is not: the
    /// instrument is that the waveform's own pixel at the same column is still the waveform's.
    #[test]
    fn phrases_are_banded_and_the_runway_washed_behind_the_waveform() {
        let grid = crate::audio::deck::Grid {
            bpm_milli: 120_000,
            first_beat_us: 0,
            bar_phase: 0,
            analyser: 1,
        };
        let bands =
            super::super::waveform::phrase_bands(Some(&grid), 8, &Default::default(), 0.0, 64.0);
        assert_eq!(bands, [(16.0, 32.0), (48.0, 64.0)]);
        // **Through a phrase start** (#635): one on bar 4 (6 s) makes phrase 1 three bars, so the
        // even phrases are 6–22 s and 38–54 s.
        assert_eq!(
            super::super::waveform::phrase_bands(
                Some(&grid),
                8,
                &gmuse_ids::phrasing::starts_of(&[6_000]),
                0.0,
                64.0
            ),
            [(6.0, 22.0), (38.0, 54.0)]
        );
        let strip = Overview {
            columns: 4,
            cell: super::super::waveform::Cell {
                across: 8,
                down: 16,
            },
            wave: [1, 1, 1],
            marks: crate::audio::Marks::default(),
            mark: [7, 7, 7],
            phrases: Vec::new(),
            phrase: [5, 5, 5],
            length: 64.0,
            bands,
            runway: Some((20.0, 40.0)),
            ground: super::super::waveform::Ground {
                band: [2, 2, 2],
                runway: [3, 3, 3],
                runway_band: [4, 4, 4],
            },
        };
        let p = strip.picture(&vec![128u8; 512]);
        let at = |x: usize, y: usize| p.rgba[(y * p.width + x) * 4..][..3].to_vec();
        let wave_row = (0..p.height).find(|y| at(0, *y) == [1, 1, 1]).unwrap();
        let empty_row = (0..p.height).find(|y| at(0, *y) != [1, 1, 1]).unwrap();
        let ground = |x| at(x, empty_row);
        assert_eq!(ground(4), [0, 0, 0], "phrase 1 is shaded");
        assert_eq!(ground(9), [2, 2, 2], "phrase 2 is not shaded");
        assert_eq!(ground(12), [4, 4, 4], "the runway in phrase 2 is not both");
        assert_eq!(
            ground(18),
            [3, 3, 3],
            "the runway in phrase 3 is not washed"
        );
        assert_eq!(ground(22), [0, 0, 0], "past the out is washed");
        assert_eq!(ground(28), [2, 2, 2], "phrase 4 is not shaded");
        assert_eq!(
            at(12, wave_row),
            [1, 1, 1],
            "the ground covered the waveform"
        );
        assert_ne!(
            strip.key(&[128u8; 512]),
            Overview {
                runway: Some((22.0, 40.0)),
                ..strip.clone()
            }
            .key(&[128u8; 512]),
            "the runway is not in the key"
        );
    }

    /// **The runway starts at the playhead's cell, and needs an out** — #625. 40 columns over
    /// 400 s: a playhead at 123 s is in column 12, which starts at 120 s; with no `o`, none.
    #[test]
    fn the_runway_starts_at_the_playheads_cell_and_needs_an_out() {
        let mut d = crate::ui::tests::a_mixing().decks[0];
        d.length = Some(400.0);
        d.at = Some(123.0);
        assert_eq!(runway(&d, 40), None, "a runway with no out");
        d.marks[usize::from(b'o' - b'a')] = Some(300.0);
        assert_eq!(runway(&d, 40), Some((120.0, 300.0)));
        d.at = Some(310.0);
        assert_eq!(runway(&d, 40), None, "past the out, a runway");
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
            bands: Vec::new(),
            runway: None,
            ground: super::super::waveform::Ground {
                band: [2, 2, 2],
                runway: [3, 3, 3],
                runway_band: [4, 4, 4],
            },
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
