//! **Playback over the socket** — #219, I11.
//!
//! The second implementor of [`Transport`], and the reason that trait exists.
//! With this the TUI needs no audio device of its own: it asks the engine and
//! renders what comes back, which is what I11 requires of every view.
//!
//! ## A cache, because §7.8 forbids asking
//!
//! `Transport::state` and `position` are synchronous reads, and the wire has no
//! synchronous read of them — by design. §7.8: the engine "never emits a steady
//! position stream", only an event when the state, rate or position changes
//! discontinuously, and "clients extrapolate position locally and redraw on
//! their own timer".
//!
//! So this holds the last `playback` event and extrapolates between them. A
//! reader thread keeps the cache fresh; nothing blocks a redraw on a round trip.
//!
//! ## The clock, and what is honestly approximated
//!
//! §7.9 wants `offset = engine_now_ns − client_monotonic_at_receive`, refined
//! with `time.now`, and is explicit that the two clocks share no epoch. What
//! this does instead is simpler and slightly worse: it stamps each event with a
//! local `Instant` on arrival and extrapolates from that.
//!
//! The error is one-way socket latency — microseconds on a unix socket, per
//! §7.9's own note — against a position redrawn a few times a second. What it
//! avoids is a clock estimate that drifts silently when the offset is stale. If
//! a deck ever needs beat-accurate display, §7.9's offset is the upgrade and
//! `engine_now_ns` is already in the handshake.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use gmuse_client::Client;
use gmuse_proto::Topic;

use crate::audio::{SeekTo, State};
use crate::model::id::Id;
use crate::model::spine::Recording;
use crate::ui::transport::{Accepted, Loading, Notice, Transport};

/// The last thing the engine said about playback, and when it said it.
#[derive(Debug, Clone)]
struct Heard {
    state: State,
    /// Frames at the moment the event was published.
    pos_frames: u64,
    sample_rate: u32,
    /// **Who chose it does not matter, only that the engine says so.** This is
    /// how an attached view learns about a gapless join it did not ask for, and
    /// about another view's keypress.
    recording: Option<Id<Recording>>,
    /// **How fast the position is moving, as a multiple of real time** — #212, I13.
    ///
    /// One while a stream is running and **zero when the device has gone**: the render
    /// step has stopped, so the engine's position is frozen. Without this a remote view
    /// took that frozen position, reset its own clock and advanced forever while nothing
    /// played — which is the failure I13 is about, on the one hardware event #212 calls
    /// the likeliest in this design.
    ///
    /// It is also where varispeed arrives when there is any, which is why the field was
    /// already on the payload as a constant.
    rate: f64,
    /// When this arrived here, for extrapolating forward.
    at: Instant,
    /// **The fader position, from `params` and the snapshot** — #366.
    ///
    /// Not a transport fact, so no `playback` event touches it; it was the constant 1.0
    /// until the engine had a producer for it, which is why the label said 100%.
    fader: f32,
    /// **Every other knob, and when it arrived** — #419, from `params` and the snapshot.
    /// `None` until the engine has said, which an engine too old to say never will.
    mixing: Option<(crate::audio::mixing::Mixing, Instant)>,
    /// **The last meters, and when** — #426. Stale is silence: the engine says silence once
    /// and then nothing, and a dropped subscription says nothing at all.
    meters: Option<(crate::audio::meter::Meters, Instant)>,
    /// **The engine's CPU figure** — #486, as it last said it.
    load: Option<crate::audio::Load>,
    /// **Each deck's overview, and the length it was asked for at** — #426. From the news when
    /// a deck loads, or asked for once when the mixing says a deck holds a track of a length
    /// this has not asked about: a view that attached after the load has had no news.
    overviews: [Option<(Option<crate::audio::deck::Overview>, f64)>; 2],
    /// **Each deck's detail, and the length it was asked for at** — #468, asked once a load.
    details: [Option<(Option<crate::audio::deck::Overview>, f64)>; 2],
    /// **The last window of peaks asked for, by what it was asked with** — #545: the deck, the
    /// window, the width and the track's length. The editor redraws every frame; it asks
    /// again only when what it shows changes.
    peaks: Option<(PeaksAsked, Option<crate::audio::deck::Overview>)>,
}

/// What a window of peaks was asked with — #545.
#[derive(Debug, Clone, Copy, PartialEq)]
struct PeaksAsked {
    deck: usize,
    from: f64,
    to: f64,
    width: usize,
    length: f64,
}

impl Default for Heard {
    fn default() -> Self {
        Self {
            state: State::Stopped,
            pos_frames: 0,
            sample_rate: 48_000,
            recording: None,
            rate: 1.0,
            at: Instant::now(),
            fader: 1.0,
            mixing: None,
            meters: None,
            load: None,
            overviews: [None, None],
            details: [None, None],
            peaks: None,
        }
    }
}

