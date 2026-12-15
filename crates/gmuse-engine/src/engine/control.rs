//! **The control thread, which owns the player** — #230, §4.4, §5.1, §6.
//!
//! ## Why this thread exists, and it is not a preference
//!
//! `PlayerHandle` is `!Send`: it owns the cpal stream, which is not `Send` on
//! every platform, and its own documentation says to create and use it from one
//! thread. [`super::Answers`] is `Send + Sync + 'static`, because a connection
//! worker calls it.
//!
//! **So the player cannot live behind `Answers`.** That is not an obstacle to
//! work around — it is §5.1's control thread arriving because the type system
//! asked for it. §4.4 already says this thread owns control state, must not run
//! queries or do file I/O, and must not block on clients; owning the player is
//! what that row means in practice.
//!
//! ## What a `playback` event is emitted for
//!
//! §7.8 is explicit that there is **never a steady position stream**: an event
//! goes out only when the state, the rate, or the position changes
//! discontinuously. Clients extrapolate locally from `pos_frames` and `at_ns`.
//!
//! That makes the trigger list a closed set rather than a heuristic, which is
//! the nice part: a discontinuity is either something this thread *did* — play,
//! pause, seek, load — or something the player *reported* (`Finished`,
//! `Loaded`, `DeviceLost`), or a stream generation change. Nothing has to guess
//! by watching the position for a jump.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::Duration;

use crossbeam_channel::{Receiver, Sender, bounded, unbounded};
use gmuse_proto::{Event, Topic};

use super::librarian::{Librarian, Wanted};
use crate::audio::mixing::Mixing;
use crate::audio::{PlayerConfig, PlayerEvent, PlayerHandle, Shared, State, null};
use crate::instruction::{Fader, Instruction, ScopeTo};
use gmuse_ids::entity::Recording;
use gmuse_ids::id::Id;

/// What the connection workers can ask the player for.
pub enum Ask {
    /// A command from the text language, already parsed and already checked
    /// remotable.
    Do(Instruction),
    /// Play this recording.
    ///
    /// **By identity, never by path**, and the gate is deliberate:
    /// `TrackSource::plain` is `#[cfg(test)]` precisely so that "nothing plays
    /// that the library did not describe". The control thread resolves the
    /// recording through the librarian's projection — `Librarian::open` hands
    /// back the encoding this device holds and where it is — which is a snapshot
    /// read rather than file I/O, so §4.4 permits it here.
    ///
    /// Going the other way is what is forbidden: deriving a recording *from* a
    /// path means hashing the file's audio, which is a read this thread may not
    /// do. So a `playback` event names what was asked for, not what was found.
    Load {
        recording: Id<Recording>,
        /// The rows of the view the play came from, resolved by the socket handler; the
        /// programme is built inside them. `None` is the whole library.
        within: Option<std::sync::Arc<std::collections::HashSet<gmuse_ids::copy::CopyId>>>,
        /// The playlist the play came from, in its order — #329. When present, the
        /// programme is these rows and `within` is not consulted.
        order: Option<Vec<gmuse_ids::copy::CopyId>>,
    },
    /// **Come back where it was: loaded, positioned, and left paused.**
    ///
    /// What an engine is asked once, at start, by whoever remembered for it — this
    /// crate keeps no file and must not. It differs from [`Load`] in the two things
    /// that follow the load: the seek, and the pause. Nothing starts audio nobody
    /// asked for, which is the rule the device-recovery path below already follows
    /// with the same three commands.
    ///
    /// **It opens a programme around the track, as a play gesture does** — #321: the
    /// queue that was is not kept, and what follows is a fresh one in the modes the
    /// librarian remembered.
    ///
    /// [`Load`]: Ask::Load
    Resume {
        recording: Id<Recording>,
        at: Duration,
    },
    /// **What is playing, as one answer** — #243, #248.
    ///
    /// Asked rather than derived from the event stream, because the events are
    /// discontinuities (§7.8) and a client that arrives between two of them has
    /// nothing to go on. The same reply channel as `Queue` and for the same
    /// reason: `Held.playing` is owned by the loop below, so a connection worker
    /// asks and waits one tick.
    Playing { reply: Sender<Sounded> },
    /// **The programme changed under us; take a fresh window** — #257.
    ///
    /// The queue itself is no longer asked of this thread: a view's `queue.*` goes to the
    /// librarian, which owns the programme. But the window here was filled from the old
    /// one, so the mutation has to say so or the change would not take effect until the
    /// window ran dry two tracks later.
    Resync,
    /// **The programme was edited, not replaced; refill from where we are** — #301.
    ///
    /// The distinction [`Resync`] does not draw. An enqueue, a removal, a reorder or a mode
    /// change leaves the sounding entry exactly where it was, so asking for the head throws
    /// away a position that is perfectly good — and, worse, replaces the window with the
    /// programme's first track, which is what made a track queued with `E` never play.
    ///
    /// [`Resync`]: Ask::Resync
    ResyncHere,
    /// **Load a file onto a deck** — #416, `deck.load`.
    ///
    /// A path, where [`Ask::Load`] carries a recording: the socket handler holds the
    /// library and resolves which copy this device has, as `player.load`'s programme does,
    /// and a deck has no programme to ask for. Refused while the deck plays unless forced,
    /// and the refusal is said on `engine` as well as answered, so a view that sent it
    /// without waiting hears it.
    ///
    /// [`Ask::Load`]: Ask::Load
    LoadDeck {
        deck: crate::audio::deck::DeckId,
        path: std::path::PathBuf,
        /// What the library knows about the file: its grid (#442) and trim (#452). Boxed since
        /// it carries 26 hot cues (#658), which made this ask several times every other's size.
        known: Box<crate::audio::deck::Known>,
        force: bool,
        reply: Sender<Result<(), String>>,
    },
    /// **A deck's overview** — #426, for a view that attached after it was said.
    DeckOverview {
        deck: crate::audio::deck::DeckId,
        /// The detail overview (#468) rather than the whole track's.
        detail: bool,
        /// **A window's peaks** (#545) — from, to, width — rather than either.
        window: Option<(f64, f64, usize)>,
        reply: Sender<Option<crate::audio::deck::Overview>>,
    },
}

/// What is sounding, for a client that asked instead of waiting.
///
/// **The same fields the `playback` event carries**, which is the point: a snapshot
/// and an event that disagreed about shape would make a client hold two parsers for
/// one fact. `playback_event` and this are built from the same three sources.
pub struct Sounded {
    pub state: State,
    pub recording: Option<String>,
    /// Frames into the *current track* — see `playback_event` on why the base is
    /// subtracted here rather than sent alongside.
    pub pos_frames: Option<u64>,
    pub generation: u32,
    pub sample_rate: u32,
    /// Zero when the device has gone, so a client knows not to extrapolate (#212).
    pub rate: f64,
    /// **Which programme entry is sounding** — #257.
    ///
    /// Opaque: this side mints nothing and reads nothing from it. It is here because the
    /// programme is the librarian's and *where you are in it* is this one's, so a view asking
    /// for "up next" has to get the anchor from here and the page from there.
    ///
    /// Not the recording, which a programme may hold twice.
    pub entry: Option<u64>,
    /// **The fader position, where 1.0 is unity** — #366.
    ///
    /// The one field the `playback` event does not carry: it is a parameter, and §7.8
    /// puts parameters on `params`. It is on the snapshot because a view that attaches
    /// has to be seeded with it, and `params` only says when it *changes* — so without
    /// this a fresh view showed 100% until somebody touched the volume.
    pub fader: f32,
    /// **Every other knob** — #419. On the snapshot for the fader's reason: `params` says
    /// when the mixing changes, and a view that attaches between two changes has to be
    /// seeded. Not on the `playback` event, which is discontinuities in what sounds.
    pub mixing: Mixing,
}

/// What the handshake needs to report, published by this thread.
///
/// Atomics rather than a channel, because `hello` may arrive on any connection
/// worker at any time and must not wait on the control thread to answer — which
/// is I1 pointed inward.
#[derive(Debug, Default)]
pub struct Facts {
    pub sample_rate: AtomicU32,
    pub stream_generation: AtomicU32,
    /// **The mixing as of the last tick** — #604. For a reader in this process
    /// that wants the decks' values without a socket: a MIDI controller writing each knob's
    /// ring from what the engine holds (`midi.md` M-2). A lock and not an atomic, because a
    /// `Mixing` is not a word; it is taken only off the render step, when the control thread
    /// publishes and when a knob is turned.
    pub mixing: std::sync::Mutex<Option<Mixing>>,
}

