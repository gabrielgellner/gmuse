//! **What every knob the engine holds is set to** — #419, `ui-direction.md` step 1.
//!
//! The engine could be told the speed, the EQ, the filter, pre-listen, the routing, the
//! cue mix and both decks' state, and could tell nobody what any of them was: the only
//! parameter on the wire was the fader (#366). A view that draws a mixer needs every one
//! of them, and needs them from the engine rather than from what it last sent, for #366's
//! reason — the engine owns the value, and another client may have moved it.
//!
//! **One snapshot rather than a key per knob.** It is small, it changes when a person
//! touches something, and a view redraws the whole mixer anyway; a reader holding one
//! struct cannot see half of a change.

use std::time::Duration;

use serde::{Deserialize, Serialize};

use super::Routing;

fn on() -> bool {
    true
}

fn eight() -> u8 {
    super::deck::PHRASE_BARS
}

/// Every knob, as the engine has it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Mixing {
    /// **Listening or mixing** — #453.
    #[serde(default)]
    pub mode: super::Mode,
    /// The player's speed, 1.0 as recorded.
    pub speed: f64,
    /// The tempo every track is brought to, in BPM, or `None` for the pitch fader (#407).
    /// The control thread's to say: the audio side only ever sees the speed it gives.
    pub tempo: Option<f64>,
    /// The strip's three bands, linear: 0.0 killed, 1.0 flat, 2.0 is +6 dB (#409).
    pub eq: Eq,
    /// −1 low-pass, 0 none, +1 high-pass.
    pub filter: f32,
    /// Whether the player is on the cue bus.
    pub pfl: bool,
    /// **The player's key lock** — #501: its speed moves without its pitch.
    #[serde(default)]
    pub keylock: bool,
    /// 0.0 all program to 1.0 all cue, in the headphones.
    pub cue_mix: f32,
    /// **Whether a synced start lands 1 on 1** — #509.
    #[serde(default = "on")]
    pub sync_bars: bool,
    /// **Whether a track landing on a deck is synced to the other** — the `sync_on_load`
    /// setting, on by default.
    #[serde(default = "on")]
    pub sync_on_load: bool,
    pub routing: Routing,
    /// How many outputs the device has, which says whether the routing is in effect.
    pub outputs: usize,
    /// Whether the program bus is being recorded.
    pub recording: bool,
    /// Deck a, then deck b.
    pub decks: [Deck; 2],
    /// **Which target the deck keys move** — #516, `deck-navigation.md` N-3: a deck, or a
    /// deck's ghost while it has one. The engine's, so every view agrees (transport-keymap-spec
    /// D-5).
    #[serde(default)]
    pub focus: Focus,
    /// **Which knobs are linked between the decks** — #677: a move of one deck's moves the
    /// other's the opposite way.
    #[serde(default)]
    pub links: Links,
}

/// **A knob that can be linked between the decks** — #677: a band, the filter or the fader.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Linked {
    Low,
    Mid,
    High,
    Filter,
    Fader,
}

impl Linked {
    pub const ALL: [Linked; 5] = [
        Linked::Low,
        Linked::Mid,
        Linked::High,
        Linked::Filter,
        Linked::Fader,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Linked::Low => "low",
            Linked::Mid => "mid",
            Linked::High => "high",
            Linked::Filter => "filter",
            Linked::Fader => "fader",
        }
    }

    pub fn parse(word: &str) -> Option<Self> {
        Some(match word {
            "fader" => Linked::Fader,
            "filter" | "sweep" => Linked::Filter,
            band => Linked::of_band(super::Band::parse(band)?),
        })
    }

    pub fn of_band(band: super::Band) -> Self {
        match band {
            super::Band::Low => Linked::Low,
            super::Band::Mid => Linked::Mid,
            super::Band::High => Linked::High,
        }
    }

    /// Its bit in [`Links`]' word.
    pub fn bit(self) -> u8 {
        1 << (self as u8)
    }
}

