//! **What mixes with the deck that is playing** — #488.
//!
//! The arithmetic, apart from the picker that shows it: which deck is the one to mix with,
//! what key it sounds in at the speed it is going, and whether a track would sit beside it —
//! near enough its tempo to be brought there, and in a key on the wheel next to it once it is.
//!
//! **Keys are taken as they will sound, not as they are written.** A deck sped up without key
//! lock is a deck transposed: 6% is a semitone, and a track written in the next key round the
//! wheel can land right on it. So the playing deck's key is shifted by its rate unless key lock
//! holds it, and a candidate's by the speed it would need on the free deck unless that deck's
//! key lock is on. Genre is not matched; the picker's filter half does that, `genre=house`.

use crate::audio::deck::DeckId;
use crate::audio::mixing::Mixing;
use crate::model::key::Key;

/// **How far from its own tempo a track may be taken** to meet the playing deck: the ±6% of
/// a turntable's pitch fader at its usual range, where a track still sounds like itself.
pub const WINDOW: f64 = 0.06;

/// The deck to mix with and the deck a pick loads onto.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Pair {
    pub playing: DeckId,
    pub free: DeckId,
}

/// **Which deck is the one to mix with**, or why there is none.
///
/// The one playing, with the other free. With neither playing, the one with a track on it, so
/// the next track can be found before the first is started. Both playing leaves nothing free
/// to load onto, and two loaded and stopped is a question this cannot answer for you.
pub fn pair(mixing: &Mixing) -> Result<Pair, &'static str> {
    let [a, b] = &mixing.decks;
    let pair = |playing| Pair {
        playing,
        free: match playing {
            DeckId::A => DeckId::B,
            DeckId::B => DeckId::A,
        },
    };
    match (a.playing, b.playing) {
        (true, true) => Err("both decks are playing — nothing free to load onto"),
        (true, false) => Ok(pair(DeckId::A)),
        (false, true) => Ok(pair(DeckId::B)),
        (false, false) => match (a.recording.is_some(), b.recording.is_some()) {
            (true, false) => Ok(pair(DeckId::A)),
            (false, true) => Ok(pair(DeckId::B)),
            (false, false) => Err("no deck has a track to mix with"),
            (true, true) => Err("neither deck is playing — start the one to mix with"),
        },
    }
}

/// **The semitones a speed moves a pitch**, to the nearest: 1.06 is one, 0.94 one down.
pub fn semitones(speed: f64) -> i32 {
    (12.0 * speed.log2()).round() as i32
}

/// What the playing deck sounds like: the key it is heard in, the tempo it is heard at.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Heard {
    pub key: Key,
    pub bpm: f64,
}

impl Heard {
    /// A track `written` in a key at `bpm`, played at `rate`, transposed unless `locked`.
    pub fn of(written: Key, bpm: f64, rate: f64, locked: bool) -> Heard {
        Heard {
            key: if locked {
                written
            } else {
                written.shifted(semitones(rate))
            },
            bpm: bpm * rate,
        }
    }
}

/// **How a key sits beside another** on the wheel, best first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Relation {
    Same,
    /// The other ring at the same number: A minor and C major.
    Relative,
    /// A step round the wheel, a fifth up or down.
    Step,
}

impl Relation {
    pub fn word(self) -> &'static str {
        match self {
            Relation::Same => "same key",
            Relation::Relative => "relative",
            Relation::Step => "a fifth",
        }
    }
}

/// A track that would mix: what it would sound like, and what it would take.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Fit {
    pub relation: Relation,
    /// The key it would be heard in on the free deck.
    pub key: Key,
    /// The speed the free deck would play it at, 1.0 as recorded.
    pub speed: f64,
}

/// **Whether a track written in `key` at `bpm` mixes with `with`**, played on a deck whose key
/// lock is `locked`. `None` past the window or off the wheel's neighbours.
pub fn fits(with: Heard, key: Key, bpm: f64, locked: bool) -> Option<Fit> {
    if bpm <= 0.0 {
        return None;
    }
    let speed = with.bpm / bpm;
    if (speed - 1.0).abs() > WINDOW {
        return None;
    }
    let heard = Heard::of(key, bpm, speed, locked).key;
    let [relative, down, up, same] = with.key.compatible();
    let relation = if heard == same {
        Relation::Same
    } else if heard == relative {
        Relation::Relative
    } else if heard == down || heard == up {
        Relation::Step
    } else {
        return None;
    };
    Some(Fit {
        relation,
        key: heard,
        speed,
    })
}