/// A running control thread. Dropping it stops the player.
pub struct Control {
    asks: Sender<Ask>,
    facts: Arc<Facts>,
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Control {
    /// Open the player and start answering.
    ///
    /// Blocks until the player is open, so that `hello` never reports a
    /// placeholder rate: a client that connected during startup would otherwise
    /// be told 0 Hz and have no way to learn better.
    pub fn start(
        null_audio: bool,
        // **What opened the first stream, and what will open the next** — #241.
        // `preferred_config` matches `--device` by substring, so holding the whole
        // config is what lets a retry honour the intent rather than guess at it.
        cfg: PlayerConfig,
        desk: Librarian,
        // **What `rescan` reconciles.** Held here rather than asked for per
        // command: the roots are the engine's configuration and a command carries
        // no context (I9).
        roots: Vec<std::path::PathBuf>,
        engine: Arc<std::sync::OnceLock<std::sync::Weak<super::Engine>>>,
    ) -> Result<Self, crate::audio::AudioError> {
        let (asks, rx) = unbounded::<Ask>();
        let (ready_tx, ready) = bounded::<Result<u32, crate::audio::AudioError>>(1);
        let facts = Arc::new(Facts::default());
        let stop = Arc::new(AtomicBool::new(false));

        let thread = {
            let facts = Arc::clone(&facts);
            let stopping = Arc::clone(&stop);
            std::thread::Builder::new()
                .name("gmuse-engine-control".into())
                .spawn(move || {
                    // **Opened on this thread**, because the handle cannot cross one.
                    let open = |cfg: PlayerConfig| {
                        if null_audio {
                            // Wall speed, not `Fast`: a headless engine is still
                            // playing for somebody, and nothing downstream should be
                            // able to tell which backend it is.
                            PlayerHandle::headless(cfg, null::Pace::RealTime)
                        } else {
                            PlayerHandle::new(cfg)
                        }
                    };
                    let mut player = match open(cfg.clone()) {
                        Ok(player) => {
                            // **Both facts before `ready`, not merely before the loop.**
                            // `Control::start` returns the moment this send lands and a
                            // `hello` can arrive immediately after — so anything stored
                            // later is a placeholder somebody can read. It used to be
                            // stored just below and the window was microseconds; #241
                            // put a librarian fold between the two and the window became
                            // the fold, which `the_engine_plays_a_track_and_says_so`
                            // caught as a rate of 0.
                            facts
                                .sample_rate
                                .store(player.device_rate(), Ordering::Release);
                            facts
                                .stream_generation
                                .store(player.stream_generation(), Ordering::Release);
                            let _ = ready_tx.send(Ok(player.device_rate()));
                            player
                        }
                        // **No device at startup is fatal, and a device *lost* is
                        // not** — #241. The asymmetry is deliberate: `start` blocks
                        // until a player opens and the socket is not bound until it
                        // returns, so an engine waiting here would never answer a
                        // handshake and a view's auto-start (§4.2) would time out
                        // against silence. Failing with "no output device available" is
                        // the useful answer. Once a stream has existed, the socket is
                        // up and clients are connected — so waiting is the useful one.
                        Err(e) => {
                            let _ = ready_tx.send(Err(e));
                            return;
                        }
                    };

                    // **Everything that outlives a stream** (#241), so a cable coming
                    // out does not empty the queue.
                    let mut held = Held {
                        queue: super::queue::Playing::new(),
                        playing: None,
                        pending: None,
                        next_cue: None,
                        resuming: None,
                        sounding: None,
                        announced: 0,
                        folded: desk.moved(),
                        generation: player.stream_generation(),
                        prev_restarts_after: crate::audio::PREV_RESTARTS_AFTER,
                        restarted: None,
                        withdrawn: None,
                        tempo: None,
                        paused_decks: Vec::new(),
                        handing_back: None,
                    };

                    loop {
                        // **Again each time round**, because a rebuilt device may run at
                        // another rate and the generation has moved.
                        facts
                            .sample_rate
                            .store(player.device_rate(), Ordering::Release);
                        facts
                            .stream_generation
                            .store(held.generation, Ordering::Release);

                        let wiring = Wiring {
                            asks: &rx,
                            facts: &facts,
                            desk: &desk,
                            roots: &roots,
                            engine: &engine,
                            stop: &stopping,
                        };
                        match run(&player, &mut held, wiring) {
                            Ran::Stopped => return,
                            Ran::DeviceLost => {}
                        }

                        // **Where it was, before the handle that knew goes.**
                        let was = player.position();
                        let resuming = held.playing.clone();
                        // **A setting outlives the stream it was set on** — #318. The
                        // fresh handle opens from `cfg`, which is what the command line
                        // said, not what a `set` said since.
                        let on_device_gone = player.on_device_gone();
                        drop(player);

                        // **Wait for a device, honouring the intent that opened the
                        // first one** — #241. `preferred_config` matches `--device` by
                        // substring, so a named interface is waited for and nothing
                        // else is taken; with no flag it takes whatever is default now.
                        //
                        // A poll, and not for want of trying: after a `DeviceLost` no
                        // callback runs, so cpal has no `DeviceChanged` to give us.
                        // Enumeration is the only signal there is.
                        let Some(fresh) = wait_for_a_device(&open, &cfg, &stopping) else {
                            return;
                        };
                        player = fresh;
                        player.set_on_device_gone(on_device_gone);
                        // **Monotonic, so a generation never repeats.** A fresh handle
                        // starts its own at zero; passing that through would make the
                        // number go backwards and a `When::Frame` uncheckable (#212).
                        held.generation = held.generation.saturating_add(1);

                        // **Loaded and positioned, and left paused** — #241's decision.
                        // Nothing starts audio nobody asked for: a cable knocked out at
                        // 3am must not start the music again when the device reappears.
                        // The same three commands `restore_session` uses, for the same
                        // reason.
                        if let Some(recording) = resuming
                            .as_deref()
                            .and_then(|r| r.parse::<uuid::Uuid>().ok())
                            .map(gmuse_ids::id::Id::from_uuid)
                            && let Some(cue) =
                                super::queue::Playing::cue_for_recovery(&desk, recording)
                        {
                            player.load(source_of(&cue, held.tempo));
                            if was > Duration::ZERO {
                                player.seek(crate::audio::SeekTo::Absolute(was));
                            }
                            player.pause();
                        }
                    }
                })
                .map_err(|e| crate::audio::AudioError::Device(e.to_string()))?
        };

        match ready.recv_timeout(Duration::from_secs(10)) {
            Ok(Ok(_rate)) => Ok(Self {
                asks,
                facts,
                stop,
                thread: Some(thread),
            }),
            Ok(Err(e)) => Err(e),
            // The thread did not report in. Nothing to do but say so.
            Err(_) => Err(crate::audio::AudioError::Device(
                "the control thread did not open a player".into(),
            )),
        }
    }

    /// Ask the player to do something. Never blocks on the player.
    pub fn ask(&self, ask: Ask) -> bool {
        self.asks.send(ask).is_ok()
    }

    pub fn facts(&self) -> Arc<Facts> {
        Arc::clone(&self.facts)
    }
}

impl Drop for Control {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// What was last told to the views, so a repeat is not sent.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Told {
    state: State,
    generation: u32,
}

/// The loop: apply what is asked, and say what changed.
/// **What outlives a stream** — #241.
///
/// A cable coming out must not empty the queue. So everything the control thread
/// remembers between ticks lives here, owned by the thread body rather than by `run`,
/// and a rebuilt player is handed the same `Held` back.
struct Held {
    /// The window, and the door to the programme behind it (#257).
    queue: super::queue::Playing,
    /// What the `playback` event names.
    playing: Option<String>,
    /// What was spliced on and has not started yet.
    ///
    /// `set_next` hands the decoder a track to join onto the end of the current one;
    /// nothing has played it yet, so `playing` must not name it. Promoted when the
    /// current track finishes, which is the moment the join happens.
    ///
    /// Without this the `playback` event kept naming the first recording after a
    /// gapless join — the engine had moved on and was telling every view it had not.
    pending: Option<String>,
    /// The queue version last published, so an unchanged one publishes nothing.
    announced: u64,
    /// **What was spliced and has not started yet**, beside `pending`.
    ///
    /// A splice becomes current at `Loaded`, not when it is handed over — the same reason
    /// `pending` exists. Without it a play would be counted against the track that was still
    /// playing when the next one was cued.
    next_cue: Option<super::window::Cue>,
    /// **What is sounding, and whether it has been counted** — #257.
    ///
    /// A play is earned partway through, which is not an event the player has, so it is
    /// polled — the same reason the underrun count is. Cleared on every load, so a track
    /// played twice counts twice.
    sounding: Option<(super::window::Cue, bool)>,
    /// **The library's last-seen version**, to notice a change by a number.
    ///
    /// It was an `Arc<Answer>` compared by pointer — the librarian's own fold, held here so
    /// the engine could tell when it moved. A counter says the same thing and names nothing
    /// (#257).
    folded: u64,
    /// **Where to seek once the track being resumed has loaded**, and the mark that it
    /// should then be paused — [`Ask::Resume`].
    ///
    /// Held because the load is not immediate: the librarian is asked for the cue and
    /// answers on a later tick (#259). Cleared by anything a client asks for in the
    /// meantime, so that a resume whose track is no longer held — and so never loads —
    /// cannot seek and pause whatever somebody plays next.
    resuming: Option<Duration>,
    /// **The engine's own count of streams**, monotonic across rebuilds.
    ///
    /// Not the handle's: a rebuilt `PlayerHandle` has a fresh `Shared` whose generation
    /// starts at zero, so passing that through would make the number go *backwards*
    /// after a device came back. A generation that can repeat is one a `When::Frame`
    /// cannot be checked against, which is the whole point of #212.
    generation: u32,
    /// **How far in `prev` restarts rather than going back** — #391. Held here rather than
    /// on the player so it outlives a rebuilt stream, which is the trouble `on_device_gone`
    /// had to be carried across by hand.
    prev_restarts_after: Duration,
    /// **When `prev` last sent this track back to the top**, cleared by every load and join.
    ///
    /// A seek lands on the decoder thread, so for a moment after one `player.position()`
    /// still says where the track *was*. `3z` arrives as three `prev`s inside that moment,
    /// and the second would read the stale position and restart again — so the playhead is
    /// taken as no later than the time since the restart, which it can never exceed.
    restarted: Option<std::time::Instant>,
    /// **A splice the decoder let go of, to offer again** — #388. See [`Held::splice_next`].
    withdrawn: Option<super::window::Cue>,
    /// **The tempo every track is brought to**, in BPM, or `None` for the pitch fader —
    /// #407. Held here because the speed is decided per cue, in `source_of`.
    tempo: Option<f64>,
    /// **The decks the transport paused in DJ mode** (#462), so play resumes those and only
    /// those: a deck that was stopped before stays stopped.
    paused_decks: Vec<crate::audio::deck::DeckId>,
    /// **A deck being handed back to the player** (#456): which, where it was when asked,
    /// and when — the player is loading its track there, and the swap waits for that.
    handing_back: Option<(crate::audio::deck::DeckId, Duration, std::time::Instant)>,
}

/// Why the loop gave up the stream.
enum Ran {
    /// Asked to stop. Nothing is rebuilt.
    Stopped,
    /// The device went. The caller rebuilds and calls again (#241).
    DeviceLost,
}

/// **What outlives every stream, as opposed to every tick** — #241.
///
/// [`Held`] is the state a rebuild carries forward; this is the wiring it carries it
/// through. Bundled because a rebuild loop means `run` is called more than once, and
/// eight arguments at a call site say nothing about which of them could change between
/// calls. None of these can.
#[derive(Clone, Copy)]
struct Wiring<'a> {
    asks: &'a Receiver<Ask>,
    facts: &'a Arc<Facts>,
    desk: &'a Librarian,
    roots: &'a [std::path::PathBuf],
    engine: &'a Arc<std::sync::OnceLock<std::sync::Weak<super::Engine>>>,
    stop: &'a Arc<AtomicBool>,
}

