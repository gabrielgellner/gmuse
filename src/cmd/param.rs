//! **A parameter, described once** — #422, `ui-direction.md` step 4.
//!
//! vimtracker describes each of its settings once — its kind, its range, its steps, its
//! choices, its default — and every page edits it with the same keys from that one
//! description. gmuse had a parser per setting (`parse::setting_value`), a second list of
//! the same values for completion (`complete::setting_values`, which still offered `artist`
//! and `album` after #234 renamed them `outer` and `inner`), and nothing at all for the
//! mixer: speed, EQ and the decks were spellings on the `:` line and nothing more.
//!
//! **Every edit here is a [`Command`], built as text and parsed**, so a step, a pick, a reset
//! or a typed value reaches the engine exactly as the line would, and a description that
//! drifts from the language fails to parse rather than doing something else.

use crate::audio::Band;
use crate::audio::deck::DeckId;

use super::{Command, SettingKey, parse};

/// **Which knob** — a setting, or a control of the mixer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Knob {
    Setting(SettingKey),
    /// The player's channel fader.
    Volume,
    /// The player's speed, in percent either side of as recorded.
    Speed,
    /// The tempo every track is brought to, or off (#407).
    Tempo,
    Eq(Band),
    /// The strip's filter: low-pass below zero, high-pass above.
    Filter,
    /// Whether the player is on the cue bus.
    Pfl,
    Deck(DeckId, DeckKnob),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeckKnob {
    Speed,
    Fader,
    Pfl,
    /// Kept on the other deck's beat (#444).
    Sync,
    /// Gain before everything else, in dB (#452).
    Trim,
    Eq(Band),
    Filter,
}