/// Playback, asked for over the socket.
pub struct Remote {
    client: Arc<Client>,
    heard: Arc<Mutex<Heard>>,
    /// Set by the reader on its way out, so its ending is visible from here.
    gone: Arc<std::sync::atomic::AtomicBool>,
    /// What the `engine` topic said, until a view takes it — #319.
    notices: Arc<Mutex<Vec<Notice>>>,
    /// Kept so the reader stops when this does.
    _reader: Arc<ReaderStop>,
}

struct ReaderStop(Arc<std::sync::atomic::AtomicBool>);

impl Drop for ReaderStop {
    fn drop(&mut self) {
        self.0.store(true, std::sync::atomic::Ordering::Release);
    }
}

/// **An `engine` body, as a notice a view shows** — #319.
///
/// Only `device_gone` (#318) is one. The topic also carries `{"stopping": true}` when the engine
/// is asked to shut down, and that is **deliberately not** a notice: the reader sees the socket
/// close a moment later, `engine_gone` goes true, and the status line already says so in the
/// one place it is always said. Two messages for one event would be the second one too many.
fn notice_of(body: &serde_json::Value) -> Option<Notice> {
    // **The recorder's news** — #412, already a sentence.
    if let Some(said) = body["recorder"].as_str() {
        return Some(Notice::Recorder(said.to_string()));
    }
    // **A deck's news** — #416: loaded, failed or refused, said as one line.
    if let Some(deck) = body["deck"].as_str() {
        let said = if let Some(path) = body["loaded"].as_str() {
            format!("deck {deck} loaded {path}")
        } else if let Some(path) = body["failed"].as_str() {
            format!(
                "deck {deck} could not load {path}: {}",
                body["why"].as_str().unwrap_or("no reason given")
            )
        } else {
            body["refused"].as_str()?.to_string()
        };
        return Some(Notice::Deck(said));
    }
    // **A refused mode** (#453), the player's key lock (#501), or a focus (#516): already a
    // sentence.
    if (body["mode"].is_string() || body["keylock"].is_boolean() || body["focus"].is_string())
        && let Some(why) = body["refused"].as_str()
    {
        return Some(Notice::Deck(why.to_string()));
    }
    let left = body["device_gone"].as_str()?;
    Some(Notice::DeviceGone {
        left: left.to_string(),
        paused: body["paused"].as_bool().unwrap_or(false),
    })
}

/// Take a `playback` body into the cache.
///
/// **One function for the event and for the snapshot** — #248. They carry the same
/// fields by design, and two readers of one shape is how a seeded view comes to
/// disagree with the stream that then updates it. `at_ns` is the only field the
/// snapshot omits, and this never used it: §7.8 lets a client extrapolate from its
/// own clock, so arrival is the instant that matters here.
fn absorb(held: &mut Heard, body: &serde_json::Value) {
    if let Some(state) = body["state"].as_str() {
        held.state = match state {
            "playing" => State::Playing,
            "paused" => State::Paused,
            _ => State::Stopped,
        };
    }
    // **Absent is not zero.** A `playback` event before any stream has published a
    // mapping carries `null`, and taking that as frame 0 would jerk a playhead back
    // to the start of the track.
    if let Some(frames) = body["pos_frames"].as_u64() {
        held.pos_frames = frames;
    }
    if let Some(rate) = body["sample_rate"].as_u64() {
        held.sample_rate = (rate as u32).max(1);
    }
    // **Absent means one, not zero.** An engine that predates the field is running a
    // stream; defaulting to zero would freeze a playhead that is moving.
    held.rate = body["rate"].as_f64().unwrap_or(1.0);
    // **Set on every event, `null` included.** Absent is not "unchanged" here the way
    // `pos_frames` is: a stop publishes no recording, and keeping the last one would
    // leave a view drawing a track as current after playback had ended.
    held.recording = body["recording"]
        .as_str()
        .and_then(|s| s.parse::<uuid::Uuid>().ok())
        .map(Id::from_uuid);
    held.at = Instant::now();
}

/// Take a `params` body into the cache — #366.
///
/// **Absent is unchanged.** `params` carries whichever parameters moved, and the snapshot
/// is a `playback` body with `fader` beside it; neither absence means unity.
fn absorb_params(held: &mut Heard, body: &serde_json::Value) {
    if let Some(fader) = body["fader"].as_f64() {
        held.fader = fader as f32;
    }
    if let Ok(mixing) = serde_json::from_value(body["mixer"].clone()) {
        held.mixing = Some((mixing, Instant::now()));
    }
}