fn run(player: &PlayerHandle, held: &mut Held, w: Wiring<'_>) -> Ran {
    let Wiring {
        asks,
        facts,
        desk,
        roots,
        engine,
        stop,
    } = w;
    let shared = player.shared();
    let mut told: Option<Told> = None;
    let mut lost = false;
    // **The fader position last put on `params`** — #366. `None` so the first tick says
    // where it starts, and a rebuilt stream says it again.
    let mut faded: Option<f32> = None;
    // **The mixing last put on `params`, and when** — #419. `when` is what a reader
    // extrapolates a deck's playhead from, so it is what decides whether one has strayed.
    let mut mixed: Option<(Mixing, std::time::Instant)> = None;
    // **Whether the last meters said anything** — #426, so silence is said once and not
    // twenty times a second.
    let mut metered = false;
    // **And when they were last read**, so a burst of requests waking this loop cannot push
    // the topic past §7.8's 30 Hz: a window is at least a thirtieth of a second.
    let mut metered_at = std::time::Instant::now();
    // **The CPU figure, twice a second** (#486), said only when it moves.
    let mut loaded: Option<crate::audio::Load> = None;
    // **Whether the callback still runs** — #679.
    let mut pulse = Pulse::new(std::time::Instant::now());

    while !stop.load(Ordering::Acquire) {
        // **A timeout, not a blocking receive.** §5.1: this thread must wake on
        // its own, because a `Finished` from the decoder and a stream
        // generation change are both discontinuities nobody sent it a command
        // about.
        let mut moved = match asks.recv_timeout(tick(metered)) {
            // **A deck, here rather than in `apply`**, because a refused sync (#444) is said
            // on `engine` and `apply` has no engine to say it on — as a refused load is.
            Ok(Ask::Do(Instruction::Deck(deck, op))) => {
                held.resuming = None;
                if let Err(why) = player.deck_do(deck, op)
                    && let Some(engine) = engine.get().and_then(|weak| weak.upgrade())
                {
                    engine.publish(&Event::new(
                        Topic::Engine,
                        serde_json::json!({ "deck": deck.label(), "refused": why.to_string() }),
                    ));
                }
                false
            }
            // **The focused target** (#517): as a deck is, the refusal naming the deck it was.
            // **The other deck, once** (#523): as the focused, the refusal naming the deck.
            Ok(Ask::Do(Instruction::Other(op))) => {
                held.resuming = None;
                if let (deck, Err(why)) = player.other_do(op)
                    && let Some(engine) = engine.get().and_then(|weak| weak.upgrade())
                {
                    engine.publish(&Event::new(
                        Topic::Engine,
                        serde_json::json!({ "deck": deck.label(), "refused": why.to_string() }),
                    ));
                }
                false
            }
            Ok(Ask::Do(Instruction::Focused(op))) => {
                held.resuming = None;
                if let (deck, Err(why)) = player.focused_do(op)
                    && let Some(engine) = engine.get().and_then(|weak| weak.upgrade())
                {
                    engine.publish(&Event::new(
                        Topic::Engine,
                        serde_json::json!({ "deck": deck.label(), "refused": why.to_string() }),
                    ));
                }
                false
            }
            // **The focus** (#516): onto a ghost that is not there is refused, said on `engine`.
            Ok(Ask::Do(Instruction::Focus(to))) => {
                if let Err(why) = player.set_focus(to)
                    && let Some(engine) = engine.get().and_then(|weak| weak.upgrade())
                {
                    engine.publish(&Event::new(
                        Topic::Engine,
                        serde_json::json!({
                            "focus": match to {
                                crate::instruction::FocusTo::Next => "next",
                                crate::instruction::FocusTo::To(focus) => focus.label(),
                            },
                            "refused": why.to_string(),
                        }),
                    ));
                }
                false
            }
            // **The player's key lock** (#501): refused in a build without it, said on `engine`.
            Ok(Ask::Do(Instruction::KeyLock(to))) => {
                let on = match to {
                    crate::instruction::Switch::On => true,
                    crate::instruction::Switch::Off => false,
                    crate::instruction::Switch::Flip => !player.keylock(),
                };
                if let Err(why) = player.set_keylock(on)
                    && let Some(engine) = engine.get().and_then(|weak| weak.upgrade())
                {
                    engine.publish(&Event::new(
                        Topic::Engine,
                        serde_json::json!({ "keylock": on, "refused": why.to_string() }),
                    ));
                }
                false
            }
            // **A mode, here too** (#453): leaving can be refused, and is said on `engine`.
            Ok(Ask::Do(Instruction::Enter(to))) => {
                held.resuming = None;
                if let Err(why) = enter(player, held, to)
                    && let Some(engine) = engine.get().and_then(|weak| weak.upgrade())
                {
                    engine.publish(&Event::new(
                        Topic::Engine,
                        serde_json::json!({ "mode": to.label(), "refused": why }),
                    ));
                }
                false
            }
            // **The player's transport, while mixing** (#462): the player is not what is
            // playing, so play and pause are the mix's and the rest are refused, said.
            Ok(Ask::Do(instruction))
                if player.mode() == crate::audio::Mode::Dj && is_the_players(instruction) =>
            {
                if let Err(why) = mixing_transport(player, held, instruction)
                    && let Some(engine) = engine.get().and_then(|weak| weak.upgrade())
                {
                    engine.publish(&Event::new(
                        Topic::Engine,
                        serde_json::json!({ "mode": "dj", "refused": why }),
                    ));
                }
                false
            }
            Ok(Ask::Do(instruction)) => {
                // Somebody is driving, so a resume still waiting for its track is over.
                held.resuming = None;
                apply(player, instruction, desk, roots, held)
            }
            // **Queued rather than waited for** — #259. The librarian may be reconciling
            // 7,267 files, and a play gesture that timed out answered `accepted: true` while
            // doing nothing. It is loaded on the tick its answer arrives, so the `playback`
            // event follows the sound rather than the request — which is what §7.8 says an
            // event is for.
            Ok(Ask::Load { .. }) if player.mode() == crate::audio::Mode::Dj => {
                if let Some(engine) = engine.get().and_then(|weak| weak.upgrade()) {
                    engine.publish(&Event::new(
                        Topic::Engine,
                        serde_json::json!({ "mode": "dj", "refused": IN_DJ_MODE }),
                    ));
                }
                false
            }
            Ok(Ask::Load {
                recording,
                within,
                order,
            }) => {
                held.resuming = None;
                held.queue.start(recording, within, order);
                false
            }
            Ok(Ask::DeckOverview {
                deck,
                detail,
                window,
                reply,
            }) => {
                let _ = reply.send(if let Some((from, to, width)) = window {
                    player.deck_peaks(deck, from, to, width)
                } else if detail {
                    player.deck_detail(deck)
                } else {
                    player.deck_overview(deck)
                });
                false
            }
            Ok(Ask::LoadDeck {
                deck,
                path,
                known,
                force,
                reply,
            }) => {
                let done = load_deck(player, held, deck, path, *known, force);
                if let Err(why) = &done
                    && let Some(engine) = engine.get().and_then(|weak| weak.upgrade())
                {
                    engine.publish(&Event::new(
                        Topic::Engine,
                        serde_json::json!({ "deck": deck.label(), "refused": why }),
                    ));
                }
                let _ = reply.send(done);
                false
            }
            // The same ask a play gesture makes, with what to do when it lands.
            Ok(Ask::Resume { recording, at }) => {
                held.queue.start(recording, None, None);
                held.resuming = Some(at);
                false
            }
            // **Answered from the same three sources the event is built from**, and
            // deliberately not from a cached copy of the last event: a snapshot that
            // could disagree with the stream is worse than no snapshot, because a
            // client cannot tell which one is stale.
            Ok(Ask::Playing { reply }) => {
                let mut now = sounded(
                    player,
                    &shared,
                    held.playing.as_deref(),
                    held.sounding.as_ref().map(|(cue, _)| cue.token),
                    lost,
                );
                now.mixing = mixing_of(player, held.tempo);
                let _ = reply.send(now);
                false
            }
            // **The programme moved, so the window did too** — #257.
            //
            // Whoever mutated it did so through the librarian, which is the owner; this
            // side only has to notice. A resync takes a window from the top of the
            // programme as it now stands, which is what makes a `queue.set` audible at the
            // next track rather than two tracks later.
            Ok(Ask::Resync) => {
                held.queue.resync();
                false
            }
            Ok(Ask::ResyncHere) => {
                held.queue.resync_here();
                false
            }
            Err(crossbeam_channel::RecvTimeoutError::Timeout) => false,
            Err(crossbeam_channel::RecvTimeoutError::Disconnected) => break,
        };

        // **A new fold may have moved a file, so re-cue what is waiting** — #257.
        //
        // There is no pool to refresh any more; the programme is the librarian's and it
        // rebuilt itself when the fold did. What can go stale here is a *locator*: a relink
        // or a rescan changes where a row's audio is, and the window holds paths. Taking a
        // fresh window is cheap and is the only thing that could be wrong.
        let now = desk.moved();
        if held.folded != now {
            // **From where we are, not from the top.** The programme did not change — a
            // locator did — so the position is still good and asking for the head would
            // discard it. `resync` is for a view replacing the programme.
            held.queue.resync_here();
            held.folded = now;
        }

        // **A play is earned by sound** — #257. Polled rather than triggered, because the
        // interesting moment is halfway through and the player has no event for it.
        if let Some((cue, counted)) = held.sounding.as_mut()
            && !*counted
            && gmuse_programme::counts_as_played(player.position(), cue.length)
        {
            *counted = true;
            desk.want(Wanted::Played {
                recording: cue.recording,
                encoding: cue.encoding,
            });
        }

        // **One tick of the programme pipeline, and nothing waits** — #259. Absorbs a reply
        // if one arrived, sends the next ask if the line is free, tops the window up if it is
        // short. A gesture whose answer is here gets loaded now.
        ready_to_hand_back(player, held);
        if let Some(cue) = held.queue.tick(desk) {
            moved |= load_picked(player, held, Some(cue));
            // **Load, seek, then pause** — the three commands `restore_session` and the
            // device recovery above use, queued in that order so the decoder opens the
            // file, moves, and stops there without a sample reaching the output.
            if let Some(at) = held.resuming.take() {
                if at > Duration::ZERO {
                    player.seek(crate::audio::SeekTo::Absolute(at));
                }
                player.pause();
                // **A play counted last time is not counted again.** The count is
                // earned by position, and a track resumed past the mark would earn it
                // on the first tick without a second of it being heard.
                if let Some((cue, counted)) = held.sounding.as_mut() {
                    *counted = gmuse_programme::counts_as_played(at, cue.length);
                }
            }
        }

        // What the player has to say for itself. Draining rather than taking
        // one: a track change can arrive as `Finished` then `Loaded` in the
        // same tick, and only the last state matters.
        while let Ok(event) = player.events().try_recv() {
            match event {
                // **The engine answers this, and that is the whole of #232.**
                // The decoder asks while the current track is still playing and
                // needs a reply before it ends; a detached view cannot serve a
                // deadline, so nothing is asked of one.
                PlayerEvent::NeedNext => {
                    // **A `pop_front`, and no ask at all** — #257. The librarian resolved
                    // the path when it filled the window, so nothing here queries anything
                    // on the deadline. A cue that reached the window is one this device can
                    // open: an unopenable row was dropped librarian-side, which shortens the
                    // window rather than handing the decoder a path that would underrun.
                    match held.splice_next() {
                        Some(cue) => {
                            held.pending = Some(cue.recording.to_string());
                            player.set_next(Some(source_of(&cue, held.tempo)));
                            held.spliced(cue);
                        }
                        // The programme ran out. Letting playback stop is the answer, and
                        // it has to be *an* answer or the decoder waits.
                        None => player.set_next(None),
                    }
                }
                // **The join happened here, and nowhere else.**
                //
                // This promotion used to hang off `Finished`, on the reasoning that
                // finishing a track is when the next one takes over. It is not, and
                // the audio path asserts so: `a spliced track must not report
                // Finished` — a splice is deliberately continuous and `Finished` is
                // emitted once, when the whole chain runs out. So `playing` caught up
                // to `pending` only as everything stopped, and every event published
                // in between named the track that had already ended.
                //
                // `Loaded` is the boundary reaching the output, and the decoder holds
                // it back until the playhead is actually there (`announce_boundaries`)
                // — which is the same reason it stores `track_base` first. An initial
                // load arrives here too and needs nothing: `load_picked` set `playing`
                // when it was asked for, so `pending` is `None` and this is a no-op.
                PlayerEvent::Loaded { .. } => {
                    if let Some(next) = held.pending.take() {
                        held.playing = Some(next);
                        held.joined();
                    }
                    moved = true;
                }
                PlayerEvent::Finished => {
                    moved = true;
                }
                // **Remembered, not just announced** — #212. The render step has
                // stopped, so the position is frozen and every client needs to be
                // told to stop extrapolating it. There is no restart path yet
                // (#241), so this stays set: the stream really is gone.
                PlayerEvent::DeviceLost(_) => {
                    lost = true;
                    moved = true;
                }
                // Informational: the OS rerouted us and playback continues, so
                // it is not a transport discontinuity.
                PlayerEvent::Unspliced => held.unspliced(),
                PlayerEvent::DeviceChanged | PlayerEvent::Error(_) => {}
                // **The output we were on left** — #318. When the decoder paused for
                // it, that is a discontinuity like any pause, and every client hears
                // of it on `playback`. The reason goes on `engine`, which §7.8 gives
                // status; a view that wants to say *why* it paused reads it there.
                // **What the recorder did** — #412, on `engine` beside `device_gone`, as one
                // line a view shows: it is news about the engine, not about what is playing.
                PlayerEvent::Recorder(news) => {
                    if let Some(engine) = engine.get().and_then(|weak| weak.upgrade()) {
                        engine.publish(&Event::new(
                            Topic::Engine,
                            serde_json::json!({ "recorder": news.said() }),
                        ));
                    }
                }
                // **What a deck's loader did** — #416, on `engine` as the recorder's news is:
                // a deck is not what the player is playing, so `playback` does not carry it.
                PlayerEvent::Deck { deck, news } => {
                    if let Some(engine) = engine.get().and_then(|weak| weak.upgrade()) {
                        let said = match news {
                            crate::audio::deck::DeckNews::Loaded {
                                path,
                                duration,
                                overview,
                            } => {
                                serde_json::json!({
                                    "deck": deck.label(),
                                    "loaded": path,
                                    "duration": duration.as_secs_f64(),
                                    // Once a load, so a view drawing the deck needs no second ask.
                                    "overview": &*overview,
                                })
                            }
                            crate::audio::deck::DeckNews::Failed { path, why } => {
                                serde_json::json!({
                                    "deck": deck.label(),
                                    "failed": path,
                                    "why": why,
                                })
                            }
                        };
                        engine.publish(&Event::new(Topic::Engine, said));
                    }
                }
                PlayerEvent::DeviceGone { left, paused } => {
                    moved |= paused;
                    if let Some(engine) = engine.get().and_then(|weak| weak.upgrade()) {
                        engine.publish(&Event::new(
                            Topic::Engine,
                            serde_json::json!({ "device_gone": left, "paused": paused }),
                        ));
                    }
                }
            }
        }

        // **A stream that stopped calling back is a lost device** — #679. cpal says nothing
        // when the OS drops its audio thread, so the count the callback keeps is the only
        // sign, and the rebuild a reported loss gets is the cure.
        if !lost
            && pulse.stalled(
                shared.renders.load(Ordering::Relaxed),
                std::time::Instant::now(),
            )
        {
            eprintln!(
                "gmuse engine: the audio callback has not run for {}s; opening the device again",
                Pulse::STALL.as_secs()
            );
            lost = true;
            moved = true;
        }

        let now = Told {
            state: player.state(),
            generation: shared.generation(),
        };
        facts
            .stream_generation
            .store(now.generation, Ordering::Release);

        // **Only on a discontinuity** — §7.8. A tick that published every 50 ms
        // would be a steady position stream, which the design forbids and which
        // §7.10's coalescing exists to avoid needing.
        // **The queue says only its version** — §7.8. A view re-reads with
        // `queue.get`; sending the entries would make every reorder carry the
        // whole list, and §7.10's coalescing already means a view that fell
        // behind sees one event rather than each.
        let version = held.queue.version();
        if version != held.announced {
            if let Some(engine) = engine.get().and_then(|weak| weak.upgrade()) {
                // **The modes ride along** — #233. A list plus `shuffle` plus
                // `repeat` is the answer to "what plays next"; a view drawing the
                // list while owning the modes would draw a queue that does not
                // describe what will happen. They are small, they change on the
                // same events, and `set_scope`/`set_mode` already move the version
                // — so there is nothing to add but the fields.
                let (scope, shuffle, repeat, repeat_current) = held.queue.modes();
                engine.publish(&Event::new(
                    Topic::Queue,
                    serde_json::json!({
                        "version": version,
                        "scope": scope.label(),
                        "shuffle": shuffle,
                        "repeat": repeat,
                        "repeat_current": repeat_current,
                    }),
                ));
            }
            held.announced = version;
        }

        if moved || told != Some(now) {
            if let Some(engine) = engine.get().and_then(|weak| weak.upgrade()) {
                engine.publish(&playback_event(
                    player,
                    &shared,
                    now,
                    held.playing.as_deref(),
                    held.sounding.as_ref().map(|(cue, _)| cue.token),
                    lost,
                ));
            }
            told = Some(now);
        }

        // **The fader is a parameter, so it goes on `params`** — #366, §7.8.
        //
        // An attached view had no way to learn it: `Remote::volume` was the constant 1.0,
        // so the label said 100% whatever the engine was at. Read from the handle on the
        // tick rather than announced from `Instruction::Volume`, because that is §5.1's
        // shape — the control thread wakes on its own to read parameter values and
        // publish what changed — and it covers a change that did not arrive as an
        // instruction. Keyed, so a held key that moves it twenty times coalesces to the
        // last (§7.10).
        let fader = player.volume();
        if faded != Some(fader) {
            if let Some(engine) = engine.get().and_then(|weak| weak.upgrade()) {
                engine.publish(&params_event(fader));
            }
            faded = Some(fader);
        }

        // **And every other knob** — #419, the same shape: read on the tick, published
        // when it is news. A deck's playhead moving as predicted is not.
        let mixing = mixing_of(player, held.tempo);
        // **Every tick, not only what is news** (#605): a playhead moving as predicted is not
        // published, and a controller's position ring that read only what was published stood
        // still while its deck moved under it.
        if let Ok(mut said) = facts.mixing.lock() {
            *said = Some(mixing.clone());
        }
        if mixed
            .as_ref()
            .is_none_or(|(said, when)| Mixing::worth_saying(said, when.elapsed(), &mixing))
        {
            if let Some(engine) = engine.get().and_then(|weak| weak.upgrade()) {
                engine.publish(&mixer_event(&mixing));
            }
            mixed = Some((mixing, std::time::Instant::now()));
        }

        // **The meters, on the tick** — #426, §7.8's `meters` topic: peak and RMS per channel
        // and bus, at the tick's 20 Hz and never at audio rate (I12). A window per tick, so
        // a peak between two ticks is in the next one rather than lost.
        if metered_at.elapsed() >= Duration::from_millis(33) {
            metered_at = std::time::Instant::now();
            let meters = player.take_meters();
            if !meters.silent() || metered {
                if let Some(engine) = engine.get().and_then(|weak| weak.upgrade()) {
                    engine.publish(&Event::keyed(
                        Topic::Meters,
                        "meters",
                        serde_json::json!({ "meters": meters }),
                    ));
                }
                metered = !meters.silent();
            }
        }

        // **How hard the audio is working** — #486: the callback's share of its deadline,
        // on the engine topic every view follows, so the corner always has a figure.
        let load = player.cpu_load();
        if loaded != Some(load) {
            loaded = Some(load);
            if let Some(engine) = engine.get().and_then(|weak| weak.upgrade()) {
                engine.publish(&Event::keyed(
                    Topic::Engine,
                    "load",
                    serde_json::json!({ "load": load }),
                ));
            }
        }

        // **After the event, so every client knows before the stream changes.**
        // A view should learn that nothing is sounding before it learns there is a
        // new stream, or it spends the rebuild extrapolating a dead one.
        if lost {
            return Ran::DeviceLost;
        }
    }
    Ran::Stopped
}

