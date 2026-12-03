//! **What a speed costs the player, measured while it plays** — #405.
//!
//! CLAUDE.md's measurement rule: inside a running player, not in a throughput loop, because
//! a decoder that sleeps between packets runs with cold filter tables and costs 3–5× what a
//! loop says. So this plays a real file at real time, through the same decoder and the same
//! resampler as the engine, into the null backend paced at wall-clock speed, and does nothing
//! else. Run it under `/usr/bin/time -l` and divide user+sys by the seconds:
//!
//!     cargo build --release --example what_speed_costs
//!     /usr/bin/time -l target/release/examples/what_speed_costs <file> 1.0  30
//!     /usr/bin/time -l target/release/examples/what_speed_costs <file> 1.04 30
//!
//! At 1.0 a file at the device's rate needs no resampler and one at another rate uses the
//! FFT; at any other speed both use the varispeed sinc. The difference is its cost. A fourth
//! argument, `eq`, engages the channel strip's isolator (#409), which costs nothing untouched;
//! `pfl` puts the player's channel on the cue bus with its fader at half (#412), which is the
//! mixer's busiest path: a cue copy, a fader pass and the combined blend; `rec` records the
//! program bus into the system's temporary directory, writer thread and all.
//!
//! `deck` plays the file on deck A at the speed instead of on the player (#416), and `decks`
//! on both; `held` and `held2` load them and leave them paused. A deck decodes its whole
//! track when it loads, which `time` counts, so a deck's playback costs `deck` less `held`.
//! `decks-eq` is both playing with each deck's strip engaged and a trim off unity (#452),
//! so the strips cost `decks-eq` less `decks`. `decks-lock` is both playing key-locked (#482),
//! so key lock costs `decks-lock` less `decks`. `lock` is the player playing key-locked (#501), so
//! its key lock costs `lock` less the same speed with no mode. `deck-ghost` is one deck playing
//! with its ghost on (#514), so a ghost costs `deck-ghost` less `deck`.
use std::time::{Duration, Instant};

use gmuse::audio::{PlayerConfig, PlayerEvent, PlayerHandle, TrackSource, null};

fn main() {
    let mut args = std::env::args().skip(1);
    let file = args.next().expect("pass a file");
    let speed: f64 = args
        .next()
        .map_or(1.0, |s| s.parse().expect("a speed like 1.04"));
    let seconds: u64 = args.next().map_or(30, |s| s.parse().expect("seconds"));
    // `eq`: with the channel strip's isolator engaged (#409), which is what a mix pays.
    let mode = args.next();
    let engaged = mode.as_deref() == Some("eq");
    let cueing = mode.as_deref() == Some("pfl");
    let recording = mode.as_deref() == Some("rec");
    // On the decks rather than the player: how many, and whether they play.
    let (decks, deck_plays) = match mode.as_deref() {
        Some("deck") | Some("deck-ghost") => (1, true),
        Some("decks") | Some("decks-eq") | Some("decks-lock") => (2, true),
        Some("held") => (1, false),
        Some("held2") => (2, false),
        _ => (0, false),
    };

    let player = PlayerHandle::headless(
        PlayerConfig {
            device: None,
            rate: None,
            resample: Default::default(),
            volume: 1.0,
            on_device_gone: Default::default(),
            recordings: recording.then(|| std::env::temp_dir().join("gmuse-what-it-costs")),
        },
        null::Pace::RealTime,
    )
    .expect("a player with no device");
    player.set_speed(speed);
    if mode.as_deref() == Some("lock") {
        player.set_keylock(true).expect("built with key lock");
    }
    if engaged {
        player.set_band(Some(gmuse::audio::Band::Low), 0.5);
    }
    if cueing {
        player.set_pfl(true);
        player.set_volume(0.9);
    }
    use gmuse::audio::deck::DeckId;
    for deck in &DeckId::ALL[..decks] {
        player
            .load_deck(
                *deck,
                file.clone().into(),
                gmuse::audio::deck::Known::default(),
                false,
            )
            .expect("an idle deck");
        player.set_deck_rate(*deck, speed);
        if mode.as_deref() == Some("decks-lock") {
            player
                .set_deck_keylock(*deck, true)
                .expect("built with key lock");
        }
        if mode.as_deref() == Some("decks-eq") {
            player.set_deck_band(*deck, Some(gmuse::audio::Band::Low), 0.5);
            player.set_deck_trim(*deck, -6.0);
        }
    }
    let mut waiting = decks;
    while waiting > 0 {
        match player.events().recv_timeout(Duration::from_secs(30)) {
            Ok(PlayerEvent::Deck {
                news: gmuse::audio::deck::DeckNews::Loaded { .. },
                ..
            }) => waiting -= 1,
            Ok(PlayerEvent::Deck { news, .. }) => panic!("{news:?}"),
            Ok(_) => {}
            Err(_) => panic!("a deck never loaded"),
        }
    }
    for deck in &DeckId::ALL[..decks] {
        player.deck_play(*deck, deck_plays);
    }
    if mode.as_deref() == Some("deck-ghost") {
        player
            .deck_ghost(DeckId::A, gmuse_engine::instruction::Ghost::At(1.0))
            .expect("a loaded deck");
    }
    if decks == 0 {
        player.load(TrackSource {
            path: file.clone().into(),
            gain: 1.0,
            speed: None,
        });
        player.play();
    }
    if recording {
        player.record();
    }

    let until = Instant::now() + Duration::from_secs(seconds);
    while Instant::now() < until {
        if let Ok(PlayerEvent::NeedNext) = player.events().recv_timeout(Duration::from_millis(200))
        {
            player.set_next(None);
        }
    }
    if recording {
        player.stop_recording();
        while let Ok(event) = player.events().recv_timeout(Duration::from_secs(2)) {
            if let PlayerEvent::Recorder(news) = event {
                println!("{}", news.said());
                if !matches!(news, gmuse::audio::record::Recorder::Started { .. }) {
                    break;
                }
            }
        }
    }
    println!(
        "{file}: {seconds}s at {speed}x, device {} Hz, position {:.1}s, deck a at {:?}, {} underrun(s)",
        player.device_rate(),
        player.position().as_secs_f64(),
        player.deck_position(DeckId::A),
        player.underruns()
    );
}