impl Remote {
    /// Subscribe to `playback`, ask what is playing, and keep the cache fresh.
    pub fn attach(client: Arc<Client>) -> Result<Self, gmuse_client::ClientError> {
        // **`engine` too, for what the engine says rather than what it is doing** — #319.
        // **`params` for the fader** — #366.
        client.subscribe(&[Topic::Playback, Topic::Engine, Topic::Params])?;

        let mut seed = Heard {
            sample_rate: client.hello().sample_rate.max(1),
            ..Heard::default()
        };
        // **Asked, because the stream will not say** — #248, #243.
        //
        // The `playback` topic carries discontinuities and §7.8 forbids a steady
        // position stream, so a view that attached between two of them believed
        // nothing was playing until the next track change — which mid-album is the
        // length of a track. `gp` had no target and the status line said stopped over
        // audible music.
        //
        // **After `subscribe`, and the order is load-bearing.** An event that lands
        // between the two is newer than this snapshot and overwrites it on arrival.
        // Seeding first and subscribing second is the version that drops an event.
        //
        // A refusal is not fatal: an engine too old to answer is one this view can
        // still drive, and it degrades to the behaviour that prompted the issue
        // rather than to no view at all.
        if let Ok(now) = client.call(gmuse_proto::method::PLAYBACK_GET, None) {
            absorb(&mut seed, &now);
            absorb_params(&mut seed, &now);
        }

        let heard = Arc::new(Mutex::new(seed));
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let gone = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let notices = Arc::new(Mutex::new(Vec::new()));

        {
            let heard = Arc::clone(&heard);
            let said = Arc::clone(&notices);
            let client = Arc::clone(&client);
            let stopping = Arc::clone(&stop);
            let went = Arc::clone(&gone);
            std::thread::Builder::new()
                .name("gmuse-tui-playback".into())
                .spawn(move || {
                    while !stopping.load(std::sync::atomic::Ordering::Acquire) {
                        // **`Closed` ends this thread; a timeout does not** — #264. Both
                        // used to be `Err` and both used to `continue`, and a closed
                        // channel answers instantly, so the loop became a spin at 100%
                        // of a core the moment the engine went away. There is no event
                        // coming and no timeout left to wait out.
                        match client.next_event(Duration::from_millis(250)) {
                            Ok(event) => match event.topic {
                                Topic::Playback => {
                                    let mut held = heard.lock().expect("heard");
                                    absorb(&mut held, &event.body);
                                }
                                Topic::Params => {
                                    let mut held = heard.lock().expect("heard");
                                    absorb_params(&mut held, &event.body);
                                }
                                Topic::Meters => {
                                    if let Ok(meters) =
                                        serde_json::from_value(event.body["meters"].clone())
                                    {
                                        heard.lock().expect("heard").meters =
                                            Some((meters, Instant::now()));
                                    }
                                }
                                Topic::Engine => {
                                    if let Ok(load) =
                                        serde_json::from_value(event.body["load"].clone())
                                    {
                                        heard.lock().expect("heard").load = Some(load);
                                    }
                                    // A deck's overview comes with its news, once a load.
                                    if let (Some(deck), Some(bins), Some(length)) = (
                                        event.body["deck"]
                                            .as_str()
                                            .and_then(crate::audio::deck::DeckId::parse),
                                        event.body["overview"].as_array(),
                                        event.body["duration"].as_f64(),
                                    ) {
                                        let glance: crate::audio::deck::Overview = bins
                                            .iter()
                                            .map(|b| b.as_u64().unwrap_or(0) as u8)
                                            .collect();
                                        heard.lock().expect("heard").overviews[deck.index()] =
                                            Some((Some(glance), length));
                                    }
                                    if let Some(notice) = notice_of(&event.body) {
                                        said.lock().expect("notices").push(notice);
                                    }
                                }
                                _ => {}
                            },
                            Err(gmuse_client::ClientError::Closed) => break,
                            Err(_) => continue,
                        }
                    }
                    went.store(true, std::sync::atomic::Ordering::Release);
                })
                .ok();
        }

        Ok(Self {
            client,
            heard,
            gone,
            notices,
            _reader: Arc::new(ReaderStop(stop)),
        })
    }

    /// The connection, for the calls that are not transport.
    ///
    /// `library.scan` is the one that needs it today: a rescan is a write, so
    /// I15 sends it over the socket rather than letting an attached view fold
    /// and append beside the engine.
    pub fn client(&self) -> &Arc<Client> {
        &self.client
    }