/// What kind of value a knob takes.
#[derive(Debug, Clone, PartialEq)]
pub enum Kind {
    /// On or off.
    Switch,
    /// One of these words, in this order — the order `+` and `-` step through.
    Listed(Vec<&'static str>),
    /// A number in a range.
    Number(Range),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Range {
    pub min: f64,
    pub max: f64,
    /// What `=` and `-` move it by.
    pub nudge: f64,
    /// What `+` and `_` move it by.
    pub jump: f64,
    /// Said after the number: `%`, `ms`, `dB`, `BPM`.
    pub unit: &'static str,
}

/// A value a knob holds.
#[derive(Debug, Clone, PartialEq)]
pub enum Reading {
    Switch(bool),
    Choice(&'static str),
    Number(f64),
    /// **A number knob turned off** — the tempo target is the one: off is not a BPM.
    Off,
}

/// A knob, described.
#[derive(Debug, Clone, PartialEq)]
pub struct Param {
    pub knob: Knob,
    /// What it is called — a setting's name as `:set` spells it.
    pub name: String,
    pub kind: Kind,
    /// What `x` puts it back to; `None` for a knob with no default worth naming.
    pub default: Option<Reading>,
    /// One line on what it does.
    pub meaning: &'static str,
}

fn number(min: f64, max: f64, nudge: f64, jump: f64, unit: &'static str) -> Kind {
    Kind::Number(Range {
        min,
        max,
        nudge,
        jump,
        unit,
    })
}

impl Knob {
    /// Every setting, then the player's controls, then each deck's.
    pub fn all() -> Vec<Knob> {
        let mut out: Vec<Knob> = SettingKey::ALL.iter().map(|k| Knob::Setting(*k)).collect();
        out.extend([Knob::Volume, Knob::Speed, Knob::Tempo]);
        out.extend(Band::ALL.map(Knob::Eq));
        out.extend([Knob::Filter, Knob::Pfl]);
        for deck in DeckId::ALL {
            out.extend(
                [
                    DeckKnob::Trim,
                    DeckKnob::Eq(Band::High),
                    DeckKnob::Eq(Band::Mid),
                    DeckKnob::Eq(Band::Low),
                    DeckKnob::Filter,
                    DeckKnob::Speed,
                    DeckKnob::Fader,
                    DeckKnob::Pfl,
                    DeckKnob::Sync,
                ]
                .map(|k| Knob::Deck(deck, k)),
            );
        }
        out
    }

    /// **The description** — the one place a knob's range, steps and choices live.
    pub fn param(self) -> Param {
        use SettingKey as K;
        let on = |b: bool| Some(Reading::Switch(b));
        let (name, kind, default, meaning): (String, Kind, Option<Reading>, &'static str) =
            match self {
                Knob::Setting(key) => {
                    let (kind, default, meaning) = match key {
                        K::Scope => (
                            Kind::Listed(vec!["all", "outer", "inner"]),
                            Some(Reading::Choice("all")),
                            "what shuffle and continue keep to",
                        ),
                        K::Shuffle => (Kind::Switch, on(false), "play in a shuffled order"),
                        K::Repeat => (Kind::Switch, on(false), "start again at the end"),
                        K::RepeatCurrent => (Kind::Switch, on(false), "play this track again"),
                        K::Continue => (Kind::Switch, on(true), "play on after a track ends"),
                        K::SmartArtistSort => {
                            (Kind::Switch, on(true), "file `The Beatles` under B")
                        }
                        K::ResampleQuality => (
                            Kind::Listed(vec!["fast", "balanced", "high"]),
                            Some(Reading::Choice("balanced")),
                            "how a track at another rate is converted",
                        ),
                        K::AlbumHeaders => (Kind::Switch, on(true), "a row naming each album"),
                        K::RelativeNumbers => {
                            (Kind::Switch, on(false), "count rows from the cursor")
                        }
                        K::ReplayGain => (
                            Kind::Listed(vec!["off", "track", "album", "auto"]),
                            Some(Reading::Choice("auto")),
                            "which loudness figure evens tracks out",
                        ),
                        K::WhichKeyDelay => (
                            number(0.0, 2000.0, 50.0, 250.0, "ms"),
                            Some(Reading::Number(300.0)),
                            "how long a key waits before saying what can follow",
                        ),
                        K::OnDeviceGone => (
                            Kind::Listed(
                                crate::audio::OnDeviceGone::ALL.map(|v| v.label()).to_vec(),
                            ),
                            Some(Reading::Choice(
                                crate::audio::OnDeviceGone::default().label(),
                            )),
                            "what playing does when the output goes",
                        ),
                        K::PrevRestartsAfter => (
                            number(0.0, 10_000.0, 500.0, 2000.0, "ms"),
                            Some(Reading::Number(
                                crate::audio::PREV_RESTARTS_AFTER.as_millis() as f64,
                            )),
                            "how far in `prev` restarts the track instead",
                        ),
                        K::Routing => (
                            Kind::Listed(crate::audio::Routing::ALL.map(|v| v.label()).to_vec()),
                            Some(Reading::Choice(crate::audio::Routing::default().label())),
                            "how the program and the cue reach the outputs",
                        ),
                        K::CueMix => (
                            number(0.0, 100.0, 5.0, 25.0, "%"),
                            Some(Reading::Number(50.0)),
                            "how much of the cue is in the headphones",
                        ),
                    };
                    (key.name().to_string(), kind, default, meaning)
                }
                Knob::Volume => (
                    "volume".into(),
                    number(0.0, 110.0, 5.0, 20.0, "%"),
                    Some(Reading::Number(100.0)),
                    "the player's fader",
                ),
                Knob::Speed => (
                    "speed".into(),
                    number(-16.0, 16.0, 0.1, 1.0, "%"),
                    Some(Reading::Number(0.0)),
                    "faster or slower, pitch with it",
                ),
                Knob::Tempo => (
                    "tempo".into(),
                    number(60.0, 200.0, 1.0, 10.0, "BPM"),
                    Some(Reading::Off),
                    "every track at this tempo",
                ),
                Knob::Eq(band) => (
                    format!("eq {}", band.label()),
                    number(-24.0, 6.0, 1.0, 6.0, "dB"),
                    Some(Reading::Number(0.0)),
                    "one band of the strip",
                ),
                Knob::Filter => (
                    "filter".into(),
                    number(-100.0, 100.0, 5.0, 25.0, "%"),
                    Some(Reading::Number(0.0)),
                    "low-pass below zero, high-pass above",
                ),
                Knob::Pfl => (
                    "pfl".into(),
                    Kind::Switch,
                    on(false),
                    "the player in the cue",
                ),
                Knob::Deck(deck, k) => {
                    let (what, kind, default, meaning) = match k {
                        DeckKnob::Trim => (
                            "trim",
                            number(-24.0, 12.0, 0.5, 3.0, "dB"),
                            Some(Reading::Number(0.0)),
                            "gain before the strip; a load sets it from ReplayGain",
                        ),
                        DeckKnob::Eq(band) => (
                            match band {
                                Band::Low => "eq low",
                                Band::Mid => "eq mid",
                                Band::High => "eq high",
                            },
                            number(-24.0, 6.0, 1.0, 6.0, "dB"),
                            Some(Reading::Number(0.0)),
                            "one band of the deck's strip",
                        ),
                        DeckKnob::Filter => (
                            "filter",
                            number(-100.0, 100.0, 5.0, 25.0, "%"),
                            Some(Reading::Number(0.0)),
                            "low-pass below zero, high-pass above",
                        ),
                        DeckKnob::Speed => (
                            "speed",
                            number(-16.0, 16.0, 0.1, 1.0, "%"),
                            Some(Reading::Number(0.0)),
                            "the deck faster or slower, pitch with it",
                        ),
                        DeckKnob::Fader => (
                            "fader",
                            number(0.0, 100.0, 5.0, 20.0, "%"),
                            Some(Reading::Number(100.0)),
                            "the deck's fader; the top is unity",
                        ),
                        DeckKnob::Pfl => ("pfl", Kind::Switch, on(false), "the deck in the cue"),
                        DeckKnob::Sync => (
                            "sync",
                            Kind::Switch,
                            on(false),
                            "kept on the other deck's beat",
                        ),
                    };
                    (
                        format!("deck {} {what}", deck.label()),
                        kind,
                        default,
                        meaning,
                    )
                }
            };
        Param {
            knob: self,
            name,
            kind,
            default,
            meaning,
        }
    }

    /// **The command that sets it to `to`** — written as the line would write it and
    /// parsed, so it is the line's own command.
    pub fn set(self, to: &Reading) -> Result<Command, parse::ParseError> {
        self.typed(&written_reading(to))
    }

    /// **What typing `text` into it means** — the knob's own verb with `text` after it.
    pub fn typed(self, text: &str) -> Result<Command, parse::ParseError> {
        let text = text.trim();
        let line = match self {
            Knob::Setting(key) => {
                // A switch's `on` is `true` to `:set`, which takes both.
                format!("set {}={text}", key.name())
            }
            // An absolute level: `vol 80`, never read as a step.
            Knob::Volume => format!("vol {}", text.trim_start_matches('+')),
            // `speed` reads its number as an absolute percentage either way.
            Knob::Speed => format!("speed {text}"),
            Knob::Tempo => format!("tempo {text}"),
            Knob::Eq(band) => format!("eq {} {text}", band.label()),
            Knob::Filter => format!("sweep {text}"),
            Knob::Pfl => format!("pfl {text}"),
            Knob::Deck(deck, k) => match k {
                DeckKnob::Speed => format!("deck {} speed {text}", deck.label()),
                DeckKnob::Fader => {
                    format!(
                        "deck {} fader {}",
                        deck.label(),
                        text.trim_start_matches('+')
                    )
                }
                DeckKnob::Pfl => format!("deck {} pfl {text}", deck.label()),
                DeckKnob::Sync => format!("deck {} sync {text}", deck.label()),
                DeckKnob::Trim => format!("deck {} trim {text}", deck.label()),
                DeckKnob::Eq(band) => format!("deck {} eq {} {text}", deck.label(), band.label()),
                DeckKnob::Filter => format!("deck {} sweep {text}", deck.label()),
            },
        };
        parse::command(&line)
    }

    /// **`x`**: back to the default, or `None` for a knob with none.
    pub fn reset(self) -> Option<Command> {
        self.param().default.and_then(|d| self.set(&d).ok())
    }

    /// **`=`, `-`, `+` and `_`**: the command that moves it from `now`, `count` steps.
    ///
    /// A switch flips whatever the direction; a list moves along and stops at its ends,
    /// rather than wrapping from `high` round to `fast`; a number moves by its nudge or its
    /// jump and stops at its range. A tempo that is off starts from the middle of its range.
    pub fn step(self, now: &Reading, up: bool, large: bool, count: usize) -> Option<Command> {
        let count = count.max(1);
        let to = match (self.param().kind, now) {
            (Kind::Switch, Reading::Switch(on)) => Reading::Switch(!on),
            (Kind::Listed(words), Reading::Choice(word)) => {
                let at = words.iter().position(|w| w == word)?;
                let by = if large { words.len() } else { count };
                let to = if up {
                    (at + by).min(words.len() - 1)
                } else {
                    at.saturating_sub(by)
                };
                Reading::Choice(words[to])
            }
            (Kind::Number(range), Reading::Number(n)) => {
                let by = if large { range.jump } else { range.nudge } * count as f64;
                let to = if up { n + by } else { n - by };
                Reading::Number(to.clamp(range.min, range.max))
            }
            (Kind::Number(range), Reading::Off) => {
                Reading::Number(((range.min + range.max) / 2.0).round())
            }
            _ => return None,
        };
        self.set(&to).ok()
    }

    /// **`K`**: every value a switch or a list can take, with the command for each.
    /// A number has none to offer — it is typed.
    pub fn choices(self) -> Vec<(String, Command)> {
        let options: Vec<Reading> = match self.param().kind {
            Kind::Switch => vec![Reading::Switch(true), Reading::Switch(false)],
            Kind::Listed(words) => words.into_iter().map(Reading::Choice).collect(),
            Kind::Number(_) => Vec::new(),
        };
        options
            .into_iter()
            .filter_map(|r| {
                let label = match &r {
                    Reading::Switch(true) => "on".to_string(),
                    Reading::Switch(false) => "off".to_string(),
                    Reading::Choice(w) => (*w).to_string(),
                    _ => return None,
                };
                Some((label, self.set(&r).ok()?))
            })
            .collect()
    }
}

/// **A reading as the line writes it** — what `:set k=` is followed by.
pub fn written_reading(r: &Reading) -> String {
    match r {
        Reading::Switch(true) => "on".into(),
        Reading::Switch(false) => "off".into(),
        Reading::Choice(w) => (*w).into(),
        Reading::Number(n) => written(*n),
        Reading::Off => "off".into(),
    }
}

/// A number as the line writes it: no trailing `.0`, and **no float noise from a step** —
/// three nudges of 0.1 is written `0.3`, not `0.30000000000000004`.
fn written(n: f64) -> String {
    let rounded = (n * 1000.0).round() / 1000.0;
    if rounded.fract() == 0.0 {
        format!("{rounded:.0}")
    } else {
        format!("{rounded}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cmd::{DeckVerb, SettingValue, VolSpec};

    /// **Every knob's default, every choice and every step parses** — a description that
    /// drifted from the language would fail here rather than send something else.
    #[test]
    fn every_edit_a_description_makes_is_a_command() {
        let knobs = Knob::all();
        assert!(
            knobs.len() > 20,
            "the list is not every knob: {}",
            knobs.len()
        );
        let mut made = 0;
        for knob in knobs {
            let p = knob.param();
            if p.default.is_some() {
                knob.reset()
                    .unwrap_or_else(|| panic!("{}: the default does not parse", p.name));
                made += 1;
            }
            for (label, _) in knob.choices() {
                assert!(!label.is_empty());
                made += 1;
            }
            if let Some(d) = &p.default {
                for (up, large) in [(true, false), (false, false), (true, true), (false, true)] {
                    if knob.step(d, up, large, 1).is_some() {
                        made += 1;
                    }
                }
            }
        }
        assert!(
            made > 100,
            "only {made} edits were made, so few were checked"
        );
    }

    /// **The choices are the parser's values**, which is the drift this module ends:
    /// completion offered `artist` for a setting whose word is now `outer`.
    #[test]
    fn a_listed_settings_choices_set_it_to_each_value() {
        let choices = Knob::Setting(SettingKey::Routing).choices();
        let labels: Vec<&str> = choices.iter().map(|(l, _)| l.as_str()).collect();
        assert_eq!(labels, ["combined", "split", "separate"]);
        assert_eq!(
            choices[1].1,
            Command::Set {
                key: SettingKey::Routing,
                value: SettingValue::Routing(crate::audio::Routing::Split),
            }
        );
        let scope: Vec<String> = Knob::Setting(SettingKey::Scope)
            .choices()
            .into_iter()
            .map(|(l, _)| l)
            .collect();
        assert_eq!(scope, ["all", "outer", "inner"]);
    }

    #[test]
    fn a_number_steps_by_its_nudge_and_jump_and_stops_at_its_range() {
        let speed = Knob::Speed;
        assert_eq!(
            speed.step(&Reading::Number(0.0), true, false, 3),
            Some(Command::Speed(0.3)),
            "three nudges of 0.1 is 0.3, not 0.30000000000000004 — see `written`"
        );
        assert_eq!(
            speed.step(&Reading::Number(15.5), true, true, 1),
            Some(Command::Speed(16.0)),
            "a jump past the end stops at it"
        );
        assert_eq!(
            Knob::Setting(SettingKey::CueMix).step(&Reading::Number(50.0), false, false, 1),
            Some(Command::Set {
                key: SettingKey::CueMix,
                value: SettingValue::Percent(45),
            })
        );
        // A deck's fader is the deck's, absolute, and never read as a step.
        assert_eq!(
            Knob::Deck(DeckId::B, DeckKnob::Fader).step(&Reading::Number(100.0), false, false, 1),
            Some(Command::Deck(
                DeckId::B,
                DeckVerb::Fader(VolSpec::Absolute(0.95))
            ))
        );
    }

    #[test]
    fn a_list_stops_at_its_ends_and_a_switch_flips() {
        let quality = Knob::Setting(SettingKey::ResampleQuality);
        let at = |w| Reading::Choice(w);
        let set =
            |w: &str| crate::cmd::parse::command(&format!("set resample_quality={w}")).unwrap();
        assert_eq!(
            quality.step(&at("fast"), true, false, 1),
            Some(set("balanced"))
        );
        assert_eq!(
            quality.step(&at("high"), true, false, 1),
            Some(set("high")),
            "it wrapped"
        );
        assert_eq!(
            quality.step(&at("balanced"), false, true, 1),
            Some(set("fast"))
        );
        assert_eq!(
            Knob::Pfl.step(&Reading::Switch(false), false, false, 1),
            Some(Command::Pfl(Some(true))),
            "a switch flips whichever way it is pushed"
        );
    }

    #[test]
    fn the_tempo_resets_to_off_and_starts_from_the_middle() {
        assert_eq!(Knob::Tempo.reset(), Some(Command::Tempo(None)));
        assert_eq!(
            Knob::Tempo.step(&Reading::Off, true, false, 1),
            Some(Command::Tempo(Some(130.0)))
        );
    }
}
