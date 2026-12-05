//! **The Midi Fighter Twister, wired to the decks** — `docs/design/midi.md`, #604.
//!
//! [`Twister`] is the whole of the mapping and touches nothing: an input and the engine's
//! mixing in, the deck verbs to send and the bytes to write out. [`start`] is the thread
//! that holds the port, finds the device again when it comes back, and does the sending.
//!
//! Tempo and position are on the layout but do nothing yet (#606): turned, their ring is
//! written back to where the engine is, so a knob that is not bound says so by not moving.

use std::sync::Arc;
use std::time::{Duration, Instant};

use gmuse_engine::audio::Band;
use gmuse_engine::audio::deck::DeckId;
use gmuse_engine::audio::mixing::Mixing;
use gmuse_engine::engine::control::{Ask, Control};
use gmuse_engine::instruction::{DeckOp, Fader, Instruction, Switch};
use gmuse_midi::twister::{self, Input};

/// What a knob is for.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Does {
    Fader,
    Trim,
    Band(Band),
    Filter,
    /// #606.
    Tempo,
    /// #606.
    Position,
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
pub const LAYOUT: [Knob; 16] = {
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

impl Does {
    /// The range a full sweep of the ring covers — the engine's own bounds for each.
    fn range(self) -> (f64, f64) {
        match self {
            Does::Fader => (0.0, 1.0),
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
            Does::Position => (0.0, 1.0),
        }
    }

    /// The engine's value for this, on this deck.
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
            Does::Position => d.at? / d.length.filter(|l| *l > 0.0)?,
        })
    }

    /// The verb that sets this to `value`, or `None` for what a turn does not move yet.
    fn set(self, value: f64) -> Option<DeckOp> {
        let v = value as f32;
        match self {
            Does::Fader => Some(DeckOp::Fader(Fader::To(v))),
            Does::Trim => Some(DeckOp::Trim(v)),
            Does::Band(band) => Some(DeckOp::Eq(Some(band), v)),
            Does::Filter => Some(DeckOp::Filter(v)),
            Does::Tempo | Does::Position => None,
        }
    }
}

fn deck_index(deck: DeckId) -> usize {
    match deck {
        DeckId::A => 0,
        DeckId::B => 1,
    }
}

/// **How long a knob must rest before the engine's value is believed over its own** —
/// `midi.md` M-2. While a knob turns, its own running value is the truth: the engine
/// publishes at most thirty times a second, so a fast turn would otherwise be measured
/// from a value a few steps old. Once it rests, the engine's is: something else — a key, a
/// view — may have moved it.
const REST: Duration = Duration::from_millis(300);

#[derive(Debug, Default, Clone, Copy)]
struct State {
    /// What was last written to the ring, which is the knob's own value now.
    written: Option<u8>,
    /// The value this knob last set, while it is being turned.
    value: f64,
    turned: Option<Instant>,
    /// A band's level before a push killed it, to bring back.
    killed_from: Option<f64>,
}

/// What an input asks of the engine and of the device.
#[derive(Debug, Default, PartialEq)]
pub struct Out {
    pub ops: Vec<(DeckId, DeckOp)>,
    pub send: Vec<[u8; 3]>,
}

/// **The mapping, with nothing attached** — an input and the mixing in, verbs and bytes out.
#[derive(Debug, Default)]
pub struct Twister {
    knobs: [State; 16],
}

impl Twister {
    /// **Bank 1, and every ring written from the engine**: on connecting, on coming back
    /// (M-2, M-5), and when a side button has moved the device to a bank nothing is bound in
    /// yet (#608) — where every knob would be dead and every colour another bank's.
    pub fn setup(&mut self, mixing: Option<&Mixing>) -> Vec<[u8; 3]> {
        std::iter::once(twister::bank(0))
            .chain(
                (0..twister::KNOBS)
                    .map(|k| self.write(k, mixing.and_then(|m| self.engine_value(k, m)))),
            )
            .collect()
    }

    fn engine_value(&self, k: u8, mixing: &Mixing) -> Option<f64> {
        let knob = LAYOUT[usize::from(k)];
        knob.does.value(knob.deck, mixing)
    }

    /// Write knob `k`'s ring for `value`, or the middle when there is none.
    fn write(&mut self, k: u8, value: Option<f64>) -> [u8; 3] {
        let (lo, hi) = LAYOUT[usize::from(k)].does.range();
        let at = value.map_or(twister::TOP / 2, |v| twister::ring_of(v, lo, hi));
        self.knobs[usize::from(k)].written = Some(at);
        twister::ring(k, at)
    }

    /// Read one input against the engine's mixing as last published.
    pub fn input(&mut self, input: Input, mixing: Option<&Mixing>, now: Instant) -> Out {
        match input {
            Input::Turn { knob: k, value } => self.turn(k, value, mixing, now),
            Input::Push {
                knob: k,
                down: true,
            } => self.push(k, mixing),
            Input::Push { down: false, .. } => Out::default(),
            Input::Bank(0) => Out::default(),
            Input::Bank(_) => Out {
                ops: Vec::new(),
                send: self.setup(mixing),
            },
        }
    }