    /// What the engine's device is running at, for the audit line.
    ///
    /// From the handshake until the first `playback` event says otherwise — a
    /// rate change is a discontinuity §7.8 publishes, so this follows it.
    pub fn device_rate(&self) -> u32 {
        self.heard.lock().expect("heard").sample_rate
    }

    /// Send a command through the one textual command language (§7.12).
    ///
    /// **Fire and forget.** §7.4's acknowledgement semantics say a result means
    /// *accepted*, not *executed* — whether it sounded arrives as a `playback`
    /// event. So a view that waited here would be waiting for the wrong thing,
    /// and waiting at all would put a socket round trip inside a keypress.
    /// Send one transport verb.
    ///
    /// **A notification, like `line`.** Transport is the one surface where a reply would be
    /// worth less than the latency: what the stream is doing arrives on the `playback` topic
    /// either way, and §7.8 is what a view draws from.
    fn transport(&self, verb: gmuse_proto::request::Transport) {
        let _ = self.client.notify(
            gmuse_proto::request::method::PLAYER_TRANSPORT,
            Some(serde_json::json!({ "verb": verb })),
        );
    }

    fn line(&self, line: &str) {
        let _ = self.client.notify(
            gmuse_proto::request::method::EXEC_LINE,
            Some(serde_json::json!({ "line": line })),
        );
    }
}

impl Remote {
    /// **Where the sound is now, from what the engine last said** — #212, §7.8.
    ///
    /// Its own function so the arithmetic can be tested without a socket: it is the
    /// part that was wrong, and a connection adds nothing to the question.
    fn extrapolated(held: &Heard) -> Duration {
        let played = Duration::from_secs_f64(held.pos_frames as f64 / f64::from(held.sample_rate));
        match held.state {
            // The engine said where it was and when; between events the clock is what
            // moves — **times the rate**, which is zero when the device has gone.
            State::Playing => played + held.at.elapsed().mul_f64(held.rate),
            State::Paused | State::Stopped => played,
        }
    }
}

impl Transport for Remote {
    /// The reader sets this on its way out, and it only ever leaves for one
    /// reason: `next_event` reported `Closed`.
    ///
    /// **Here to make #264 checkable** as much as to be displayed. The fix was a
    /// loop that ends, and "the loop ends" is not observable from outside a
    /// thread that owns nothing the caller can see — so the evidence would have
    /// been a sentence in a comment, which §13 calls the fourth way to be green
    /// and wrong. A test kills a real engine and waits for this.
    fn engine_gone(&self) -> bool {
        self.gone.load(std::sync::atomic::Ordering::Acquire)
    }

    fn notices(&self) -> Vec<Notice> {
        std::mem::take(&mut *self.notices.lock().expect("notices"))
    }

    fn state(&self) -> State {
        self.heard.lock().expect("heard").state
    }

    fn position(&self) -> Duration {
        Self::extrapolated(&self.heard.lock().expect("heard"))
    }

    /// **Resume, which is `pause` when paused** — #225.
    ///
    /// `play` is not on the wire and that is deliberate: it starts the *selected*
    /// track, so it needs a cursor. Resuming is `pause`, which toggles — so this
    /// has to know the run state, and it does, from the event stream.
    ///
    /// **Three verbs, none resolved here** — #225, D-8.
    ///
    /// All three used to send the text `pause`, which the engine reads as a toggle: so
    /// `pause()` on a paused player *started* it, and `play()` compensated by reading the
    /// snapshot and deciding — the race D-8 forbids, because two presses arriving faster
    /// than the refresh both read `paused` and both send the same thing.
    ///
    /// `player.transport` carries the verb and the engine resolves it, where the run flag
    /// lives.
    fn play(&self) {
        self.transport(gmuse_proto::request::Transport::Play);
    }

    fn pause(&self) {
        self.transport(gmuse_proto::request::Transport::Pause);
    }

    fn toggle(&self) {
        self.transport(gmuse_proto::request::Transport::Toggle);
    }

    fn cue(&self) {
        self.transport(gmuse_proto::request::Transport::Cue);
    }

    fn cue_preview(&self) {
        self.transport(gmuse_proto::request::Transport::CuePreview);
    }

    /// **The recording crosses and the path does not** — I17.
    ///
    /// `what.source` is ignored on purpose: a locator is a property of one
    /// device's copy, and the engine resolves the recording through its own
    /// projection, which is the copy *it* can open. On the same machine that is
    /// the same file; the point is that nothing here assumes it.
    ///
    /// A store file the library has no row for cannot be named, so it cannot be
    /// played by an attached view. That is reported rather than swallowed.
    fn load(&self, what: Loading) -> Accepted {
        let Some(recording) = what.recording else {
            return Accepted::NotNamed;
        };
        let _ = self.client.notify(
            gmuse_proto::request::method::PLAYER_LOAD,
            Some(serde_json::json!({
                "recording": recording.to_string(),
                "view": what.view,
                "playlist": what.playlist.map(|rows| {
                    rows.iter().map(ToString::to_string).collect::<Vec<_>>()
                }),
            })),
        );
        Accepted::Yes
    }