/// `+1.6%`, `−0.4%`, `±0` — the speed a pick would need, as the pitch fader says it.
pub fn percent(speed: f64) -> String {
    let pct = (speed - 1.0) * 100.0;
    if pct.abs() < 0.05 {
        "±0%".into()
    } else if pct > 0.0 {
        format!("+{pct:.1}%")
    } else {
        format!("−{:.1}%", -pct)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::key::Mode;

    fn key(s: &str) -> Key {
        Key::parse(s).unwrap_or_else(|| panic!("{s} is a key"))
    }

    /// **The neighbours mix and nothing else does**, at the same tempo. The instrument is the
    /// answer every DJ knows for A minor — C major, D minor, E minor — written out here rather
    /// than asked of `compatible`, and every one of the other twenty keys checked refused, so a
    /// `fits` that took anything would fail rather than pass.
    #[test]
    fn the_neighbours_mix_and_the_rest_do_not() {
        let with = Heard {
            key: key("Am"),
            bpm: 124.0,
        };
        let mut took = Vec::new();
        let mut asked = 0;
        for n in 1..=12 {
            for mode in [Mode::Major, Mode::Minor] {
                let k = Key::at(n, mode).expect("a key");
                asked += 1;
                if let Some(fit) = fits(with, k, 124.0, true) {
                    took.push((k.written(), fit.relation));
                }
            }
        }
        assert_eq!(asked, 24);
        took.sort();
        assert_eq!(
            took,
            [
                ("Am", Relation::Same),
                ("C", Relation::Relative),
                ("Dm", Relation::Step),
                ("Em", Relation::Step),
            ]
        );
    }

    /// **Tempo inside the window, and not past it**, either way. 124 against 120 is 3.3%, and
    /// 124 against 116 is 6.9%: the instrument is the division done here, not `WINDOW`'s value.
    #[test]
    fn a_track_mixes_inside_the_window_and_not_past_it() {
        let with = Heard {
            key: key("Am"),
            bpm: 124.0,
        };
        let near = fits(with, key("Am"), 120.0, true).expect("3.3% is inside");
        assert!((near.speed - 124.0 / 120.0).abs() < 1e-12);
        assert_eq!(fits(with, key("Am"), 116.0, true), None, "6.9% is not");
        assert_eq!(fits(with, key("Am"), 133.0, true), None, "6.8% down is not");
        assert!(fits(with, key("Am"), 130.0, true).is_some(), "4.6% down is");
    }

    /// **A deck sped up without key lock is a deck transposed**, on both sides. The playing
    /// deck at +6% in A minor sounds in B♭ minor; a track written in B♭ minor mixes with it
    /// locked and does not unlocked, where taking it to the same tempo would not move it but a
    /// track a semitone *down* — A minor — taken up 5% lands on it.
    #[test]
    fn a_speed_moves_the_key_unless_key_lock_holds_it() {
        assert_eq!(semitones(1.06), 1);
        assert_eq!(semitones(0.94), -1);
        assert_eq!(semitones(1.02), 0);

        let fast = Heard::of(key("Am"), 120.0, 1.06, false);
        assert_eq!(fast.key, key("Bbm"), "6% up is a semitone up");
        assert_eq!(Heard::of(key("Am"), 120.0, 1.06, true).key, key("Am"));
        assert!((fast.bpm - 127.2).abs() < 1e-9);

        // The same tempo as written, so the free deck plays it as recorded: its key is its own.
        let same = fits(fast, key("Bbm"), 127.2, false).expect("Bbm at 127.2 is Bbm");
        assert_eq!(same.relation, Relation::Same);
        // A track at 121 needs +5.1% to meet it — a semitone, rounded: written in A minor,
        // heard in B♭ minor unlocked, and in A minor — a semitone off, no neighbour — locked.
        let up = fits(fast, key("Am"), 121.0, false).expect("taken up, it lands on it");
        assert_eq!((up.relation, up.key), (Relation::Same, key("Bbm")));
        assert_eq!(fits(fast, key("Am"), 121.0, true), None);
    }

    /// **The playing deck is the one to mix with**, and the other is where a pick goes.
    #[test]
    fn the_deck_to_mix_with_is_the_one_playing() {
        let recording = crate::model::id::Id::derived(b"a track");
        let mut m: Mixing = serde_json::from_value(serde_json::json!({
            "speed": 1.0, "tempo": null,
            "eq": {"low": 1.0, "mid": 1.0, "high": 1.0}, "filter": 0.0, "pfl": false,
            "cue_mix": 0.5, "routing": "combined", "outputs": 2, "recording": false,
            "decks": [
                {"playing": false, "at": null, "length": null, "rate": 1.0, "fader": 1.0, "pfl": false},
                {"playing": false, "at": null, "length": null, "rate": 1.0, "fader": 1.0, "pfl": false}
            ]
        }))
        .expect("a mixing snapshot");
        assert!(pair(&m).is_err(), "nothing loaded");
        m.decks[1].recording = Some(recording);
        assert_eq!(
            pair(&m),
            Ok(Pair {
                playing: DeckId::B,
                free: DeckId::A
            }),
            "the one with a track, stopped"
        );
        m.decks[0].recording = Some(recording);
        assert!(pair(&m).is_err(), "two stopped is a question");
        m.decks[0].playing = true;
        assert_eq!(
            pair(&m),
            Ok(Pair {
                playing: DeckId::A,
                free: DeckId::B
            })
        );
        m.decks[1].playing = true;
        assert!(pair(&m).is_err(), "nothing free");
    }

    #[test]
    fn the_speed_is_said_as_the_pitch_fader_says_it() {
        assert_eq!(percent(124.0 / 122.0), "+1.6%");
        assert_eq!(percent(0.996), "−0.4%");
        assert_eq!(percent(1.0), "±0%");
    }
}
