//! **What a knob is set to now, as this view knows it** — #422.
//!
//! The other half of [`cmd::param`](crate::cmd::param): that module says what a knob can be,
//! this says what it is. A view's own settings are read from the view; the engine's are read
//! from what the engine last said (#419), so a picker opened on routing marks the routing
//! the mixer has rather than the one this view last asked for.

use crate::cmd::SettingKey;
use crate::cmd::param::{DeckKnob, Knob, Reading};

use super::{Context, Ui};

/// What `knob` is set to, or `None` where this view cannot know — the resampler's quality
/// is fixed when a stream opens and nothing reports it back, and a test double reports no
/// mixing.
pub(super) fn now(ui: &Ui, ctx: &Context<'_>, knob: Knob) -> Option<Reading> {
    let on = |b: bool| Some(Reading::Switch(b));
    let ms = |d: std::time::Duration| Some(Reading::Number(d.as_millis() as f64));
    let mixing = || ctx.player.and_then(|p| p.mixing());
    let percent = |x: f64| Reading::Number((x * 1000.0).round() / 10.0);
    match knob {
        Knob::Setting(key) => match key {
            SettingKey::Scope => Some(Reading::Choice(ui.playback.scope.label())),
            SettingKey::Shuffle => on(ui.playback.shuffle),
            SettingKey::Repeat => on(ui.playback.repeat),
            SettingKey::RepeatCurrent => on(ui.playback.repeat_current),
            SettingKey::Continue => on(ui.continue_playing),
            SettingKey::SmartArtistSort => on(ui.smart_artist_sort),
            SettingKey::AlbumHeaders => on(ui.album_headers),
            SettingKey::RelativeNumbers => on(ui.relative_numbers),
            SettingKey::ReplayGain => Some(Reading::Choice(ui.replaygain.label())),
            SettingKey::WhichKeyDelay => ms(ui.which_key_delay),
            SettingKey::PrevRestartsAfter => ms(ui.prev_restarts_after),
            SettingKey::Routing => mixing().map(|m| Reading::Choice(m.routing.label())),
            SettingKey::CueMix => {
                mixing().map(|m| Reading::Number((m.cue_mix * 100.0).round().into()))
            }
            SettingKey::SyncBars => mixing().map(|m| Reading::Switch(m.sync_bars)),
            SettingKey::SyncOnLoad => mixing().map(|m| Reading::Switch(m.sync_on_load)),
            SettingKey::ResampleQuality | SettingKey::OnDeviceGone => None,
        },
        Knob::Volume => ctx.player.map(|p| percent(f64::from(p.volume()))),
        Knob::Speed => mixing().map(|m| percent(m.speed - 1.0)),
        Knob::Tempo => mixing().map(|m| m.tempo.map_or(Reading::Off, Reading::Number)),
        Knob::Eq(band) => mixing().map(|m| band_db(&m.eq, band)),
        Knob::Filter => mixing().map(|m| percent(f64::from(m.filter))),
        Knob::Pfl => mixing().map(|m| Reading::Switch(m.pfl)),
        Knob::KeyLock => mixing().map(|m| Reading::Switch(m.keylock)),
        Knob::Deck(deck, k) => mixing().and_then(|m| {
            let d = m.decks[deck.index()];
            Some(match k {
                DeckKnob::Speed => percent(d.rate - 1.0),
                DeckKnob::Fader => percent(f64::from(d.fader)),
                DeckKnob::Pfl => Reading::Switch(d.pfl),
                DeckKnob::Sync => Reading::Switch(d.sync),
                DeckKnob::KeyLock => Reading::Switch(d.keylock),
                // **One of the picker's lengths, or the number** (#538): `:phrase 12` is a
                // length the picker does not offer and still the deck's.
                DeckKnob::Phrase => match d.phrase {
                    4 => Reading::Choice("4"),
                    8 => Reading::Choice("8"),
                    16 => Reading::Choice("16"),
                    32 => Reading::Choice("32"),
                    other => Reading::Number(f64::from(other)),
                },
                DeckKnob::Position => match (d.at, d.length) {
                    (Some(at), Some(length)) if length > 0.0 => {
                        Reading::Number((at / length * 1000.0).round() / 10.0)
                    }
                    _ => return None,
                },
                DeckKnob::Trim => Reading::Number((f64::from(d.trim) * 10.0).round() / 10.0),
                DeckKnob::Eq(band) => band_db(&d.eq, band),
                DeckKnob::Filter => percent(f64::from(d.filter)),
            })
        }),
    }
}

/// **A band of a strip, as where its knob is** — the player's or a deck's (#458): −100 the
/// kill, 0 flat, +100 the most boost — and drawn so (#503).
fn band_db(eq: &crate::audio::mixing::Eq, band: crate::audio::Band) -> Reading {
    let gain = match band {
        crate::audio::Band::Low => eq.low,
        crate::audio::Band::Mid => eq.mid,
        crate::audio::Band::High => eq.high,
    };
    Reading::Number(crate::cmd::param::taper::position(gain))
}