    /// **The engine picks, because it owns the queue and the pool** — #232, #233.
    ///
    /// `prev` works too, and used to be refused: `next::prev` walks the pool
    /// backwards and never reads the queue, so "the previous row in the pool's
    /// order" is what it always meant in a view and is now what it means here.
    fn skip(&self, forward: bool) -> bool {
        self.line(if forward { "next" } else { "prev" });
        true
    }

    fn playing(&self) -> Option<Id<Recording>> {
        self.heard.lock().expect("heard").recording
    }

    /// The engine was here first and stays after. That is what attaching means.
    fn outlives_this_view(&self) -> bool {
        true
    }

    /// **Typed, because `as_secs()` threw the fraction away** — #265.
    ///
    /// This built a `seek 12` and sent it down the text line. `SeekTo::Absolute`
    /// carries a `Duration` and `as_secs()` truncates, so an attached view's seek
    /// landed up to a second early — reachable from a session restore, which
    /// seeks to `saved.position_secs` and would resume before where it left off.
    ///
    /// The text language was never the limit: `cmd::parse::clock` reads each
    /// `:`-separated part as `f64`, so `seek 12.5` already parsed. It was the
    /// formatter. Sending the number instead of a sentence removes the question.
    /// **As a line**, the way `next` and `prev` go (#405): the engine's `speed` is the
    /// command `gmuse ctl speed +4` sends too, so a view and a shell cannot mean two things.
    fn set_speed(&self, speed: f64) {
        self.line(&format!("speed {}", (speed - 1.0) * 100.0));
    }

    /// **As lines**, like `speed` (#409): the engine's `eq` and `sweep` are what `gmuse ctl`
    /// sends too. The gain goes back to dB for the line; a kill is its own word.
    fn set_band(&self, band: Option<crate::audio::Band>, gain: f32) {
        let level = if gain <= 0.0 {
            "kill".to_string()
        } else {
            format!("{}", 20.0 * gain.log10())
        };
        self.line(&format!("eq {} {level}", band.map_or("all", |b| b.label())));
    }

    fn set_filter(&self, knob: f32) {
        self.line(&format!("sweep {}", knob * 100.0));
    }

    /// **The engine's decks, as lines** — #416, what `gmuse ctl deck a play` sends too.
    fn deck(
        &self,
        deck: crate::audio::deck::DeckId,
        verb: crate::cmd::DeckVerb,
    ) -> Result<(), String> {
        // A refusal comes back on `engine`, as a load's does.
        self.line(&crate::cmd::parse::format(&crate::cmd::Command::Deck(
            deck, verb,
        )));
        Ok(())
    }

    /// **By recording, as `player.load` is** — #416. Sent without waiting, so a refusal
    /// comes back as the engine's news: the control thread's, and the socket handler's for a
    /// recording this device holds no copy of (#680).
    fn load_deck(
        &self,
        deck: crate::audio::deck::DeckId,
        what: Loading,
        force: bool,
    ) -> Result<(), String> {
        let Some(recording) = what.recording else {
            return Err(
                "that file is not in the library yet, so an attached view cannot \
                        ask for it — `:import`"
                    .to_string(),
            );
        };
        let _ = self.client.notify(
            gmuse_proto::request::method::DECK_LOAD,
            Some(serde_json::json!({
                "deck": deck.label(),
                "recording": recording.to_string(),
                "force": force,
            })),
        );
        Ok(())
    }

    /// The engine's recorder — #412. Where the file goes is the engine's to know.
    fn record(&self, on: bool) {
        self.line(if on { "record" } else { "record stop" });
    }

    /// **The engine's mode** — #453. A refusal comes back on `engine`.
    fn enter(&self, mode: crate::audio::Mode) -> Result<(), String> {
        self.line(mode.label());
        Ok(())
    }

    /// The engine's other deck, once — #523. A refusal comes back as news.
    fn deck_other(&self, verb: crate::cmd::DeckVerb) -> Result<(), String> {
        self.line(&crate::cmd::parse::format(&crate::cmd::Command::OtherDeck(
            verb,
        )));
        Ok(())
    }

    /// The engine's focused deck — #517. A refusal comes back as news.
    fn deck_focused(&self, verb: crate::cmd::DeckVerb) -> Result<(), String> {
        self.line(&crate::cmd::parse::format(
            &crate::cmd::Command::FocusedDeck(verb),
        ));
        Ok(())
    }

