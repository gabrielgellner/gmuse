//! **The Midi Fighter Twister, wired to the decks** — `docs/design/midi.md`, #604, #605.
//!
//! [`Twister`] is the whole of the mapping and touches nothing: an input and the engine's
//! mixing in, the deck verbs to send and the bytes to write out. [`start`] is the thread that
//! holds the port, finds the device again when it comes back, and every twentieth of a second
//! shows the device what the engine holds.
//!
//! The device runs in **native mode** (#605): gmuse turns it on, sets every knob's ring style
//! and colour, and writes every ring. A device whose firmware predates native mode is told
//! about and left alone, because without it the knobs cannot be read as steps.
//!
//! **Held is fine** (#606, M-3): a tempo or position knob turned while pushed moves in small
//! steps. A position knob on a playing deck moves its ghost, as a motion does (E-1).
//!
//! **Two modes, a side button each** (#608): the mixer, and a deck mode for loops, ghosts,
//! phrases and hot cues. Each has its own layout, and a press redraws every knob.

use std::sync::Arc;
use std::time::{Duration, Instant};

use gmuse_engine::audio::Band;
use gmuse_engine::audio::SeekTo;
use gmuse_engine::audio::deck::DeckId;
use gmuse_engine::audio::mixing::Mixing;
use gmuse_engine::engine::control::{Ask, Control};
use gmuse_engine::instruction::{DeckOp, Fader, Ghost, Instruction, LoopOp, Switch, Unit};
use gmuse_midi::twister::{self, Input, Ring};

/// What a knob is for.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Does {
    Fader,
    Trim,
    Band(Band),
    Filter,
    Tempo,
    /// Read apart from the others: a playing deck's ghost, or a paused deck itself (#606).
    Position,
    /// **Deck mode's knobs** (#608), each a step at a time rather than a value set.
    /// A click halves or doubles the loop; a push turns it on or off.
    LoopLength,
    /// A click moves the loop by its own length.
    LoopMove,
    /// The deck's ghost, playing or not: a beat a click, held ten milliseconds; a push plays it.
    Ghost,
    /// A phrase a click — the ghost on a playing deck, the deck on a paused one; a push
    /// rehearses.
    Phrase,
    /// A bar a click, as a phrase is.
    Bar,
    /// A click steps through the deck's hot cues; a push goes to the one chosen.
    HotCues,
    /// **The runway** (#624, `phrasing.md` PH-4): a click a phrase more or less before the
    /// deck's out, made on its next phrase boundary; its ring the phrases left; a push lands
    /// the deck on the other's next phrase (#623).
    Runway,
}

/// **Which layout the knobs have** (#608): a side button chooses one each.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// The mixer — levels, bands, filters, tempo and position (`midi.md` §3).
    Mixer,
    /// Loops, ghosts, phrases, bars and hot cues: setting up the next mix.
    Deck,
}

impl Mode {
    /// The side button that chooses each: the left side's top and middle (CC 0 and 1 on
    /// channel 3, as the unit sends them). The other four are free.
    fn of_button(button: u8) -> Option<Mode> {
        match button {
            0 => Some(Mode::Mixer),
            1 => Some(Mode::Deck),
            _ => None,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Mode::Mixer => "mixer",
            Mode::Deck => "deck",
        }
    }
}

/// **What each mode's knobs do** — the design's by default, any knob rebound in `config.toml`
/// (#607):
///
/// ```toml
/// [midi.mixer]
/// 1 = "a fader"     # knobs 1–16, left to right and top to bottom, as the manual numbers them
/// [midi.deck]
/// 5 = "a ghost"
/// ```
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Layouts {
    pub mixer: [Knob; 16],
    pub deck: [Knob; 16],
}

impl Default for Layouts {
    fn default() -> Self {
        Layouts {
            mixer: MIXER,
            deck: DECK,
        }
    }
}

impl Layouts {
    pub fn of(&self, mode: Mode) -> &[Knob; 16] {
        match mode {
            Mode::Mixer => &self.mixer,
            Mode::Deck => &self.deck,
        }
    }

    pub fn of_mut(&mut self, mode: Mode) -> &mut [Knob; 16] {
        match mode {
            Mode::Mixer => &mut self.mixer,
            Mode::Deck => &mut self.deck,
        }
    }
}

/// **Every knob's job by name**, one table for both directions: what `config.toml` says and
/// what `:midi` shows are the same words.
const NAMES: [(Does, &str); 15] = [
    (Does::Fader, "fader"),
    (Does::Trim, "trim"),
    (Does::Band(Band::High), "high"),
    (Does::Band(Band::Mid), "mid"),
    (Does::Band(Band::Low), "low"),
    (Does::Filter, "filter"),
    (Does::Tempo, "tempo"),
    (Does::Position, "position"),
    (Does::LoopLength, "loop"),
    (Does::LoopMove, "loop move"),
    (Does::Ghost, "ghost"),
    (Does::Phrase, "phrase"),
    (Does::Bar, "bar"),
    (Does::HotCues, "hot cues"),
    (Does::Runway, "runway"),
];

impl Knob {
    /// **A knob as `config.toml` writes it**: its deck, then its job — `a fader`, `b loop move`.
    pub fn parse(spec: &str) -> Result<Knob, String> {
        let spec = spec.trim().to_lowercase();
        let (deck, job) = spec
            .split_once(char::is_whitespace)
            .ok_or_else(|| format!("{spec:?} is not a deck and a job, as in \"a fader\""))?;
        let deck = match deck {
            "a" => DeckId::A,
            "b" => DeckId::B,
            other => return Err(format!("{other:?} is not a deck: a or b")),
        };
        let job = job.split_whitespace().collect::<Vec<_>>().join(" ");
        let does = NAMES
            .iter()
            .find(|(_, name)| *name == job)
            .map(|(does, _)| *does)
            .ok_or_else(|| {
                let names: Vec<&str> = NAMES.iter().map(|(_, n)| *n).collect();
                format!("{job:?} is not a knob's job: one of {}", names.join(", "))
            })?;
        Ok(Knob { deck, does })
    }

    /// The knob as `config.toml` and `:midi` write it.
    pub fn name(&self) -> String {
        let job = NAMES
            .iter()
            .find(|(does, _)| *does == self.does)
            .map_or("?", |(_, n)| n);
        let deck = match self.deck {
            DeckId::A => "a",
            DeckId::B => "b",
        };
        format!("{deck} {job}")
    }
}

/// **What `midi.get` answers** (#607): the controller, its firmware, its mode, and what every
/// knob of both modes does.
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Status {
    /// Whether this engine drives a controller at all — `--midi=false`, or `--null-audio`
    /// unless asked, does not.
    pub enabled: bool,
    /// The device's name, while one is connected.
    pub device: Option<String>,
    /// Its firmware's date, once it has said.
    pub firmware: Option<u32>,
    /// Whether it is in native mode, which is what gmuse needs to drive it.
    pub native: bool,
    /// The mode its knobs are in: `mixer` or `deck`.
    pub mode: String,
    /// Each mode's knobs by name, 1 to 16.
    pub mixer: Vec<String>,
    pub deck: Vec<String>,
}

impl Status {
    /// **The answer as lines**, for `:midi` to show.
    pub fn lines(&self) -> Vec<String> {
        if !self.enabled {
            return vec!["MIDI is off for this engine (--midi=false, or --null-audio)".into()];
        }
        let Some(device) = &self.device else {
            return vec![format!(
                "no MIDI controller connected — the engine looks for a {}",
                twister::NAME
            )];
        };
        let mut out = vec![match (self.native, self.firmware) {
            (true, Some(date)) => format!(
                "{device}, native mode (firmware {date}), {} mode",
                self.mode
            ),
            (false, Some(date)) => format!(
                "{device}: firmware {date} has no native mode — flash release 20260824 (docs/design/midi.md)"
            ),
            (_, None) => format!("{device}: connected, asking which firmware it runs"),
        }];
        if !self.native {
            return out;
        }
        for (mode, knobs, button) in [
            ("mixer", &self.mixer, "left top"),
            ("deck", &self.deck, "left middle"),
        ] {
            out.push(format!("{mode} — the {button} side button:"));
            for row in knobs.chunks(4) {
                out.push(format!("  {}", row.join("  ·  ")));
            }
        }
        out
    }
}

/// One knob: which deck, and what of it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Knob {
    pub deck: DeckId,
    pub does: Does,
}

const fn knob(deck: DeckId, does: Does) -> Knob {
    Knob { deck, does }
}

/// **The layout of `midi.md` §3**, row by row: deck a on the left half, b on the right,
/// mirrored, so a hand finds the same control for either deck by symmetry.
pub const MIXER: [Knob; 16] = {
    use DeckId::{A, B};
    use Does::{Fader, Filter, Position, Tempo, Trim};
    const HIGH: Does = Does::Band(Band::High);
    const MID: Does = Does::Band(Band::Mid);
    const LOW: Does = Does::Band(Band::Low);
    [
        knob(A, Fader),
        knob(A, HIGH),
        knob(B, HIGH),
        knob(B, Fader),
        knob(A, Trim),
        knob(A, MID),
        knob(B, MID),
        knob(B, Trim),
        knob(A, Tempo),
        knob(A, LOW),
        knob(B, LOW),
        knob(B, Tempo),
        knob(A, Position),
        knob(A, Filter),
        knob(B, Filter),
        knob(B, Position),
    ]
};

/// **Deck mode's layout** (#608), mirrored as the mixer's is: loops on the top row, the ghost
/// and phrases under them, hot cues and bars, and position and the runway at the bottom — the
/// runway where tempo was (#624), since the mixer has tempo and deck mode is for fitting a mix.
pub const DECK: [Knob; 16] = {
    use DeckId::{A, B};
    use Does::{Bar, Ghost, HotCues, LoopLength, LoopMove, Phrase, Position, Runway};
    [
        knob(A, LoopLength),
        knob(A, LoopMove),
        knob(B, LoopMove),
        knob(B, LoopLength),
        knob(A, Ghost),
        knob(A, Phrase),
        knob(B, Phrase),
        knob(B, Ghost),
        knob(A, HotCues),
        knob(A, Bar),
        knob(B, Bar),
        knob(B, HotCues),
        knob(A, Position),
        knob(A, Runway),
        knob(B, Runway),
        knob(B, Position),
    ]
};

/// **A runway ring's full sweep, in phrases** (#624): eight, past which it reads full.
const RUNWAY_PHRASES: f64 = 8.0;