/// **The knobs linked between the decks** — #677, each on its own.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Links {
    pub low: bool,
    pub mid: bool,
    pub high: bool,
    pub filter: bool,
    pub fader: bool,
}

impl Links {
    /// From the engine's word, a bit a knob.
    pub fn of_bits(bits: u8) -> Self {
        let on = |k: Linked| bits & k.bit() != 0;
        Links {
            low: on(Linked::Low),
            mid: on(Linked::Mid),
            high: on(Linked::High),
            filter: on(Linked::Filter),
            fader: on(Linked::Fader),
        }
    }

    pub fn has(self, knob: Linked) -> bool {
        match knob {
            Linked::Low => self.low,
            Linked::Mid => self.mid,
            Linked::High => self.high,
            Linked::Filter => self.filter,
            Linked::Fader => self.fader,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Eq {
    pub low: f32,
    pub mid: f32,
    pub high: f32,
}

impl Eq {
    /// Every band at unity.
    pub fn flat() -> Self {
        Eq {
            low: 1.0,
            mid: 1.0,
            high: 1.0,
        }
    }
}

/// One deck, as the engine has it.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Deck {
    pub playing: bool,
    /// **Seconds into the track, when this was read** — `None` with nothing loaded.
    ///
    /// A moment, not a stream: §7.8 forbids a steady position feed, so a reader
    /// extrapolates by `rate` while `playing`, as it does the player's position.
    pub at: Option<f64>,
    /// The track's length in seconds — `None` with nothing loaded.
    pub length: Option<f64>,
    /// 1.0 as recorded; a second of wall time moves the playhead `rate` seconds.
    pub rate: f64,
    /// The channel fader's position, where 1.0 is unity.
    pub fader: f32,
    pub pfl: bool,
    /// **Where its beats fall** — #442, `None` with nothing loaded or nothing measured.
    #[serde(default)]
    pub grid: Option<super::deck::Grid>,
    /// **Kept on the other deck's beat** — #444; `rate` is then the speed sync has it at.
    #[serde(default)]
    pub sync: bool,
    /// **Key lock** — #482: its speed moves without its pitch.
    #[serde(default)]
    pub keylock: bool,
    /// **Waiting for the other deck's beat to start** — #445.
    #[serde(default)]
    pub armed: bool,
    /// **Waiting to land** — #623: armed with a phrase of the other deck to meet.
    #[serde(default)]
    pub landing: bool,
    /// **Which recording it holds** — #464, for a view to name from its own library.
    #[serde(default)]
    pub recording: Option<super::deck::Recording>,
    /// **Its hot cues** — #467: seconds into the track, by letter.
    #[serde(default)]
    pub marks: super::Marks,
    /// **The trim, in dB** — #452.
    #[serde(default)]
    pub trim: f32,
    /// **The deck's strip** — #452: each band a linear gain, and the filter knob.
    #[serde(default = "Eq::flat")]
    pub eq: Eq,
    #[serde(default)]
    pub filter: f32,
    /// **Its ghost, in seconds into the track** — #514, `None` with it off. While
    /// `ghost_playing` it moves at the deck's `rate`, whether or not the deck plays, and a
    /// reader extrapolates it so.
    #[serde(default)]
    pub ghost: Option<f64>,
    /// **Whether the ghost plays** — its own transport, apart from `playing`.
    #[serde(default)]
    pub ghost_playing: bool,
    /// **Its cue point, in seconds into the track** — #544, for the deck editor to draw. The
    /// top of the track until one is set (D-14).
    #[serde(default)]
    pub cue: f64,
    /// **Its phrase, in bars** — #518: what `:phrase` set, or the default, eight.
    #[serde(default = "eight")]
    pub phrase: u8,
    /// **Where its phrase count restarts** — #635: places in the track in seconds.
    #[serde(default)]
    pub phrase_starts: gmuse_ids::phrasing::Starts,
    /// **Where a person heard its 1** — #638, in seconds; `None` for the analyser's.
    #[serde(default)]
    pub downbeat: Option<f32>,
    /// **Its loop** — #574, `loops.md`: from and to in seconds of the track, and whether it is
    /// on; kept while off, for a reloop. `None` with none set.
    #[serde(default, rename = "loop", skip_serializing_if = "Option::is_none")]
    pub looped: Option<Loop>,
    /// **Its ghost's loop** — #578, `loops.md` L-2: the ghost's own, as the deck's is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ghost_loop: Option<Loop>,
    /// **Held out of the program** (#532): the other deck is being rehearsed against.
    #[serde(default)]
    pub held: bool,
    /// **Its ghost is being rehearsed against** (#532).
    #[serde(default)]
    pub rehearsing: bool,
    /// **Its ghost's strip** (#532): the bands, linear, and the filter knob.
    #[serde(default = "Eq::flat")]
    pub ghost_eq: Eq,
    #[serde(default)]
    pub ghost_filter: f32,
}

/// **A deck's loop, as a view reads it** — #574.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Loop {
    pub from: f64,
    pub to: f64,
    pub on: bool,
}

/// **A focus target** — #516: deck a or b, or one's ghost. On the wire as `"a"`, `"b"`,
/// `"a_ghost"`, `"b_ghost"`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Focus {
    #[default]
    A,
    B,
    AGhost,
    BGhost,
}