    /// The engine's links — #677, spelled as the line spells them.
    fn link(
        &self,
        knob: Option<crate::audio::mixing::Linked>,
        to: gmuse_engine::instruction::Switch,
    ) -> Result<(), String> {
        use gmuse_engine::instruction::Switch;
        let to = match to {
            Switch::On => Some(true),
            Switch::Off => Some(false),
            Switch::Flip => None,
        };
        if knob.is_none() && to.is_none() {
            return Err("link every knob on or off".into());
        }
        self.line(&crate::cmd::parse::format(&crate::cmd::Command::Link(
            knob, to,
        )));
        Ok(())
    }

    /// The engine's focus — #516. A refusal comes back as news.
    fn focus(&self, to: gmuse_engine::instruction::FocusTo) -> Result<(), String> {
        self.line(&crate::cmd::parse::format(&crate::cmd::Command::Focus(to)));
        Ok(())
    }

    /// The engine's player, so the engine's `keylock` — #501. A refusal comes back as news.
    fn set_keylock(&self, to: Option<bool>) -> Result<(), String> {
        self.line(match to {
            None => "keylock",
            Some(true) => "keylock on",
            Some(false) => "keylock off",
        });
        Ok(())
    }

    /// The engine's mixer, so the engine's `pfl` — #412.
    fn set_pfl(&self, to: Option<bool>) {
        self.line(match to {
            None => "pfl",
            Some(true) => "pfl on",
            Some(false) => "pfl off",
        });
    }

    /// The engine owns the queue, so it brings each track to the target (#407).
    fn set_tempo(&self, target: Option<f64>) -> bool {
        self.line(&match target {
            Some(t) => format!("tempo {t}"),
            None => "tempo off".to_string(),
        });
        true
    }

    fn seek(&self, to: SeekTo) {
        let to = match to {
            SeekTo::Absolute(d) => gmuse_proto::request::Seek::Absolute(d.as_secs_f64()),
            SeekTo::Relative(secs) => gmuse_proto::request::Seek::Relative(secs),
        };
        let _ = self.client.notify(
            gmuse_proto::request::method::PLAYER_SEEK,
            Some(serde_json::json!({ "to": to })),
        );
    }

    /// **What the engine last said on `params`** — #366.
    ///
    /// This was the constant 1.0, on the reasoning that it was "not wrong about anything
    /// a view acts on". It was: `vol -5%` added to it, so every step sent `vol 95`, and
    /// the label drew it, so it said 100% throughout.
    fn volume(&self) -> f32 {
        self.heard.lock().expect("heard").fader
    }

    /// **The last meters, or silence once they are a quarter-second old** — #426.
    fn meters(&self) -> Option<crate::audio::meter::Meters> {
        let held = self.heard.lock().expect("heard");
        Some(match held.meters {
            Some((meters, at)) if at.elapsed() < Duration::from_millis(250) => meters,
            _ => crate::audio::meter::Meters::default(),
        })
    }

    /// **From the news, or asked for once a load** — keyed by the deck's length, because the
    /// mixing says what is on a deck and a different length is a different track.
    fn deck_overview(
        &self,
        deck: crate::audio::deck::DeckId,
    ) -> Option<crate::audio::deck::Overview> {
        let length = self.mixing()?.decks[deck.index()].length?;
        if let Some((held, at)) = &self.heard.lock().expect("heard").overviews[deck.index()]
            && (*at - length).abs() < 0.01
        {
            return held.clone();
        }
        let asked = self
            .client
            .call(
                gmuse_proto::request::method::DECK_OVERVIEW,
                Some(serde_json::json!({ "deck": deck.label() })),
            )
            .ok()
            .and_then(|r| {
                r["overview"].as_array().map(|bins| {
                    bins.iter()
                        .map(|b| b.as_u64().unwrap_or(0) as u8)
                        .collect::<crate::audio::deck::Overview>()
                })
            });
        // **An answer of none is not kept** (#495): a deck with a length holds a track, and every
        // track has an overview, so none is the engine not having it yet — asked again next frame
        // rather than remembered for this track.
        if asked.is_some() {
            self.heard.lock().expect("heard").overviews[deck.index()] =
                Some((asked.clone(), length));
        }
        asked
    }