/// **Wait for a device to come back, honouring the config that opened the first** —
/// #241.
///
/// `None` means the engine was asked to stop while waiting, which is the one way out
/// other than succeeding.
///
/// **A poll, and not for want of trying.** After a `DeviceLost` no callback runs, so
/// cpal has no `DeviceChanged` to give us — enumeration is the only signal there is.
/// So this asks, waits, and asks again.
///
/// Backed off to a second, which is the right order for a person plugging a cable in:
/// fast enough that it feels immediate, slow enough that an engine with no device for
/// a week is not spinning a host enumeration a hundred times a second.
fn wait_for_a_device(
    open: &impl Fn(PlayerConfig) -> Result<PlayerHandle, crate::audio::AudioError>,
    cfg: &PlayerConfig,
    stop: &Arc<AtomicBool>,
) -> Option<PlayerHandle> {
    let mut said = false;
    while !stop.load(Ordering::Acquire) {
        match open(cfg.clone()) {
            Ok(player) => {
                if said {
                    eprintln!(
                        "gmuse engine: a device again at {} Hz",
                        player.device_rate()
                    );
                }
                return Some(player);
            }
            Err(e) => {
                // **Once, not every second.** A device that is gone for an hour would
                // otherwise write three and a half thousand identical lines.
                if !said {
                    eprintln!(
                        "gmuse engine: no output device ({e}); waiting{}",
                        match cfg.device.as_deref() {
                            Some(want) => format!(" for one matching {want:?}"),
                            None => String::new(),
                        }
                    );
                    said = true;
                }
                std::thread::sleep(Duration::from_secs(1));
            }
        }
    }
    None
}

impl Held {
    /// **What to splice on when the decoder asks** — a `pop_front`, or the splice it let go.
    ///
    /// **A splice the decoder dropped is offered again** — #388. A seek in the last second
    /// went back to the track being heard, and `Unspliced` said so; taking another would skip
    /// the one the window already gave up.
    fn splice_next(&mut self) -> Option<super::window::Cue> {
        self.withdrawn.take().or_else(|| self.queue.take_next())
    }

    /// **The decoder let the last splice go, unheard** — #388. Kept to be offered again.
    fn unspliced(&mut self) {
        self.withdrawn = self.next_cue.take();
    }

    /// **Spliced, and not heard yet.** `set_next` hands the decoder a track to join onto the
    /// end of the current one; nothing has played it.
    fn spliced(&mut self, cue: super::window::Cue) {
        self.next_cue = Some(cue);
    }

    /// **The join reached the output, so what was next is now sounding.**
    ///
    /// The counting starts here rather than at [`spliced`], and the difference is real: a
    /// splice handed over two minutes ago has not been heard, and counting it there would
    /// credit the play to whichever track was still playing when the next one was cued.
    ///
    /// [`spliced`]: Held::spliced
    fn joined(&mut self) {
        self.sounding = self.next_cue.take().map(|cue| (cue, false));
        self.restarted = None;
    }

    /// **A load sounds now**, unlike a splice — and it abandons anything spliced behind it.
    fn loaded(&mut self, cue: super::window::Cue) {
        self.next_cue = None;
        self.withdrawn = None;
        self.sounding = Some((cue, false));
        self.restarted = None;
    }

    /// **How far into this track the playhead is, as far as `prev` is concerned** — #391.
    ///
    /// The player's position, capped by the time since `prev` last restarted it: see
    /// `restarted`. A going-back already on its way counts as the top of a track, because the
    /// position is still the track being left — and a second `prev` then is a second step
    /// back, not a restart of something already abandoned.
    fn heard(&self, position: Duration) -> Duration {
        if self.queue.going_back() {
            return Duration::ZERO;
        }
        match self.restarted {
            Some(at) => position.min(at.elapsed()),
            None => position,
        }
    }
}

/// **A cue, as a thing to decode — and the gain applied here** (#257).
///
/// `source_for` played everything at unity and said why: the ReplayGain tags are the
/// library's and the person's gain preference is this side's, and a cue had no way to carry
/// the first. It does now, so the arithmetic happens where both halves are.
///
/// Track gain before album gain, because a queue is not an album: playing one track of a
/// record next to one of another is exactly when per-track normalisation is what a listener
/// wants. Falls back to unity when neither tag is there, which is the honest answer for a
/// file nothing measured.
///
/// **And the speed, under a tempo target** — #407: the target over the track's own tempo,
/// so a load, a splice and a resume agree. With no target, `None`: the pitch fader.
fn source_of(cue: &super::window::Cue, tempo: Option<f64>) -> crate::audio::TrackSource {
    let db = cue.track_db.or(cue.album_db);
    crate::audio::TrackSource {
        path: cue.path.clone(),
        speed: tempo.map(|target| crate::audio::speed_for(target, cue.tempo)),
        // **Clamped, and the peak is why.** A +6 dB correction on a track that already peaks
        // at 0.99 clips, and clipping is audible where being 6 dB quiet is merely wrong.
        gain: match db {
            Some(db) => {
                let linear = 10f32.powf(db / 20.0);
                let ceiling = cue
                    .track_peak
                    .or(cue.album_peak)
                    .filter(|p| *p > 0.0)
                    .map(|p| 1.0 / p)
                    .unwrap_or(1.0);
                linear.min(ceiling).clamp(0.05, 4.0)
            }
            None => 1.0,
        },
    }
}

/// **Into DJ mode or back** — #453. Entering hands what the player has — playing or paused
/// — to deck a at its position, at the gain the player gives it, with its grid; with nothing
/// on the player it is only the mode. Leaving hands the sounding deck back (#456).
fn enter(player: &PlayerHandle, held: &mut Held, to: crate::audio::Mode) -> Result<(), String> {
    use crate::audio::{Mode, deck};
    match to {
        Mode::Dj if player.mode() == Mode::Dj => Ok(()),
        Mode::Dj => {
            start_mix(player, held, deck::DeckId::A);
            Ok(())
        }
        Mode::Listen => hand_back(player, held),
    }
}

/// **Back to listening, taking what the room hears with it** — #456, `decks.md` §1. The
/// deck sounding — playing with its fader up, and of two, the one started last, the track
/// the mix was heading to — becomes the player's track at its place and speed, with its
/// level and strip, and the queue goes on from it. The player loads it paused there; the
/// loop hands the deck over once it has (`held.handing_back`), and the render step makes the
/// swap. Any other deck stops. A deck holding a file the library was not asked about has no
/// recording to start a queue from, and is refused.
fn hand_back(player: &PlayerHandle, held: &mut Held) -> Result<(), String> {
    use crate::audio::{Band, Mode, deck::DeckId};
    if player.mode() == Mode::Listen {
        return Ok(());
    }
    let sounding = DeckId::ALL
        .into_iter()
        .filter(|d| player.deck_playing(*d) && player.deck_fader(*d) > 0.0)
        .max_by_key(|d| player.deck_started(*d));
    let Some(deck) = sounding else {
        if DeckId::ALL.iter().any(|d| player.deck_playing(*d)) {
            return Err(
                "only a deck with its fader down is playing — pause it to go back to listening"
                    .into(),
            );
        }
        player.set_mode(Mode::Listen);
        return Ok(());
    };
    let recording = player.deck_recording(deck).ok_or_else(|| {
        format!(
            "deck {} holds a file the library was not asked about — pause it to go back to listening",
            deck.label()
        )
    })?;
    let at = player.deck_position(deck).unwrap_or_default();
    // **The channel carries over**, as it did on the way in: speed, level and strip — and key
    // lock (#501), so a deck at +4% without its pitch is a player at +4% without it.
    let _ = player.set_keylock(player.deck_keylock(deck));
    player.set_speed(player.deck_rate(deck));
    player.set_volume(player.deck_fader(deck));
    let mixing = player.mixing();
    let strip = mixing.decks[deck.index()];
    player.set_band(Some(Band::Low), strip.eq.low);
    player.set_band(Some(Band::Mid), strip.eq.mid);
    player.set_band(Some(Band::High), strip.eq.high);
    player.set_filter(strip.filter);
    for other in DeckId::ALL.into_iter().filter(|d| *d != deck) {
        player.deck_play(other, false);
    }
    held.queue.start(recording, None, None);
    held.resuming = Some(at);
    held.handing_back = Some((deck, at, std::time::Instant::now()));
    player.set_mode(Mode::Listen);
    Ok(())
}

/// **Whether the player is ready to take a deck back** — #456: paused on the deck's track,
/// near where the deck was when asked. Then the render step is told, and makes the swap.
/// Given up after a while — a track that never loads leaves the deck playing, which is
/// still music.
fn ready_to_hand_back(player: &PlayerHandle, held: &mut Held) {
    let Some((deck, at, since)) = held.handing_back else {
        return;
    };
    if since.elapsed() > Duration::from_secs(10) {
        held.handing_back = None;
        return;
    }
    let on_it = held
        .sounding
        .as_ref()
        .is_some_and(|(cue, _)| Some(cue.recording) == player.deck_recording(deck));
    let near = player.position().as_secs_f64() - at.as_secs_f64();
    if held.resuming.is_none()
        && on_it
        && player.state() == crate::audio::State::Paused
        && near.abs() < 0.75
    {
        player.hand_back(deck);
        held.handing_back = None;
    }
}

/// What the player's transport says while mixing.
const IN_DJ_MODE: &str =
    "mixing: the decks are <leader>a and <leader>b — :listen to go back to the player";

/// **Whether an instruction is the player's transport** — #462.
fn is_the_players(instruction: Instruction) -> bool {
    matches!(
        instruction,
        Instruction::Toggle
            | Instruction::Play
            | Instruction::Pause
            | Instruction::Cue
            | Instruction::CuePreview
            | Instruction::Seek(_)
            | Instruction::Next
            | Instruction::Prev
    )
}