impl Focus {
    /// In `Tab`'s order (N-4): a, its ghost, b, its ghost.
    pub const ALL: [Focus; 4] = [Focus::A, Focus::AGhost, Focus::B, Focus::BGhost];

    pub fn of(deck: super::deck::DeckId, ghost: bool) -> Focus {
        match (deck, ghost) {
            (super::deck::DeckId::A, false) => Focus::A,
            (super::deck::DeckId::A, true) => Focus::AGhost,
            (super::deck::DeckId::B, false) => Focus::B,
            (super::deck::DeckId::B, true) => Focus::BGhost,
        }
    }

    /// The deck it is, or whose ghost it is.
    pub fn deck(self) -> super::deck::DeckId {
        match self {
            Focus::A | Focus::AGhost => super::deck::DeckId::A,
            Focus::B | Focus::BGhost => super::deck::DeckId::B,
        }
    }

    pub fn ghost(self) -> bool {
        matches!(self, Focus::AGhost | Focus::BGhost)
    }

    /// `a`, `a ghost` — as the line spells it.
    pub fn label(self) -> &'static str {
        match self {
            Focus::A => "a",
            Focus::B => "b",
            Focus::AGhost => "a ghost",
            Focus::BGhost => "b ghost",
        }
    }

    pub fn parse(text: &str) -> Option<Focus> {
        let mut words = text.split_whitespace();
        let deck = super::deck::DeckId::parse(words.next()?)?;
        let ghost = match words.next() {
            None => false,
            Some("ghost") => true,
            Some(_) => return None,
        };
        words.next().is_none().then_some(Focus::of(deck, ghost))
    }

    /// **The next target after this one** (N-4), skipping a ghost `there` says is not there.
    pub fn next(self, there: impl Fn(super::deck::DeckId) -> bool) -> Focus {
        let at = Focus::ALL.iter().position(|f| *f == self).unwrap_or(0);
        (1..=Focus::ALL.len())
            .map(|step| Focus::ALL[(at + step) % Focus::ALL.len()])
            .find(|f| !f.ghost() || there(f.deck()))
            .unwrap_or(self)
    }
}

/// **How far a deck may stray from where it should be** before that is news.
///
/// Larger than a tick's jitter (the control thread wakes every 50 ms and a callback's
/// buffer is ~10 ms), smaller than any seek a person makes on purpose.
const STRAY: f64 = 0.25;