    /// **Asked once a load** (#468), as the overview is: the length it was asked at says
    /// whether the deck still holds that track.
    /// **A window of peaks, asked of the engine** — #545, and kept until something else is
    /// asked: the deck editor asks every frame for the page it shows.
    fn deck_peaks(
        &self,
        deck: crate::audio::deck::DeckId,
        from: f64,
        to: f64,
        width: usize,
    ) -> Option<crate::audio::deck::Overview> {
        let length = self.mixing()?.decks[deck.index()].length?;
        let asking = PeaksAsked {
            deck: deck.index(),
            from,
            to,
            width,
            length,
        };
        if let Some((asked, held)) = &self.heard.lock().expect("heard").peaks
            && *asked == asking
        {
            return held.clone();
        }
        let got = self
            .client
            .call(
                gmuse_proto::request::method::DECK_OVERVIEW,
                Some(serde_json::json!({
                    "deck": deck.label(), "from": from, "to": to, "width": width,
                })),
            )
            .ok()
            .and_then(|r| {
                r["overview"].as_array().map(|bins| {
                    bins.iter()
                        .map(|b| b.as_u64().unwrap_or(0) as u8)
                        .collect::<crate::audio::deck::Overview>()
                })
            });
        self.heard.lock().expect("heard").peaks = Some((asking, got.clone()));
        got
    }

    fn deck_detail(
        &self,
        deck: crate::audio::deck::DeckId,
    ) -> Option<crate::audio::deck::Overview> {
        let length = self.mixing()?.decks[deck.index()].length?;
        if let Some((held, at)) = &self.heard.lock().expect("heard").details[deck.index()]
            && (*at - length).abs() < 0.01
        {
            return held.clone();
        }
        let asked = self
            .client
            .call(
                gmuse_proto::request::method::DECK_OVERVIEW,
                Some(serde_json::json!({ "deck": deck.label(), "detail": true })),
            )
            .ok()
            .and_then(|r| {
                r["overview"].as_array().map(|bins| {
                    bins.iter()
                        .map(|b| b.as_u64().unwrap_or(0) as u8)
                        .collect::<crate::audio::deck::Overview>()
                })
            });
        // Not kept when none, as the overview is not (#495).
        if asked.is_some() {
            self.heard.lock().expect("heard").details[deck.index()] = Some((asked.clone(), length));
        }
        asked
    }

    fn want_meters(&self, on: bool) {
        let topics = [Topic::Meters];
        let _ = if on {
            self.client.subscribe(&topics)
        } else {
            self.client.unsubscribe(&topics)
        };
    }

    /// **The last mixing the engine said, moved on to now** — #419.
    fn mixing(&self) -> Option<crate::audio::mixing::Mixing> {
        let held = self.heard.lock().expect("heard");
        held.mixing
            .as_ref()
            .map(|(mixing, at)| mixing.advanced(at.elapsed()))
    }

    fn set_volume(&self, position: f32) {
        self.line(&format!("vol {}", (position * 100.0).round() as i32));
    }

    /// **A step goes as a step, and the engine adds it** — #366, D-8.
    ///
    /// `vol -5` is relative in the command language, and the engine resolves it against
    /// the fader it owns (`Fader::By`). Computing the target here would add to a cache
    /// that is a round trip behind.
    fn step_volume(&self, by: f32) {
        self.line(&format!("vol {:+}", by * 100.0));
    }

    /// **The engine's count**, from its CPU figure (#486): it used to be 0 here, so an
    /// attached view never said the engine had run dry.
    fn underruns(&self) -> u32 {
        let held = self.heard.lock().expect("heard");
        held.load
            .map_or(0, |l| u32::try_from(l.underruns).unwrap_or(u32::MAX))
    }

    fn cpu_load(&self) -> Option<crate::audio::Load> {
        self.heard.lock().expect("heard").load
    }