/// **The player's transport, while mixing** — #462, `decks.md` §1: the media keys and
/// `<leader>x` pause what is sounding and bring back what they paused, so a key on the
/// keyboard silences what you hear. The rest of the player's transport has nothing to act
/// on, and says so rather than moving a player nobody is listening to.
fn mixing_transport(
    player: &PlayerHandle,
    held: &mut Held,
    instruction: Instruction,
) -> Result<(), String> {
    use crate::audio::deck::DeckId;
    let playing: Vec<DeckId> = DeckId::ALL
        .into_iter()
        .filter(|d| player.deck_playing(*d) || player.deck_armed(*d))
        .collect();
    let pause = |held: &mut Held| {
        for d in &playing {
            player.deck_play(*d, false);
        }
        held.paused_decks = playing.clone();
    };
    let resume = |held: &mut Held| {
        if held.paused_decks.is_empty() {
            return Err("nothing to resume: <leader>a x plays deck a".to_string());
        }
        for d in std::mem::take(&mut held.paused_decks) {
            player.deck_play(d, true);
        }
        Ok(())
    };
    match instruction {
        Instruction::Toggle if !playing.is_empty() => {
            pause(held);
            Ok(())
        }
        Instruction::Toggle | Instruction::Play => resume(held),
        Instruction::Pause => {
            pause(held);
            Ok(())
        }
        _ => Err(IN_DJ_MODE.to_string()),
    }
}

/// **A track onto a deck** — #416. **Loading while listening starts a mix** (#453): what the
/// player has goes to the other deck, without a gap, and the load to the one named, so the
/// two never collide.
fn load_deck(
    player: &PlayerHandle,
    held: &Held,
    deck: crate::audio::deck::DeckId,
    path: std::path::PathBuf,
    known: crate::audio::deck::Known,
    force: bool,
) -> Result<(), String> {
    if player.mode() == crate::audio::Mode::Listen {
        start_mix(
            player,
            held,
            crate::audio::deck::DeckId::ALL[1 - deck.index()],
        );
    }
    player
        .load_deck(deck, path, known, force)
        .map_err(|e| e.to_string())
}

/// **Into DJ mode, taking what the player has onto `deck`** — #453. Playing or paused, the
/// player's track goes with its grid and at the gain the player gives it; with nothing on
/// the player it is only the mode.
fn start_mix(player: &PlayerHandle, held: &Held, onto: crate::audio::deck::DeckId) {
    use crate::audio::{Mode, State, deck};
    match &held.sounding {
        Some((cue, _)) if player.state() != State::Stopped => {
            let gain = source_of(cue, held.tempo).gain;
            player.hand_over(
                onto,
                cue.path.clone(),
                deck::Known {
                    grid: cue.grid,
                    trim_db: 20.0 * gain.max(1e-6).log10(),
                    recording: Some(cue.recording),
                    phrase: cue.phrase,
                    phrase_starts: gmuse_ids::phrasing::starts_of(&cue.phrase_starts),
                    downbeat: cue.downbeat_ms.map(|ms| ms as f32 / 1000.0),
                    cues: gmuse_ids::phrasing::marks_of(&cue.cues),
                },
            );
        }
        _ => player.set_mode(Mode::Dj),
    }
}

/// Apply one text-language command. Returns whether it was a discontinuity.
fn apply(
    player: &PlayerHandle,
    instruction: Instruction,
    desk: &Librarian,
    // Where `Rescan` reconciles, which only the engine knows.
    roots: &[std::path::PathBuf],
    // **Everything it may change, as one borrow.** The queue, what the `playback` event
    // names, what was spliced, and what is being counted. Separate out-parameters said
    // nothing about how they relate, and adding what is sounding pushed the signature past
    // clippy's limit — they are all one thing, which is what `Held` is.
    //
    // `playing` is set on a load rather than promoted on `Finished`, and forgetting that is
    // why the first version of `next` skipped the audio while telling every view the old
    // track was still playing.
    held: &mut Held,
) -> bool {
    // **Exhaustive, with no catch-all** — #213. Every `Instruction` is something
    // the engine can do, because that is the only way one can be constructed: the
    // boundary's translation from `Command` either produces one or refuses with a
    // reason. So a new variant does not compile until it is handled here, which is
    // the guarantee two source-scraping tests used to approximate.
    match instruction {
        Instruction::Toggle => {
            player.toggle();
            true
        }
        // **One command each, and the decoder already resolves them.** `Play` stores
        // `Playing` only where a track is loaded and `Pause` stores `Paused` only from
        // `Playing`, so each is a single atomic store and neither is a read-modify-write
        // the render callback could observe mid-flight (#225).
        Instruction::Play => {
            player.play();
            true
        }
        Instruction::Pause => {
            player.pause();
            true
        }
        Instruction::Cue => {
            player.cue();
            true
        }
        Instruction::CuePreview => {
            player.cue_preview();
            true
        }
        Instruction::Seek(to) => {
            player.seek(to);
            true
        }
        // A discontinuity like a seek: the position's rate changed, so §7.8 says publish.
        //
        // **And it ends a tempo target** (#407): the last thing said wins, and a pitch fader
        // moved by hand is not a request to keep matching 128.
        Instruction::Speed(to) => {
            held.tempo = None;
            player.set_speed(to);
            true
        }
        // **The strip** — #409. Not a transport discontinuity: the position does not move, so
        // §7.8 has nothing to publish. Acted on all the same, on the render step's next buffer.
        Instruction::Eq(band, gain) => {
            player.set_band(band, gain);
            false
        }
        Instruction::Filter(knob) => {
            player.set_filter(knob);
            false
        }
        // **A deck** — #416. A channel of the mixer beside the player; nothing the queue or the
        // player's playhead cares about.
        Instruction::Deck(deck, op) => {
            // The loop above takes decks first, to say a refusal; this is for any other caller.
            let _ = player.deck_do(deck, op);
            false
        }
        // The loop above takes the focused target first, to say a refusal; for any other caller.
        Instruction::Other(op) => {
            let _ = player.other_do(op);
            false
        }
        Instruction::Focused(op) => {
            let _ = player.focused_do(op);
            false
        }
        // The loop above takes the focus first, to say a refusal; this is for any other caller.
        Instruction::Focus(to) => {
            let _ = player.set_focus(to);
            false
        }
        // **A link** (#677): mixer state, which every view hears of on `params`.
        Instruction::Link(knob, to) => {
            player.set_link(knob, to);
            false
        }
        // The loop above takes key lock first, to say a refusal; this is for any other caller.
        Instruction::KeyLock(to) => {
            let _ = player.set_keylock(match to {
                crate::instruction::Switch::On => true,
                crate::instruction::Switch::Off => false,
                crate::instruction::Switch::Flip => !player.keylock(),
            });
            false
        }
        // **The mixer** — #412. Nothing the queue or the playhead cares about.
        Instruction::Pfl(to) => {
            player.set_pfl(match to {
                crate::instruction::Switch::On => true,
                crate::instruction::Switch::Off => false,
                crate::instruction::Switch::Flip => !player.pfl(),
            });
            false
        }
        Instruction::Routing(to) => {
            player.set_routing(to);
            false
        }
        Instruction::CueMix(mix) => {
            player.set_cue_mix(mix);
            false
        }
        Instruction::SyncBars(to) => {
            player.set_sync_bars(match to {
                crate::instruction::Switch::On => true,
                crate::instruction::Switch::Off => false,
                crate::instruction::Switch::Flip => !player.sync_bars(),
            });
            false
        }
        Instruction::SyncOnLoad(to) => {
            player.set_sync_on_load(match to {
                crate::instruction::Switch::On => true,
                crate::instruction::Switch::Off => false,
                crate::instruction::Switch::Flip => !player.sync_on_load(),
            });
            false
        }
        Instruction::Enter(to) => {
            // The loop above takes modes first, to say a refusal; this is for any other caller.
            let _ = enter(player, held, to);
            false
        }
        Instruction::Record(on) => {
            if on {
                player.record();
            } else {
                player.stop_recording();
            }
            false
        }
        // **Every track to this tempo, starting with the one sounding** — #407. Off puts the
        // record back as cut. Later tracks get theirs in `source_of`.
        Instruction::Tempo(target) => {
            held.tempo = target;
            let tempo = held.sounding.as_ref().and_then(|(cue, _)| cue.tempo);
            player.set_speed(target.map_or(1.0, |t| crate::audio::speed_for(t, tempo)));
            true
        }
        // **Skip to the next track, which the engine answers** — #232 gave it the
        // queue, so `next` no longer needs a view to resolve it.
        //
        // Unlike `NeedNext` this is a *load*, not a splice: the current track is
        // being abandoned rather than played out, so there is nothing to join onto
        // and `pending` is not the right slot.
        Instruction::Next => {
            // **Instant when the window holds it**, which is the common case: a `next` that
            // had to ask would feel like a key that sometimes works.
            let picked = held.queue.skip_next();
            load_picked(player, held, picked)
        }
        // **`prev` is the pool's previous, and always was.** An earlier note here
        // refused it, on the grounds that going back is not the inverse of
        // `take_next` because the queue is consumed by being played from. True, and
        // not what `prev` means: `next::prev` walks the *pool* backwards and never
        // reads the queue, so a view's `prev` has always been "the previous row in
        // the pool's order".
        //
        // A play *history* is still a design question, and a different feature.
        //
        // **Past a few seconds it restarts instead** — #391, `audio::backed`. Decided here
        // and not by the sender, which is D-8's reason: the media keys are another process.
        Instruction::Prev => {
            let heard = held.heard(player.position());
            match crate::audio::backed(held.playing.is_some(), heard, held.prev_restarts_after) {
                crate::audio::Backing::Restart => {
                    player.seek(crate::audio::SeekTo::Absolute(Duration::ZERO));
                    held.restarted = Some(std::time::Instant::now());
                    true
                }
                crate::audio::Backing::Previous => {
                    // **Always asked**, because what precedes the position is never in the
                    // window — a window looks forwards. Loaded on the tick the answer arrives.
                    held.queue.skip_prev();
                    false
                }
            }
        }

        // **A volume change is not a transport discontinuity**, so §7.8 has nothing
        // to say about it and this returns `false` — it still acts, which before
        // #233 it did not.
        Instruction::Volume(fader) => {
            let to = match fader {
                Fader::To(v) => v,
                Fader::By(d) => player.volume() + d,
            };
            player.set_volume(to);
            false
        }

        // **A rating is about what is playing**, which is the one subject the engine
        // has without a view. The view's fallback — rate whatever is under the
        // cursor — is a view's, and an `Instruction` carries no cursor by I9.
        Instruction::Rate(stars) => {
            let Some(recording) = held
                .playing
                .as_deref()
                .and_then(|r| r.parse::<uuid::Uuid>().ok())
                .map(gmuse_ids::id::Id::from_uuid)
            else {
                return false;
            };
            // **Named, not written** — #257. `history::now_ms` was read here for a fact the
            // audio crate had no business appending; whoever appends decides when, because a
            // stamp is part of the write.
            desk.want(Wanted::Rate { recording, stars });
            false
        }

        // **What plays next** — §6 assigns these to the control thread.
        Instruction::Mode(which, to) => {
            held.queue.set_mode(which, to);
            false
        }
        Instruction::Scope(to) => {
            let mode = match to {
                ScopeTo::Set(mode) => mode,
                ScopeTo::Cycle => held.queue.scope().cycle(),
            };
            held.queue.set_scope(mode);
            false
        }

        // **A scan is the librarian's job.** Routed rather than duplicated: `roots`
        // lives on the engine and the appender is the only thing that may start one
        // (#237).
        // **Not a transport discontinuity**: it changes what a later reroute does,
        // and nothing now.
        Instruction::OnDeviceGone(to) => {
            player.set_on_device_gone(to);
            false
        }
        // A setting, so nothing moves now.
        Instruction::PrevRestartsAfter(to) => {
            held.prev_restarts_after = to;
            false
        }

        Instruction::Rescan => {
            desk.want(Wanted::Rescan {
                roots: roots.to_vec(),
            });
            false
        }
    }
}

/// Load whatever the queue picked, or do nothing if it picked nothing.
///
/// Shared by `Next` and `Prev`, which differ only in how the pick is made — and
/// having them differ in anything else is how the first version of `next` came to
/// tell every view the old track was still playing.
fn load_picked(player: &PlayerHandle, held: &mut Held, picked: Option<super::window::Cue>) -> bool {
    // **Resolves nothing** — #257. The cue arrived with a path the librarian chose and a
    // recording to name, so there is no library question left to ask here. That this
    // function used to take a `Desk` is the whole of what moved.
    let Some(cue) = picked else {
        // The programme ran out, or its next row is not held on this device.
        return false;
    };
    held.pending = None;
    held.playing = Some(cue.recording.to_string());
    player.load(source_of(&cue, held.tempo));
    held.loaded(cue);
    true
}