/// A loop's length on its ring, as twos' powers of a beat: a thirty-second (`loops.md`'s
/// shortest) to 256, sixty-four bars.
const LOOP_SHORTEST: f64 = -5.0;
const LOOP_LONGEST: f64 = 8.0;

impl Does {
    /// The range a full sweep of the ring covers — the engine's own bounds for each.
    fn range(self) -> (f64, f64) {
        match self {
            Does::Fader
            | Does::Position
            | Does::LoopMove
            | Does::Ghost
            | Does::Phrase
            | Does::Bar
            | Does::HotCues => (0.0, 1.0),
            Does::LoopLength => (LOOP_SHORTEST, LOOP_LONGEST),
            Does::Runway => (0.0, RUNWAY_PHRASES),
            Does::Trim => (
                f64::from(gmuse_engine::audio::deck::TRIM_DB.0),
                f64::from(gmuse_engine::audio::deck::TRIM_DB.1),
            ),
            Does::Band(_) => (0.0, f64::from(gmuse_engine::audio::strip::BAND_MAX)),
            Does::Filter => (-1.0, 1.0),
            Does::Tempo => (
                *gmuse_engine::audio::SPEED_RANGE.start(),
                *gmuse_engine::audio::SPEED_RANGE.end(),
            ),
        }
    }

    /// **The value a centred knob rests at** — 0 dB, a band at unity, the filter off, tempo
    /// 1.0 — which a turn sticks at for a moment (#613). A bar has none.
    fn rest(self) -> Option<f64> {
        match self {
            Does::Trim | Does::Filter => Some(0.0),
            Does::Band(_) | Does::Tempo => Some(1.0),
            _ => None,
        }
    }

    /// How the ring draws it (M-4): from nothing, or out from a middle that is its rest.
    fn ring(self) -> Ring {
        match self {
            Does::Trim | Does::Band(_) | Does::Filter | Does::Tempo => Ring::Centred,
            _ => Ring::Bar,
        }
    }

    /// The engine's value for this, on this deck. A position is the ghost's while there is
    /// one, since that is where a position knob works on a playing deck.
    fn value(self, deck: DeckId, mixing: &Mixing) -> Option<f64> {
        let d = &mixing.decks[deck_index(deck)];
        Some(match self {
            Does::Fader => f64::from(d.fader),
            Does::Trim => f64::from(d.trim),
            Does::Band(Band::Low) => f64::from(d.eq.low),
            Does::Band(Band::Mid) => f64::from(d.eq.mid),
            Does::Band(Band::High) => f64::from(d.eq.high),
            Does::Filter => f64::from(d.filter),
            Does::Tempo => d.rate,
            Does::Position | Does::Ghost | Does::Phrase | Does::Bar => {
                d.ghost.or(d.at)? / d.length.filter(|l| *l > 0.0)?
            }
            Does::LoopMove => d.looped.filter(|l| l.on)?.from / d.length.filter(|l| *l > 0.0)?,
            // As twos' powers of a beat, so each halving or doubling is the same step.
            Does::LoopLength => {
                let l = d.looped.filter(|l| l.on)?;
                let seconds = l.to - l.from;
                let beats = d.grid.map_or(seconds, |g| seconds / g.period());
                beats.max(f64::MIN_POSITIVE).log2()
            }
            // Which cue is chosen is the knob's, not the engine's: see [`Twister::ring_for`].
            Does::HotCues => return None,
            // **Phrases to the out** (`phrasing.md` §3's `→ out`): hot cue o, or the end.
            Does::Runway => {
                let grid = d.grid?;
                let at = d.at?;
                let out = d.marks[usize::from(b'o' - b'a')]
                    .map(f64::from)
                    .or(d.length)?;
                let phrase = f64::from(d.phrase.max(1)) * 4.0;
                ((grid.beats_at(out) - grid.beats_at(at)) / phrase).clamp(0.0, RUNWAY_PHRASES)
            }
        })
    }

    /// The verb that sets this to `value`, or `None` for a position, which is not a value set.
    fn set(self, value: f64) -> Option<DeckOp> {
        let v = value as f32;
        match self {
            Does::Fader => Some(DeckOp::Fader(Fader::To(v))),
            Does::Trim => Some(DeckOp::Trim(v)),
            Does::Band(band) => Some(DeckOp::Eq(Some(band), v)),
            Does::Filter => Some(DeckOp::Filter(v)),
            Does::Tempo => Some(DeckOp::Speed(value)),
            _ => None,
        }
    }

    /// **What one click is worth** — the ring's 1/127 of the range, except a tempo's: 0.5% a
    /// click, and held, 0.02% (M-3; first guesses, `midi.md` §3, to tune by hand).
    fn click(self, held: bool) -> f64 {
        match self {
            Does::Tempo if held => TEMPO_FINE,
            Does::Tempo => TEMPO_COARSE,
            _ => {
                let (lo, hi) = self.range();
                (hi - lo) / f64::from(twister::TOP)
            }
        }
    }
}

fn deck_index(deck: DeckId) -> usize {
    match deck {
        DeckId::A => 0,
        DeckId::B => 1,
    }
}

/// **The colours a knob can show** (M-4), from the theme, so the controller and the screen
/// are dressed by one file.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Palette {
    pub decks: [[u8; 3]; 2],
    pub ghost: [u8; 3],
    pub looping: [u8; 3],
}

impl Palette {
    pub fn of(theme: &crate::ui::theme::Theme) -> Self {
        use crate::ui::theme::{Role, rgb_of};
        let fg = |role| vivid(rgb_of(theme.get(role).fg));
        Palette {
            decks: [fg(Role::DeckA), fg(Role::DeckB)],
            ghost: fg(Role::Ghost),
            looping: fg(Role::Loop),
        }
    }
}

/// **A theme colour as an LED can show it** — its hue, at full saturation and brightness.
///
/// The default theme is Frappé's, a pastel palette, and an RGB LED mixes pastels toward white:
/// on the unit, deck a's blue and deck b's peach both read as light blue (2026-12-05). A
/// screen shows a pastel; a knob needs the hue. A grey, which has none, stays a grey.
fn vivid([r, g, b]: [u8; 3]) -> [u8; 3] {
    let (r, g, b) = (f32::from(r), f32::from(g), f32::from(b));
    let (hi, lo) = (r.max(g).max(b), r.min(g).min(b));
    if hi - lo < 1.0 {
        return [hi as u8; 3];
    }
    // Stretch each channel from the darkest to the brightest: the darkest goes to nothing and
    // the brightest to full, which keeps the hue and drops the white mixed into it. Then a
    // gamma of 2.2, because an LED's output is linear and the eye is not: stretched alone,
    // the peach came out yellow on the unit, its middle channel — green, which an LED shows
    // brightest — reading far stronger than its number.
    let full = |c: f32| (((c - lo) / (hi - lo)).powf(2.2) * 255.0).round() as u8;
    [full(r), full(g), full(b)]
}

/// `share` of the way from `colour` to white: brighter, and still the same hue.
fn brighter([r, g, b]: [u8; 3], share: f32) -> [u8; 3] {
    let up = |c: u8| (f32::from(c) + (255.0 - f32::from(c)) * share) as u8;
    [up(r), up(g), up(b)]
}

/// **How long a knob must rest before the engine's value is believed over its own** —
/// `midi.md` M-2. While a knob turns, its own running value is the truth: the engine
/// publishes at most thirty times a second, so a fast turn would otherwise be measured from a
/// value a few steps old. Once it rests, the engine's is: something else — a key, a view —
/// may have moved it, and the ring follows.
const REST: Duration = Duration::from_millis(300);

/// A tempo knob's click, and held (`midi.md` §3): half a percent, and two hundredths of one.
const TEMPO_COARSE: f64 = 0.005;
const TEMPO_FINE: f64 = 0.0002;

/// A position knob's click held, in seconds (§3): ten milliseconds, far finer than the ring
/// could show; turned, a click is a beat — a second on a deck with no grid.
const POSITION_FINE: f64 = 0.010;

/// **How quickly a knob's speed forgets a click** (#613): its speed is how many clicks came in
/// about the last this long, each counting less as it ages. Taken from vimtracker's wheel
/// (`vt-tui/src/input/wheel.rs`, `feel::SPEED_TIME`), where a smoothed speed rather than the gap
/// between two ticks is what keeps a turn's step from jittering.
const SPEED_TIME: Duration = Duration::from_millis(100);

/// **At or below this speed, a careful turn**: a click is a click — about twenty-five a second,
/// and a lone message of two clicks, which a brisk single turn sends, is still careful.
const SLOW: f64 = 2.5;

/// **At or above it, a sweep**: a click is worth [`MOST`]. About 120 a second — a hard spin; the
/// unit sends two and three clicks a message when spun. Between the two a click's worth rises
/// along a curve, slowly at first, so a brisk turn stays close to a click a click and only a
/// spin goes far. Tuned by hand on 2026-12-05: sixty a second and six at the top was a bit fast,
/// eighty and four in a straight line still reached big moves too soon.
const FAST: f64 = 12.0;

/// What a click is worth in a sweep: four, so a fast turn crosses a level's whole range in about
/// thirty clicks rather than 127. Tuned by hand from a first six.
const MOST: f64 = 4.0;

/// **How many clicks a centred knob sticks at its rest** (#613) once a turn reaches it, before
/// the same turn goes on past — a soft detent, so landing on 0 dB is easy and leaving it takes
/// intent. After a pause the knob leaves its rest freely: the detent catches arriving, not going.
const DETENT_CLICKS: u8 = 3;

/// A knob's speed after a message of `by` clicks, `since` the one before.
fn speed_after(speed: f64, since: Option<Duration>, by: i8) -> f64 {
    let kept = since.map_or(0.0, |dt| {
        speed * (-dt.as_secs_f64() / SPEED_TIME.as_secs_f64()).exp()
    });
    kept + f64::from(by.unsigned_abs())
}

/// What one click is worth at `speed`: one at [`SLOW`] and below, [`MOST`] at [`FAST`] and above,
/// and between, the square of how far along it is — eased in, so the middle stays gentle.
fn worth(speed: f64) -> f64 {
    let along = ((speed - SLOW) / (FAST - SLOW)).clamp(0.0, 1.0);
    1.0 + along * along * (MOST - 1.0)
}