    fn last_short_frames(&self) -> u32 {
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// **Only `device_gone` is a notice** — #319. A shutdown is said by the socket closing,
    /// and a body of anything else is not news for the status line.
    #[test]
    fn only_a_departed_device_is_a_notice() {
        assert_eq!(
            notice_of(&serde_json::json!({ "device_gone": "AirPods", "paused": true })),
            Some(Notice::DeviceGone {
                left: "AirPods".into(),
                paused: true
            })
        );
        assert_eq!(
            notice_of(&serde_json::json!({ "device_gone": "AirPods" })),
            Some(Notice::DeviceGone {
                left: "AirPods".into(),
                paused: false
            }),
            "a missing `paused` claims no pause"
        );
        assert_eq!(
            notice_of(&serde_json::json!({ "stopping": true, "reason": "engine.shutdown" })),
            None
        );
        assert_eq!(notice_of(&serde_json::json!({ "state": "paused" })), None);
    }

    /// **A deck's news is a notice**, in each of its three shapes — #416. The bodies are the
    /// ones the engine publishes; a deck body that is none of them is not news.
    #[test]
    fn a_decks_news_is_a_notice() {
        let said = |body: serde_json::Value| match notice_of(&body) {
            Some(Notice::Deck(said)) => said,
            other => panic!("{body}: {other:?}"),
        };
        let loaded =
            said(serde_json::json!({ "deck": "a", "loaded": "/m/x.flac", "duration": 3.0 }));
        assert!(
            loaded.contains("deck a") && loaded.contains("/m/x.flac"),
            "{loaded}"
        );
        let failed =
            said(serde_json::json!({ "deck": "b", "failed": "/m/y.flac", "why": "no track" }));
        assert!(
            failed.contains("could not load") && failed.contains("no track"),
            "{failed}"
        );
        let refused = said(serde_json::json!({ "deck": "b", "refused": "deck b is playing" }));
        assert_eq!(refused, "deck b is playing");
        assert_eq!(notice_of(&serde_json::json!({ "deck": "a" })), None);
        // **A refused focus** (#516), as the engine says it.
        let focus = said(
            serde_json::json!({ "focus": "a ghost", "refused": "deck a has no ghost to focus" }),
        );
        assert_eq!(focus, "deck a has no ghost to focus");
    }

    /// **A `playback.get` snapshot seeds the cache the same way an event does** —
    /// #248, #243.
    ///
    /// The two bodies carry the same fields by design, and `absorb` is deliberately one
    /// function so a seeded view cannot disagree with the stream that then updates it.
    /// The one difference is that a snapshot has no `at_ns` — so this uses a body with
    /// the field genuinely absent, which is the shape that would have caught a reader
    /// that depended on it.
    #[test]
    fn a_snapshot_tells_a_fresh_view_what_is_playing() {
        let recording = uuid::Uuid::new_v4();
        // Exactly what `playback.get` answers: no `at_ns`, and nothing else added.
        let snapshot = serde_json::json!({
            "state": "playing",
            "recording": recording.to_string(),
            "pos_frames": 96_000,
            "stream_generation": 2,
            "sample_rate": 44_100,
            "rate": 1.0,
        });

        let mut held = Heard::default();
        // **The instrument is attached**: a default cache is the state the bug left a
        // view in, so asserting it beforehand is what makes the change below mean
        // something rather than describing a cache that was already right.
        assert_eq!(
            held.state,
            State::Stopped,
            "the default is not the bug's state"
        );
        assert!(held.recording.is_none());

        absorb(&mut held, &snapshot);

        assert_eq!(held.state, State::Playing);
        assert_eq!(
            held.recording.map(|id| id.as_uuid()),
            Some(recording),
            "a view that asked was still not told which track"
        );
        assert_eq!(held.sample_rate, 44_100, "the engine's rate was ignored");
        // Two seconds at 48k is not two seconds at 44.1k, which is why the rate has to
        // come from the same body rather than from the handshake.
        assert_eq!(
            Remote::extrapolated(&Heard {
                state: State::Paused,
                ..held
            }),
            Duration::from_secs_f64(96_000.0 / 44_100.0)
        );
    }

    /// **A playhead does not advance while nothing is sounding** — #212, I13.
    ///
    /// §7.8 gives a client no synchronous read of position, so it extrapolates between
    /// discontinuities. When the device goes the render step stops and the engine's
    /// position freezes — and a view that kept extrapolating showed a playhead moving
    /// through audio nobody could hear, for ever. #212 calls a device disappearing the
    /// likeliest hardware event in this design.
    ///
    /// `rate` is what carries it. Tested on the cache directly, because the arithmetic
    /// is the thing that was wrong and a socket adds nothing to the question.
    #[test]
    fn a_rate_of_zero_stops_the_position_advancing() {
        let held = |rate: f64| Heard {
            state: State::Playing,
            pos_frames: 48_000,
            sample_rate: 48_000,
            recording: None,
            rate,
            // A second ago, so any extrapolation is visible.
            at: Instant::now() - Duration::from_secs(1),
            fader: 1.0,
            mixing: None,
            meters: None,
            load: None,
            overviews: [None, None],
            details: [None, None],
            peaks: None,
        };

        let running = Remote::extrapolated(&held(1.0));
        assert!(
            running >= Duration::from_millis(1_900),
            "a running stream advances: {running:?}"
        );

        let stalled = Remote::extrapolated(&held(0.0));
        assert_eq!(
            stalled,
            Duration::from_secs(1),
            "a lost device leaves the playhead where the sound stopped"
        );
    }

    /// **An engine that predates the field is running a stream, not a stalled one.**
    ///
    /// Defaulting an absent `rate` to zero would freeze a playhead that is moving,
    /// which is a worse failure than the one this fixes.
    #[test]
    fn an_absent_rate_reads_as_one() {
        assert_eq!(Heard::default().rate, 1.0);
    }
}