    /// **A turn is its distance from what was written** (M-2): the step is what is applied,
    /// so nothing is rounded to the ring's 128 positions.
    fn turn(&mut self, k: u8, value: u8, mixing: Option<&Mixing>, now: Instant) -> Out {
        let knob = LAYOUT[usize::from(k)];
        let engine = mixing.and_then(|m| self.engine_value(k, m));
        let state = self.knobs[usize::from(k)];
        if knob.does.set(0.0).is_none() {
            // Not bound yet: put the ring back where the engine is.
            return Out {
                ops: Vec::new(),
                send: vec![self.write(k, engine)],
            };
        }
        let (lo, hi) = knob.does.range();
        let resting = state.turned.is_none_or(|t| now.duration_since(t) >= REST);
        let from = match (resting, engine) {
            (true, Some(engine)) => engine,
            _ => state.value,
        };
        // Never written means nothing to measure from: take the ring as it stands as the
        // engine's value, so the first turn moves nothing and the next ones count.
        let written = state.written.unwrap_or(value);
        let steps = f64::from(value) - f64::from(written);
        let unit = (hi - lo) / f64::from(twister::TOP);
        let next = (from + steps * unit).clamp(lo, hi);

        let slot = &mut self.knobs[usize::from(k)];
        slot.value = next;
        slot.turned = Some(now);
        let ring = self.write(k, Some(next));
        Out {
            ops: knob
                .does
                .set(next)
                .map(|op| (knob.deck, op))
                .into_iter()
                .collect(),
            send: vec![ring],
        }
    }

    /// A push: headphones for a fader, 0 dB for a trim, a kill for a band, centre for a filter.
    fn push(&mut self, k: u8, mixing: Option<&Mixing>) -> Out {
        let knob = LAYOUT[usize::from(k)];
        let engine = mixing.and_then(|m| self.engine_value(k, m));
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
            Does::Tempo | Does::Position => (None, engine),
        };
        // A push sets the value outright, so the next turn counts from it at once.
        let slot = &mut self.knobs[usize::from(k)];
        if let Some(v) = value {
            slot.value = v;
        }
        slot.turned = None;
        let ring = self.write(k, value);
        Out {
            ops: op.map(|op| (knob.deck, op)).into_iter().collect(),
            send: vec![ring],
        }
    }
}

/// **The thread that holds the Twister** — found by name, set up on arrival, found again
/// after it goes (M-5). Runs for the life of the engine; nothing it does can stop it.
pub fn start(control: Arc<Control>) -> std::io::Result<std::thread::JoinHandle<()>> {
    std::thread::Builder::new()
        .name("gmuse-midi".into())
        .spawn(move || hold(&control))
}