/// §7.8's payload for the main player.
///
/// **No `deck` field.** §7.8 says the topic carries "transport state for the
/// main player *and* each deck"; this is the main player, and #224 settled that
/// the player is a deck plus a queue rather than a deck. A `deck` key here would
/// claim a deck exists.
/// What is sounding, from the player, the shared atomics and the loop's own idea of
/// which recording it is.
///
/// **One function, two callers** — `playback_event` frames it as an event and
/// `Ask::Playing` hands it back as a reply. They were written separately first and
/// the position base was subtracted in only one of them, which is exactly the kind
/// of disagreement a snapshot is supposed to resolve rather than add to.
fn sounded(
    player: &PlayerHandle,
    shared: &Arc<Shared>,
    recording: Option<&str>,
    // **Which programme entry**, so "up next" has an anchor. Passed rather than read off a
    // handle, because what is sounding is the control thread's and this function is shared
    // with `playback_event`, which has the same three sources and no more.
    entry: Option<u64>,
    lost: bool,
) -> Sounded {
    let sounding = shared.sounding();
    // **Into this track, not into the stream** — I13, I17, #246.
    //
    // A gapless transition deliberately does not flush, so the frame counter runs
    // straight across the join and the segment is what makes it mean anything to a
    // person (`track_base` before #405, which was a segment at speed 1);
    // `PlayerHandle::position` has always read it. The
    // wire carried the raw stream offset, so an attached view's clock never reset at
    // a join and ran past the track's own duration — honest locally, silently wrong
    // one process away, which is #212's shape exactly.
    //
    // Subtracted here rather than sent as a second field, because a stream offset is
    // not a user-facing grain (I17) and nothing asks for one. It also makes a track
    // change the position discontinuity §7.8 already lists it as.
    // **Track frames, at whatever speed** — #405. One read, so the position and the rate
    // below come from the same segment.
    let segment = shared.segment();
    Sounded {
        entry,
        state: player.state(),
        recording: recording.map(str::to_owned),
        pos_frames: sounding.map(|s| segment.track_at(s.frame)),
        generation: shared.generation(),
        sample_rate: player.device_rate(),
        // **Zero when nothing is sounding** — #212, I13.
        //
        // A client extrapolates position locally between discontinuities (§7.8), so
        // it needs to know when *not* to. A lost device stops the render step, which
        // freezes `position_frames` — so the local `PlayerHandle::position` is honest
        // by construction and a remote one was not: it took the frozen position, reset
        // its own clock, and advanced forever while nothing played.
        //
        // `rate` is the field that already means this, and since #405 it is the speed: a
        // client extrapolates track time at it, which is what §7.8 always said it was for.
        // A stalled stream is rate 0, the same quantity honestly measured rather than a
        // fourth run state invented for the case.
        rate: if lost { 0.0 } else { segment.speed },
        fader: player.volume(),
        // The tempo target is the control thread's, so the one caller that has it sets it.
        mixing: player.mixing(),
    }
}

/// **The mixing, with the tempo target only this thread holds** — #419.
fn mixing_of(player: &PlayerHandle, tempo: Option<f64>) -> Mixing {
    Mixing {
        tempo,
        ..player.mixing()
    }
}

/// **The mixing, on `params`** — #419. Keyed apart from the fader, so a held volume key
/// coalescing (§7.10) never swallows a mixing change or the other way round.
fn mixer_event(mixing: &Mixing) -> Event {
    Event::keyed(
        Topic::Params,
        "mixer",
        serde_json::json!({ "mixer": mixing }),
    )
}

/// **How long the loop waits for a request before it wakes on its own** — #426: a thirtieth of
/// a second while there is sound to meter, a twentieth otherwise. At the twentieth, a view
/// drawing thirty frames a second redrew one in three from the window before, and a meter
/// judders at exactly that; idle, nothing is metered and the twentieth is enough.
fn tick(metering: bool) -> Duration {
    if metering {
        Duration::from_millis(33)
    } else {
        Duration::from_millis(50)
    }
}

/// **Whether the audio callback is still running** — #679.
///
/// The callback bumps [`Shared::renders`] every buffer, silent or not, so a count that
/// stands still for [`Pulse::STALL`] means the stream has stopped. **A gap between two looks
/// starts the wait again**: when the machine sleeps, this thread sleeps with the callback,
/// and on waking the count has not moved for as long as the machine slept. A gap longer than
/// [`Pulse::GAP`] is that, and the callback gets a fresh [`Pulse::STALL`] to come back.
struct Pulse {
    seen: u64,
    since: std::time::Instant,
    looked: std::time::Instant,
}

impl Pulse {
    /// Seconds of standing still that make a stalled stream. A device's buffer is a few
    /// milliseconds, so three seconds is hundreds of missed callbacks.
    const STALL: Duration = Duration::from_secs(3);
    /// Longer than this between two looks means this thread was not running either. The
    /// loop looks every 33 or 50 ms.
    const GAP: Duration = Duration::from_secs(1);

    fn new(now: std::time::Instant) -> Self {
        Pulse {
            seen: 0,
            since: now,
            looked: now,
        }
    }

    /// Whether the callback has stood still for [`Pulse::STALL`], given its count `now`.
    fn stalled(&mut self, renders: u64, now: std::time::Instant) -> bool {
        if renders != self.seen || now.saturating_duration_since(self.looked) > Self::GAP {
            self.seen = renders;
            self.since = now;
        }
        self.looked = now;
        now.saturating_duration_since(self.since) >= Self::STALL
    }
}

/// **The fader position, on `params`** — #366.
///
/// Its own function so the shape a view reads is written down once, and a test can
/// hold the body without starting a stream.
fn params_event(fader: f32) -> Event {
    Event::keyed(
        Topic::Params,
        "fader",
        serde_json::json!({ "fader": fader }),
    )
}

fn playback_event(
    player: &PlayerHandle,
    shared: &Arc<Shared>,
    told: Told,
    recording: Option<&str>,
    // Which programme entry is sounding — the anchor a view pages "up next" from.
    entry: Option<u64>,
    // Whether the device has gone, so the position is not advancing (#212).
    lost: bool,
) -> Event {
    // **`told` rather than a fresh read, for the two fields that name the stream.**
    //
    // The loop decided this event was worth publishing by comparing `told` to what it
    // last announced; re-reading the state here could describe a *different* moment
    // than the one that triggered the publish. `sounded` supplies everything that is
    // a measurement rather than a decision.
    let now = sounded(player, shared, recording, entry, lost);
    let at_ns = shared.sounding().map(|s| s.at_nanos);
    Event::new(
        Topic::Playback,
        serde_json::json!({
            "state": match told.state {
                State::Playing => "playing",
                State::Paused => "paused",
                State::Stopped => "stopped",
            },
            "recording": now.recording,
            "pos_frames": now.pos_frames,
            "stream_generation": told.generation,
            "sample_rate": now.sample_rate,
            "at_ns": at_ns,
            "rate": now.rate,
        }),
    )
}

#[cfg(test)]
mod tests {

    /// **Meters at thirty a second, idle at twenty** — #426. Its own test because a rate is
    /// what a loaded machine measures worst: a shell test counting events could not tell a
    /// thirtieth from a twentieth at a load of sixty.
    #[test]
    fn the_loop_wakes_thirty_times_a_second_while_it_meters() {
        assert!(tick(true) <= Duration::from_millis(34), "{:?}", tick(true));
        assert_eq!(tick(false), Duration::from_millis(50));
    }
    /// **A splice is counted when it joins, not when it is handed over** — #257.
    ///
    /// `set_next` gives the decoder a track to join onto the end of the current one, which can
    /// be two minutes before anybody hears it. Counting there would credit the play to
    /// whichever track was still playing — the same confusion that made the `playback` event
    /// name the wrong recording until `pending` was added.
    #[test]
    fn a_spliced_track_is_not_counted_until_it_joins() {
        let mut held = Held {
            queue: super::super::queue::Playing::new(),
            playing: None,
            pending: None,
            next_cue: None,
            resuming: None,
            sounding: None,
            announced: 0,
            folded: 0,
            generation: 0,
            prev_restarts_after: crate::audio::PREV_RESTARTS_AFTER,
            restarted: None,
            withdrawn: None,
            tempo: None,
            paused_decks: Vec::new(),
            handing_back: None,
        };

        let first = a_cue(1);
        held.loaded(first.clone());
        assert_eq!(
            held.sounding.as_ref().map(|(c, _)| c.token),
            Some(1),
            "a load did not start sounding"
        );

        // Spliced while the first is still playing.
        held.spliced(a_cue(2));
        assert_eq!(
            held.sounding.as_ref().map(|(c, _)| c.token),
            Some(1),
            "the splice was counted against the track still playing"
        );

        // The join reaches the output.
        held.joined();
        assert_eq!(
            held.sounding.as_ref().map(|(c, _)| c.token),
            Some(2),
            "the join did not promote what was spliced"
        );
        assert!(
            !held.sounding.as_ref().unwrap().1,
            "it started already counted"
        );
        assert!(held.next_cue.is_none(), "the splice was promoted and kept");
    }

    /// **A load abandons what was spliced behind it.** Pressing next mid-track means the
    /// track that was queued to join never sounds, so it must not be promoted later.
    #[test]
    fn a_load_discards_a_splice_that_will_never_sound() {
        let mut held = Held {
            queue: super::super::queue::Playing::new(),
            playing: None,
            pending: None,
            next_cue: None,
            resuming: None,
            sounding: None,
            announced: 0,
            folded: 0,
            generation: 0,
            prev_restarts_after: crate::audio::PREV_RESTARTS_AFTER,
            restarted: None,
            withdrawn: None,
            tempo: None,
            paused_decks: Vec::new(),
            handing_back: None,
        };
        held.loaded(a_cue(1));
        held.spliced(a_cue(2));
        held.loaded(a_cue(3));

        assert!(
            held.next_cue.is_none(),
            "an abandoned splice survived a load"
        );
        held.joined();
        assert_eq!(
            held.sounding.as_ref().map(|(c, _)| c.token),
            None,
            "a join after a load promoted nothing, so it cleared what was sounding"
        );
    }

    /// **`prev` past the threshold restarts the same entry, and keeps it paused** — #391.
    ///
    /// Driven through `apply` against a player with no device, so it is the engine's decision
    /// and not the rule's that is asserted. **The entry is asserted apart from the position**:
    /// a `prev` that went back a track and loaded something would also land near zero.
    #[test]
    fn prev_past_the_threshold_restarts_the_same_entry() {
        let dir = std::env::temp_dir().join("gmuse-prev-restarts");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let track = dir.join("tone.wav");
        // Twenty seconds, so the playhead can be well past three and still inside it.
        crate::audio::tests::wav(&track, 48_000 * 20);

        let player = PlayerHandle::headless(
            PlayerConfig {
                device: None,
                rate: None,
                resample: Default::default(),
                volume: 1.0,
                on_device_gone: Default::default(),
                recordings: None,
            },
            null::Pace::Fast,
        )
        .expect("a player with no device");
        // **Put there, not played there**: the renderer runs flat out, so playing to a point
        // overshoots it — to the end of the track, the first time this was written.
        player.load(crate::audio::TrackSource::plain(&track));
        player.pause();
        player.seek(crate::audio::SeekTo::Absolute(Duration::from_secs(10)));
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while player.position() < Duration::from_secs(5) && std::time::Instant::now() < deadline {
            std::thread::yield_now();
        }
        let before = player.position();
        assert!(
            before >= crate::audio::PREV_RESTARTS_AFTER,
            "the playhead never got past the threshold, so this asks nothing: {before:?}"
        );

        let (ask_tx, asks) = unbounded();
        let (want_tx, _wants) = unbounded();
        let desk = Librarian::new(
            ask_tx,
            want_tx,
            Arc::new(std::sync::atomic::AtomicU64::new(0)),
        );
        let mut held = Held {
            queue: super::super::queue::Playing::new(),
            playing: Some("a recording".into()),
            pending: None,
            next_cue: None,
            resuming: None,
            sounding: None,
            announced: 0,
            folded: 0,
            generation: 0,
            prev_restarts_after: crate::audio::PREV_RESTARTS_AFTER,
            restarted: None,
            withdrawn: None,
            tempo: None,
            paused_decks: Vec::new(),
            handing_back: None,
        };
        held.loaded(a_cue(7));

        let moved = apply(&player, Instruction::Prev, &desk, &[], &mut held);

        assert!(
            moved,
            "a restart is a position discontinuity and was not announced"
        );
        assert!(!held.queue.going_back(), "it went back a track instead");
        assert_eq!(
            held.sounding.as_ref().map(|(c, _)| c.token),
            Some(7),
            "the entry sounding changed"
        );
        held.queue.tick(&desk);
        assert!(
            asks.try_recv().is_err(),
            "the librarian was asked for a track"
        );

        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while player.position() >= Duration::from_secs(1) && std::time::Instant::now() < deadline {
            std::thread::yield_now();
        }
        assert!(
            player.position() < Duration::from_secs(1),
            "it did not go back to the top: {:?}",
            player.position()
        );
        assert_eq!(
            player.state(),
            State::Paused,
            "a restart started a paused track"
        );
    }