#[derive(Debug, Default, Clone, Copy)]
struct State {
    /// What was last written to the ring.
    written: Option<u8>,
    /// What was last written to the colour.
    colour: Option<[u8; 3]>,
    /// The value this knob last set, while it is being turned.
    value: f64,
    turned: Option<Instant>,
    /// A band's level before a push killed it, to bring back.
    killed_from: Option<f64>,
    /// Whether the knob is pushed in now: turned so, a tempo or a position is fine (M-3).
    held: bool,
    /// Clicks in about the last [`SPEED_TIME`] (#613).
    speed: f64,
    /// Clicks left to absorb at a centred knob's rest (#613).
    stuck: u8,
    /// Which of its deck's hot cues a hot-cue knob has chosen, by time (#608).
    chosen: usize,
}

/// A deck's hot cues, earliest first: each its letter and where it is.
fn hot_cues(d: &gmuse_engine::audio::mixing::Deck) -> Vec<(char, f64)> {
    let mut cues: Vec<(char, f64)> = d
        .marks
        .iter()
        .enumerate()
        .filter_map(|(i, at)| at.map(|at| (char::from(b'a' + i as u8), f64::from(at))))
        .collect();
    cues.sort_by(|x, y| x.1.total_cmp(&y.1));
    cues
}

/// A deck's colour quietened for deck mode, so the mode is seen at a glance and what is
/// active in it — a loop, a ghost — stands out at full strength.
fn dim([r, g, b]: [u8; 3]) -> [u8; 3] {
    [r / 4, g / 4, b / 4]
}

/// What an input asks of the engine and of the device.
#[derive(Debug, Default, PartialEq)]
pub struct Out {
    pub ops: Vec<(DeckId, DeckOp)>,
    pub send: Vec<Vec<u8>>,
    /// Something to say in the engine's log.
    pub note: Option<String>,
}

/// **The mapping, with nothing attached** — an input and the mixing in, verbs and bytes out.
#[derive(Debug)]
pub struct Twister {
    palette: Palette,
    knobs: [State; 16],
    /// Whether the device is in native mode, which is only once its firmware has said it can.
    native: bool,
    /// The layout the knobs have now (#608).
    mode: Mode,
    /// What each mode's knobs do (#607).
    layouts: Layouts,
    /// The device's firmware, once it has said (#607).
    firmware: Option<u32>,
}

impl Twister {
    pub fn new(palette: Palette) -> Self {
        Twister {
            palette,
            knobs: [State::default(); 16],
            native: false,
            mode: Mode::Mixer,
            layouts: Layouts::default(),
            firmware: None,
        }
    }

    /// With knobs rebound by `config.toml` (#607).
    pub fn with(palette: Palette, layouts: Layouts) -> Self {
        Twister {
            layouts,
            ..Twister::new(palette)
        }
    }

    /// **What `midi.get` answers** for this device, `connected` or not.
    pub fn status(&self, connected: bool) -> Status {
        let names = |mode| self.layouts.of(mode).iter().map(Knob::name).collect();
        Status {
            enabled: true,
            device: connected.then(|| twister::NAME.to_string()),
            firmware: self.firmware.filter(|_| connected),
            native: connected && self.native,
            mode: self.mode.name().to_string(),
            mixer: names(Mode::Mixer),
            deck: names(Mode::Deck),
        }
    }

    /// Knob `k` in the mode the knobs are in.
    fn knob(&self, k: u8) -> Knob {
        self.layouts.of(self.mode)[usize::from(k)]
    }

    /// **A side button chose a mode** (#608): every knob's ring style, ring and colour
    /// redrawn for its new job, and what the knobs were doing in the old one forgotten.
    fn switch(&mut self, mode: Mode, mixing: Option<&Mixing>) -> Vec<Vec<u8>> {
        if mode == self.mode {
            return Vec::new();
        }
        self.mode = mode;
        self.knobs = [State::default(); 16];
        let mut out: Vec<Vec<u8>> = (0..twister::KNOBS)
            .map(|k| twister::ring_style(k, self.knob(k).does.ring()))
            .collect();
        out.extend(self.refresh(mixing, None));
        out
    }

    /// What to send on connecting: the question whose answer decides the rest.
    pub fn connect(&mut self) -> Vec<Vec<u8>> {
        *self = Twister::with(self.palette, self.layouts);
        vec![twister::identity_request()]
    }

    /// **What to send on the way out** (#611): native mode off, so the device is its saved
    /// preset again at once rather than showing the last colours, its knobs sending clicks to
    /// nothing, until somebody unplugs it. Nothing for a device that was never put in it.
    pub fn leave(&mut self) -> Vec<Vec<u8>> {
        if !std::mem::take(&mut self.native) {
            return Vec::new();
        }
        vec![twister::native_mode(false)]
    }

    /// **Native mode, and every knob set up from the engine** (M-2, M-4, M-5).
    fn setup(&mut self, mixing: Option<&Mixing>) -> Vec<Vec<u8>> {
        self.native = true;
        self.knobs = [State::default(); 16];
        let mut out = vec![twister::native_mode(true)];
        for k in 0..twister::KNOBS {
            out.push(twister::ring_style(k, self.knob(k).does.ring()));
        }
        out.extend(self.refresh(mixing, None));
        out
    }

    fn engine_value(&self, k: u8, mixing: &Mixing) -> Option<f64> {
        let knob = self.knob(k);
        knob.does.value(knob.deck, mixing)
    }

    /// The ring position for knob `k` showing `value`, or the middle when there is none.
    fn ring_at(&self, k: u8, value: Option<f64>) -> u8 {
        let (lo, hi) = self.knob(k).does.range();
        value.map_or(twister::TOP / 2, |v| twister::ring_of(v, lo, hi))
    }

    /// **What knob `k`'s ring shows** — the engine's value, except a hot-cue knob's: where in
    /// the track the cue it has chosen is, and nothing while its deck has none.
    fn ring_for(&self, k: u8, mixing: Option<&Mixing>) -> u8 {
        let knob = self.knob(k);
        if knob.does == Does::HotCues {
            let d = mixing.map(|m| &m.decks[deck_index(knob.deck)]);
            let at = d.and_then(|d| {
                let cues = hot_cues(d);
                let (_, at) =
                    cues.get(self.knobs[usize::from(k)].chosen.min(cues.len().max(1) - 1))?;
                Some(at / d.length.filter(|l| *l > 0.0)?)
            });
            return at.map_or(0, |v| twister::ring_of(v, 0.0, 1.0));
        }
        let value = mixing.and_then(|m| self.engine_value(k, m));
        match (knob.does.ring(), value) {
            // Nothing to show on a bar — no track, no loop: an empty ring, not a half one.
            (Ring::Bar, None) => 0,
            _ => self.ring_at(k, value),
        }
    }

    /// **The colour knob `k` shows** (M-4): its deck's, brighter while that deck is in the
    /// headphones on its fader, dark while its band is killed, and on a position knob the
    /// loop's while the deck loops or the ghost's while it has one.
    ///
    /// **In deck mode** (#608) every knob is its deck's colour dimmed, so the mode is seen at a
    /// glance, and lights up only for what is going on: a loop knob the loop's colour while
    /// the deck loops, a ghost, phrase or bar knob the ghost's while it has one, a hot-cue knob
    /// its deck's full colour while the deck has cues to choose from.
    fn colour_of(&self, k: u8, mixing: Option<&Mixing>) -> [u8; 3] {
        let knob = self.knob(k);
        let full = self.palette.decks[deck_index(knob.deck)];
        let base = match self.mode {
            Mode::Mixer => full,
            Mode::Deck => dim(full),
        };
        let Some(m) = mixing else {
            return base;
        };
        let d = &m.decks[deck_index(knob.deck)];
        let looping = d.looped.is_some_and(|l| l.on);
        match knob.does {
            Does::Fader if d.pfl => brighter(base, 0.6),
            Does::Band(_) if self.engine_value(k, m) == Some(0.0) => [0, 0, 0],
            Does::Position if looping => self.palette.looping,
            Does::Position if d.ghost.is_some() => self.palette.ghost,
            Does::LoopLength | Does::LoopMove if looping => self.palette.looping,
            Does::Ghost | Does::Phrase | Does::Bar if d.ghost.is_some() => self.palette.ghost,
            Does::HotCues if !hot_cues(d).is_empty() => full,
            // Lit while the deck waits to land, as its push asked.
            Does::Runway if d.landing => full,
            _ => base,
        }
    }

    /// **Show the device what the engine holds** — the rings of knobs at rest, and every
    /// colour, each only when it changed. `now` is `None` to write every knob regardless.
    pub fn refresh(&mut self, mixing: Option<&Mixing>, now: Option<Instant>) -> Vec<Vec<u8>> {
        if !self.native {
            return Vec::new();
        }
        let mut out = Vec::new();
        for k in 0..twister::KNOBS {
            let state = self.knobs[usize::from(k)];
            let resting = match (now, state.turned) {
                (Some(now), Some(t)) => now.duration_since(t) >= REST,
                _ => true,
            };
            if resting {
                let at = self.ring_for(k, mixing);
                if state.written != Some(at) {
                    self.knobs[usize::from(k)].written = Some(at);
                    out.push(twister::ring(k, at).to_vec());
                }
            }
            let colour = self.colour_of(k, mixing);
            if state.colour != Some(colour) {
                self.knobs[usize::from(k)].colour = Some(colour);
                out.push(twister::colour(k, colour));
            }
        }
        out
    }

    /// Read one input against the engine's mixing as last published.
    pub fn input(&mut self, input: Input, mixing: Option<&Mixing>, now: Instant) -> Out {
        if let Input::Firmware(date) = input {
            self.firmware = Some(date);
        }
        match input {
            Input::Firmware(date) if date >= twister::NATIVE_SINCE => Out {
                send: self.setup(mixing),
                note: Some(format!(
                    "{} in native mode (firmware {date})",
                    twister::NAME
                )),
                ..Out::default()
            },
            Input::Firmware(date) => Out {
                note: Some(format!(
                    "{}'s firmware ({date}) has no native mode, so it is left alone: flash \
                     release 20260824 of DJ TechTools' open-source firmware (docs/design/midi.md)",
                    twister::NAME
                )),
                ..Out::default()
            },
            _ if !self.native => Out::default(),
            Input::Turn { knob: k, by } if self.knob(k).does == Does::Position => {
                self.position(k, by, mixing, now)
            }
            Input::Turn { knob: k, by } if self.knob(k).does.set(0.0).is_none() => {
                self.step(k, by, mixing, now)
            }
            Input::Turn { knob: k, by } => self.turn(k, by, mixing, now),
            Input::Push { knob: k, down } => {
                self.knobs[usize::from(k)].held = down;
                if down {
                    self.push(k, mixing)
                } else {
                    Out::default()
                }
            }
            Input::Side { button, down: true } => match Mode::of_button(button) {
                Some(mode) => Out {
                    send: self.switch(mode, mixing),
                    ..Out::default()
                },
                None => Out::default(),
            },
            Input::Side { down: false, .. } => Out::default(),
        }
    }