impl Mixing {
    /// **Whether `now` is news to a reader who was told `said`, `after` ago.**
    ///
    /// Any knob that differs is. A deck's position is not news for moving as `said`
    /// predicts — that is the steady stream §7.8 forbids — only for landing somewhere
    /// else: a seek, a cue, a load, the end of the track.
    pub fn worth_saying(said: &Mixing, after: Duration, now: &Mixing) -> bool {
        // **The ghost is a position too** (#514): news for landing somewhere, or for coming
        // or going, and not for moving on.
        let knobs = |m: &Mixing| Mixing {
            decks: m.decks.map(|d| Deck {
                at: None,
                ghost: d.ghost.map(|_| 0.0),
                ..d
            }),
            ..m.clone()
        };
        if knobs(said) != knobs(now) {
            return true;
        }
        let strayed = |expected: Option<f64>, is: Option<f64>| match (expected, is) {
            (Some(e), Some(a)) => (e - a).abs() > STRAY,
            (None, None) => false,
            _ => true,
        };
        said.decks.iter().zip(&now.decks).any(|(was, is)| {
            let expected = was.at.map(|at| {
                at + if was.playing {
                    after.as_secs_f64() * was.rate
                } else {
                    0.0
                }
            });
            let ghost = was.ghost.map(|at| {
                if was.ghost_playing {
                    ghost_after(at, after, was.rate, was.length)
                } else {
                    at
                }
            });
            strayed(expected, is.at) || strayed(ghost, is.ghost)
        })
    }
}

impl Mixing {
    /// **As it will be `by` later, if nobody touches anything** — each playing deck moved on
    /// at its rate and stopped at its end. What a reader holding the last snapshot shows.
    pub fn advanced(&self, by: Duration) -> Mixing {
        let mut on = self.clone();
        for deck in on.decks.iter_mut() {
            if deck.ghost_playing {
                deck.ghost = deck
                    .ghost
                    .map(|at| ghost_after(at, by, deck.rate, deck.length));
            }
            if !deck.playing {
                continue;
            }
            if let (Some(at), Some(length)) = (deck.at, deck.length) {
                deck.at = Some((at + by.as_secs_f64() * deck.rate).min(length));
            }
        }
        on
    }
}

