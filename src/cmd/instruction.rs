//! **From the command language to what the engine can do** — #213, #243, I9, §12.
//!
//! Rehomed out of `remote.rs` when `--remote` was retired (#243). It was never part
//! of that door: the old socket happened to be the first caller, and the engine's
//! `cmd.exec_line` became the only one — so when the module went, this had to not go
//! with it.
//!
//! **And it cannot live in `gmuse-engine`**, which is where it looked like it
//! belonged. §4.3 is explicit that the engine crate is *"**Not** the command
//! language"*: it owns `Instruction`, the vocabulary a control thread acts on, and
//! knows nothing of `Command`'s sixty-three variants. A translation between two
//! vocabularies belongs with the one that has the wider surface, which is this one.
//!
//! **`is_remotable` did not come with it.** It was `instruction_of(cmd).is_ok()`, and
//! its only caller was the old socket's `answer`, which asked before acting. The
//! engine's `cmd.exec_line` does not ask: it translates, and carries out or reports
//! the reason. Several comments still name `is_remotable` because it is the thing they
//! are explaining the absence of — #213 is the story of it having drifted out of step
//! with `apply`, and that story is why this function is total.

use gmuse_engine::instruction::Instruction;

use crate::cmd::Command;

/// **The one translation from the command language to what the engine can do** —
/// #213, I9, §12.
///
/// `Ok` means the control thread can carry it out with no view and no cursor; `Err`
/// is the reason it cannot, for a client to be told rather than left guessing.
///
/// **This replaces two lists that had drifted.** `is_remotable` said what the socket
/// would accept and `control::apply` said what the engine would do, and they
/// disagreed in both directions: `vol`, `rate`, `prev`, `set` and `toggle` were
/// admitted and silently dropped — each answering `{"accepted": true}` and doing
/// nothing — while `play` was handled and refused at the gate, so unreachable.
///
/// #233 caught that with a pair of tests that scraped both functions' source and
/// compared the names, which is a poor guard and knew it: the first version read
/// `Command::` out of comments. One total function is a shape in which the drift
/// cannot be written down, and `Instruction`'s own match is exhaustive with no
/// catch-all — so the two halves cannot disagree about anything.
///
/// **Not `Command::Play`**, and the test below says why: it starts the *selected*
/// track, so down a socket it would start whatever row a cursor sits on. Resuming is
/// `pause`, which toggles; #225 is where the protocol gets three distinct verbs.
pub fn instruction_of(cmd: &Command) -> Result<Instruction, &'static str> {
    use crate::cmd::{RateSpec, SeekSpec, SettingValue, VolSpec};
    use gmuse_engine::instruction::{Fader, Mode, ScopeTo, Switch};

    /// Which engine mode a setting key names, if it names one.
    fn mode_of(key: crate::cmd::SettingKey) -> Option<Mode> {
        match key {
            crate::cmd::SettingKey::Shuffle => Some(Mode::Shuffle),
            crate::cmd::SettingKey::Repeat => Some(Mode::Repeat),
            crate::cmd::SettingKey::RepeatCurrent => Some(Mode::RepeatCurrent),
            _ => None,
        }
    }

    match cmd {
        Command::Pause => Ok(Instruction::Toggle),
        Command::Cue => Ok(Instruction::Cue),
        Command::CuePreview => Ok(Instruction::CuePreview),
        Command::Next => Ok(Instruction::Next),
        Command::Speed(pct) => Ok(Instruction::Speed(1.0 + pct / 100.0)),
        Command::Tempo(target) => Ok(Instruction::Tempo(*target)),
        Command::Eq(band, level) => Ok(Instruction::Eq(*band, level.gain())),
        Command::Sweep(pct) => Ok(Instruction::Filter(pct / 100.0)),
        Command::Record(on) => Ok(Instruction::Record(*on)),
        Command::Enter(mode) => Ok(Instruction::Enter(*mode)),
        Command::Focus(to) => Ok(Instruction::Focus(*to)),
        Command::Link(Some(knob), to) => Ok(Instruction::Link(
            Some(*knob),
            match to {
                None => Switch::Flip,
                Some(true) => Switch::On,
                Some(false) => Switch::Off,
            },
        )),
        Command::Link(None, Some(on)) => Ok(Instruction::Link(
            None,
            if *on { Switch::On } else { Switch::Off },
        )),
        Command::Link(None, None) => {
            Err("`link` alone is the knob under the cursor, which the engine has no cursor for")
        }
        Command::Deck(deck, verb) => {
            use crate::cmd::DeckVerb;
            use gmuse_engine::instruction::DeckOp;
            let switch = |to: Option<bool>| match to {
                None => Switch::Flip,
                Some(true) => Switch::On,
                Some(false) => Switch::Off,
            };
            Ok(Instruction::Deck(
                *deck,
                match verb {
                    // **A load takes the selection**, which the engine has no cursor for;
                    // `deck.load` names a recording instead.
                    DeckVerb::Load { .. } => {
                        return Err(
                            "`deck … load` loads the selected track, and the engine has no cursor — `deck.load` names a recording",
                        );
                    }
                    DeckVerb::Play => DeckOp::Play,
                    DeckVerb::Pause => DeckOp::Pause,
                    DeckVerb::Toggle => DeckOp::Toggle,
                    DeckVerb::Cue => DeckOp::Cue,
                    DeckVerb::Jump(jump) => DeckOp::Jump(*jump),
                    DeckVerb::Speed(pct) => DeckOp::Speed(1.0 + pct / 100.0),
                    DeckVerb::Fader(VolSpec::Absolute(v)) => DeckOp::Fader(Fader::To(*v)),
                    DeckVerb::Fader(VolSpec::Relative(d)) => DeckOp::Fader(Fader::By(*d)),
                    DeckVerb::Pfl(to) => DeckOp::Pfl(switch(*to)),
                    DeckVerb::Sync(to) => DeckOp::Sync(switch(*to)),
                    DeckVerb::KeyLock(to) => DeckOp::KeyLock(switch(*to)),
                    DeckVerb::Trim(db) => DeckOp::Trim(*db),
                    DeckVerb::Eq(band, level) => DeckOp::Eq(*band, level.gain()),
                    DeckVerb::Sweep(pct) => DeckOp::Filter(pct / 100.0),
                    DeckVerb::Kill(band) => DeckOp::Kill(*band),
                    DeckVerb::Mark(c) => DeckOp::Mark(*c),
                    DeckVerb::Phrase(bars) => DeckOp::Phrase(*bars),
                    DeckVerb::PhraseStart => DeckOp::PhraseStart,
                    DeckVerb::Downbeat => DeckOp::Downbeat,
                    DeckVerb::DelMarks(mask) => DeckOp::Unmark(*mask),
                    DeckVerb::Loop(op) => DeckOp::Loop(*op),
                    DeckVerb::Rehearse(to) => DeckOp::Rehearse(switch(*to)),
                    DeckVerb::Land(mark) => DeckOp::Land(*mark),
                    DeckVerb::Runway(n) => DeckOp::Runway(*n),
                    DeckVerb::Ghost(spec) => DeckOp::Ghost(match spec {
                        crate::cmd::GhostSpec::Switch(to) => {
                            gmuse_engine::instruction::Ghost::Switch(switch(*to))
                        }
                        crate::cmd::GhostSpec::At(at) => gmuse_engine::instruction::Ghost::At(*at),
                        crate::cmd::GhostSpec::By(by) => gmuse_engine::instruction::Ghost::By(*by),
                        crate::cmd::GhostSpec::Play(to) => {
                            gmuse_engine::instruction::Ghost::Play(switch(*to))
                        }
                        crate::cmd::GhostSpec::Cue => gmuse_engine::instruction::Ghost::Cue,
                        crate::cmd::GhostSpec::Keep => gmuse_engine::instruction::Ghost::Keep,
                    }),
                },
            ))
        }
        // **The focused deck** (#517): the named deck's translation, resolved by the engine.
        Command::OtherDeck(verb) => {
            match instruction_of(&Command::Deck(crate::audio::deck::DeckId::A, *verb))? {
                Instruction::Deck(_, op) => Ok(Instruction::Other(op)),
                _ => Err("a deck verb that is not a deck operation"),
            }
        }
        Command::FocusedDeck(verb) => {
            match instruction_of(&Command::Deck(crate::audio::deck::DeckId::A, *verb))? {
                Instruction::Deck(_, op) => Ok(Instruction::Focused(op)),
                _ => Err("a deck verb that is not a deck operation"),
            }
        }
        Command::Pfl(to) => Ok(Instruction::Pfl(match to {
            None => Switch::Flip,
            Some(true) => Switch::On,
            Some(false) => Switch::Off,
        })),
        Command::KeyLock(to) => Ok(Instruction::KeyLock(match to {
            None => Switch::Flip,
            Some(true) => Switch::On,
            Some(false) => Switch::Off,
        })),
        Command::Prev => Ok(Instruction::Prev),
        Command::Rescan => Ok(Instruction::Rescan),
        // **Shuffle on is already a reshuffle**: the engine's `set_mode` draws the next
        // seed every time, on or not. What #320 changed is that the seed is not a constant.
        Command::Reshuffle => Ok(Instruction::Mode(Mode::Shuffle, Switch::On)),
        // **Resolved here, because the text is this side's** — §12. `"+10"` and
        // `"50%"` are spellings; what crosses is frames.
        Command::Seek(spec) => Ok(Instruction::Seek(match spec {
            SeekSpec::Absolute(secs) => {
                crate::audio::SeekTo::Absolute(std::time::Duration::from_secs_f64(secs.max(0.0)))
            }
            SeekSpec::Relative(delta) => crate::audio::SeekTo::Relative(*delta),
        })),
        Command::Vol(spec) => Ok(Instruction::Volume(match spec {
            VolSpec::Absolute(v) => Fader::To(*v),
            VolSpec::Relative(d) => Fader::By(*d),
        })),
        // **`here` is a cursor's word**, and the engine has none to rate under (#324).
        Command::Rate(_, crate::cmd::RateWhat::Here) => Err(
            "`rate … here` rates the row under a cursor, and the engine has none — drop `here` to rate what is playing",
        ),
        // **A bare `rate` asks, and the engine has nowhere to answer.** It used to share
        // one catch-all arm with `none`, so `gmuse ctl rate` *cleared* the playing
        // track's rating — a question carried out as an erasure.
        Command::Rate(RateSpec::Report, _) => Err(
            "`rate` with no number reports the rating, and the engine has nowhere to say it — `rate 4` or `rate none`",
        ),
        // A rating and no rating are different acts, and the model already
        // distinguishes them. Each is named, so nothing else can fall into one.
        Command::Rate(RateSpec::Set(n), _) => Ok(Instruction::Rate(Some(*n))),
        Command::Rate(RateSpec::Clear, _) => Ok(Instruction::Rate(None)),
        // **`SettingKey::not_the_engines` is the gate for a setting**, so the
        // refusal reads as a sentence about that setting rather than about `set`.
        Command::Set { key, value } => {
            if let Some(why) = key.not_the_engines() {
                return Err(why);
            }
            match (mode_of(*key), value) {
                (Some(which), SettingValue::Bool(on)) => Ok(Instruction::Mode(
                    which,
                    if *on { Switch::On } else { Switch::Off },
                )),
                (None, SettingValue::Scope(mode)) => Ok(Instruction::Scope(ScopeTo::Set(*mode))),
                (None, SettingValue::OnDeviceGone(to)) => Ok(Instruction::OnDeviceGone(*to)),
                (None, SettingValue::Routing(to)) => Ok(Instruction::Routing(*to)),
                (None, SettingValue::Bool(on)) if *key == crate::cmd::SettingKey::SyncBars => {
                    Ok(Instruction::SyncBars(if *on {
                        Switch::On
                    } else {
                        Switch::Off
                    }))
                }
                (None, SettingValue::Bool(on)) if *key == crate::cmd::SettingKey::SyncOnLoad => {
                    Ok(Instruction::SyncOnLoad(if *on {
                        Switch::On
                    } else {
                        Switch::Off
                    }))
                }
                (None, SettingValue::Percent(p)) if *key == crate::cmd::SettingKey::CueMix => {
                    Ok(Instruction::CueMix(f32::from(*p) / 100.0))
                }
                (None, SettingValue::Millis(ms))
                    if *key == crate::cmd::SettingKey::PrevRestartsAfter =>
                {
                    Ok(Instruction::PrevRestartsAfter(
                        std::time::Duration::from_millis(u64::from(*ms)),
                    ))
                }
                // A key `not_the_engines` admits whose value is neither: nothing to
                // do, and saying so beats guessing.
                _ => Err("that setting's value is not one the engine can act on"),
            }
        }
        Command::Toggle(key) => {
            if let Some(why) = key.not_the_engines() {
                return Err(why);
            }
            match (mode_of(*key), key) {
                (Some(which), _) => Ok(Instruction::Mode(which, Switch::Flip)),
                // **Named, not fallen through to** — #318. This arm was the
                // catch-all for "the one other key it admits", and the first new
                // engine setting would have toggled the scope.
                (None, crate::cmd::SettingKey::Scope) => Ok(Instruction::Scope(ScopeTo::Cycle)),
                (None, crate::cmd::SettingKey::SyncBars) => Ok(Instruction::SyncBars(Switch::Flip)),
                (None, crate::cmd::SettingKey::SyncOnLoad) => {
                    Ok(Instruction::SyncOnLoad(Switch::Flip))
                }
                (None, _) => Err("that setting is set, not toggled"),
            }
        }
        _ => Err("that command needs a view: it moves a cursor or a selection"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::OnDeviceGone;
    use gmuse_engine::instruction::ScopeTo;

    fn of(line: &str) -> Result<Instruction, &'static str> {
        instruction_of(&crate::cmd::parse::command(line).expect("the line parses"))
    }

    /// **`on_device_gone` reaches the engine as itself** — #318. Both values, so a
    /// translation that dropped the value would be caught on one of them.
    #[test]
    fn on_device_gone_is_carried_to_the_engine() {
        for to in OnDeviceGone::ALL {
            let got = of(&format!("set on_device_gone={}", to.label()));
            assert!(
                matches!(got, Ok(Instruction::OnDeviceGone(v)) if v == to),
                "{} became {got:?}",
                to.label()
            );
        }
    }

    /// **`prev_restarts_after` reaches the engine as itself, in milliseconds** — #391. Zero
    /// too, because zero is the value that means cmus's `prev` and is easiest to drop as
    /// "unset". And it is set, not toggled.
    #[test]
    fn prev_restarts_after_is_carried_to_the_engine() {
        use std::time::Duration;
        for ms in [0u64, 2_500, 3_000] {
            let got = of(&format!("set prev_restarts_after={ms}"));
            assert!(
                matches!(got, Ok(Instruction::PrevRestartsAfter(d)) if d == Duration::from_millis(ms)),
                "{ms} became {got:?}"
            );
        }
        assert!(
            of("set which_key_delay=300").is_err(),
            "the instrument: the other setting in milliseconds is still refused"
        );
        assert!(of("toggle prev_restarts_after").is_err());
    }

    /// **`speed +4` reaches the engine as the factor 1.04** — #405, so `gmuse ctl speed +4`
    /// and a view's key mean one thing.
    #[test]
    fn speed_reaches_the_engine_as_a_factor() {
        assert!(matches!(of("speed +4"), Ok(Instruction::Speed(f)) if (f - 1.04).abs() < 1e-12));
        assert!(matches!(of("speed 0"), Ok(Instruction::Speed(f)) if f == 1.0));
    }

    /// **`tempo 128` reaches the engine as a target, and `tempo off` as none** — #407.
    #[test]
    fn tempo_reaches_the_engine_as_a_target() {
        assert!(matches!(of("tempo 128"), Ok(Instruction::Tempo(Some(t))) if t == 128.0));
        assert!(matches!(of("tempo off"), Ok(Instruction::Tempo(None))));
    }

    /// **The strip reaches the engine as linear gains and a knob** — #409: a kill is 0.0, −6
    /// dB is about a half, and `sweep -40` is −0.4.
    #[test]
    fn the_strip_reaches_the_engine_as_numbers_it_can_use() {
        use crate::audio::Band;
        assert!(matches!(of("eq low kill"), Ok(Instruction::Eq(Some(Band::Low), g)) if g == 0.0));
        assert!(
            matches!(of("eq mid -6"), Ok(Instruction::Eq(Some(Band::Mid), g)) if (g - 0.501).abs() < 0.001)
        );
        assert!(matches!(of("eq flat"), Ok(Instruction::Eq(None, g)) if g == 1.0));
        assert!(matches!(of("sweep -40"), Ok(Instruction::Filter(k)) if (k + 0.4).abs() < 1e-6));
    }

    /// **The mixer reaches the engine** — #412: `pfl` as a switch, the routing as itself and
    /// the cue mix as a fraction.
    #[test]
    fn the_mixer_reaches_the_engine() {
        use crate::audio::Routing;
        use gmuse_engine::instruction::Switch;
        assert!(matches!(of("pfl"), Ok(Instruction::Pfl(Switch::Flip))));
        assert!(matches!(of("pfl on"), Ok(Instruction::Pfl(Switch::On))));
        assert!(matches!(of("pfl off"), Ok(Instruction::Pfl(Switch::Off))));
        assert!(matches!(
            of("keylock"),
            Ok(Instruction::KeyLock(Switch::Flip))
        ));
        assert!(matches!(
            of("keylock on"),
            Ok(Instruction::KeyLock(Switch::On))
        ));
        for to in Routing::ALL {
            let got = of(&format!("set routing={}", to.label()));
            assert!(
                matches!(got, Ok(Instruction::Routing(r)) if r == to),
                "{to:?}: {got:?}"
            );
        }
        assert!(matches!(of("set cue_mix=25"), Ok(Instruction::CueMix(m)) if m == 0.25));
        // **1 on 1, the engine's to keep** (#509): set either way, and toggled.
        assert!(matches!(
            of("set sync_bars=false"),
            Ok(Instruction::SyncBars(Switch::Off))
        ));
        assert!(matches!(
            of("set sync_bars=true"),
            Ok(Instruction::SyncBars(Switch::On))
        ));
        assert!(matches!(
            of("toggle sync_bars"),
            Ok(Instruction::SyncBars(Switch::Flip))
        ));
        assert!(matches!(
            of("set sync_on_load=false"),
            Ok(Instruction::SyncOnLoad(Switch::Off))
        ));
        assert!(matches!(
            of("toggle sync_on_load"),
            Ok(Instruction::SyncOnLoad(Switch::Flip))
        ));
        assert!(of("toggle routing").is_err());
        assert!(matches!(of("record"), Ok(Instruction::Record(true))));
        assert!(matches!(of("record stop"), Ok(Instruction::Record(false))));
    }

    /// **The decks reach the engine, and a load does not** — #416. Each verb arrives as the
    /// deck op it names, with the arguments resolved as the player's own verbs resolve
    /// them; a load needs the selection, so the engine refuses it and says what to use.
    #[test]
    fn the_decks_reach_the_engine() {
        use crate::audio::SeekTo;
        use crate::audio::deck::DeckId;
        use gmuse_engine::instruction::{DeckOp, Fader, Switch};
        let deck = |line: &str| match of(line) {
            Ok(Instruction::Deck(d, op)) => (d, op),
            other => panic!("{line}: {other:?}"),
        };
        assert_eq!(deck("deck a play"), (DeckId::A, DeckOp::Play));
        assert_eq!(deck("deck b pause"), (DeckId::B, DeckOp::Pause));
        assert_eq!(deck("deck b toggle"), (DeckId::B, DeckOp::Toggle));
        assert_eq!(deck("deck a cue"), (DeckId::A, DeckOp::Cue));
        assert_eq!(deck("deck a pfl"), (DeckId::A, DeckOp::Pfl(Switch::Flip)));
        assert_eq!(
            deck("deck a pfl off"),
            (DeckId::A, DeckOp::Pfl(Switch::Off))
        );
        assert_eq!(deck("deck b sync"), (DeckId::B, DeckOp::Sync(Switch::Flip)));
        assert_eq!(
            deck("deck b keylock"),
            (DeckId::B, DeckOp::KeyLock(Switch::Flip))
        );
        assert_eq!(
            deck("deck a keylock off"),
            (DeckId::A, DeckOp::KeyLock(Switch::Off))
        );
        assert_eq!(
            deck("deck b jump -8"),
            (
                DeckId::B,
                DeckOp::jump(gmuse_engine::instruction::To::Beats(-8.0))
            )
        );
        assert_eq!(
            deck("deck a ghost"),
            (
                DeckId::A,
                DeckOp::Ghost(gmuse_engine::instruction::Ghost::Switch(Switch::Flip))
            )
        );
        assert_eq!(
            deck("deck b ghost -32"),
            (
                DeckId::B,
                DeckOp::Ghost(gmuse_engine::instruction::Ghost::By(-32.0))
            )
        );
        assert_eq!(
            deck("deck b ghost toggle"),
            (
                DeckId::B,
                DeckOp::Ghost(gmuse_engine::instruction::Ghost::Play(Switch::Flip))
            )
        );
        assert_eq!(
            deck("deck a ghost cue"),
            (
                DeckId::A,
                DeckOp::Ghost(gmuse_engine::instruction::Ghost::Cue)
            )
        );
        assert_eq!(
            deck("deck a ghost 1:00"),
            (
                DeckId::A,
                DeckOp::Ghost(gmuse_engine::instruction::Ghost::At(60.0))
            )
        );
        assert_eq!(deck("deck a trim -3"), (DeckId::A, DeckOp::Trim(-3.0)));
        // The strip's arguments as the player's verbs resolve them, asked of those verbs.
        let Ok(Instruction::Eq(band, kill)) = of("eq mid kill") else {
            panic!()
        };
        assert_eq!(
            deck("deck b eq mid kill"),
            (DeckId::B, DeckOp::Eq(band, kill))
        );
        let Ok(Instruction::Filter(knob)) = of("sweep -40") else {
            panic!()
        };
        assert_eq!(deck("deck a sweep -40"), (DeckId::A, DeckOp::Filter(knob)));
        assert_eq!(
            deck("deck a sync on"),
            (DeckId::A, DeckOp::Sync(Switch::On))
        );
        // The arguments as the player's verbs resolve them, asked of those verbs.
        let Ok(Instruction::Speed(fast)) = of("speed +2") else {
            panic!()
        };
        assert_eq!(deck("deck b speed +2"), (DeckId::B, DeckOp::Speed(fast)));
        let Ok(Instruction::Seek(back)) = of("seek -10") else {
            panic!()
        };
        assert_eq!(
            deck("deck a seek -10"),
            (
                DeckId::A,
                DeckOp::jump(gmuse_engine::instruction::To::Time(back))
            )
        );
        assert!(matches!(back, SeekTo::Relative(_)));
        let Ok(Instruction::Volume(level)) = of("vol 80") else {
            panic!()
        };
        assert_eq!(deck("deck a fader 80"), (DeckId::A, DeckOp::Fader(level)));
        assert!(matches!(level, Fader::To(_)));
        let refused = of("deck a load").expect_err("a load reached the engine");
        assert!(refused.contains("deck.load"), "{refused}");
    }

    /// **`reshuffle` is shuffle on**, which the engine answers with a seed it has not used
    /// — #320. Not a flip: reshuffling with shuffle on must not turn it off.
    #[test]
    fn reshuffle_turns_shuffle_on_rather_than_flipping_it() {
        use gmuse_engine::instruction::{Mode, Switch};
        assert!(matches!(
            of("reshuffle"),
            Ok(Instruction::Mode(Mode::Shuffle, Switch::On))
        ));
    }

    /// **Toggling a setting that is set is refused, not read as the scope** — #318.
    /// The arm after `mode_of` was a catch-all meaning "the other key it admits",
    /// which was `Scope` until there were two.
    #[test]
    fn toggling_on_device_gone_does_not_cycle_the_scope() {
        assert!(
            matches!(of("toggle scope"), Ok(Instruction::Scope(ScopeTo::Cycle))),
            "the instrument: toggling the scope still cycles it"
        );
        assert!(of("toggle on_device_gone").is_err());
    }

    /// **A bare `rate` asks, and must not erase** — found with #324. It shared the
    /// `none` arm, so `gmuse ctl rate` cleared the playing track's rating.
    #[test]
    fn asking_for_a_rating_is_refused_rather_than_clearing_it() {
        // The instrument: the two that do write still reach the engine as themselves.
        assert!(matches!(of("rate 4"), Ok(Instruction::Rate(Some(4)))));
        assert!(matches!(of("rate none"), Ok(Instruction::Rate(None))));
        assert!(of("rate").is_err(), "a question became {:?}", of("rate"));
    }

    /// **`here` is a cursor's word**, and the engine has no cursor (#324). Accepting
    /// it would rate the playing track while the line said otherwise.
    #[test]
    fn rating_here_is_refused_by_the_engine() {
        assert!(of("rate 4 here").is_err());
        assert!(of("rate none here").is_err());
    }
}