    /// **A turn is a step from where the knob stands** (M-2): the knob's own running value
    /// while it turns, the engine's once it has rested.
    fn turn(&mut self, k: u8, by: i8, mixing: Option<&Mixing>, now: Instant) -> Out {
        let knob = self.knob(k);
        let engine = mixing.and_then(|m| self.engine_value(k, m));
        let state = self.knobs[usize::from(k)];
        let (lo, hi) = knob.does.range();
        let resting = state.turned.is_none_or(|t| now.duration_since(t) >= REST);
        let from = match (resting, engine) {
            (true, Some(engine)) => engine,
            _ => state.value,
        };
        // **Faster is further** (#613), except held, which stays the precise mode (M-3).
        let speed = speed_after(state.speed, state.turned.map(|t| now.duration_since(t)), by);
        let worth = if state.held { 1.0 } else { worth(speed) };
        let mut next = (from + f64::from(by) * knob.does.click(state.held) * worth).clamp(lo, hi);

        // **A soft detent at the rest** (#613): a turn that reaches or crosses it stops there,
        // and the next clicks of the same turn are absorbed. A pause lets it go.
        let mut stuck = if resting { 0 } else { state.stuck };
        if !state.held
            && let Some(rest) = knob.does.rest()
        {
            if stuck > 0 {
                stuck = stuck.saturating_sub(by.unsigned_abs());
                next = rest;
            } else if from != rest && (next - rest) * (from - rest) <= 0.0 {
                next = rest;
                stuck = DETENT_CLICKS;
            }
        }

        let at = self.ring_at(k, Some(next));
        let slot = &mut self.knobs[usize::from(k)];
        slot.value = next;
        slot.turned = Some(now);
        slot.written = Some(at);
        slot.speed = speed;
        slot.stuck = stuck;
        Out {
            ops: knob
                .does
                .set(next)
                .map(|op| (knob.deck, op))
                .into_iter()
                .collect(),
            send: vec![twister::ring(k, at).to_vec()],
            note: None,
        }
    }

    /// **A position knob** (#606): on a playing deck it moves the ghost, as a motion does (E-1),
    /// so the room hears nothing move; on a paused deck it moves the deck. A click is a beat —
    /// on a paused deck landing on the grid, as `l` does — and held, ten milliseconds.
    ///
    /// The fine steps are set outright from the knob's own running place while it turns, as a
    /// level is (M-2), since a fast turn outruns what the engine has published.
    fn position(&mut self, k: u8, by: i8, mixing: Option<&Mixing>, now: Instant) -> Out {
        let knob = self.knob(k);
        let Some(d) = mixing.map(|m| &m.decks[deck_index(knob.deck)]) else {
            return Out::default();
        };
        if d.length.is_none() {
            // Nothing loaded, nothing to move.
            return Out::default();
        }
        let state = self.knobs[usize::from(k)];
        let clicks = f64::from(by);
        // A ghost knob (#608) moves the ghost whether the deck plays or not.
        let on_ghost = d.playing || knob.does == Does::Ghost;
        let op = if state.held {
            let resting = state.turned.is_none_or(|t| now.duration_since(t) >= REST);
            let here = if on_ghost { d.ghost.or(d.at) } else { d.at };
            let from = if resting {
                here.unwrap_or_default()
            } else {
                state.value
            };
            let to = (from + clicks * POSITION_FINE).max(0.0);
            let slot = &mut self.knobs[usize::from(k)];
            slot.value = to;
            slot.turned = Some(now);
            if on_ghost {
                DeckOp::Ghost(Ghost::At(to))
            } else {
                DeckOp::jump(gmuse_engine::instruction::To::Time(SeekTo::Absolute(
                    Duration::from_secs_f64(to),
                )))
            }
        } else {
            // Relative, so nothing of the knob's own to keep: the next fine turn starts from
            // wherever the engine says this one landed.
            self.knobs[usize::from(k)].turned = None;
            if on_ghost {
                DeckOp::Ghost(Ghost::By(clicks))
            } else {
                DeckOp::jump(gmuse_engine::instruction::To::By(Unit::Beat, clicks))
            }
        };
        Out {
            ops: vec![(knob.deck, op)],
            ..Out::default()
        }
    }

    /// **Deck mode's knobs, a step a click** (#608). A loop halves or doubles, or moves by its
    /// length; a phrase or a bar moves the ghost of a playing deck and a paused deck itself, as
    /// a position does (E-1); a hot-cue knob chooses among its deck's cues. Three steps at most
    /// a message, so a spin is a few halvings rather than the shortest loop at once.
    fn step(&mut self, k: u8, by: i8, mixing: Option<&Mixing>, now: Instant) -> Out {
        let knob = self.knob(k);
        let Some(d) = mixing.map(|m| &m.decks[deck_index(knob.deck)]) else {
            return Out::default();
        };
        if d.length.is_none() {
            return Out::default();
        }
        let clicks = by.clamp(-3, 3);
        let ops: Vec<DeckOp> = match knob.does {
            Does::LoopLength => {
                let op = if clicks > 0 {
                    LoopOp::Double
                } else {
                    LoopOp::Half
                };
                (0..clicks.unsigned_abs())
                    .map(|_| DeckOp::Loop(op))
                    .collect()
            }
            Does::LoopMove => vec![DeckOp::Loop(LoopOp::Move(f64::from(clicks)))],
            Does::Ghost => return self.position(k, by, mixing, now),
            Does::Runway => vec![DeckOp::Runway(i32::from(clicks))],
            Does::Phrase | Does::Bar => {
                let (unit, bars) = match knob.does {
                    Does::Phrase => (Unit::Phrase, f64::from(d.phrase.max(1))),
                    _ => (Unit::Bar, 1.0),
                };
                vec![if d.playing {
                    // A bar is four beats; without a grid the ghost counts seconds, as a
                    // beat's motion does there.
                    DeckOp::Ghost(Ghost::By(f64::from(clicks) * bars * 4.0))
                } else {
                    DeckOp::jump(gmuse_engine::instruction::To::By(unit, f64::from(clicks)))
                }]
            }
            Does::HotCues => {
                let cues = hot_cues(d);
                if !cues.is_empty() {
                    let slot = &mut self.knobs[usize::from(k)];
                    let chosen = slot.chosen as i64 + i64::from(clicks);
                    slot.chosen = chosen.clamp(0, cues.len() as i64 - 1) as usize;
                }
                let at = self.ring_for(k, mixing);
                self.knobs[usize::from(k)].written = Some(at);
                return Out {
                    send: vec![twister::ring(k, at).to_vec()],
                    ..Out::default()
                };
            }
            _ => Vec::new(),
        };
        Out {
            ops: ops.into_iter().map(|op| (knob.deck, op)).collect(),
            ..Out::default()
        }
    }

    /// A push: headphones for a fader, 0 dB for a trim, a kill for a band, centre for a filter.
    fn push(&mut self, k: u8, mixing: Option<&Mixing>) -> Out {
        let knob = self.knob(k);
        let engine = mixing.and_then(|m| self.engine_value(k, m));
        let deck = mixing.map(|m| &m.decks[deck_index(knob.deck)]);
        let (op, value) = match knob.does {
            Does::Fader => (Some(DeckOp::Pfl(Switch::Flip)), engine),
            Does::Trim => (Some(DeckOp::Trim(0.0)), Some(0.0)),
            Does::Filter => (Some(DeckOp::Filter(0.0)), Some(0.0)),
            Does::Band(band) => {
                let slot = &mut self.knobs[usize::from(k)];
                let now = engine.unwrap_or(1.0);
                // Killed is zero; anything above it is a level to come back to.
                let to = if now > 0.0 {
                    slot.killed_from = Some(now);
                    0.0
                } else {
                    slot.killed_from.take().unwrap_or(1.0)
                };
                (Some(DeckOp::Eq(Some(band), to as f32)), Some(to))
            }
            Does::Tempo | Does::Position | Does::LoopMove | Does::Bar => (None, engine),
            // Deck mode (#608): a loop on or off — a bar's, if there is none yet — the ghost
            // played or paused, a rehearsal, and the chosen hot cue gone to: by the ghost on a
            // playing deck, so the room hears nothing jump, by the deck itself on a paused one.
            Does::LoopLength => (Some(DeckOp::Loop(LoopOp::Toggle)), engine),
            Does::Ghost => (Some(DeckOp::Ghost(Ghost::Play(Switch::Flip))), engine),
            Does::Phrase => (Some(DeckOp::Rehearse(Switch::Flip)), engine),
            Does::Runway => (Some(DeckOp::Land(None)), engine),
            Does::HotCues => {
                let chosen = self.knobs[usize::from(k)].chosen;
                let op = deck.and_then(|d| {
                    let cues = hot_cues(d);
                    let &(letter, at) = cues.get(chosen.min(cues.len().checked_sub(1)?))?;
                    Some(if d.playing {
                        DeckOp::Ghost(Ghost::At(at))
                    } else {
                        DeckOp::jump(gmuse_engine::instruction::To::Mark(letter))
                    })
                });
                (op, None)
            }
        };
        // A push sets the value outright: the next turn counts from it, and the ring and
        // colour follow at the next refresh, from the engine.
        let slot = &mut self.knobs[usize::from(k)];
        if let Some(v) = value {
            slot.value = v;
        }
        slot.turned = None;
        Out {
            ops: op.map(|op| (knob.deck, op)).into_iter().collect(),
            ..Out::default()
        }
    }
}

/// How often the thread shows the device what the engine holds: the views' thirty a second,
/// near enough, and nothing written that has not changed.
const REFRESH: Duration = Duration::from_millis(50);

/// **The thread that holds the Twister** — found by name, set up on arrival, found again
/// after it goes (M-5). Runs until [`Midi::stop`].
pub fn start(
    control: Arc<Control>,
    palette: Palette,
    layouts: Layouts,
    status: Arc<std::sync::Mutex<Status>>,
) -> std::io::Result<Midi> {
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let stopping = Arc::clone(&stop);
    let thread = std::thread::Builder::new()
        .name("gmuse-midi".into())
        .spawn(move || {
            hold(
                &control,
                Twister::with(palette, layouts),
                &status,
                &stopping,
            )
        })?;
    Ok(Midi { stop, thread })
}