fn hold(control: &Control) {
    let facts = control.facts();
    let mixing = || facts.mixing.lock().ok().and_then(|m| m.clone());
    let mut port: Option<gmuse_midi::Port> = None;
    let mut twister = Twister::default();
    loop {
        let Some(open) = port.as_mut() else {
            if gmuse_midi::Port::present(twister::NAME) {
                match gmuse_midi::Port::open(twister::NAME) {
                    Ok(mut opened) => {
                        eprintln!("gmuse engine: {} connected", twister::NAME);
                        twister = Twister::default();
                        for bytes in twister.setup(mixing().as_ref()) {
                            let _ = opened.send(&bytes);
                        }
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
        match open.messages().recv_timeout(Duration::from_secs(1)) {
            Ok(bytes) => {
                let Some(input) = twister::read(&bytes) else {
                    continue;
                };
                let out = twister.input(input, mixing().as_ref(), Instant::now());
                for (deck, op) in out.ops {
                    control.ask(Ask::Do(Instruction::Deck(deck, op)));
                }
                for bytes in out.send {
                    let _ = open.send(&bytes);
                }
            }
            Err(crossbeam_channel::RecvTimeoutError::Timeout) => {
                if !gmuse_midi::Port::present(twister::NAME) {
                    eprintln!("gmuse engine: {} disconnected", twister::NAME);
                    port = None;
                }
            }
            Err(crossbeam_channel::RecvTimeoutError::Disconnected) => port = None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The ui's mixing fixture, with deck a's fader, trim, mid and filter set as given.
    fn mixing(fader: f32, mid: f32) -> Mixing {
        let mut m = crate::ui::tests::a_mixing();
        m.decks[0].fader = fader;
        m.decks[0].eq.mid = mid;
        m
    }

    const A_FADER: u8 = 0;
    const A_MID: u8 = 5;
    const A_TEMPO: u8 = 8;

    fn fader_to(out: &Out) -> Option<f32> {
        out.ops.iter().find_map(|(deck, op)| match (deck, op) {
            (DeckId::A, DeckOp::Fader(Fader::To(at))) => Some(*at),
            _ => None,
        })
    }

    /// **A turn is its distance from the ring as written** — M-2.
    ///
    /// The engine's fader is 0.5, so setup writes ring 64; the knob then reports 66, two
    /// steps on, and the fader goes to 0.5 plus two steps — not to wherever 66 lies on its own.
    /// The instrument is the ring setup wrote, read from the bytes rather than assumed.
    #[test]
    fn a_turn_moves_by_its_distance_from_the_ring_as_written() {
        let m = mixing(0.5, 1.0);
        let mut t = Twister::default();
        let setup = t.setup(Some(&m));
        assert_eq!(setup[0], twister::bank(0), "setup starts on bank 1");
        assert!(
            setup.contains(&twister::ring(A_FADER, 64)),
            "the fader's ring was not written at 0.5: {setup:?}"
        );

        let now = Instant::now();
        let out = t.input(
            Input::Turn {
                knob: A_FADER,
                value: 66,
            },
            Some(&m),
            now,
        );
        let to = fader_to(&out).expect("a turn of the fader moves the fader");
        assert!(
            (f64::from(to) - (0.5 + 2.0 / 127.0)).abs() < 1e-6,
            "went to {to}"
        );
        assert_eq!(out.send, vec![twister::ring(A_FADER, 66)]);
    }

    /// **While a knob turns, its own value; once it rests, the engine's** — M-2.
    ///
    /// The engine publishes at most thirty times a second, so mid-turn it can still say the
    /// old value: the second turn must count from the first, not from the stale 0.5. And after
    /// a rest, a fader moved from the keyboard to 0.2 is where the next turn starts.
    #[test]
    fn a_turning_knob_trusts_itself_and_a_resting_one_the_engine() {
        let stale = mixing(0.5, 1.0);
        let mut t = Twister::default();
        t.setup(Some(&stale));
        let now = Instant::now();
        t.input(
            Input::Turn {
                knob: A_FADER,
                value: 70,
            },
            Some(&stale),
            now,
        );
        let second = t.input(
            Input::Turn {
                knob: A_FADER,
                value: 76,
            },
            Some(&stale),
            now + Duration::from_millis(20),
        );
        let to = f64::from(fader_to(&second).expect("moved"));
        assert!(
            (to - (0.5 + 12.0 / 127.0)).abs() < 1e-6,
            "the second turn counted from the stale engine value: {to}"
        );

        let moved = mixing(0.2, 1.0);
        let ring = twister::ring_of(to, 0.0, 1.0);
        let later = t.input(
            Input::Turn {
                knob: A_FADER,
                value: ring + 1,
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

    /// **A band's push kills it, and the next brings back the level it had** — not unity.
    #[test]
    fn a_pushed_band_is_killed_and_comes_back_to_its_level() {
        let mut t = Twister::default();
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

    /// A knob not bound yet (#606) moves nothing, and its ring goes back to the engine's value.
    #[test]
    fn an_unbound_knob_moves_nothing_and_springs_back() {
        let m = mixing(1.0, 1.0);
        let mut t = Twister::default();
        t.setup(Some(&m));
        let out = t.input(
            Input::Turn {
                knob: A_TEMPO,
                value: 100,
            },
            Some(&m),
            Instant::now(),
        );
        assert!(out.ops.is_empty(), "{out:?}");
        let (lo, hi) = Does::Tempo.range();
        assert_eq!(
            out.send,
            vec![twister::ring(
                A_TEMPO,
                twister::ring_of(m.decks[0].rate, lo, hi)
            )]
        );
    }

    /// **A side button's bank change is undone** — no knob is bound in banks 2–4 yet (#608).
    #[test]
    fn a_bank_change_goes_back_to_bank_1_and_rewrites_the_rings() {
        let m = mixing(1.0, 1.0);
        let mut t = Twister::default();
        let out = t.input(Input::Bank(1), Some(&m), Instant::now());
        assert_eq!(out.send.first(), Some(&twister::bank(0)));
        assert_eq!(
            out.send.len(),
            1 + usize::from(twister::KNOBS),
            "every ring rewritten"
        );
        assert_eq!(
            t.input(Input::Bank(0), Some(&m), Instant::now()),
            Out::default()
        );
    }

    /// The layout is the design's: deck a on the left half, b on the right, mirrored.
    #[test]
    fn the_layout_is_mirrored_deck_a_left_and_b_right() {
        for row in 0..4 {
            for col in 0..4 {
                let here = LAYOUT[row * 4 + col];
                let mirror = LAYOUT[row * 4 + (3 - col)];
                assert_eq!(here.deck, if col < 2 { DeckId::A } else { DeckId::B });
                assert_eq!(here.does, mirror.does, "row {row} is not mirrored");
            }
        }
        assert_eq!(LAYOUT[0].does, Does::Fader);
        assert_eq!(LAYOUT[13].does, Does::Filter);
    }
}