/// **Where a ghost at `at` is `after` later** (#514): on at the deck's rate, playing or not,
/// and stopped at the end as the render step stops it.
fn ghost_after(at: f64, after: Duration, rate: f64, length: Option<f64>) -> f64 {
    let on = at + after.as_secs_f64() * rate;
    length.map_or(on, |length| on.min(length.max(at)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn idle() -> Mixing {
        let deck = Deck {
            playing: false,
            at: None,
            length: None,
            rate: 1.0,
            fader: 1.0,
            pfl: false,
            grid: None,
            sync: false,
            keylock: false,
            armed: false,
            landing: false,
            recording: None,
            marks: Default::default(),
            trim: 0.0,
            eq: Eq::flat(),
            filter: 0.0,
            ghost: None,
            ghost_playing: false,
            phrase: 8,
            phrase_starts: Default::default(),
            downbeat: None,
            looped: None,
            ghost_loop: None,
            held: false,
            rehearsing: false,
            ghost_eq: Eq::flat(),
            ghost_filter: 0.0,
            cue: 0.0,
        };
        Mixing {
            focus: Focus::A,
            links: Links::default(),
            mode: crate::audio::Mode::Listen,
            speed: 1.0,
            tempo: None,
            eq: Eq {
                low: 1.0,
                mid: 1.0,
                high: 1.0,
            },
            filter: 0.0,
            pfl: false,
            keylock: false,
            cue_mix: 0.5,
            sync_bars: true,
            sync_on_load: true,
            routing: Routing::Combined,
            outputs: 2,
            recording: false,
            decks: [deck; 2],
        }
    }

    fn playing_at(at: f64, rate: f64) -> Mixing {
        let mut m = idle();
        m.decks[0] = Deck {
            playing: true,
            at: Some(at),
            length: Some(300.0),
            rate,
            ..m.decks[0]
        };
        m
    }

    #[test]
    fn a_knob_moved_is_news_and_nothing_moved_is_not() {
        let said = idle();
        assert!(!Mixing::worth_saying(&said, Duration::from_secs(5), &said));

        let mut moved = idle();
        moved.eq.mid = 0.0;
        assert!(Mixing::worth_saying(&said, Duration::ZERO, &moved));
        let mut moved = idle();
        moved.decks[1].pfl = true;
        assert!(Mixing::worth_saying(&said, Duration::ZERO, &moved));
        let mut moved = idle();
        moved.tempo = Some(124.0);
        assert!(Mixing::worth_saying(&said, Duration::ZERO, &moved));
    }

    #[test]
    fn a_deck_playing_where_it_should_be_is_not_news() {
        // Ten seconds at 1.04 is 10.4 seconds of track: exactly where the reader expects.
        let said = playing_at(30.0, 1.04);
        assert!(!Mixing::worth_saying(
            &said,
            Duration::from_secs(10),
            &playing_at(40.4, 1.04)
        ));
        // **Read at 1.0 it would be 0.4 s out**, so the prediction really is by the rate
        // and the line above is not passing because the tolerance swallows everything.
        assert!(Mixing::worth_saying(
            &playing_at(30.0, 1.0),
            Duration::from_secs(10),
            &playing_at(40.4, 1.0)
        ));
    }

    #[test]
    fn a_seek_a_load_and_a_paused_deck_moving_are_news() {
        let said = playing_at(30.0, 1.0);
        // A seek back while playing.
        assert!(Mixing::worth_saying(
            &said,
            Duration::from_secs(1),
            &playing_at(5.0, 1.0)
        ));
        // A load: nothing there, then something.
        assert!(Mixing::worth_saying(&idle(), Duration::ZERO, &said));

        // A paused deck should be exactly where it was.
        let mut paused = playing_at(30.0, 1.0);
        paused.decks[0].playing = false;
        let mut nudged = paused.clone();
        nudged.decks[0].at = Some(31.0);
        assert!(!Mixing::worth_saying(
            &paused,
            Duration::from_secs(9),
            &paused
        ));
        assert!(Mixing::worth_saying(
            &paused,
            Duration::from_secs(9),
            &nudged
        ));
    }

    #[test]
    fn a_playing_deck_moves_on_at_its_rate_and_stops_at_its_end() {
        let mut m = playing_at(30.0, 1.04);
        m.decks[1] = Deck {
            playing: false,
            at: Some(7.0),
            length: Some(60.0),
            ..m.decks[1]
        };
        let on = m.advanced(Duration::from_secs(10));
        assert!(
            (on.decks[0].at.unwrap() - 40.4).abs() < 1e-9,
            "{:?}",
            on.decks[0].at
        );
        assert_eq!(on.decks[1].at, Some(7.0), "a paused deck stays where it is");
        let past = m.advanced(Duration::from_secs(600));
        assert_eq!(
            past.decks[0].at,
            Some(300.0),
            "and nothing plays past its end"
        );
    }

    #[test]
    fn it_reads_as_the_words_on_the_wire() {
        let body = serde_json::to_value(playing_at(12.5, 1.0)).expect("serialises");
        assert_eq!(body["routing"], "combined");
        assert_eq!(body["decks"][0]["at"], 12.5);
        assert_eq!(body["decks"][1]["at"], serde_json::Value::Null);
        let back: Mixing = serde_json::from_value(body).expect("reads back");
        assert_eq!(back, playing_at(12.5, 1.0));
    }

    /// **A ghost is a position, not a knob** — #514. Moving on at the deck's rate is not news,
    /// paused deck or not; landing elsewhere is, and so is coming or going. The instrument is
    /// that the same move of the deck's own position is not news either, and a jump of it is.
    #[test]
    fn a_ghost_moving_on_is_not_news_and_landing_elsewhere_is() {
        let mut said = idle();
        said.decks[0].length = Some(300.0);
        said.decks[0].at = Some(10.0);
        said.decks[0].rate = 1.04;
        said.decks[0].ghost = Some(200.0);
        said.decks[0].ghost_playing = true;
        let after = Duration::from_secs(2);
        let mut now = said.clone();
        now.decks[0].ghost = Some(200.0 + 2.0 * 1.04);
        assert!(
            !Mixing::worth_saying(&said, after, &now),
            "a paused deck's ghost moving on at its rate was news"
        );
        assert_eq!(said.advanced(after).decks[0].ghost, now.decks[0].ghost);
        let mut jumped = now.clone();
        jumped.decks[0].ghost = Some(100.0);
        assert!(
            Mixing::worth_saying(&said, after, &jumped),
            "a ghost moved, unsaid"
        );
        let mut gone = now.clone();
        gone.decks[0].ghost = None;
        assert!(
            Mixing::worth_saying(&said, after, &gone),
            "a ghost went, unsaid"
        );
        // The deck itself, paused, is not moved on by the advance — only its ghost is.
        assert_eq!(said.advanced(after).decks[0].at, Some(10.0));
        // **A paused ghost stays put**: not moved on by the advance, and its moving would be
        // news.
        let mut paused = said.clone();
        paused.decks[0].ghost_playing = false;
        assert_eq!(paused.advanced(after).decks[0].ghost, Some(200.0));
        let mut moved = now.clone();
        moved.decks[0].ghost_playing = false;
        assert!(
            Mixing::worth_saying(&paused, after, &moved),
            "a paused ghost moved on, unsaid"
        );
        assert!(
            !Mixing::worth_saying(&paused, after, &paused),
            "a paused ghost staying put was news"
        );
        // **And stops at the end**, as the render step stops it.
        let mut late = said.clone();
        late.decks[0].ghost = Some(299.0);
        assert_eq!(late.advanced(after).decks[0].ghost, Some(300.0));
    }

    /// **Focus moves a, a's ghost, b, b's ghost, skipping a ghost that is not there** — #516,
    /// deck-navigation N-4. The instrument is the full cycle with both ghosts there, so the
    /// skips are skips and not a cycle that never visits a ghost.
    #[test]
    fn focus_moves_in_order_skipping_absent_ghosts() {
        use crate::audio::deck::DeckId;
        let walk = |there: fn(DeckId) -> bool| {
            let mut at = Focus::A;
            (0..4)
                .map(|_| {
                    at = at.next(there);
                    at
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(
            walk(|_| true),
            [Focus::AGhost, Focus::B, Focus::BGhost, Focus::A],
            "with both ghosts there"
        );
        assert_eq!(walk(|_| false), [Focus::B, Focus::A, Focus::B, Focus::A]);
        assert_eq!(
            walk(|d| d == DeckId::B),
            [Focus::B, Focus::BGhost, Focus::A, Focus::B]
        );
    }

    /// **A focus is said and read back in the line's words, and on the wire in snake case.**
    #[test]
    fn a_focus_reads_back_what_it_says() {
        for focus in Focus::ALL {
            assert_eq!(Focus::parse(focus.label()), Some(focus), "{focus:?}");
        }
        assert_eq!(Focus::parse("c"), None);
        assert_eq!(Focus::parse("a ghostly"), None);
        assert_eq!(Focus::parse("a ghost ghost"), None);
        assert_eq!(
            serde_json::to_string(&Focus::BGhost).unwrap(),
            "\"b_ghost\""
        );
        // A view from before #516 sends no focus, and reads deck a.
        let mut said = serde_json::to_value(idle()).unwrap();
        said.as_object_mut().unwrap().remove("focus");
        let read: Mixing = serde_json::from_value(said).unwrap();
        assert_eq!(read.focus, Focus::A);
    }
}