/// The running controller thread, to be stopped on the way out (#611).
pub struct Midi {
    stop: Arc<std::sync::atomic::AtomicBool>,
    thread: std::thread::JoinHandle<()>,
}

impl Midi {
    /// **Stop, leaving the device as it was found** — native mode off (#611). Waits at most
    /// `within`: a thread wedged in a MIDI call does not get to hold the engine's shutdown
    /// open, and the device is then left as before this existed.
    pub fn stop(self, within: Duration) {
        self.stop.store(true, std::sync::atomic::Ordering::Release);
        let until = Instant::now() + within;
        while !self.thread.is_finished() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

fn hold(
    control: &Control,
    mut twister: Twister,
    status: &std::sync::Mutex<Status>,
    stopping: &std::sync::atomic::AtomicBool,
) {
    // **Said whenever it may have changed** — on connecting, on every input (a firmware's
    // answer, a mode's button) and on going — so `midi.get` is never more than a message old.
    let tell = |twister: &Twister, connected: bool| {
        if let Ok(mut said) = status.lock() {
            *said = twister.status(connected);
        }
    };
    tell(&twister, false);
    let facts = control.facts();
    let mixing = || facts.mixing.lock().ok().and_then(|m| m.clone());
    let mut port: Option<gmuse_midi::Port> = None;
    let mut looked = Instant::now();
    let send = |port: &mut gmuse_midi::Port, all: Vec<Vec<u8>>| {
        for bytes in all {
            let _ = port.send(&bytes);
        }
    };
    loop {
        if stopping.load(std::sync::atomic::Ordering::Acquire) {
            if let Some(open) = port.as_mut() {
                send(open, twister.leave());
            }
            return;
        }
        let Some(open) = port.as_mut() else {
            if gmuse_midi::Port::present(twister::NAME) {
                match gmuse_midi::Port::open(twister::NAME) {
                    Ok(mut opened) => {
                        eprintln!("gmuse engine: {} connected", twister::NAME);
                        send(&mut opened, twister.connect());
                        tell(&twister, true);
                        port = Some(opened);
                    }
                    Err(e) => eprintln!("gmuse engine: {e}"),
                }
            }
            if port.is_none() {
                std::thread::sleep(Duration::from_secs(1));
            }
            continue;
        };
        match open.messages().recv_timeout(REFRESH) {
            Ok(bytes) => {
                let Some(input) = twister::read(&bytes) else {
                    continue;
                };
                let out = twister.input(input, mixing().as_ref(), Instant::now());
                if let Some(note) = out.note {
                    eprintln!("gmuse engine: {note}");
                }
                for (deck, op) in out.ops {
                    control.ask(Ask::Do(Instruction::Deck(deck, op)));
                }
                send(open, out.send);
                tell(&twister, true);
            }
            Err(crossbeam_channel::RecvTimeoutError::Timeout) => {
                let shown = twister.refresh(mixing().as_ref(), Some(Instant::now()));
                send(open, shown);
                if looked.elapsed() >= Duration::from_secs(1) {
                    looked = Instant::now();
                    if !gmuse_midi::Port::present(twister::NAME) {
                        eprintln!("gmuse engine: {} disconnected", twister::NAME);
                        tell(&twister, false);
                        port = None;
                    }
                }
            }
            Err(crossbeam_channel::RecvTimeoutError::Disconnected) => {
                tell(&twister, false);
                port = None;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PALETTE: Palette = Palette {
        decks: [[0, 0, 200], [200, 100, 0]],
        ghost: [250, 0, 250],
        looping: [0, 200, 200],
    };

    /// The ui's mixing fixture, with deck a's fader and mid set as given.
    fn mixing(fader: f32, mid: f32) -> Mixing {
        let mut m = crate::ui::tests::a_mixing();
        m.decks[0].fader = fader;
        m.decks[0].eq.mid = mid;
        m
    }

    /// A Twister that has answered with native firmware, as it does on connecting.
    fn native(m: &Mixing) -> (Twister, Out) {
        let mut t = Twister::new(PALETTE);
        let out = t.input(Input::Firmware(20260824), Some(m), Instant::now());
        (t, out)
    }

    const A_FADER: u8 = 0;
    const A_MID: u8 = 5;
    const A_TEMPO: u8 = 8;
    const A_POSITION: u8 = 12;

    fn fader_to(out: &Out) -> Option<f32> {
        out.ops.iter().find_map(|(deck, op)| match (deck, op) {
            (DeckId::A, DeckOp::Fader(Fader::To(at))) => Some(*at),
            _ => None,
        })
    }

    /// **Native firmware is set up; old firmware is told about and left alone.**
    ///
    /// The instrument is the old firmware's half: nothing sent and a turn ignored, so "set
    /// up" is the firmware's doing rather than something every answer gets.
    #[test]
    fn native_firmware_is_set_up_and_old_firmware_is_left_alone() {
        let m = mixing(0.5, 1.0);
        let (_t, out) = native(&m);
        assert_eq!(out.send.first(), Some(&twister::native_mode(true)));
        assert!(out.send.contains(&twister::ring_style(A_FADER, Ring::Bar)));
        assert!(
            out.send
                .contains(&twister::ring_style(A_MID, Ring::Centred))
        );
        assert!(
            out.send.contains(&twister::ring(A_FADER, 64).to_vec()),
            "the fader's ring at 0.5"
        );
        assert!(
            out.send
                .contains(&twister::colour(A_FADER, PALETTE.decks[0]))
        );
        assert!(
            out.send.contains(&twister::colour(3, PALETTE.decks[1])),
            "deck b's fader is b's"
        );

        let mut old = Twister::new(PALETTE);
        let said = old.input(Input::Firmware(20191002), Some(&m), Instant::now());
        assert!(
            said.send.is_empty(),
            "old firmware was sent {:?}",
            said.send
        );
        assert!(said.note.is_some_and(|n| n.contains("20260824")));
        let turned = old.input(
            Input::Turn {
                knob: A_FADER,
                by: 3,
            },
            Some(&m),
            Instant::now(),
        );
        assert_eq!(
            turned,
            Out::default(),
            "a knob on old firmware moved a deck"
        );
    }

    /// **A turn is a step from the engine's value** — 0.5 and two clicks on, a careful turn, is
    /// 0.5 plus two steps, and its ring is written to where that lies.
    #[test]
    fn a_turn_steps_from_the_engines_value() {
        let m = mixing(0.5, 1.0);
        let (mut t, _) = native(&m);
        let out = t.input(
            Input::Turn {
                knob: A_FADER,
                by: 2,
            },
            Some(&m),
            Instant::now(),
        );
        let to = fader_to(&out).expect("a turn of the fader moves the fader");
        assert!(
            (f64::from(to) - (0.5 + 2.0 / 127.0)).abs() < 1e-6,
            "went to {to}"
        );
        assert_eq!(
            out.send,
            vec![twister::ring(A_FADER, twister::ring_of(0.5 + 2.0 / 127.0, 0.0, 1.0)).to_vec()]
        );
    }

    /// **While a knob turns, its own value; once it rests, the engine's** — M-2.
    #[test]
    fn a_turning_knob_trusts_itself_and_a_resting_one_the_engine() {
        let stale = mixing(0.5, 1.0);
        let (mut t, _) = native(&stale);
        let now = Instant::now();
        t.input(
            Input::Turn {
                knob: A_FADER,
                by: 1,
            },
            Some(&stale),
            now,
        );
        let second = t.input(
            Input::Turn {
                knob: A_FADER,
                by: 1,
            },
            Some(&stale),
            now + Duration::from_millis(150),
        );
        let to = f64::from(fader_to(&second).expect("moved"));
        assert!(
            (to - (0.5 + 2.0 / 127.0)).abs() < 1e-6,
            "the second turn counted from the stale value: {to}"
        );

        let moved = mixing(0.2, 1.0);
        let later = t.input(
            Input::Turn {
                knob: A_FADER,
                by: 1,
            },
            Some(&moved),
            now + Duration::from_secs(2),
        );
        let to = f64::from(fader_to(&later).expect("moved"));
        assert!(
            (to - (0.2 + 1.0 / 127.0)).abs() < 1e-6,
            "after a rest the turn ignored the keyboard's 0.2: {to}"
        );
    }

    /// **A resting knob's ring follows the engine** — a fader moved from the keyboard moves its
    /// ring; a turning one is left alone, and nothing unchanged is written twice.
    #[test]
    fn a_resting_ring_follows_the_engine_and_a_turning_one_does_not() {
        let m = mixing(0.5, 1.0);
        let (mut t, _) = native(&m);
        let now = Instant::now();
        assert!(
            t.refresh(Some(&m), Some(now)).is_empty(),
            "nothing changed, and something was written"
        );

        let moved = mixing(0.25, 1.0);
        let shown = t.refresh(Some(&moved), Some(now));
        assert_eq!(
            shown,
            vec![twister::ring(A_FADER, twister::ring_of(0.25, 0.0, 1.0)).to_vec()]
        );

        t.input(
            Input::Turn {
                knob: A_FADER,
                by: 1,
            },
            Some(&moved),
            now,
        );
        let elsewhere = mixing(0.9, 1.0);
        let during = t.refresh(Some(&elsewhere), Some(now + Duration::from_millis(50)));
        assert!(
            !during
                .iter()
                .any(|b| b.first() == Some(&0xB0) && b.get(1) == Some(&A_FADER)),
            "a ring was written under a turning knob: {during:?}"
        );
    }

    /// **Colour says what the knob is doing** (M-4): a killed band is dark, a fader in the
    /// headphones brighter, a position knob the ghost's or the loop's.
    #[test]
    fn a_knobs_colour_says_what_it_is_doing() {
        let m = mixing(1.0, 1.0);
        let (mut t, _) = native(&m);
        let now = Some(Instant::now());

        let killed = mixing(1.0, 0.0);
        assert!(
            t.refresh(Some(&killed), now)
                .contains(&twister::colour(A_MID, [0, 0, 0]))
        );

        let mut cueing = mixing(1.0, 0.0);
        cueing.decks[0].pfl = true;
        let shown = t.refresh(Some(&cueing), now);
        assert!(
            shown.contains(&twister::colour(A_FADER, brighter(PALETTE.decks[0], 0.6))),
            "{shown:?}"
        );

        let mut ghosted = cueing.clone();
        ghosted.decks[0].ghost = Some(10.0);
        assert!(
            t.refresh(Some(&ghosted), now)
                .contains(&twister::colour(A_POSITION, PALETTE.ghost))
        );

        let mut looping = ghosted.clone();
        looping.decks[0].looped = Some(gmuse_engine::audio::mixing::Loop {
            from: 0.0,
            to: 2.0,
            on: true,
        });
        assert!(
            t.refresh(Some(&looping), now)
                .contains(&twister::colour(A_POSITION, PALETTE.looping))
        );
    }

    /// **A band's push kills it, and the next brings back the level it had** — not unity.
    #[test]
    fn a_pushed_band_is_killed_and_comes_back_to_its_level() {
        let (mut t, _) = native(&mixing(1.0, 1.3));
        let killed = t.input(
            Input::Push {
                knob: A_MID,
                down: true,
            },
            Some(&mixing(1.0, 1.3)),
            Instant::now(),
        );
        assert_eq!(
            killed.ops,
            vec![(DeckId::A, DeckOp::Eq(Some(Band::Mid), 0.0))]
        );
        let back = t.input(
            Input::Push {
                knob: A_MID,
                down: true,
            },
            Some(&mixing(1.0, 0.0)),
            Instant::now(),
        );
        assert_eq!(
            back.ops,
            vec![(DeckId::A, DeckOp::Eq(Some(Band::Mid), 1.3))]
        );
        let released = t.input(
            Input::Push {
                knob: A_MID,
                down: false,
            },
            None,
            Instant::now(),
        );
        assert_eq!(released, Out::default(), "a release does nothing");
    }

    const B_POSITION: u8 = 15;

    fn only(out: &Out) -> &DeckOp {
        assert_eq!(out.ops.len(), 1, "{out:?}");
        &out.ops[0].1
    }

    fn push(t: &mut Twister, k: u8, down: bool, m: &Mixing) {
        t.input(Input::Push { knob: k, down }, Some(m), Instant::now());
    }

    /// **A tempo knob: half a percent a click, and held, two hundredths** — #606, M-3.
    ///
    /// The instrument is the held release: let go, the same click is coarse again, so "fine"
    /// is the holding and not something that stayed switched on.
    #[test]
    fn a_tempo_knob_is_coarse_and_held_is_fine() {
        let m = mixing(1.0, 1.0);
        let (mut t, _) = native(&m);
        let coarse = t.input(
            Input::Turn {
                knob: A_TEMPO,
                by: 2,
            },
            Some(&m),
            Instant::now(),
        );
        assert_eq!(only(&coarse), &DeckOp::Speed(1.0 + 2.0 * TEMPO_COARSE));

        let (mut t, _) = native(&m);
        push(&mut t, A_TEMPO, true, &m);
        let fine = t.input(
            Input::Turn {
                knob: A_TEMPO,
                by: 2,
            },
            Some(&m),
            Instant::now(),
        );
        assert_eq!(only(&fine), &DeckOp::Speed(1.0 + 2.0 * TEMPO_FINE));

        push(&mut t, A_TEMPO, false, &m);
        let later = Instant::now() + Duration::from_secs(1);
        let again = t.input(
            Input::Turn {
                knob: A_TEMPO,
                by: 2,
            },
            Some(&m),
            later,
        );
        assert_eq!(
            only(&again),
            &DeckOp::Speed(1.0 + 2.0 * TEMPO_COARSE),
            "let go, still fine"
        );
    }

    /// **A position knob moves a playing deck's ghost, and a paused deck itself** — #606, E-1.
    ///
    /// Deck a in the fixture is playing thirty seconds into five minutes; paused, the same
    /// clicks move the deck. Deck b has nothing loaded, and moves nothing.
    #[test]
    fn a_position_knob_moves_the_ghost_of_a_playing_deck_and_a_paused_deck_itself() {
        let playing = mixing(1.0, 1.0);
        assert!(
            playing.decks[0].playing && playing.decks[0].at == Some(30.0),
            "the fixture moved"
        );
        let (mut t, _) = native(&playing);
        let now = Instant::now();
        let coarse = t.input(
            Input::Turn {
                knob: A_POSITION,
                by: 3,
            },
            Some(&playing),
            now,
        );
        assert_eq!(only(&coarse), &DeckOp::Ghost(Ghost::By(3.0)));

        push(&mut t, A_POSITION, true, &playing);
        let fine = t.input(
            Input::Turn {
                knob: A_POSITION,
                by: 3,
            },
            Some(&playing),
            now,
        );
        match only(&fine) {
            DeckOp::Ghost(Ghost::At(to)) => assert!((to - 30.03).abs() < 1e-9, "{to}"),
            other => panic!("held on a playing deck moved {other:?}"),
        }

        let mut paused = playing.clone();
        paused.decks[0].playing = false;
        let (mut t, _) = native(&paused);
        let coarse = t.input(
            Input::Turn {
                knob: A_POSITION,
                by: -2,
            },
            Some(&paused),
            now,
        );
        assert_eq!(
            only(&coarse),
            &DeckOp::jump(gmuse_engine::instruction::To::By(Unit::Beat, -2.0))
        );
        push(&mut t, A_POSITION, true, &paused);
        let fine = t.input(
            Input::Turn {
                knob: A_POSITION,
                by: 2,
            },
            Some(&paused),
            now,
        );
        assert_eq!(
            only(&fine),
            &DeckOp::jump(gmuse_engine::instruction::To::Time(SeekTo::Absolute(
                Duration::from_secs_f64(30.02)
            )))
        );

        let empty = t.input(
            Input::Turn {
                knob: B_POSITION,
                by: 4,
            },
            Some(&paused),
            now,
        );
        assert!(empty.ops.is_empty(), "an empty deck moved: {empty:?}");
    }

    /// **Fine clicks build on each other while the knob turns** — not each on the stale place
    /// the engine last published (M-2).
    #[test]
    fn fine_position_clicks_build_on_each_other_while_turning() {
        let m = mixing(1.0, 1.0);
        let (mut t, _) = native(&m);
        push(&mut t, A_POSITION, true, &m);
        let now = Instant::now();
        t.input(
            Input::Turn {
                knob: A_POSITION,
                by: 1,
            },
            Some(&m),
            now,
        );
        let second = t.input(
            Input::Turn {
                knob: A_POSITION,
                by: 1,
            },
            Some(&m),
            now + Duration::from_millis(10),
        );
        match only(&second) {
            DeckOp::Ghost(Ghost::At(to)) => assert!((to - 30.02).abs() < 1e-9, "{to}"),
            other => panic!("{other:?}"),
        }
    }

    /// **On the way out, native mode off — once, and only if it was put on** — #611.
    ///
    /// The instrument is the old firmware's half: a device never put in native mode is sent
    /// nothing, so "off" is the native mode's doing and not something every leave sends.
    #[test]
    fn leaving_turns_native_mode_off_once_and_only_if_it_was_on() {
        let m = mixing(1.0, 1.0);
        let (mut t, _) = native(&m);
        assert_eq!(t.leave(), vec![twister::native_mode(false)]);
        assert!(t.leave().is_empty(), "native mode was turned off twice");
        let turned = t.input(
            Input::Turn {
                knob: A_FADER,
                by: 2,
            },
            Some(&m),
            Instant::now(),
        );
        assert_eq!(
            turned,
            Out::default(),
            "a knob moved a deck after the Twister was let go"
        );

        let mut old = Twister::new(PALETTE);
        old.input(Input::Firmware(20191002), Some(&m), Instant::now());
        assert!(
            old.leave().is_empty(),
            "old firmware was sent native mode off"
        );
    }

    /// **A pastel theme colour reaches the LED as its hue** — Frappé's blue as a blue, its peach
    /// as an orange, so the two decks are told apart on the knobs as on the screen.
    #[test]
    fn a_pastel_becomes_its_hue_at_full_strength() {
        let blue = vivid([0x8c, 0xaa, 0xee]);
        let peach = vivid([0xef, 0x9f, 0x76]);
        assert_eq!((blue[2], blue[0]), (255, 0), "blue: {blue:?}");
        assert_eq!((peach[0], peach[2]), (255, 0), "peach: {peach:?}");
        // Orange, not yellow: the green an LED shows brightest is kept low.
        assert!(peach[1] < 40, "peach reads yellow: {peach:?}");
        assert_eq!(vivid([0x62, 0x68, 0x80]).iter().max(), Some(&255));
        assert_eq!(
            vivid([90, 90, 90]),
            [90, 90, 90],
            "a grey has no hue to give"
        );
    }

    const A_TRIM: u8 = 4;

    fn trim_to(out: &Out) -> Option<f32> {
        out.ops.iter().find_map(|(deck, op)| match (deck, op) {
            (DeckId::A, DeckOp::Trim(db)) => Some(*db),
            _ => None,
        })
    }

    /// The fixture with deck a's trim at `db`.
    fn trimmed(db: f32) -> Mixing {
        let mut m = mixing(1.0, 1.0);
        m.decks[0].trim = db;
        m
    }

    /// **Faster is further, and slow and held stay a click a click** — #613.
    ///
    /// A careful turn, a click every 150 ms, moves the fader a click each. A spin, two clicks
    /// every 10 ms, soon moves it six times that. The instrument is the held spin: the same
    /// spin pushed in is never accelerated, so the growth is the speed's doing.
    #[test]
    fn a_spin_goes_further_than_a_careful_turn_and_held_never_does() {
        let unit = 1.0 / 127.0;
        let m = mixing(0.0, 1.0);
        let start = Instant::now();

        let (mut t, _) = native(&m);
        let mut at = 0.0;
        for n in 0..5u32 {
            let out = t.input(
                Input::Turn {
                    knob: A_FADER,
                    by: 1,
                },
                Some(&m),
                start + Duration::from_millis(150) * n,
            );
            let to = f64::from(fader_to(&out).expect("moved"));
            assert!(
                (to - at - unit).abs() < 1e-6,
                "a careful click moved {}",
                to - at
            );
            at = to;
        }

        let spin = |held: bool| {
            let (mut t, _) = native(&m);
            if held {
                t.input(
                    Input::Push {
                        knob: A_FADER,
                        down: true,
                    },
                    Some(&m),
                    start,
                );
            }
            let mut last = (0.0, 0.0);
            for n in 0..10u32 {
                let out = t.input(
                    Input::Turn {
                        knob: A_FADER,
                        by: 2,
                    },
                    Some(&m),
                    start + Duration::from_millis(10) * n,
                );
                let to = f64::from(fader_to(&out).expect("moved"));
                last = (last.1, to);
            }
            (last.1 - last.0) / (2.0 * unit)
        };
        let fast = spin(false);
        assert!(
            (fast - MOST).abs() < 1e-3,
            "a spin's click was worth {fast}"
        );
        let held = spin(true);
        assert!(
            (held - 1.0).abs() < 1e-3,
            "a held spin was accelerated: {held}"
        );
    }

    /// **A centred knob sticks at its rest** — #613. Trim at two clicks above 0 dB, turned down
    /// a click every 150 ms: the second click lands on 0 dB, the next three stay there, and
    /// the one after goes on below. Plain arithmetic would be below zero at the third.
    #[test]
    fn a_centred_knob_sticks_at_its_rest_for_a_few_clicks() {
        let unit = 24.0 / 127.0;
        let m = trimmed(2.0 * unit as f32);
        let (mut t, _) = native(&m);
        let start = Instant::now();
        let trims: Vec<f64> = (0..6u32)
            .map(|n| {
                let out = t.input(
                    Input::Turn {
                        knob: A_TRIM,
                        by: -1,
                    },
                    Some(&m),
                    start + Duration::from_millis(150) * n,
                );
                f64::from(trim_to(&out).expect("moved"))
            })
            .collect();
        assert!((trims[0] - unit).abs() < 1e-5, "{trims:?}");
        assert_eq!(
            &trims[1..5],
            &[0.0; 4],
            "it did not stick at 0 dB: {trims:?}"
        );
        assert!(
            (trims[5] + unit).abs() < 1e-5,
            "it never went past: {trims:?}"
        );
    }

    /// **A fast turn across the rest stops on it** — however far a click is worth — and the
    /// next message's clicks are absorbed there before the turn goes on. From +1 dB, spun down
    /// three clicks a message: one message lands short of zero, the next would cross it by
    /// more than 3 dB and stops on it instead, the next is held there.
    #[test]
    fn a_fast_turn_across_the_rest_stops_on_it() {
        let m = trimmed(1.0);
        let (mut t, _) = native(&m);
        let start = Instant::now();
        let trims: Vec<f64> = (0..4u32)
            .map(|n| {
                let out = t.input(
                    Input::Turn {
                        knob: A_TRIM,
                        by: -3,
                    },
                    Some(&m),
                    start + Duration::from_millis(10) * n,
                );
                f64::from(trim_to(&out).expect("moved"))
            })
            .collect();
        assert!(
            trims[0] > 0.0,
            "the first message already reached the rest: {trims:?}"
        );
        assert_eq!(
            &trims[1..3],
            &[0.0, 0.0],
            "a fast turn went past 0 dB: {trims:?}"
        );
        assert!(trims[3] < 0.0, "the turn never went on: {trims:?}");
    }

    /// **After a pause, leaving the rest is free** — the detent catches arriving, not going.
    ///
    /// The first turn, from one click above 0 dB, lands on the rest and sets the detent; the
    /// instrument is that it did. A second later the knob turns up again and must leave at once.
    #[test]
    fn after_a_pause_a_knob_leaves_its_rest_at_once() {
        let unit = 24.0 / 127.0;
        let at_rest = trimmed(0.0);
        let (mut t, _) = native(&at_rest);
        let start = Instant::now();
        let landed = t.input(
            Input::Turn {
                knob: A_TRIM,
                by: -1,
            },
            Some(&trimmed(unit as f32)),
            start,
        );
        assert_eq!(
            trim_to(&landed),
            Some(0.0),
            "the first turn did not land on the rest"
        );
        let later = t.input(
            Input::Turn {
                knob: A_TRIM,
                by: 1,
            },
            Some(&at_rest),
            start + Duration::from_secs(1),
        );
        let to = f64::from(trim_to(&later).expect("moved"));
        assert!(
            to > 0.0,
            "a turn from rest after a pause was held at 0 dB: {to}"
        );
    }

    /// A bar has no rest: a fader passes its middle with nothing in the way.
    #[test]
    fn a_fader_has_no_detent() {
        assert_eq!(Does::Fader.rest(), None);
        let m = mixing(0.5 + 1.0 / 127.0, 1.0);
        let (mut t, _) = native(&m);
        let start = Instant::now();
        let a = t.input(
            Input::Turn {
                knob: A_FADER,
                by: -1,
            },
            Some(&m),
            start,
        );
        let b = t.input(
            Input::Turn {
                knob: A_FADER,
                by: -1,
            },
            Some(&m),
            start + Duration::from_millis(150),
        );
        assert!(
            fader_to(&b).expect("moved") < fader_to(&a).expect("moved"),
            "a fader stuck"
        );
    }

    /// A Twister switched to deck mode, as the left side's middle button does.
    fn in_deck_mode(m: &Mixing) -> Twister {
        let (mut t, _) = native(m);
        t.input(
            Input::Side {
                button: 1,
                down: true,
            },
            Some(m),
            Instant::now(),
        );
        t
    }

    fn ops_of(t: &mut Twister, input: Input, m: &Mixing) -> Vec<DeckOp> {
        t.input(input, Some(m), Instant::now())
            .ops
            .into_iter()
            .map(|(_, op)| op)
            .collect()
    }

    const D_LOOP_LENGTH: u8 = 0;
    const D_LOOP_MOVE: u8 = 1;
    const D_GHOST: u8 = 4;
    const D_PHRASE: u8 = 5;
    const D_HOT_CUES: u8 = 8;
    const D_BAR: u8 = 9;
    const D_RUNWAY: u8 = 13;

    /// **A side button chooses the mode, and the knobs change job** — #608.
    ///
    /// The instrument is the first turn: before the press, the top-left knob is deck a's
    /// fader; after it, deck a's loop length; after the mixer's button, the fader again.
    #[test]
    fn a_side_button_chooses_the_mode_and_the_knobs_change_job() {
        let m = mixing(0.5, 1.0);
        let (mut t, _) = native(&m);
        let turn = Input::Turn { knob: 0, by: 1 };
        assert!(matches!(ops_of(&mut t, turn, &m)[..], [DeckOp::Fader(_)]));

        let pressed = t.input(
            Input::Side {
                button: 1,
                down: true,
            },
            Some(&m),
            Instant::now(),
        );
        assert!(
            pressed.send.contains(&twister::ring_style(13, Ring::Bar)),
            "knob 13, the mixer's centred filter, was not redrawn as deck mode's runway bar: {:?}",
            pressed.send
        );
        assert!(
            pressed
                .send
                .contains(&twister::colour(D_PHRASE, dim(PALETTE.decks[0]))),
            "deck mode's knobs were not dimmed"
        );
        assert_eq!(ops_of(&mut t, turn, &m), vec![DeckOp::Loop(LoopOp::Double)]);
        let again = t.input(
            Input::Side {
                button: 1,
                down: true,
            },
            Some(&m),
            Instant::now(),
        );
        assert!(
            again.send.is_empty(),
            "choosing the mode it was in redrew it"
        );

        t.input(
            Input::Side {
                button: 0,
                down: true,
            },
            Some(&m),
            Instant::now(),
        );
        assert!(matches!(ops_of(&mut t, turn, &m)[..], [DeckOp::Fader(_)]));
        let free = t.input(
            Input::Side {
                button: 4,
                down: true,
            },
            Some(&m),
            Instant::now(),
        );
        assert_eq!(free, Out::default(), "a free button did something");
    }

    /// **The loop knobs** — a click halves or doubles, three at most a message; a push turns the
    /// loop on or off; the other knob moves it by its length.
    #[test]
    fn deck_modes_loop_knobs_halve_double_toggle_and_move() {
        let m = mixing(1.0, 1.0);
        let mut t = in_deck_mode(&m);
        let len = |by| Input::Turn {
            knob: D_LOOP_LENGTH,
            by,
        };
        assert_eq!(
            ops_of(&mut t, len(2), &m),
            vec![DeckOp::Loop(LoopOp::Double); 2]
        );
        assert_eq!(
            ops_of(&mut t, len(-1), &m),
            vec![DeckOp::Loop(LoopOp::Half)]
        );
        assert_eq!(
            ops_of(&mut t, len(8), &m).len(),
            3,
            "a spin doubled more than three times"
        );
        let push = Input::Push {
            knob: D_LOOP_LENGTH,
            down: true,
        };
        assert_eq!(ops_of(&mut t, push, &m), vec![DeckOp::Loop(LoopOp::Toggle)]);
        let moved = ops_of(
            &mut t,
            Input::Turn {
                knob: D_LOOP_MOVE,
                by: -1,
            },
            &m,
        );
        assert_eq!(moved, vec![DeckOp::Loop(LoopOp::Move(-1.0))]);
    }

    /// **The ghost knob moves the ghost on a paused deck too**, and a push plays it.
    #[test]
    fn deck_modes_ghost_knob_moves_the_ghost_whether_or_not_the_deck_plays() {
        let mut m = mixing(1.0, 1.0);
        m.decks[0].playing = false;
        let mut t = in_deck_mode(&m);
        let turned = ops_of(
            &mut t,
            Input::Turn {
                knob: D_GHOST,
                by: 2,
            },
            &m,
        );
        assert_eq!(turned, vec![DeckOp::Ghost(Ghost::By(2.0))]);
        let pushed = ops_of(
            &mut t,
            Input::Push {
                knob: D_GHOST,
                down: true,
            },
            &m,
        );
        assert_eq!(pushed, vec![DeckOp::Ghost(Ghost::Play(Switch::Flip))]);
    }

    /// **Phrase and bar**: the ghost of a playing deck by the phrase's beats, a paused deck by
    /// the phrase itself; a phrase knob's push rehearses.
    #[test]
    fn deck_modes_phrase_and_bar_move_the_ghost_or_the_deck() {
        let mut m = mixing(1.0, 1.0);
        m.decks[0].phrase = 16;
        let mut t = in_deck_mode(&m);
        let phrase = Input::Turn {
            knob: D_PHRASE,
            by: 1,
        };
        assert_eq!(
            ops_of(&mut t, phrase, &m),
            vec![DeckOp::Ghost(Ghost::By(64.0))]
        );
        let bar = Input::Turn {
            knob: D_BAR,
            by: -2,
        };
        assert_eq!(
            ops_of(&mut t, bar, &m),
            vec![DeckOp::Ghost(Ghost::By(-8.0))]
        );

        let mut paused = m.clone();
        paused.decks[0].playing = false;
        assert_eq!(
            ops_of(&mut t, phrase, &paused),
            vec![DeckOp::jump(gmuse_engine::instruction::To::By(
                Unit::Phrase,
                1.0
            ))]
        );
        assert_eq!(
            ops_of(&mut t, bar, &paused),
            vec![DeckOp::jump(gmuse_engine::instruction::To::By(
                Unit::Bar,
                -2.0
            ))]
        );
        let pushed = ops_of(
            &mut t,
            Input::Push {
                knob: D_PHRASE,
                down: true,
            },
            &m,
        );
        assert_eq!(pushed, vec![DeckOp::Rehearse(Switch::Flip)]);
    }

    /// **The runway knob**: a click a phrase more or less, a push lands the deck, and the ring
    /// the phrases to the out — or the end, while there is none. Deck a at 120 with eight-bar
    /// phrases (16 s each), at 0:30: its out at 1:02 is two phrases off, a quarter of the
    /// ring's eight; with no out, the end at 4:00 is past eight phrases and the ring is full.
    #[test]
    fn deck_modes_runway_knob_steps_phrases_lands_and_shows_the_runway() {
        let mut m = mixing(1.0, 1.0);
        let d = &mut m.decks[0];
        d.length = Some(240.0);
        d.at = Some(30.0);
        d.playing = true;
        d.grid = Some(gmuse_engine::audio::deck::Grid {
            bpm_milli: 120_000,
            first_beat_us: 0,
            bar_phase: 0,
            analyser: 1,
        });
        let mut t = in_deck_mode(&m);
        assert_eq!(t.knob(D_RUNWAY).does, Does::Runway);
        let turn = |by| Input::Turn { knob: D_RUNWAY, by };
        assert_eq!(ops_of(&mut t, turn(1), &m), vec![DeckOp::Runway(1)]);
        assert_eq!(ops_of(&mut t, turn(-5), &m), vec![DeckOp::Runway(-3)]);
        let pushed = ops_of(
            &mut t,
            Input::Push {
                knob: D_RUNWAY,
                down: true,
            },
            &m,
        );
        assert_eq!(pushed, vec![DeckOp::Land(None)]);

        assert_eq!(
            t.ring_for(D_RUNWAY, Some(&m)),
            twister::TOP,
            "no out: the end, full"
        );
        m.decks[0].marks[usize::from(b'o' - b'a')] = Some(62.0);
        assert_eq!(
            t.ring_for(D_RUNWAY, Some(&m)),
            twister::ring_of(2.0, 0.0, 8.0),
            "the out two phrases off"
        );
        assert!(twister::ring_of(2.0, 0.0, 8.0) < twister::TOP / 2);
    }

    /// **The hot-cue knob chooses among the deck's cues by time, and a push goes there** — by
    /// the ghost on a playing deck, by the deck itself on a paused one. Cue c is at 0:10 and a
    /// at 1:00, so c comes first though a is the earlier letter.
    #[test]
    fn deck_modes_hot_cue_knob_chooses_by_time_and_goes_there() {
        let mut m = mixing(1.0, 1.0);
        m.decks[0].marks[0] = Some(60.0);
        m.decks[0].marks[2] = Some(10.0);
        let mut t = in_deck_mode(&m);
        let push = Input::Push {
            knob: D_HOT_CUES,
            down: true,
        };
        assert_eq!(
            ops_of(&mut t, push, &m),
            vec![DeckOp::Ghost(Ghost::At(10.0))]
        );

        let chose = t.input(
            Input::Turn {
                knob: D_HOT_CUES,
                by: 1,
            },
            Some(&m),
            Instant::now(),
        );
        assert!(chose.ops.is_empty(), "choosing a cue moved something");
        let ring = twister::ring_of(60.0 / 300.0, 0.0, 1.0);
        assert_eq!(chose.send, vec![twister::ring(D_HOT_CUES, ring).to_vec()]);

        let mut paused = m.clone();
        paused.decks[0].playing = false;
        assert_eq!(
            ops_of(&mut t, push, &paused),
            vec![DeckOp::jump(gmuse_engine::instruction::To::Mark('a'))]
        );
        let past = t.input(
            Input::Turn {
                knob: D_HOT_CUES,
                by: 3,
            },
            Some(&m),
            Instant::now(),
        );
        assert_eq!(past.send, chose.send, "the choice went past the last cue");
    }

    /// **Deck mode's colours**: dim until something is going on — the loop's on the loop knobs
    /// while the deck loops, the ghost's on the ghost, phrase and bar knobs while it has one.
    #[test]
    fn deck_modes_knobs_light_up_for_what_is_going_on() {
        let m = mixing(1.0, 1.0);
        let mut t = in_deck_mode(&m);
        let now = Some(Instant::now());
        let mut looping = m.clone();
        looping.decks[0].looped = Some(gmuse_engine::audio::mixing::Loop {
            from: 30.0,
            to: 32.0,
            on: true,
        });
        let shown = t.refresh(Some(&looping), now);
        assert!(
            shown.contains(&twister::colour(D_LOOP_LENGTH, PALETTE.looping)),
            "{shown:?}"
        );
        assert!(shown.contains(&twister::colour(D_LOOP_MOVE, PALETTE.looping)));

        let mut ghosted = looping.clone();
        ghosted.decks[0].ghost = Some(40.0);
        let shown = t.refresh(Some(&ghosted), now);
        for k in [D_GHOST, D_PHRASE, D_BAR] {
            assert!(
                shown.contains(&twister::colour(k, PALETTE.ghost)),
                "knob {k}: {shown:?}"
            );
        }
    }

    /// Deck mode is mirrored as the mixer is.
    #[test]
    fn deck_mode_is_mirrored_deck_a_left_and_b_right() {
        for row in 0..4 {
            for col in 0..4 {
                let here = DECK[row * 4 + col];
                let mirror = DECK[row * 4 + (3 - col)];
                assert_eq!(here.deck, if col < 2 { DeckId::A } else { DeckId::B });
                assert_eq!(here.does, mirror.does, "row {row} is not mirrored");
            }
        }
        assert_eq!(DECK[0].does, Does::LoopLength);
        assert_eq!(DECK[13].does, Does::Runway);
    }

    /// **Every knob's job by name, both ways** — what `config.toml` says and what `:midi`
    /// shows are the same words. The instrument is the count: every job is in the table.
    #[test]
    fn every_knob_reads_back_as_its_name() {
        assert_eq!(
            NAMES.len(),
            15,
            "a job without a name cannot be bound or shown"
        );
        let mut seen = 0;
        for (does, _) in NAMES {
            for deck in [DeckId::A, DeckId::B] {
                let knob = Knob { deck, does };
                assert_eq!(Knob::parse(&knob.name()), Ok(knob), "{}", knob.name());
                seen += 1;
            }
        }
        assert_eq!(seen, 30);
        assert_eq!(
            Knob::parse("  B   Loop   Move "),
            Ok(Knob {
                deck: DeckId::B,
                does: Does::LoopMove
            })
        );
        assert!(Knob::parse("c fader").unwrap_err().contains("a or b"));
        assert!(Knob::parse("a volume").unwrap_err().contains("fader"));
        assert!(Knob::parse("fader").is_err());
    }

    /// **A rebound knob does its new job** — top-left as deck b's trim, not deck a's fader.
    #[test]
    fn a_rebound_knob_does_its_new_job() {
        let mut layouts = Layouts::default();
        layouts.mixer[0] = Knob::parse("b trim").expect("a knob");
        let m = mixing(1.0, 1.0);
        let mut t = Twister::with(PALETTE, layouts);
        t.input(Input::Firmware(20260824), Some(&m), Instant::now());
        let out = t.input(Input::Turn { knob: 0, by: 1 }, Some(&m), Instant::now());
        assert!(
            matches!(out.ops[..], [(DeckId::B, DeckOp::Trim(_))]),
            "{:?}",
            out.ops
        );
    }

    /// **What `:midi` says** in each state: off, nothing connected, old firmware, and driven —
    /// the last naming every knob of both modes.
    #[test]
    fn midi_says_what_is_connected_and_what_each_knob_does() {
        assert!(Status::default().lines()[0].contains("off"));
        let mut t = Twister::new(PALETTE);
        assert!(t.status(false).lines()[0].contains("no MIDI controller"));

        t.input(Input::Firmware(20191002), None, Instant::now());
        let old = t.status(true).lines();
        assert_eq!(old.len(), 1, "{old:?}");
        assert!(
            old[0].contains("20191002") && old[0].contains("20260824"),
            "{old:?}"
        );

        let m = mixing(1.0, 1.0);
        let (t, _) = native(&m);
        let lines = t.status(true).lines();
        assert!(
            lines[0].contains("native mode") && lines[0].contains("mixer mode"),
            "{lines:?}"
        );
        let knobs = lines
            .iter()
            .map(|l| l.matches('·').count() + 1)
            .filter(|n| *n == 4)
            .count();
        assert_eq!(knobs, 8, "four rows of four for each mode: {lines:?}");
        assert!(
            lines.iter().any(|l| l.contains("a fader"))
                && lines.iter().any(|l| l.contains("b hot cues"))
        );
    }

    /// **A position knob on an empty deck shows an empty ring**, not a half one — seen on the
    /// unit: with nothing loaded the ring sat at its middle as though half the track had played.
    #[test]
    fn a_bar_with_nothing_to_show_is_empty() {
        let m = mixing(1.0, 1.0);
        assert!(
            m.decks[1].length.is_none(),
            "the fixture's deck b has a track"
        );
        let (_t, out) = native(&m);
        assert!(
            out.send.contains(&twister::ring(15, 0).to_vec()),
            "b position: {:?}",
            out.send
        );
        assert!(
            out.send.contains(&twister::ring(7, 64).to_vec()),
            "a centred knob at rest is at its middle"
        );
    }

    /// The layout is the design's: deck a on the left half, b on the right, mirrored.
    #[test]
    fn the_layout_is_mirrored_deck_a_left_and_b_right() {
        for row in 0..4 {
            for col in 0..4 {
                let here = MIXER[row * 4 + col];
                let mirror = MIXER[row * 4 + (3 - col)];
                assert_eq!(here.deck, if col < 2 { DeckId::A } else { DeckId::B });
                assert_eq!(here.does, mirror.does, "row {row} is not mirrored");
            }
        }
        assert_eq!(MIXER[0].does, Does::Fader);
        assert_eq!(MIXER[13].does, Does::Filter);
    }
}