    /// **A second `prev` straight after a restart goes back, even before the seek lands** —
    /// #391. The position is still the old one for a moment; `heard` caps it by the time
    /// since the restart, which is what `3z` relies on.
    #[test]
    fn a_prev_just_after_a_restart_reads_as_the_top() {
        let mut held = Held {
            queue: super::super::queue::Playing::new(),
            playing: Some("a recording".into()),
            pending: None,
            next_cue: None,
            resuming: None,
            sounding: None,
            announced: 0,
            folded: 0,
            generation: 0,
            prev_restarts_after: crate::audio::PREV_RESTARTS_AFTER,
            restarted: None,
            withdrawn: None,
            tempo: None,
            paused_decks: Vec::new(),
            handing_back: None,
        };
        let stale = Duration::from_secs(90);
        assert_eq!(
            held.heard(stale),
            stale,
            "with no restart the position is read as it is"
        );

        held.restarted = Some(std::time::Instant::now());
        assert!(
            held.heard(stale) < crate::audio::PREV_RESTARTS_AFTER,
            "a stale position straight after a restart would restart again"
        );

        held.loaded(a_cue(8));
        assert_eq!(
            held.heard(stale),
            stale,
            "a load did not forget the restart"
        );
    }

    /// **A splice the decoder let go of is offered again, not skipped** — #388.
    ///
    /// The queue here is empty, so anything this answers came from the dropped splice. And
    /// **only when it was dropped**: a splice still waiting for its join is not offered
    /// again, because a second `NeedNext` before the join is also what a track shorter than
    /// the ring asks, and that one wants the track after.
    #[test]
    fn a_dropped_splice_is_offered_again() {
        let mut held = Held {
            queue: super::super::queue::Playing::new(),
            playing: None,
            pending: None,
            next_cue: None,
            resuming: None,
            sounding: None,
            announced: 0,
            folded: 0,
            generation: 0,
            prev_restarts_after: crate::audio::PREV_RESTARTS_AFTER,
            restarted: None,
            withdrawn: None,
            tempo: None,
            paused_decks: Vec::new(),
            handing_back: None,
        };
        assert!(
            held.splice_next().is_none(),
            "an empty queue offered something"
        );
        held.spliced(a_cue(5));
        assert!(
            held.splice_next().is_none(),
            "a splice still waiting for its join was offered again"
        );
        held.unspliced();
        assert_eq!(held.splice_next().map(|c| c.token), Some(5));
        held.spliced(a_cue(5));
        held.joined();
        assert!(
            held.splice_next().is_none(),
            "a splice that joined was offered again"
        );
    }

    /// **Under a tempo target each cue plays at its own speed; without one, the fader's** —
    /// #407. `None` is not 1.0: it leaves the pitch fader where the person put it.
    #[test]
    fn a_tempo_target_sets_each_cues_speed() {
        let mut cue = a_cue(1);
        cue.tempo = Some(125.0);
        let speed = source_of(&cue, Some(128.0))
            .speed
            .expect("a speed under a target");
        assert!((speed - 128.0 / 125.0).abs() < 1e-12, "{speed}");
        assert_eq!(
            source_of(&cue, None).speed,
            None,
            "no target, so the fader decides"
        );
        cue.tempo = None;
        assert_eq!(
            source_of(&cue, Some(128.0)).speed,
            Some(1.0),
            "no tempo: as cut"
        );
    }

    fn a_cue(token: u64) -> super::super::window::Cue {
        super::super::window::Cue {
            token,
            recording: gmuse_ids::id::Id::derived(&token.to_le_bytes()),
            encoding: gmuse_ids::id::Id::derived(&token.to_be_bytes()),
            length: std::time::Duration::from_secs(200),
            path: std::path::PathBuf::from("/nowhere.flac"),
            track_db: None,
            track_peak: None,
            album_db: None,
            album_peak: None,
            tempo: None,
            grid: None,
            phrase: None,
            phrase_starts: Default::default(),
            downbeat_ms: None,
            cues: Vec::new(),
        }
    }

    use super::*;

    /// **Entering DJ mode hands the player's track to deck a, and leaving waits for the decks**
    /// — #453. A real file plays on a headless engine; `dj` must put that file on deck a with
    /// the cue's grid and the player's gain as its trim (−6 dB of ReplayGain, so −6 dB),
    /// playing, not from its top, with the player paused. `listen` is then refused
    /// while the deck plays, and taken once it is paused. With nothing on the player, `dj`
    /// is only the mode.
    #[test]
    fn entering_dj_mode_hands_the_track_to_a_deck() {
        use crate::audio::{Mode, PlayerConfig, State, deck::DeckId, null};
        let dir = std::env::temp_dir().join(format!("gmuse-dj-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let track = dir.join("sine.wav");
        crate::audio::tests::wav(&track, 48_000 * 10);
        let player = PlayerHandle::headless(PlayerConfig::default(), null::Pace::RealTime).unwrap();
        let mut held = Held {
            queue: super::super::queue::Playing::new(),
            playing: None,
            pending: None,
            next_cue: None,
            resuming: None,
            sounding: None,
            announced: 0,
            folded: 0,
            generation: 0,
            prev_restarts_after: crate::audio::PREV_RESTARTS_AFTER,
            restarted: None,
            withdrawn: None,
            tempo: None,
            paused_decks: Vec::new(),
            handing_back: None,
        };
        // Nothing on the player: only the mode.
        assert_eq!(enter(&player, &mut held, Mode::Dj), Ok(()));
        assert_eq!(player.mode(), Mode::Dj);
        assert!(!player.deck_loaded(DeckId::A), "a deck loaded from nothing");
        assert_eq!(enter(&player, &mut held, Mode::Listen), Ok(()));

        let grid = crate::audio::deck::Grid {
            bpm_milli: 124_000,
            first_beat_us: 0,
            bar_phase: 0,
            analyser: 1,
        };
        let mut cue = a_cue(1);
        cue.path = track.clone();
        cue.track_db = Some(-6.0);
        cue.grid = Some(grid);
        player.load(source_of(&cue, None));
        player.play();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while player.position() < Duration::from_millis(300) {
            assert!(
                std::time::Instant::now() < deadline,
                "the player never played"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        held.sounding = Some((cue, false));
        // **Key lock goes with it** (#501), where the build has it — at a speed off its own,
        // where it is a pitch being kept.
        let lock = crate::audio::deck::KEY_LOCK;
        assert_eq!(player.set_keylock(lock), Ok(()));
        player.set_speed(1.04);
        // The speed is the decoder's to apply: waited for, or the handover reads the old one.
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while (player.speed() - 1.04).abs() > 1e-9 {
            assert!(std::time::Instant::now() < deadline, "the speed never took");
            std::thread::sleep(Duration::from_millis(5));
        }
        // Deck a unlocked first — key lock is on by default where the build has it — so the
        // lock it has after the handover is the one the player handed over.
        let _ = player.deck_do(
            DeckId::A,
            crate::instruction::DeckOp::KeyLock(crate::instruction::Switch::Off),
        );
        assert!(!player.deck_keylock(DeckId::A), "deck a was locked already");

        assert_eq!(enter(&player, &mut held, Mode::Dj), Ok(()));
        assert_eq!(player.mode(), Mode::Dj);
        assert_eq!(
            player.deck_keylock(DeckId::A),
            lock,
            "the key lock stayed behind"
        );
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        // The grid is said by the loader once the render step has the buffer, a tick after.
        while !player.deck_playing(DeckId::A) || player.deck_grid(DeckId::A).is_none() {
            assert!(
                std::time::Instant::now() < deadline,
                "the deck never took over"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(player.state(), State::Paused, "the player is still playing");
        assert_eq!(player.deck_grid(DeckId::A), Some(grid));
        let trim = player.deck_trim(DeckId::A);
        assert!((trim + 6.0).abs() < 0.01, "the trim is {trim}");
        let at = player.deck_position(DeckId::A).unwrap();
        assert!(
            at >= Duration::from_millis(300),
            "the deck started from {at:?}"
        );

        assert!(
            enter(&player, &mut held, Mode::Listen).is_err(),
            "left with a deck playing"
        );
        assert_eq!(player.mode(), Mode::Dj);
        player.deck_play(DeckId::A, false);
        assert_eq!(enter(&player, &mut held, Mode::Listen), Ok(()));
        assert_eq!(player.mode(), Mode::Listen);

        // **Loading onto a deck while listening starts a mix**, with what is playing on the
        // other deck: a load onto a puts the player's track on b.
        player.play();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while player.state() != State::Playing {
            assert!(
                std::time::Instant::now() < deadline,
                "the player never resumed"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(
            !player.deck_loaded(DeckId::B),
            "deck b held something already"
        );
        load_deck(
            &player,
            &held,
            DeckId::A,
            track.clone(),
            crate::audio::deck::Known::default(),
            true,
        )
        .unwrap();
        assert_eq!(
            player.mode(),
            Mode::Dj,
            "a load while listening is not a mix"
        );
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !player.deck_playing(DeckId::B) {
            assert!(
                std::time::Instant::now() < deadline,
                "what was playing never went to deck b"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(
            !player.deck_playing(DeckId::A),
            "the load onto a is playing"
        );

        // **Mixing, the player's transport is the mix's** (#462): play/pause pauses what was
        // sounding — deck b, and not deck a, which was stopped — and brings back only that;
        // the rest of the player's transport is refused rather than moving a silent player.
        assert!(is_the_players(Instruction::Toggle));
        assert_eq!(
            mixing_transport(&player, &mut held, Instruction::Toggle),
            Ok(())
        );
        assert!(
            !player.deck_playing(DeckId::B),
            "the toggle left deck b playing"
        );
        assert_eq!(
            player.state(),
            State::Paused,
            "the toggle reached the player"
        );
        assert_eq!(
            mixing_transport(&player, &mut held, Instruction::Toggle),
            Ok(())
        );
        assert!(
            player.deck_playing(DeckId::B),
            "the toggle did not bring deck b back"
        );
        assert!(
            !player.deck_playing(DeckId::A),
            "the toggle started a deck that was stopped"
        );
        assert!(mixing_transport(&player, &mut held, Instruction::Next).is_err());
        assert!(!is_the_players(Instruction::Enter(Mode::Listen)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// **Leaving DJ mode hands the deck the mix was heading to back to the player** — #456.
    /// Deck b starts first and deck a after it, both with their faders up: `listen` must
    /// take deck a — the one started last — and stop deck b, carry deck a's speed to the
    /// player, and ask for deck a's recording at its place. Once the player is paused there,
    /// as the queue would leave it, the loop tells the render step, which swaps them: the
    /// player plays and deck a does not. A deck holding a file the library was not asked
    /// about is refused, said, as nothing could start a queue from it.
    #[test]
    fn leaving_dj_mode_hands_the_deck_back_to_the_player() {
        use crate::audio::{Mode, PlayerConfig, State, deck::DeckId, deck::Known, null};
        let dir = std::env::temp_dir().join(format!("gmuse-back-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let track = dir.join("sine.wav");
        crate::audio::tests::wav(&track, 48_000 * 20);
        let player = PlayerHandle::headless(PlayerConfig::default(), null::Pace::RealTime).unwrap();
        let mut held = Held {
            queue: super::super::queue::Playing::new(),
            playing: None,
            pending: None,
            next_cue: None,
            resuming: None,
            sounding: None,
            announced: 0,
            folded: 0,
            generation: 0,
            prev_restarts_after: crate::audio::PREV_RESTARTS_AFTER,
            restarted: None,
            withdrawn: None,
            tempo: None,
            paused_decks: Vec::new(),
            handing_back: None,
        };
        let wait = |what: &str, done: &dyn Fn() -> bool| {
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            while !done() {
                assert!(std::time::Instant::now() < deadline, "{what}");
                std::thread::sleep(Duration::from_millis(10));
            }
        };
        let cue = a_cue(7);
        let load = |deck: DeckId, recording| {
            player
                .load_deck(
                    deck,
                    track.clone(),
                    Known {
                        recording,
                        ..Default::default()
                    },
                    true,
                )
                .unwrap();
        };
        player.set_mode(Mode::Dj);

        // A deck holding a file the library was not asked about cannot be handed back.
        load(DeckId::B, None);
        wait("deck b never loaded", &|| player.deck_loaded(DeckId::B));
        player.deck_play(DeckId::B, true);
        wait("deck b never started", &|| {
            player.deck_started(DeckId::B) > 0
        });
        assert!(
            hand_back(&player, &mut held).is_err(),
            "no recording, and handed back"
        );
        assert_eq!(player.mode(), Mode::Dj);

        // Deck a, started after it: the track the mix was heading to.
        load(DeckId::A, Some(cue.recording));
        wait("deck a never loaded", &|| {
            player.deck_recording(DeckId::A).is_some()
        });
        player.set_deck_rate(DeckId::A, 1.02);
        // **And its key lock comes back with it** (#501).
        let lock = crate::audio::deck::KEY_LOCK;
        assert_eq!(player.set_deck_keylock(DeckId::A, lock), Ok(()));
        assert!(!player.keylock(), "the player was locked already");
        player.deck_play(DeckId::A, true);
        wait("deck a never started", &|| {
            player.deck_started(DeckId::A) > player.deck_started(DeckId::B)
        });
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(hand_back(&player, &mut held), Ok(()));
        assert_eq!(player.mode(), Mode::Listen);
        let (deck, at, _) = held.handing_back.expect("nothing is being handed back");
        assert_eq!(deck, DeckId::A, "not the deck started last");
        assert!(at >= Duration::from_millis(250), "asked for at {at:?}");
        assert!(
            !player.deck_playing(DeckId::B),
            "the other deck still plays"
        );
        // The decoder takes the speed on its own thread, a moment after it is asked.
        wait("the speed did not carry", &|| {
            (player.speed() - 1.02).abs() < 1e-6
        });
        assert_eq!(player.keylock(), lock, "the key lock did not come back");
        assert_eq!(held.resuming, Some(at));

        // **The queue's load, as the tick does it**: the track, there, paused.
        let mut cue = cue;
        cue.path = track.clone();
        player.load(source_of(&cue, None));
        player.seek(crate::audio::SeekTo::Absolute(at));
        player.pause();
        held.resuming = None;
        held.sounding = Some((cue, false));
        wait("the player never paused there", &|| {
            player.state() == State::Paused
                && (player.position().as_secs_f64() - at.as_secs_f64()).abs() < 0.75
        });
        ready_to_hand_back(&player, &mut held);
        assert!(held.handing_back.is_none(), "the loop did not hand it over");
        wait("the render step never swapped them", &|| {
            player.state() == State::Playing && !player.deck_playing(DeckId::A)
        });
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// **The retry honours the config that opened the first stream, and gives up only
    /// when asked to stop** — #241.
    ///
    /// This is where the policy lives, so this is what is worth testing: that it keeps
    /// asking, that it hands back the first device it gets, and that a stop reaches it
    /// while it is waiting. A poll rather than an event because after a `DeviceLost` no
    /// callback runs and cpal has no `DeviceChanged` to give — so "keeps asking" is the
    /// whole mechanism.
    #[test]
    fn waiting_for_a_device_keeps_asking_until_one_answers() {
        let tries = std::sync::atomic::AtomicUsize::new(0);
        let cfg = PlayerConfig {
            device: Some("an interface".into()),
            rate: None,
            resample: Default::default(),
            volume: 0.25,
            on_device_gone: Default::default(),
            recordings: None,
        };
        let open = |asked: PlayerConfig| {
            // **The config is passed through unchanged**, which is the decision: a
            // named device is waited for and nothing else is taken.
            assert_eq!(asked.device.as_deref(), Some("an interface"));
            assert_eq!(
                asked.volume, 0.25,
                "and the fader position survives a rebuild"
            );
            let n = tries.fetch_add(1, Ordering::Relaxed);
            if n < 2 {
                Err(crate::audio::AudioError::Device("not yet".into()))
            } else {
                PlayerHandle::headless(asked, null::Pace::Fast)
            }
        };

        let stop = Arc::new(AtomicBool::new(false));
        let player = wait_for_a_device(&open, &cfg, &stop);
        assert!(player.is_some(), "it gave up while a device was coming");
        assert_eq!(
            tries.load(Ordering::Relaxed),
            3,
            "it asked twice more after being refused"
        );
    }

    /// **A stop reaches it while it is waiting**, or an engine with no device could not
    /// be shut down — #241.
    #[test]
    fn waiting_for_a_device_stops_when_asked() {
        let stop = Arc::new(AtomicBool::new(false));
        {
            let stop = Arc::clone(&stop);
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(50));
                stop.store(true, Ordering::Release);
            });
        }
        let cfg = PlayerConfig {
            device: None,
            rate: None,
            resample: Default::default(),
            volume: 1.0,
            on_device_gone: Default::default(),
            recordings: None,
        };
        let never = |_: PlayerConfig| Err(crate::audio::AudioError::Device("gone".into()));
        let waited = std::time::Instant::now();
        assert!(
            wait_for_a_device(&never, &cfg, &stop).is_none(),
            "it produced a device from a closure that never yields one"
        );
        assert!(
            waited.elapsed() < Duration::from_secs(5),
            "it did not notice the stop for {:?}",
            waited.elapsed()
        );
    }

    /// **The reported position is into the track, not into the stream** — I13, I17, #246.
    ///
    /// A gapless transition deliberately does not flush, so `position_frames` runs
    /// straight across the join and `Shared::track_base` is what makes it a position
    /// rather than an offset. `PlayerHandle::position` has always subtracted it; the
    /// wire did not, so an attached view's clock never reset at a join and climbed
    /// past the duration of the track it was naming.
    ///
    /// **A unit test rather than a socket one, because the natural join is a clock.**
    /// The first version waited for a real gapless advance under the null renderer and
    /// passed alone and failed inside `just ci` — thirty-four other tests starving the
    /// renderer meant the 1-second track had not reached its join inside a 25-second
    /// window, and it reported `[1024, 1632, 1760]`, three positions from the first
    /// track. A test whose verdict depends on machine load is worse than no test.
    ///
    /// So the join is *stated* instead of waited for: a mapping at a known frame and a
    /// `track_base` under it is exactly the state the decoder leaves behind, and the
    /// subtraction is the whole claim.
    #[test]
    fn the_reported_position_is_relative_to_the_current_track() {
        let player = PlayerHandle::headless(
            PlayerConfig {
                device: None,
                rate: None,
                resample: Default::default(),
                volume: 1.0,
                on_device_gone: Default::default(),
                recordings: None,
            },
            null::Pace::Fast,
        )
        .expect("a headless player");
        // **Not the player's own `Shared`.** `playback_event` takes the two separately,
        // and the headless renderer at `Pace::Fast` republishes its mapping in a tight
        // loop — a first version wrote a frame into the live one and read back the
        // renderer's next value, reporting 0 for a reason that had nothing to do with
        // the subtraction under test. So the player supplies only the device rate, and
        // the state being asserted about is stated here.
        let shared = std::sync::Arc::new(crate::audio::Shared::new());
        let generation = 1;
        shared
            .stream_generation
            .store(generation, Ordering::Release);

        // The state a join leaves: the stream is 48,000 frames in, and the track
        // playing started at 47,616 of them. `announce_boundaries` stores the base
        // before it sends the `Loaded`, so this ordering is the real one.
        shared.map_frame.store(48_000, Ordering::Relaxed);
        shared.map_at_nanos.store(1, Ordering::Relaxed);
        shared.map_generation.store(generation, Ordering::Relaxed);
        shared.map_latency_nanos.store(0, Ordering::Relaxed);
        // Even, so the mapping reads as complete rather than mid-write.
        shared.map_seq.store(2, Ordering::Release);
        shared.set_segment(crate::audio::Segment {
            device: 47_616,
            track: 0,
            speed: 1.0,
        });

        // **The instrument is attached**, and this is the assertion that proves it:
        // `sounding()` refuses a torn or stale mapping by returning `None`, and
        // `pos_frames` would then be `null` — which is not zero and not 384, but would
        // sail past a check that only looked for "not 48,000".
        assert!(
            shared.sounding().is_some(),
            "the mapping was refused, so the event below has no position to report"
        );

        let told = Told {
            state: crate::audio::State::Playing,
            generation,
        };
        let event = playback_event(&player, &shared, told, Some("a-recording"), None, false);

        assert_eq!(
            event.body["pos_frames"].as_u64(),
            Some(384),
            "the wire carried the stream offset rather than the position in the track"
        );
    }

    /// **A count that stands still for three seconds is a stalled stream** — #679, looked at
    /// every 50 ms as the loop does.
    #[test]
    fn a_callback_that_stops_is_found_after_three_seconds() {
        let start = std::time::Instant::now();
        let at = |ms: u64| start + Duration::from_millis(ms);
        let mut pulse = Pulse::new(start);

        // Running: the count moves every look, for ten seconds.
        for (i, ms) in (50..10_000).step_by(50).enumerate() {
            assert!(
                !pulse.stalled(i as u64 + 1, at(ms)),
                "a running callback at {ms} ms"
            );
        }
        // Its last move is the look at 10 s: still running at 12.95 s, stalled at 13 s.
        let stopped = 10_000u64 / 50;
        let mut found = None;
        for ms in (10_000..14_000).step_by(50) {
            if pulse.stalled(stopped, at(ms)) {
                found = Some(ms);
                break;
            }
        }
        assert_eq!(
            found,
            Some(13_000),
            "found three seconds after its last move"
        );
    }

    /// **A machine waking from sleep is no stall** — #679. The loop slept with the callback,
    /// so its next look sees a count that has not moved in an hour.
    #[test]
    fn a_sleep_gives_the_callback_a_fresh_three_seconds() {
        let start = std::time::Instant::now();
        let at = |ms: u64| start + Duration::from_millis(ms);
        let mut pulse = Pulse::new(start);
        assert!(!pulse.stalled(1, at(50)));

        let woke = 3_600_000;
        assert!(
            !pulse.stalled(1, at(woke)),
            "the hour asleep counted as a stall"
        );
        let mut found = None;
        for ms in (woke + 50..woke + 4_000).step_by(50) {
            if pulse.stalled(1, at(ms)) {
                found = Some(ms - woke);
                break;
            }
        }
        assert_eq!(
            found,
            Some(3_000),
            "a callback that never came back after the sleep, found when"
        );
    }

    /// **The callback's own count moves** — #679: a headless stream's renders go up, so the
    /// pulse has something to read. Without this the two tests above hold for a count nothing
    /// bumps.
    #[test]
    fn a_running_stream_counts_its_callbacks() {
        let player = PlayerHandle::headless(
            PlayerConfig {
                device: None,
                rate: None,
                resample: Default::default(),
                volume: 1.0,
                on_device_gone: Default::default(),
                recordings: None,
            },
            null::Pace::Fast,
        )
        .expect("a headless player");
        let before = player.shared().renders.load(Ordering::Relaxed);
        std::thread::sleep(Duration::from_millis(100));
        let after = player.shared().renders.load(Ordering::Relaxed);
        assert!(
            after > before,
            "renders stood at {before} with the stream running"
        );
    }

    /// **A lost device reaches the control thread as an event** — #241, #212.
    ///
    /// The trigger, at the level cpal uses: its error callback sets `Shared::device_lost`
    /// and the decoder turns that into the one event the loop acts on. Tested here
    /// because the rebuild itself lives inside a thread that owns its player, and
    /// reaching into that from a test would mean a door nothing else uses.
    #[test]
    fn a_lost_device_surfaces_as_one_event() {
        let player = PlayerHandle::headless(
            PlayerConfig {
                device: None,
                rate: None,
                resample: Default::default(),
                volume: 1.0,
                on_device_gone: Default::default(),
                recordings: None,
            },
            null::Pace::Fast,
        )
        .expect("a headless player");

        player.shared().device_lost.store(true, Ordering::Release);

        let mut heard = 0;
        let until = std::time::Instant::now() + Duration::from_secs(5);
        while std::time::Instant::now() < until {
            if let Ok(PlayerEvent::DeviceLost(_)) =
                player.events().recv_timeout(Duration::from_millis(50))
            {
                heard += 1;
                break;
            }
        }
        assert_eq!(heard, 1, "the loss never reached the control thread");

        // **Once, not once per tick.** The decoder swaps the flag rather than reading
        // it, so a single failure is a single event — which is what lets the loop treat
        // it as a discontinuity.
        std::thread::sleep(Duration::from_millis(100));
        assert!(
            !matches!(player.events().try_recv(), Ok(PlayerEvent::DeviceLost(_))),
            "the loss was reported twice"
        );
    }
}
