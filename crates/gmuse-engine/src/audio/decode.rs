//! The decoder thread: demux → decode → resample → ring.
//!
//! Everything expensive lives here. The thread owns the Symphonia reader and
//! decoder, the resampler, and the ring's producer end, and it is free to
//! block — only the callback is real-time.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use crossbeam_channel::{Receiver, Sender};
use symphonia::core::codecs::audio::AudioDecoderOptions;
use symphonia::core::codecs::registry::CodecRegistry;
use symphonia::core::errors::Error as SymError;
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::{
    FormatOptions, FormatReader, SeekMode, SeekTo as SymSeekTo, TrackType,
};
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;
use symphonia::core::units::{Time, Timestamp};

use super::resample::{Quality, Resampler};
use super::{PlayerCmd, PlayerEvent, SeekTo, Shared, State, TrackSource};

#[derive(Debug, thiserror::Error)]
pub enum DecodeError {
    #[error("could not open {path}: {source}")]
    Open {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("unsupported format: {0}")]
    Format(String),
    #[error("no audio track in file")]
    NoTrack,
    #[error("unsupported codec: {0}")]
    Codec(String),
    #[error("resampler: {0}")]
    Resample(#[from] super::resample::ResampleError),
    #[error("{0}")]
    Symphonia(String),
}

/// How long to wait for ring space before checking for commands again.
const BACKPRESSURE_POLL: Duration = Duration::from_millis(5);

/// How long to wait for the answer to `NeedNext` before finishing the track.
///
/// Sized between the two numbers that bound it: comfortably more than the UI's
/// 200ms poll, so an idle loop always gets to answer, and comfortably less than
/// the ring's 1000ms, so a track that is *not* answered for still finishes
/// cleanly. Missing the window costs a gap — today's behaviour — not a fault.
const NEXT_REPLY_TIMEOUT: Duration = Duration::from_millis(500);

/// The currently loaded track.
struct Track {
    format: Box<dyn FormatReader>,
    decoder: Box<dyn symphonia::core::codecs::audio::AudioDecoder>,
    track_id: u32,
    source_rate: u32,
    /// The file's channels. Mono is the only other layout the bus takes, and it is spread
    /// onto both sides as each packet is decoded ([`to_bus`]).
    source_channels: usize,
    /// **The bus's channels, not the file's** — #412: everything past the decoder, the
    /// resampler included, sees stereo.
    channels: usize,
    /// Linear gain for this track's samples — loudness normalisation. Applied
    /// as frames are produced, so it travels with the audio rather than being
    /// applied at the output, where a gapless join would put it a second early.
    gain: f32,
    /// **How fast this track plays** — #407. Its own, because under a tempo target two
    /// tracks either side of a join play at different speeds, and a seek back into the
    /// outgoing one must find it at its own.
    speed: f64,
    resampler: Option<Resampler>,
    /// **Key lock's stretcher** — #501: with it, the resampler runs at the track's own speed
    /// and this takes the speed, keeping the pitch. `None` without key lock, or at 1.0.
    stretch: Option<super::lock::Stretch>,
    /// Device frames pushed into the ring since the last flush.
    pushed_frames: u64,
    /// Device-frame position the ring's contents start at.
    base_frames: u64,
    /// Set once the reader has run out of packets.
    drained: bool,
    /// Set once the resampler tail has been pushed and nothing follows, so
    /// all that is left is to wait for the ring to play out.
    finishing: bool,
    /// The head of the track, in *source* frames: the probe packet `open`
    /// decoded to learn the rate (see the note there).
    ///
    /// Deliberately not resampled at open time. A gapless splice inherits the
    /// previous track's filter, and which filter the head goes through is not
    /// settled until that has happened — running it through this track's own
    /// filter first would discard that filter's delay and swallow the frames.
    head: Vec<f32>,
    /// Device-rate frames that must be emitted before any further decoding:
    /// the tail of the packet a seek landed inside. Dropping it would silently
    /// round the seek forward to the next packet boundary.
    pending: Vec<f32>,
}

#[allow(
    clippy::too_many_arguments,
    reason = "the decoder's whole wiring, each part from a different owner; a struct would only rename the list"
)]
pub(super) fn run(
    cmds: Receiver<PlayerCmd>,
    events: Sender<PlayerEvent>,
    producer: &mut rtrb::Producer<f32>,
    shared: Arc<Shared>,
    device_rate: u32,
    bus_channels: usize,
    quality: Quality,
    mut route: super::route::Route,
) {
    let codecs = codec_registry();
    let mut track: Option<Track> = None;
    // **The reference point, in frames from the top of the track** — #229, D-14.
    //
    // Zero is the default and that is the whole of D-14: a player that has never
    // marked anything still has a cue, and it is the start of the track. Reset on
    // load, because a reference into the previous track means nothing here.
    //
    // Ephemeral, and deliberately so. A cue point that outlived the session would
    // be a fact about a recording, and nothing yet produces or reads one — the same
    // reason #226 declined to declare `Marker`.
    let mut cue_frame: u64 = 0;
    // **How fast the record turns** — #405. Persists across loads and joins, as a
    // turntable's pitch fader does; `PlayerCmd::Speed` is the only thing that moves it.
    let mut speed: f64 = 1.0;
    // **Key lock** — #501: the speed above, without its pitch. Persists as the speed does.
    let mut keylock = false;
    // Device-rate frames decoded but not yet written to the ring, because a
    // command interrupted the write. Must survive until they are written, or
    // the stream has a hole in it.
    let mut outbox: Vec<f32> = Vec::new();
    // The reply to `NeedNext`: `None` = not answered yet, `Some(None)` =
    // answered "nothing follows". Tri-state because "no answer" and "no next
    // track" lead to different behaviour and must not be confused.
    let mut next_answer: Option<Option<TrackSource>> = None;
    let mut asked: Option<std::time::Instant> = None;
    // `Loaded` events held back until the playhead reaches the join they
    // describe. More than one can be outstanding only for a track shorter
    // than the ring is deep, which is why this is a queue and not an Option.
    let mut boundaries: std::collections::VecDeque<(u64, f64, PlayerEvent)> =
        std::collections::VecDeque::new();
    // **The track the listener is still hearing, once the next is spliced on** — #388.
    //
    // A splice replaces `track` a ring's depth before the join is audible, so for that second
    // `track` is a file nobody hears yet. A seek in it landed in the *next* track: seeking back
    // to replay an ending started the following song. Kept until its boundary is crossed, so
    // a command that flushes the ring can go back to it. Only for a single outstanding splice:
    // a chain of tracks shorter than the ring keeps the old behaviour.
    let mut outgoing: Option<Track> = None;

    loop {
        // A spliced track becomes real when the playhead reaches it, not when
        // the decoder got there — a ring's depth earlier. Checked first so a
        // command handled below acts on the track the listener is hearing.
        if publish_crossed(&mut boundaries, &shared, &events) {
            outgoing = None;
        }

        // Surface device state changes once each, as events.
        surface_device(&shared, &events, &mut route);

        let state = State::from_u8(shared.state.load(Ordering::Relaxed));
        let idle = track.is_none() || state == State::Stopped;

        // Idle: block for a command. Otherwise: take any pending command and
        // get back to decoding.
        let cmd = if idle {
            match cmds.recv() {
                Ok(c) => {
                    // **A reroute that happened while idle is judged as idle** —
                    // #318. The flag waited with us, and judged after this command
                    // it would pause the song the command just started, for a
                    // device that left while nothing was playing. And a recheck
                    // owed from before the idle is about a song no longer playing.
                    surface_device(&shared, &events, &mut route);
                    route.settle();
                    Some(c)
                }
                Err(_) => return,
            }
        } else {
            match cmds.try_recv() {
                Ok(c) => Some(c),
                Err(crossbeam_channel::TryRecvError::Empty) => None,
                Err(crossbeam_channel::TryRecvError::Disconnected) => return,
            }
        };

        if let Some(cmd) = cmd {
            match cmd {
                PlayerCmd::Shutdown => return,
                PlayerCmd::SetNext(path) => {
                    next_answer = Some(path);
                    continue;
                }
                PlayerCmd::Load(source) => {
                    outbox.clear();
                    // A load supersedes whatever was spliced on: its own
                    // `Loaded` follows, so a held-back one would be a lie.
                    boundaries.clear();
                    outgoing = None;
                    next_answer = None;
                    asked = None;
                    shared.draining.store(false, Ordering::Release);
                    // **At the speed the source asks for, or the player's** — #407. A tempo
                    // target sends each track's own; nothing sent means the pitch fader.
                    let at = source.speed.unwrap_or(speed);
                    flush_at(&shared, 0, at);
                    match open(
                        &source.path,
                        &codecs,
                        device_rate,
                        bus_channels,
                        quality,
                        source.gain,
                        at,
                    )
                    .and_then(|mut t| retune(&mut t, keylock, device_rate, quality).map(|()| t))
                    {
                        Ok(t) => {
                            let duration = track_duration(&t);
                            let _ = events.try_send(PlayerEvent::Loaded {
                                path: source.path,
                                duration,
                                source_rate: t.source_rate,
                                channels: t.source_channels,
                                resampling: t.resampler.is_some(),
                                gain: t.gain,
                            });
                            track = Some(t);
                            // A reference into the track that just left means nothing.
                            cue_frame = 0;
                            shared.state.store(State::Playing as u8, Ordering::Relaxed);
                        }
                        Err(e) => {
                            track = None;
                            shared.state.store(State::Stopped as u8, Ordering::Relaxed);
                            let _ = events.try_send(PlayerEvent::Error(e.to_string()));
                        }
                    }
                    continue;
                }
                // **The rule is `transported`, and it is one store** — #225. Inline, the
                // three cases drifted apart: `Pause` guarded on the state and `Play` on the
                // track, which is right, but nothing said so and nothing could test it.
                PlayerCmd::Play | PlayerCmd::Pause | PlayerCmd::Toggle => {
                    let verb = match cmd {
                        PlayerCmd::Play => super::Verb::Play,
                        PlayerCmd::Pause => super::Verb::Pause,
                        _ => super::Verb::Toggle,
                    };
                    let next = super::transported(state, verb, track.is_some());
                    shared.state.store(next as u8, Ordering::Relaxed);
                }
                PlayerCmd::Stop => {
                    shared.state.store(State::Stopped as u8, Ordering::Relaxed);
                    outbox.clear();
                    // Whatever was spliced on is the track that stops, so its
                    // `Loaded` is owed even though its audio never played.
                    publish_all(&mut boundaries, &events);
                    outgoing = None;
                    next_answer = None;
                    asked = None;
                    shared.draining.store(false, Ordering::Release);
                    flush(&shared, 0);
                    if let Some(t) = track.as_mut() {
                        t.pushed_frames = 0;
                        t.base_frames = 0;
                        t.drained = false;
                        t.finishing = false;
                        // Rewind so a later Play starts from the top.
                        let _ = seek_to_frame(t, 0, device_rate);
                    }
                    continue;
                }
                // **The rule is `cued`** — #229, D-14. One key, two meanings, and
                // the state picks: the sender must not, for D-8's reason.
                PlayerCmd::Cue => {
                    // **Returning flushes, so it can go back to the track being heard** —
                    // #388, as `Seek` does. Marking does not flush: the ring already holds
                    // the spliced track's head, so going back without one would play it
                    // twice. That keeps the old reasoning — the caller is owed its `Loaded`.
                    let returning =
                        matches!(super::cued(state, true), super::Cueing::ReturnAndPause);
                    if !(returning && rejoin(&mut track, &mut outgoing, &mut boundaries, &events)) {
                        publish_all(&mut boundaries, &events);
                        outgoing = None;
                    }
                    let Some(t) = track.as_mut() else {
                        continue;
                    };
                    match super::cued(state, true) {
                        super::Cueing::Nothing => {}
                        super::Cueing::MarkHere => {
                            cue_frame =
                                shared.track_frames(shared.position_frames.load(Ordering::Relaxed));
                        }
                        super::Cueing::ReturnAndPause => {
                            if let Ok(landed) = seek_to_frame(t, cue_frame, device_rate) {
                                outbox.clear();
                                shared.draining.store(false, Ordering::Release);
                                flush(&shared, landed);
                                t.base_frames = landed;
                                t.pushed_frames = 0;
                                t.drained = false;
                                t.finishing = false;
                            }
                            shared.state.store(State::Paused as u8, Ordering::Relaxed);
                        }
                    }
                    continue;
                }
                // **Preview: play from the reference, leaving it where it is** —
                // #228. The release is a plain `Cue`, because a running deck
                // already cues back to the reference and waits there.
                PlayerCmd::CuePreview => {
                    // It flushes, so it is about the track being heard — #388.
                    if !rejoin(&mut track, &mut outgoing, &mut boundaries, &events) {
                        publish_all(&mut boundaries, &events);
                        outgoing = None;
                    }
                    let Some(t) = track.as_mut() else {
                        continue;
                    };
                    if let Ok(landed) = seek_to_frame(t, cue_frame, device_rate) {
                        outbox.clear();
                        shared.draining.store(false, Ordering::Release);
                        flush(&shared, landed);
                        t.base_frames = landed;
                        t.pushed_frames = 0;
                        t.drained = false;
                        t.finishing = false;
                    }
                    shared.state.store(State::Playing as u8, Ordering::Relaxed);
                    continue;
                }
                // **A speed change is a seek to where the playhead is, at the new speed** —
                // #405. The resampler is rebuilt at the new ratio, the decoder repositions,
                // and the ring flushes: immediate rather than a ring's depth later, and the
                // segment starts exactly where the old one was heard to. The gap is a seek's;
                // a deck's smooth varispeed is the RT path, not this.
                PlayerCmd::Speed(to) => {
                    let to = to.clamp(*super::SPEED_RANGE.start(), *super::SPEED_RANGE.end());
                    if to == speed {
                        continue;
                    }
                    if !rejoin(&mut track, &mut outgoing, &mut boundaries, &events) {
                        publish_all(&mut boundaries, &events);
                        outgoing = None;
                    }
                    let now = shared.track_frames(shared.position_frames.load(Ordering::Relaxed));
                    speed = to;
                    let Some(t) = track.as_mut() else {
                        // Nothing playing: the next load opens at this speed. The segment
                        // says so too, so a reader asking the speed is told the truth.
                        let at = shared.segment();
                        shared.set_segment(super::Segment { speed, ..at });
                        continue;
                    };
                    t.speed = speed;
                    match retune(t, keylock, device_rate, quality)
                        .and_then(|()| seek_to_frame(t, now, device_rate))
                    {
                        Ok(landed) => {
                            outbox.clear();
                            shared.draining.store(false, Ordering::Release);
                            flush_at(&shared, landed, speed);
                            t.base_frames = landed;
                            t.pushed_frames = 0;
                            t.drained = false;
                            t.finishing = false;
                            next_answer = None;
                            asked = None;
                        }
                        Err(e) => {
                            let _ = events.try_send(PlayerEvent::Error(e.to_string()));
                        }
                    }
                    continue;
                }
                // **Key lock on or off is a seek to where the playhead is** — #501, as a speed
                // change is: the resampler and the stretcher are rebuilt, and the ring flushed.
                PlayerCmd::KeyLock(on) => {
                    if on == keylock {
                        continue;
                    }
                    keylock = on;
                    if !rejoin(&mut track, &mut outgoing, &mut boundaries, &events) {
                        publish_all(&mut boundaries, &events);
                        outgoing = None;
                    }
                    let Some(t) = track.as_mut() else {
                        continue;
                    };
                    let now = shared.track_frames(shared.position_frames.load(Ordering::Relaxed));
                    match retune(t, keylock, device_rate, quality)
                        .and_then(|()| seek_to_frame(t, now, device_rate))
                    {
                        Ok(landed) => {
                            outbox.clear();
                            shared.draining.store(false, Ordering::Release);
                            flush_at(&shared, landed, t.speed);
                            t.base_frames = landed;
                            t.pushed_frames = 0;
                            t.drained = false;
                            t.finishing = false;
                            next_answer = None;
                            asked = None;
                        }
                        Err(e) => {
                            let _ = events.try_send(PlayerEvent::Error(e.to_string()));
                        }
                    }
                    continue;
                }
                PlayerCmd::Seek(to) => {
                    // **A seek is about the track being heard** — #388. Inside the last
                    // second, once the next one is spliced, that is `outgoing`, and the
                    // splice is dropped: its `Loaded` never happens, and `Unspliced` says
                    // so, to be offered again. Only where the heard track was
                    // not kept does it fall back to acting on the spliced one, which the
                    // caller must then be told is playing.
                    if !rejoin(&mut track, &mut outgoing, &mut boundaries, &events) {
                        publish_all(&mut boundaries, &events);
                        outgoing = None;
                    }
                    if let Some(t) = track.as_mut() {
                        let now =
                            shared.track_frames(shared.position_frames.load(Ordering::Relaxed));
                        let target = match to {
                            SeekTo::Absolute(d) => (d.as_secs_f64() * device_rate as f64) as i64,
                            SeekTo::Relative(secs) => {
                                now as i64 + (secs * device_rate as f64) as i64
                            }
                        }
                        .max(0) as u64;

                        match seek_to_frame(t, target, device_rate) {
                            Ok(landed) => {
                                outbox.clear();
                                // Seeking backwards out of the tail means the
                                // track is no longer ending.
                                shared.draining.store(false, Ordering::Release);
                                flush(&shared, landed);
                                t.base_frames = landed;
                                t.pushed_frames = 0;
                                t.drained = false;
                                t.finishing = false;
                                next_answer = None;
                                asked = None;
                            }
                            Err(e) => {
                                let _ = events.try_send(PlayerEvent::Error(e.to_string()));
                            }
                        }
                    }
                    continue;
                }
            }
            continue;
        }

        // No command pending. Decode if we should.
        let Some(t) = track.as_mut() else { continue };

        // Anything left over from an earlier write goes first, or it would be
        // a gap in the stream.
        if !outbox.is_empty() {
            let written = push(producer, &outbox, &cmds);
            outbox.drain(..written);
            t.pushed_frames += (written / bus_channels) as u64;
            if !outbox.is_empty() && cmds.is_empty() {
                // The ring is full: wait for the callback to drain some. This
                // is the only place the decoder waits on backpressure.
                std::thread::sleep(BACKPRESSURE_POLL);
            }
            continue;
        }

        if t.drained && !t.finishing {
            // The track is decoded to its end but the ring still holds ~1s of
            // it. That second is the budget for splicing the next track on
            // without a gap (DESIGN §11.1). Ask now, and decide on the answer.
            match next_answer.take() {
                Some(Some(source)) => {
                    match open(
                        &source.path,
                        &codecs,
                        device_rate,
                        bus_channels,
                        quality,
                        source.gain,
                        source.speed.unwrap_or(speed),
                    )
                    .and_then(|mut nt| retune(&mut nt, keylock, device_rate, quality).map(|()| nt))
                    {
                        Ok(mut nt) => {
                            // Carry the resampler when the ratio is unchanged.
                            // Flushing it would zero-pad the final chunk, and
                            // that padding is up to 1024 frames of silence
                            // spliced into the join — the very gap M7 removes.
                            // Fed continuously instead, the filter resamples
                            // the two tracks as the single signal they are.
                            // **And the speed** (#407): a filter built for one ratio
                            // cannot play the next track at another.
                            // **And key lock's stretcher with it** (#501): both stretched, the
                            // stretcher carries too and reads across the join as one signal,
                            // the speed changing where the next track's frames begin.
                            let both_stretched = nt.stretch.is_some() && t.stretch.is_some();
                            let carries = nt.source_rate == t.source_rate
                                && nt.channels == t.channels
                                && nt.speed == t.speed
                                && nt.stretch.is_some() == t.stretch.is_some();
                            let mut tail = Vec::new();
                            if carries {
                                nt.resampler = t.resampler.take();
                            } else if let Some(r) = t.resampler.as_mut() {
                                // Different ratio, so the filter cannot carry.
                                // Its tail is still the end of this track and
                                // has to go out before the switch.
                                let mut flushed = Vec::new();
                                if r.flush(&mut flushed).is_ok() && !flushed.is_empty() {
                                    // Still the outgoing track's audio, so it
                                    // takes the outgoing track's gain.
                                    scale(&mut flushed, t.gain);
                                    match t.stretch.as_mut() {
                                        Some(st) => st.feed(&flushed, t.speed, &mut tail),
                                        None => tail = flushed,
                                    }
                                }
                            }
                            if both_stretched {
                                nt.stretch = t.stretch.take();
                                // The track still heard keeps one of its own: a seek back into
                                // its last second goes to it (#388), and plays it key-locked.
                                t.stretch = super::lock::Stretch::new(device_rate);
                            } else if let Some(st) = t.stretch.as_mut() {
                                st.finish(t.speed, &mut tail);
                            }
                            if !tail.is_empty() {
                                let written = push(producer, &tail, &cmds);
                                t.pushed_frames += (written / bus_channels) as u64;
                                if written < tail.len() {
                                    outbox.extend_from_slice(&tail[written..]);
                                }
                            }
                            // Only now is the last of this track accounted
                            // for: the branch above may have pushed a tail.
                            // **And a carried stretcher still holds its read-ahead of
                            // this one** (#501), which comes out before the next track's
                            // first frame, at the next one's speed.
                            let owed = nt.stretch.as_ref().map_or(0, |st| st.owed(nt.speed));
                            // Its frames go into the ring from where this one's stop; it is
                            // heard from there plus what the stretcher owes.
                            nt.base_frames = t.base_frames + t.pushed_frames;
                            let boundary = nt.base_frames + owed;
                            boundaries.push_back((
                                boundary,
                                nt.speed,
                                PlayerEvent::Loaded {
                                    path: source.path,
                                    duration: track_duration(&nt),
                                    source_rate: nt.source_rate,
                                    channels: nt.source_channels,
                                    resampling: nt.resampler.is_some(),
                                    gain: nt.gain,
                                },
                            ));
                            asked = None;
                            // Kept only when this is the one splice outstanding; see
                            // `outgoing`.
                            let heard = std::mem::replace(t, nt);
                            outgoing = (boundaries.len() == 1).then_some(heard);
                            continue;
                        }
                        Err(e) => {
                            // Unplayable: say so and end the current track
                            // normally, so the caller can move past it.
                            let _ = events.try_send(PlayerEvent::Error(e.to_string()));
                        }
                    }
                }
                Some(None) => {}
                None => {
                    if asked.is_none() {
                        let _ = events.try_send(PlayerEvent::NeedNext);
                        asked = Some(std::time::Instant::now());
                    }
                    if asked.is_some_and(|t| t.elapsed() < NEXT_REPLY_TIMEOUT) {
                        std::thread::sleep(Duration::from_millis(1));
                        continue;
                    }
                }
            }

            // Nothing follows: drain the filter tail and let the ring run out.
            let mut tail = Vec::new();
            if let Some(r) = t.resampler.as_mut()
                && r.flush(&mut tail).is_ok()
                && !tail.is_empty()
            {
                scale(&mut tail, t.gain);
            }
            // **Through the stretcher, and then its own last** (#501): what it reads ahead.
            if let Some(st) = t.stretch.as_mut() {
                let mut stretched = Vec::new();
                st.feed(&tail, t.speed, &mut stretched);
                st.finish(t.speed, &mut stretched);
                tail = stretched;
            }
            if !tail.is_empty() {
                let written = push(producer, &tail, &cmds);
                t.pushed_frames += (written / bus_channels) as u64;
                if written < tail.len() {
                    outbox.extend_from_slice(&tail[written..]);
                }
            }
            t.finishing = true;
            shared.draining.store(true, Ordering::Release);
            continue;
        }

        if t.finishing {
            // Everything is pushed; wait for the ring to play out.
            let played = shared.position_frames.load(Ordering::Relaxed);
            if played >= t.base_frames + t.pushed_frames {
                shared.state.store(State::Stopped as u8, Ordering::Relaxed);
                let _ = events.try_send(PlayerEvent::Finished);
                track = None;
                asked = None;
                next_answer = None;
            } else {
                std::thread::sleep(BACKPRESSURE_POLL);
            }
            continue;
        }

        match decode_chunk(t) {
            Ok(Some(frames)) => {
                let written = push(producer, &frames, &cmds);
                t.pushed_frames += (written / bus_channels) as u64;
                if written < frames.len() {
                    // Interrupted by a command: keep the rest for next time.
                    outbox.extend_from_slice(&frames[written..]);
                }
            }
            Ok(None) => {
                // End of stream. The resampler is deliberately *not* flushed
                // here: whether its tail is drained or carried into the next
                // track is the whole question, and it is settled below.
                t.drained = true;
            }
            Err(e) => {
                shared.state.store(State::Stopped as u8, Ordering::Relaxed);
                let _ = events.try_send(PlayerEvent::Error(e.to_string()));
                track = None;
            }
        }
    }
}

/// Emit the `Loaded` for any join the playhead has now reached.
///
/// A gapless splice happens a ring's depth — about a second — before the
/// listener hears it. Announcing it at splice time would put the wrong title
/// on screen for that second and make the position jump early, so the event
/// waits here for the audio to catch up.
///
/// Says whether any join was crossed, because the track before it is no longer heard.
fn publish_crossed(
    boundaries: &mut std::collections::VecDeque<(u64, f64, PlayerEvent)>,
    shared: &Shared,
    events: &Sender<PlayerEvent>,
) -> bool {
    let mut crossed = false;
    while let Some(&(at, speed, _)) = boundaries.front() {
        if shared.position_frames.load(Ordering::Relaxed) < at {
            break;
        }
        crossed = true;
        // Before the event, so a position read prompted by it is already
        // relative to the track the event names.
        // **The speed of the track being joined** — #407: under a tempo target it is its own.
        shared.set_segment(super::Segment {
            device: at,
            track: 0,
            speed,
        });
        let (_, _, event) = boundaries.pop_front().expect("front was just checked");
        let _ = events.try_send(event);
    }
    crossed
}

/// **Go back to the track the listener hears, dropping the splice after it** — #388.
///
/// For a command that flushes the ring and acts on "this track": the spliced one is a file
/// nobody has heard, so its `Loaded` is discarded rather than published, and the caller is
/// told with `Unspliced` so its next answer to `NeedNext` offers the same track again. False
/// when nothing was kept, which leaves the caller to act on `track` as before.
///
/// **The resampler goes back with it.** A splice at an unchanged ratio hands the filter to
/// the next track rather than flushing it; taken back here, so a track that resamples does
/// not come back without one. A different ratio left the filter where it was.
fn rejoin(
    track: &mut Option<Track>,
    outgoing: &mut Option<Track>,
    boundaries: &mut std::collections::VecDeque<(u64, f64, PlayerEvent)>,
    events: &Sender<PlayerEvent>,
) -> bool {
    if boundaries.len() != 1 {
        return false;
    }
    let Some(mut heard) = outgoing.take() else {
        return false;
    };
    if let Some(spliced) = track.as_mut()
        && heard.resampler.is_none()
        && heard.source_rate == spliced.source_rate
        && heard.channels == spliced.channels
    {
        heard.resampler = spliced.resampler.take();
    }
    boundaries.clear();
    *track = Some(heard);
    let _ = events.try_send(PlayerEvent::Unspliced);
    true
}

/// Emit every held-back `Loaded` immediately, whatever the playhead is doing.
///
/// Used when a command acts on the spliced track before its audio is reached:
/// the caller is about to seek or stop *that* track, so it has to be told the
/// track changed even though the join was never played.
fn publish_all(
    boundaries: &mut std::collections::VecDeque<(u64, f64, PlayerEvent)>,
    events: &Sender<PlayerEvent>,
) {
    for (_, _, event) in boundaries.drain(..) {
        let _ = events.try_send(event);
    }
}

/// Ask the callback to discard buffered audio and adopt `position`.
///
/// Blocks until the callback acknowledges, so the caller knows no stale audio
/// survives and the position is already correct. Costs one callback period.
fn flush(shared: &Shared, position: u64) {
    flush_at(shared, position, shared.segment().speed);
}

/// A flush that also changes the speed: the new segment starts at `position`, at `speed`.
fn flush_at(shared: &Shared, position: u64, speed: f64) {
    // A flush always establishes a new origin: `position` is measured from the
    // start of the track, so the gapless offset no longer applies.
    shared.set_segment(super::Segment {
        device: position,
        track: position,
        speed,
    });
    shared.flush_position.store(position, Ordering::Relaxed);
    let seq = shared.flush_seq.fetch_add(1, Ordering::Release) + 1;

    // The stream may not be running (device lost, or not yet started), so give
    // up rather than spin for ever.
    for _ in 0..200 {
        if shared.flush_ack.load(Ordering::Acquire) >= seq {
            return;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    shared.position_frames.store(position, Ordering::Relaxed);
}

/// Push interleaved device-rate frames into the ring.
///
/// Returns `false` if a command is waiting, so the caller can go and service
/// it instead of sitting on backpressure — this is what makes `stop` and
/// `seek` feel immediate with a full second of audio buffered.
/// Write as much of `data` into the ring as fits, without blocking.
///
/// Returns how many samples were written. It stops short when the ring is full
/// or a command is waiting — the latter so `stop` and `seek` feel immediate
/// with a second of audio already buffered.
///
/// The caller **must** keep the remainder and write it next time. Dropping it
/// splices a gap into the stream, heard as a click whenever playback reaches
/// it, typically well after the command that caused it.
///
/// Non-blocking by design: waiting for the callback to make room belongs in
/// the run loop, where the wait can be interrupted, and it keeps this function
/// testable without a concurrent consumer.
fn push(producer: &mut rtrb::Producer<f32>, data: &[f32], cmds: &Receiver<PlayerCmd>) -> usize {
    let mut offset = 0;
    while offset < data.len() {
        // Never *receive* here: taking a command off the channel to detect it
        // would consume it, and the caller would never act on it. Peek only.
        if !cmds.is_empty() {
            break;
        }
        let free = producer.slots();
        if free == 0 {
            break;
        }
        let n = free.min(data.len() - offset);
        match producer.write_chunk_uninit(n) {
            Ok(chunk) => {
                chunk.fill_from_iter(data[offset..offset + n].iter().copied());
                offset += n;
            }
            Err(_) => break,
        }
    }
    offset
}

/// Scale frames by a track's gain. A no-op at unity, which is the common case.
fn scale(frames: &mut [f32], gain: f32) {
    if gain == 1.0 {
        return;
    }
    for sample in frames {
        *sample *= gain;
    }
}

/// Decode one packet, resampled to the device rate. `Ok(None)` at end of stream.
///
/// Everything it hands back is already scaled by the track's gain, so there is
/// one place frames become audible and one place the gain is applied.
/// **The next device-rate frames**, through key lock's stretcher when it is on (#501). While it
/// is being started they are kept by it, and an empty chunk comes back.
fn decode_chunk(t: &mut Track) -> Result<Option<Vec<f32>>, DecodeError> {
    let decoded = decode_raw(t)?;
    match (decoded, t.stretch.as_mut()) {
        (Some(frames), Some(st)) => {
            let mut out = Vec::new();
            st.feed(&frames, t.speed, &mut out);
            Ok(Some(out))
        }
        (decoded, _) => Ok(decoded),
    }
}

/// **A track's resampler and stretcher, for its speed and key lock** — #501. Key lock at a speed
/// other than the record's has the resampler at the track's own speed and the stretcher take
/// the rest; otherwise the resampler takes the speed, pitch with it, and there is no stretcher.
/// A build without key lock, or a stretcher the library could not make, is the latter.
fn retune(
    t: &mut Track,
    keylock: bool,
    device_rate: u32,
    quality: Quality,
) -> Result<(), DecodeError> {
    let stretch = if keylock && t.speed != 1.0 {
        super::lock::Stretch::new(device_rate)
    } else {
        None
    };
    let at = if stretch.is_some() { 1.0 } else { t.speed };
    t.resampler = Resampler::for_track(t.source_rate, device_rate, t.channels, quality, at)?;
    t.stretch = stretch;
    Ok(())
}

/// The next frames out of the decoder and the resampler, before key lock.
fn decode_raw(t: &mut Track) -> Result<Option<Vec<f32>>, DecodeError> {
    // The tail of the packet a seek landed inside comes out first.
    if !t.pending.is_empty() {
        let mut out = std::mem::take(&mut t.pending);
        scale(&mut out, t.gain);
        return Ok(Some(out));
    }

    // Then the head kept back by `open`, resampled now that the filter is
    // settled — inherited across a gapless join, or this track's own.
    if !t.head.is_empty() {
        let raw = std::mem::take(&mut t.head);
        let mut out = match t.resampler.as_mut() {
            Some(r) => {
                let mut out = Vec::new();
                r.process(&raw, &mut out)?;
                out
            }
            None => raw,
        };
        scale(&mut out, t.gain);
        return Ok(Some(out));
    }

    let mut raw: Vec<f32> = Vec::new();

    loop {
        let packet = match t.format.next_packet() {
            Ok(Some(p)) => p,
            Ok(None) => return Ok(None),
            Err(SymError::IoError(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof => {
                return Ok(None);
            }
            Err(e) => return Err(DecodeError::Symphonia(e.to_string())),
        };
        if packet.track_id != t.track_id {
            continue;
        }
        match t.decoder.decode(&packet) {
            Ok(buf) => {
                raw.resize(buf.samples_interleaved(), 0.0);
                buf.copy_to_slice_interleaved(&mut raw[..]);
                raw = to_bus(raw, t.source_channels);
                break;
            }
            // Skip corrupt packets rather than abandoning the track.
            Err(SymError::DecodeError(_)) | Err(SymError::IoError(_)) => continue,
            Err(e) => return Err(DecodeError::Symphonia(e.to_string())),
        }
    }

    let mut out = match t.resampler.as_mut() {
        Some(r) => {
            let mut converted = Vec::new();
            r.process(&raw, &mut converted)?;
            converted
        }
        None => raw,
    };
    scale(&mut out, t.gain);
    Ok(Some(out))
}

/// Seek so that the next decoded frame is exactly `target` device frames in.
///
/// `SeekMode::Accurate` lands *at or before* the request, so to be truly
/// sample-accurate we decode forward from where it landed and throw away the
/// difference. Without this the position would be right but the audio would
/// start early, by up to a packet.
fn seek_to_frame(t: &mut Track, target: u64, device_rate: u32) -> Result<u64, DecodeError> {
    let seconds = target as f64 / device_rate as f64;
    let time = Time::try_from_secs_f64(seconds).unwrap_or(Time::ZERO);

    let seeked = t
        .format
        .seek(
            SeekMode::Accurate,
            SymSeekTo::Time {
                time,
                track_id: Some(t.track_id),
            },
        )
        .map_err(|e| DecodeError::Symphonia(e.to_string()))?;

    t.decoder.reset();
    t.head.clear();
    t.pending.clear();
    if let Some(r) = t.resampler.as_mut() {
        r.reset();
    }
    if let Some(st) = t.stretch.as_mut() {
        st.restart();
    }

    // Convert where we landed back into source frames, and discard forward.
    let landed_src = seeked.actual_ts.get().max(0) as u64;
    let wanted_src = (seconds * t.source_rate as f64) as u64;
    let mut to_discard = wanted_src.saturating_sub(landed_src);

    while to_discard > 0 {
        let packet = match t.format.next_packet() {
            Ok(Some(p)) => p,
            Ok(None) => break,
            Err(_) => break,
        };
        if packet.track_id != t.track_id {
            continue;
        }
        match t.decoder.decode(&packet) {
            Ok(buf) => {
                let frames = buf.frames() as u64;
                if frames <= to_discard {
                    to_discard -= frames;
                } else {
                    // The seek landed inside this packet. Keep the tail of it:
                    // dropping it would silently round the seek forward to the
                    // next packet boundary, which is exactly the error this
                    // whole function exists to avoid.
                    let mut raw = vec![0.0f32; buf.samples_interleaved()];
                    buf.copy_to_slice_interleaved(&mut raw[..]);
                    let raw = to_bus(raw, t.source_channels);
                    let keep = &raw[(to_discard as usize * t.channels)..];
                    match t.resampler.as_mut() {
                        Some(r) => r.process(keep, &mut t.pending)?,
                        None => t.pending.extend_from_slice(keep),
                    }
                    to_discard = 0;
                }
            }
            Err(SymError::DecodeError(_)) | Err(SymError::IoError(_)) => continue,
            Err(e) => return Err(DecodeError::Symphonia(e.to_string())),
        }
    }

    Ok(target)
}

fn open(
    path: &Path,
    codecs: &CodecRegistry,
    device_rate: u32,
    bus_channels: usize,
    quality: Quality,
    gain: f32,
    // **Opened at the speed the player is at** — #405, so a track that follows a sped-up
    // one, gapless or loaded, plays at the same speed.
    speed: f64,
) -> Result<Track, DecodeError> {
    let file = std::fs::File::open(path).map_err(|e| DecodeError::Open {
        path: path.to_path_buf(),
        source: e,
    })?;
    let mss = MediaSourceStream::new(Box::new(file), Default::default());

    let mut hint = Hint::new();
    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        hint.with_extension(ext);
    }

    let mut format = symphonia::default::get_probe()
        .probe(
            &hint,
            mss,
            FormatOptions::default(),
            MetadataOptions::default(),
        )
        .map_err(|e| DecodeError::Format(e.to_string()))?;

    let track = format
        .default_track(TrackType::Audio)
        .ok_or(DecodeError::NoTrack)?;
    let track_id = track.id;
    let params = track
        .codec_params
        .as_ref()
        .and_then(|p| p.audio())
        .ok_or(DecodeError::NoTrack)?
        .clone();

    let mut decoder = codecs
        .make_audio_decoder(&params, &AudioDecoderOptions::default())
        .map_err(|e| DecodeError::Codec(e.to_string()))?;

    // Codec parameters can omit the rate, but a decoded buffer always knows
    // its own spec, so decode one packet to find out for certain.
    //
    // The audio from that packet is *kept*, not rewound past. Rewinding would
    // be the obvious way to get back to the start, but a decoder applies its
    // encoder-delay trim only while it is at the head of the stream: seeking
    // to zero and resetting hands back an untrimmed first packet. Measured on
    // Opus, whose 312-frame pre-skip survives as decoder ramp-up — inaudible
    // under the transport fade, but not under a gapless join, which has none.
    let (source_rate, source_channels, first) = loop {
        match format.next_packet() {
            Ok(Some(p)) if p.track_id != track_id => continue,
            Ok(Some(p)) => match decoder.decode(&p) {
                Ok(buf) => {
                    let spec = buf.spec();
                    let mut raw = vec![0.0f32; buf.samples_interleaved()];
                    buf.copy_to_slice_interleaved(&mut raw[..]);
                    let channels = spec.channels().count();
                    break (spec.rate(), channels, to_bus(raw, channels));
                }
                Err(SymError::DecodeError(_)) => continue,
                Err(e) => return Err(DecodeError::Symphonia(e.to_string())),
            },
            Ok(None) => return Err(DecodeError::Format("no decodable audio".into())),
            Err(e) => return Err(DecodeError::Symphonia(e.to_string())),
        }
    };

    // Mono is spread onto the stereo bus; anything wider would need a downmix, which is a
    // decision about where the centre and the surrounds go and has not been made.
    if !(1..=bus_channels).contains(&source_channels) {
        return Err(DecodeError::Format(format!(
            "{source_channels}-channel audio, the bus is {bus_channels}-channel \
             (a downmix is not implemented)"
        )));
    }
    let channels = bus_channels;

    let resampler = Resampler::for_track(source_rate, device_rate, channels, quality, speed)?;

    Ok(Track {
        format,
        decoder,
        track_id,
        source_rate,
        source_channels,
        channels,
        gain,
        speed,
        resampler,
        stretch: None,
        pushed_frames: 0,
        base_frames: 0,
        drained: false,
        finishing: false,
        head: first,
        pending: Vec::new(),
    })
}

/// **A packet in the bus's layout** — #412. The ring carries stereo whatever the file or
/// the device is, so a mono file is put on both sides here, once, before the resampler,
/// and nothing after the decoder knows a file had one channel.
///
/// Both sides at the file's level, not 3 dB down: a mono record played through two speakers
/// is the record, and a pan law belongs to a pan knob, which nothing has.
fn to_bus(raw: Vec<f32>, from: usize) -> Vec<f32> {
    if from == 1 {
        raw.iter().flat_map(|&s| [s, s]).collect()
    } else {
        raw
    }
}

/// **A whole file, decoded at its own rate** — #416, for a deck.
///
/// Opened the way the player opens a track, so a deck refuses what the player refuses and
/// spreads mono the same way; but nothing is resampled and no gain is applied, because a
/// deck reads the result at a playhead and its channel has its own fader. The rate given to
/// `open` only builds a resampler this never runs.
pub(super) fn whole(path: &Path) -> Result<(Vec<f32>, u32), DecodeError> {
    let mut t = open(
        path,
        &codec_registry(),
        48_000,
        super::BUS_CHANNELS,
        Quality::Fast,
        1.0,
        1.0,
    )?;
    let mut samples = std::mem::take(&mut t.head);
    let mut raw: Vec<f32> = Vec::new();
    loop {
        let packet = match t.format.next_packet() {
            Ok(Some(p)) => p,
            Ok(None) => break,
            Err(SymError::IoError(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof => break,
            Err(e) => return Err(DecodeError::Symphonia(e.to_string())),
        };
        if packet.track_id != t.track_id {
            continue;
        }
        match t.decoder.decode(&packet) {
            Ok(buf) => {
                raw.resize(buf.samples_interleaved(), 0.0);
                buf.copy_to_slice_interleaved(&mut raw[..]);
                if t.source_channels == 1 {
                    samples.extend(raw.iter().flat_map(|&s| [s, s]));
                } else {
                    samples.extend_from_slice(&raw);
                }
            }
            // Skip corrupt packets rather than abandoning the track, as the player does.
            Err(SymError::DecodeError(_)) | Err(SymError::IoError(_)) => continue,
            Err(e) => return Err(DecodeError::Symphonia(e.to_string())),
        }
    }
    Ok((samples, t.source_rate))
}

fn track_duration(t: &Track) -> Option<Duration> {
    let track = t.format.tracks().iter().find(|tr| tr.id == t.track_id)?;
    let tb = track.time_base?;
    let frames = track.num_frames?;
    let time = tb.calc_time(Timestamp::new(frames as i64))?;
    Some(Duration::from_secs_f64(time.as_secs_f64()))
}

/// **Turn the callback's device flags into events, and judge a reroute** — #318.
///
/// A reroute is judged by whether the output we were on is still listed
/// ([`super::route`]); one that left pauses playback, if the setting says to and
/// something is playing. **The pause is one store of `Paused`**, the same one
/// `PlayerCmd::Pause` makes, so the callback fades out as for any pause and the
/// playhead stays where it was.
fn surface_device(shared: &Shared, events: &Sender<PlayerEvent>, route: &mut super::route::Route) {
    judge_device(
        shared,
        events,
        route,
        std::time::Instant::now(),
        &Look::HOST,
    );
}

/// **Where to ask about outputs.** The host, except in a test, which cannot unplug
/// a pair of headphones and can hand over a list that lacks them.
struct Look {
    default: fn() -> Option<super::route::Output>,
    present: fn() -> Option<Vec<cpal::DeviceId>>,
}

impl Look {
    const HOST: Look = Look {
        default: super::device::default_output,
        present: super::device::present_outputs,
    };
}

/// [`surface_device`], told the time and where to look.
fn judge_device(
    shared: &Shared,
    events: &Sender<PlayerEvent>,
    route: &mut super::route::Route,
    now: std::time::Instant,
    look: &Look,
) {
    use super::route::Verdict;

    if shared.device_lost.swap(false, Ordering::AcqRel) {
        let _ = events.try_send(PlayerEvent::DeviceLost(
            "output stream reported an error".into(),
        ));
    }

    let verdict = if shared.device_rerouted.swap(false, Ordering::AcqRel) {
        Some(route.rerouted(now, (look.default)(), (look.present)().as_deref()))
    } else if route.due(now) {
        route.recheck((look.present)().as_deref())
    } else {
        None
    };

    match verdict {
        None => {}
        Some(Verdict::Followed) => {
            let _ = events.try_send(PlayerEvent::DeviceChanged);
        }
        Some(Verdict::Left(left)) => {
            let paused = shared.pause_when_gone.load(Ordering::Relaxed)
                && State::from_u8(shared.state.load(Ordering::Relaxed)) == State::Playing;
            if paused {
                shared.state.store(State::Paused as u8, Ordering::Relaxed);
            }
            let _ = events.try_send(PlayerEvent::DeviceGone { left, paused });
        }
    }
}

/// Symphonia's enabled decoders, plus libopus when the `opus` feature is on.
fn codec_registry() -> CodecRegistry {
    let mut registry = CodecRegistry::new();
    symphonia::default::register_enabled_codecs(&mut registry);
    #[cfg(feature = "opus")]
    registry.register_audio_decoder::<symphonia_adapter_libopus::OpusDecoder>();
    registry
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicBool;

    /// A 16-bit PCM WAV whose every sample is a distinct function of its frame
    /// index, so a misaligned seek is unmistakable rather than merely plausible.
    fn write_test_wav(path: &Path, frames: u32, channels: u16, rate: u32) {
        write_seeded_wav(path, frames, channels, rate, 0);
    }

    /// The same, but `seed` shifts the whole pattern. Two files with different
    /// seeds share no samples, so a join between them can be located exactly:
    /// a dropped or duplicated frame moves the boundary, and inserted silence
    /// shows up as zeroes that neither file contains.
    fn write_seeded_wav(path: &Path, frames: u32, channels: u16, rate: u32, seed: u32) {
        let bytes_per_sample = 2u16;
        let block_align = channels * bytes_per_sample;
        let data_len = frames * block_align as u32;

        let mut w: Vec<u8> = Vec::with_capacity(44 + data_len as usize);
        w.extend_from_slice(b"RIFF");
        w.extend_from_slice(&(36 + data_len).to_le_bytes());
        w.extend_from_slice(b"WAVEfmt ");
        w.extend_from_slice(&16u32.to_le_bytes());
        w.extend_from_slice(&1u16.to_le_bytes()); // PCM
        w.extend_from_slice(&channels.to_le_bytes());
        w.extend_from_slice(&rate.to_le_bytes());
        w.extend_from_slice(&(rate * block_align as u32).to_le_bytes());
        w.extend_from_slice(&block_align.to_le_bytes());
        w.extend_from_slice(&(bytes_per_sample * 8).to_le_bytes());
        w.extend_from_slice(b"data");
        w.extend_from_slice(&data_len.to_le_bytes());

        for i in 0..frames {
            for c in 0..channels as u32 {
                w.extend_from_slice(&pattern(i, c, seed).to_le_bytes());
            }
        }
        std::fs::write(path, w).unwrap();
    }

    /// The sample at frame `i`, channel `c`, of a file written with `seed`.
    fn pattern(i: u32, c: u32, seed: u32) -> i16 {
        (((i.wrapping_mul(7919)
            .wrapping_add(c * 104_729)
            .wrapping_add(seed.wrapping_mul(31_337)))
            % 30_000) as i32
            - 15_000) as i16
    }

    /// What a file written by `write_seeded_wav` *contains*, as the decoder
    /// would hand it over.
    ///
    /// Derived from the generator, not from `open`, so it is independent of
    /// the code under test. Building the reference with `decode_chunk` instead
    /// would let a bug that drops audio break the expectation in exactly the
    /// same way and pass — which is precisely what happened when the head of
    /// the track went missing.
    fn expected_pcm(frames: u32, channels: u16, seed: u32) -> Vec<f32> {
        let mut out = Vec::with_capacity((frames * channels as u32) as usize);
        for i in 0..frames {
            for c in 0..channels as u32 {
                out.push(f32::from(pattern(i, c, seed)) / 32_768.0);
            }
        }
        out
    }

    /// **Key lock on the player keeps the pitch and the place** — #501. Two seconds at 48k: a
    /// 440 Hz tone to 0.8 s, then silence, and a 5 ms burst exactly one second in. Played at
    /// 1.08 with key lock, frame by frame through the decoder and the stretcher's last:
    ///
    /// - the tone rises 440 times a second, not 475 — and unlocked, the same reading is 475, so
    ///   the count is a pitch and not a constant;
    /// - the burst comes out at 1/1.08 s, within 3 ms: a stretcher that was not started on its
    ///   read-ahead plays everything that much late;
    /// - and all of it comes out, 2/1.08 s, the last of it by `finish`.
    ///
    /// The expected numbers are the formula's, worked here, not read from what is tested.
    #[cfg(feature = "keylock")]
    #[test]
    fn key_lock_keeps_the_pitch_and_the_place() {
        const RATE: u32 = 48_000;
        const SPEED: f64 = 1.08;
        let dir = std::env::temp_dir().join(format!("gmuse-player-lock-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("tone-and-burst.wav");
        let frames = 2 * RATE;
        let at = |i: u32| -> f32 {
            let t = f64::from(i) / f64::from(RATE);
            if t < 0.8 {
                (t * 440.0 * std::f64::consts::TAU).sin() as f32 * 0.3
            } else if (1.0..1.005).contains(&t) {
                0.9
            } else {
                0.0
            }
        };
        let mut w: Vec<u8> = Vec::new();
        let data = frames * 4;
        for part in [
            &b"RIFF"[..],
            &(36 + data).to_le_bytes(),
            b"WAVEfmt ",
            &16u32.to_le_bytes(),
        ] {
            w.extend_from_slice(part);
        }
        w.extend_from_slice(&1u16.to_le_bytes());
        w.extend_from_slice(&2u16.to_le_bytes());
        w.extend_from_slice(&RATE.to_le_bytes());
        w.extend_from_slice(&(RATE * 4).to_le_bytes());
        w.extend_from_slice(&4u16.to_le_bytes());
        w.extend_from_slice(&16u16.to_le_bytes());
        w.extend_from_slice(b"data");
        w.extend_from_slice(&data.to_le_bytes());
        for i in 0..frames {
            let v = (at(i) * 32_767.0) as i16;
            w.extend_from_slice(&v.to_le_bytes());
            w.extend_from_slice(&v.to_le_bytes());
        }
        std::fs::write(&path, w).unwrap();

        let play = |locked: bool| -> Vec<f32> {
            let mut t = open(
                &path,
                &codec_registry(),
                RATE,
                2,
                Quality::Balanced,
                1.0,
                SPEED,
            )
            .expect("opens");
            retune(&mut t, locked, RATE, Quality::Balanced).expect("tuned");
            assert_eq!(
                t.stretch.is_some(),
                locked,
                "a stretcher only with key lock"
            );
            let mut out = Vec::new();
            while let Some(chunk) = decode_chunk(&mut t).expect("decodes") {
                out.extend_from_slice(&chunk);
            }
            if let Some(st) = t.stretch.as_mut() {
                st.finish(SPEED, &mut out);
            }
            out.as_chunks::<2>().0.iter().map(|f| f[0]).collect()
        };
        let rises = |x: &[f32]| x.windows(2).filter(|p| p[0] <= 0.0 && p[1] > 0.0).count();
        let second = |out: &[f32], from: f64, to: f64| {
            let (a, b) = (
                (from * f64::from(RATE)) as usize,
                (to * f64::from(RATE)) as usize,
            );
            rises(&out[a..b]) as f64 / (to - from)
        };

        let free = play(false);
        let heard = second(&free, 0.2, 0.6);
        assert!(
            (heard - 440.0 * SPEED).abs() < 5.0,
            "unlocked, {heard} a second"
        );

        let locked = play(true);
        let heard = second(&locked, 0.2, 0.6);
        assert!(
            (heard - 440.0).abs() < 5.0,
            "locked, {heard} a second, not 440"
        );

        let want = 2.0 / SPEED * f64::from(RATE);
        assert!(
            (locked.len() as f64 - want).abs() < 200.0,
            "{} frames out, wanted {want:.0}",
            locked.len()
        );

        // The burst: the first frame past half its own peak, after the tone has gone.
        let after = (0.85 * f64::from(RATE)) as usize;
        let peak = locked[after..].iter().fold(0.0f32, |m, x| m.max(x.abs()));
        assert!(peak > 0.3, "the burst came out at {peak}");
        let found = after
            + locked[after..]
                .iter()
                .position(|x| x.abs() > peak / 2.0)
                .expect("a burst");
        let when = found as f64 / f64::from(RATE);
        assert!(
            (when - 1.0 / SPEED).abs() < 0.003,
            "the burst came out at {when:.4} s, not {:.4}",
            1.0 / SPEED
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Pull `n` device frames out of a track.
    fn take_frames(t: &mut Track, n: usize, channels: usize) -> Vec<f32> {
        let mut out = Vec::new();
        while out.len() < n * channels {
            match decode_chunk(t) {
                Ok(Some(chunk)) => out.extend_from_slice(&chunk),
                Ok(None) => break,
                Err(e) => panic!("decode failed: {e}"),
            }
        }
        out.truncate(n * channels);
        out
    }

    /// **A mono file plays on both sides** — #412. It used to be refused outright, because
    /// the ring was the device's width. Expected values come from the generator, not the
    /// decoder; the instrument is the stereo file of the same seed, decoded the same way,
    /// coming out as the file it is, so a decoder that handed back nothing passes neither.
    #[test]
    fn a_mono_file_is_spread_onto_both_sides_of_the_bus() {
        let dir = std::env::temp_dir().join("gmuse-mono-test");
        std::fs::create_dir_all(&dir).unwrap();
        let codecs = codec_registry();
        const FRAMES: u32 = 20_000;

        let stereo_path = dir.join("stereo.wav");
        write_seeded_wav(&stereo_path, FRAMES, 2, 44_100, 7);
        let mut stereo = open(
            &stereo_path,
            &codecs,
            44_100,
            2,
            Quality::Balanced,
            1.0,
            1.0,
        )
        .unwrap();
        let heard = take_frames(&mut stereo, FRAMES as usize, 2);
        assert_eq!(
            heard,
            expected_pcm(FRAMES, 2, 7),
            "the instrument: a stereo file is itself"
        );

        let mono_path = dir.join("mono.wav");
        write_seeded_wav(&mono_path, FRAMES, 1, 44_100, 7);
        let mut mono = open(&mono_path, &codecs, 44_100, 2, Quality::Balanced, 1.0, 1.0)
            .expect("a mono file opens on the stereo bus");
        let heard = take_frames(&mut mono, FRAMES as usize, 2);
        let want: Vec<f32> = expected_pcm(FRAMES, 1, 7)
            .iter()
            .flat_map(|&s| [s, s])
            .collect();
        assert_eq!(heard.len(), want.len(), "a mono file came out short");
        assert_eq!(heard, want, "a mono file is not the same on both sides");

        // A seek into a mono file lands on the frame, in bus frames.
        seek_to_frame(&mut mono, 12_345, 44_100).unwrap();
        let after = take_frames(&mut mono, 100, 2);
        assert_eq!(
            after,
            want[12_345 * 2..12_445 * 2],
            "a seek in a mono file is off"
        );
    }

    /// Wider than the bus is still refused, by name, rather than played wrong.
    #[test]
    fn a_file_wider_than_the_bus_is_refused() {
        let dir = std::env::temp_dir().join("gmuse-wide-test");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("six.wav");
        write_seeded_wav(&path, 4_000, 6, 44_100, 1);
        let refused = open(
            &path,
            &codec_registry(),
            44_100,
            2,
            Quality::Balanced,
            1.0,
            1.0,
        );
        assert!(
            matches!(&refused, Err(DecodeError::Format(m)) if m.contains("6-channel")),
            "a six-channel file was not refused by name"
        );
    }

    /// The M2 acceptance criterion: after seeking to frame N, the very next
    /// sample decoded is the one at frame N — not the start of whatever packet
    /// happens to contain it.
    ///
    /// `SeekMode::Accurate` only promises to land *at or before* the request,
    /// which for MP3-like formats can be a packet early. `seek_to_frame`
    /// decodes forward and discards the difference; this test is what makes
    /// that claim checkable.
    #[test]
    fn seek_is_sample_accurate() {
        let dir = std::env::temp_dir().join("gmuse-seek-test");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("ramp.wav");
        let (rate, channels, frames) = (44_100u32, 2u16, 200_000u32);
        write_test_wav(&path, frames, channels, rate);

        let codecs = codec_registry();
        let ch = channels as usize;

        // Ground truth: decode linearly and keep 1000 frames from 123_456.
        const TARGET: usize = 123_456;
        const WINDOW: usize = 1_000;
        let mut linear = open(&path, &codecs, rate, ch, Quality::Balanced, 1.0, 1.0).unwrap();
        let all = take_frames(&mut linear, TARGET + WINDOW, ch);
        let expected = &all[TARGET * ch..(TARGET + WINDOW) * ch];

        // Same window, reached by seeking.
        let mut seeked = open(&path, &codecs, rate, ch, Quality::Balanced, 1.0, 1.0).unwrap();
        seek_to_frame(&mut seeked, TARGET as u64, rate).unwrap();
        let got = take_frames(&mut seeked, WINDOW, ch);

        assert_eq!(got.len(), expected.len(), "short read after seek");
        let mismatch = got.iter().zip(expected).position(|(a, b)| a != b);
        assert!(
            mismatch.is_none(),
            "seek landed off by at least one sample: first mismatch at sample {:?} \
             (got {:?}, want {:?})",
            mismatch,
            mismatch.map(|i| got[i]),
            mismatch.map(|i| expected[i]),
        );

        let _ = std::fs::remove_file(&path);
    }

    /// Seeking to a position no packet boundary lands on must still be exact.
    #[test]
    fn seek_to_odd_offsets_is_exact() {
        let dir = std::env::temp_dir().join("gmuse-seek-test");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("ramp2.wav");
        let (rate, channels, frames) = (44_100u32, 2u16, 120_000u32);
        write_test_wav(&path, frames, channels, rate);

        let codecs = codec_registry();
        let ch = channels as usize;
        let mut linear = open(&path, &codecs, rate, ch, Quality::Balanced, 1.0, 1.0).unwrap();
        let all = take_frames(&mut linear, 100_100, ch);

        for &target in &[1usize, 4_097, 44_099, 44_101, 99_999] {
            let mut t = open(&path, &codecs, rate, ch, Quality::Balanced, 1.0, 1.0).unwrap();
            seek_to_frame(&mut t, target as u64, rate).unwrap();
            let got = take_frames(&mut t, 16, ch);
            let expected = &all[target * ch..(target + 16) * ch];
            assert_eq!(got, expected, "seek to frame {target} was not exact");
        }

        let _ = std::fs::remove_file(&path);
    }
    // ---- the ring write path ---------------------------------------------

    use crossbeam_channel::bounded;

    /// An interrupted or backpressured write must lose nothing. Dropping the
    /// tail of a chunk splices a gap into the stream, heard as a click once
    /// playback reaches it — typically a beat *after* the command that caused
    /// it, since the ring holds about a second.
    #[test]
    fn no_audio_is_lost_across_interruptions_and_a_full_ring() {
        // Deliberately smaller than the data, so writes must be resumed.
        let (mut producer, mut consumer) = rtrb::RingBuffer::<f32>::new(64);
        let (tx, rx) = bounded::<PlayerCmd>(8);

        let data: Vec<f32> = (0..1000).map(|i| i as f32).collect();
        let mut outbox: Vec<f32> = Vec::new();
        let mut drained: Vec<f32> = Vec::new();

        // First write: a command is already waiting, so nothing goes in.
        tx.send(PlayerCmd::Pause).unwrap();
        let written = push(&mut producer, &data, &rx);
        outbox.extend_from_slice(&data[written..]);
        let _ = rx.recv();

        // Now alternate writing and draining, interrupting periodically, the
        // way a user hammering pause would.
        for round in 0..500 {
            if round % 7 == 3 {
                tx.send(PlayerCmd::Toggle).unwrap();
            }
            let n = push(&mut producer, &outbox, &rx);
            outbox.drain(..n);
            let _ = rx.try_recv();

            let slots = consumer.slots();
            if slots > 0
                && let Ok(chunk) = consumer.read_chunk(slots)
            {
                let (a, b) = chunk.as_slices();
                drained.extend_from_slice(a);
                drained.extend_from_slice(b);
                chunk.commit_all();
            }
            if outbox.is_empty() && consumer.slots() == 0 {
                break;
            }
        }

        assert_eq!(
            drained.len(),
            data.len(),
            "{} samples went missing",
            data.len() as i64 - drained.len() as i64
        );
        assert_eq!(drained, data, "samples were reordered or corrupted");
    }

    #[test]
    fn push_stops_short_rather_than_blocking_or_dropping() {
        let (mut producer, _consumer) = rtrb::RingBuffer::<f32>::new(128);
        let (tx, rx) = bounded::<PlayerCmd>(8);
        let data = vec![1.0f32; 500];

        // Ring smaller than the data: write what fits and report it, never
        // block and never silently discard.
        let written = push(&mut producer, &data, &rx);
        assert_eq!(written, 128, "should fill the ring exactly");

        // A waiting command preempts the write entirely.
        tx.send(PlayerCmd::Stop).unwrap();
        assert_eq!(push(&mut producer, &data, &rx), 0);
    }

    /// Run the decoder thread against a consumer that drains the ring and
    /// advances the position counter the way the callback does, and return
    /// every sample that came out plus the events that were reported.
    ///
    /// This is the only way to test a transition honestly: the splice, the
    /// boundary accounting and the held-back `Loaded` are all interactions
    /// between the two threads, and none of them is visible from `open` or
    /// `decode_chunk` alone.
    fn play_through(
        tracks: &[PathBuf],
        rate: u32,
        channels: usize,
        quality: Quality,
    ) -> (Vec<f32>, Vec<PlayerEvent>) {
        let sources: Vec<TrackSource> = tracks.iter().cloned().map(TrackSource::plain).collect();
        play_sources(&sources, rate, channels, quality)
    }

    fn play_sources(
        sources: &[TrackSource],
        rate: u32,
        channels: usize,
        quality: Quality,
    ) -> (Vec<f32>, Vec<PlayerEvent>) {
        let (samples, events) = play_through_paced(sources, rate, channels, quality, None);
        (samples, events.into_iter().map(|(e, _)| e).collect())
    }

    /// `pace` caps how many frames the sink takes per millisecond. Without it
    /// the sink drains the ring the instant anything lands, so the playhead
    /// tracks the decoder exactly and any claim about *when* something happens
    /// relative to the buffered audio becomes untestable. With it the ring
    /// fills, and the two run a ring's depth apart as they do in the player.
    ///
    /// Each event is paired with the playback position when it arrived.
    fn play_through_paced(
        tracks: &[TrackSource],
        rate: u32,
        channels: usize,
        quality: Quality,
        pace: Option<usize>,
    ) -> (Vec<f32>, Vec<(PlayerEvent, u64)>) {
        let (mut producer, mut consumer) = super::super::ring::new(rate, channels);
        let shared = Arc::new(Shared::new());
        let (cmd_tx, cmd_rx) = crossbeam_channel::bounded::<PlayerCmd>(64);
        let (evt_tx, evt_rx) = crossbeam_channel::bounded::<PlayerEvent>(64);

        let dec_shared = Arc::clone(&shared);
        let decoder = std::thread::spawn(move || {
            run(
                cmd_rx,
                evt_tx,
                &mut producer,
                dec_shared,
                rate,
                channels,
                quality,
                super::super::route::Route::on(None),
            );
        });

        // Stand in for the callback: take whatever is there and account for it.
        let out = Arc::new(std::sync::Mutex::new(Vec::<f32>::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let sink = {
            let (out, stop, shared) = (Arc::clone(&out), Arc::clone(&stop), Arc::clone(&shared));
            std::thread::spawn(move || {
                let mut ack = 0u64;
                while !stop.load(Ordering::Relaxed) {
                    // Honour the flush handshake, or a `Load` would block.
                    let seq = shared.flush_seq.load(Ordering::Acquire);
                    if seq != ack {
                        while consumer.pop().is_ok() {}
                        shared.position_frames.store(
                            shared.flush_position.load(Ordering::Relaxed),
                            Ordering::Relaxed,
                        );
                        ack = seq;
                        shared.flush_ack.store(seq, Ordering::Release);
                        continue;
                    }
                    let mut n = consumer.slots();
                    if let Some(max) = pace {
                        n = n.min(max * channels);
                    }
                    n -= n % channels;
                    if n == 0 {
                        std::thread::sleep(Duration::from_millis(1));
                        continue;
                    }
                    let chunk = consumer.read_chunk(n).expect("slots were just counted");
                    let (a, b) = chunk.as_slices();
                    out.lock().unwrap().extend_from_slice(a);
                    out.lock().unwrap().extend_from_slice(b);
                    chunk.commit_all();
                    shared
                        .position_frames
                        .fetch_add((n / channels) as u64, Ordering::Relaxed);
                    if pace.is_some() {
                        std::thread::sleep(Duration::from_millis(1));
                    }
                }
            })
        };

        let mut events = Vec::new();
        let mut queue: Vec<TrackSource> = tracks[1..].to_vec();
        queue.reverse();
        cmd_tx.send(PlayerCmd::Load(tracks[0].clone())).unwrap();

        let deadline = std::time::Instant::now() + Duration::from_secs(30);
        loop {
            match evt_rx.recv_timeout(Duration::from_millis(100)) {
                Ok(PlayerEvent::NeedNext) => {
                    let next = queue.pop();
                    cmd_tx.send(PlayerCmd::SetNext(next)).unwrap();
                }
                Ok(PlayerEvent::Finished) => {
                    events.push((
                        PlayerEvent::Finished,
                        shared.position_frames.load(Ordering::Relaxed),
                    ));
                    break;
                }
                Ok(e) => events.push((e, shared.position_frames.load(Ordering::Relaxed))),
                Err(_) if std::time::Instant::now() > deadline => panic!("decoder never finished"),
                Err(_) => {}
            }
        }

        cmd_tx.send(PlayerCmd::Shutdown).unwrap();
        decoder.join().unwrap();
        stop.store(true, Ordering::Relaxed);
        sink.join().unwrap();

        let samples = out.lock().unwrap().clone();
        (samples, events)
    }

    /// **Going back to the heard track takes its resampler back** — #388.
    ///
    /// A splice at an unchanged ratio hands the filter on rather than flushing it, so the
    /// heard track is left with none. Rejoined without it, a 44.1 kHz file on a 48 kHz device
    /// would play its samples as if they were 48 kHz: fast, and a semitone and a half sharp.
    #[test]
    fn rejoining_the_heard_track_takes_its_resampler_back() {
        let dir = gapless_dir("rejoin-resampler");
        let (a, b) = (dir.join("a.wav"), dir.join("b.wav"));
        write_seeded_wav(&a, 10_000, 2, 44_100, 1);
        write_seeded_wav(&b, 10_000, 2, 44_100, 2);
        let codecs = codec_registry();
        let mut heard = open(&a, &codecs, 48_000, 2, Quality::Balanced, 1.0, 1.0).unwrap();
        let mut spliced = open(&b, &codecs, 48_000, 2, Quality::Balanced, 1.0, 1.0).unwrap();
        assert!(
            heard.resampler.is_some(),
            "the fixture does not resample, so this asks nothing"
        );

        // What the splice does at an unchanged ratio.
        spliced.resampler = heard.resampler.take();
        let mut track = Some(spliced);
        let mut outgoing = Some(heard);
        let mut boundaries = std::collections::VecDeque::from([(0u64, 1.0, PlayerEvent::NeedNext)]);
        let (tx, rx) = crossbeam_channel::unbounded();

        assert!(
            rejoin(&mut track, &mut outgoing, &mut boundaries, &tx),
            "it did not rejoin"
        );
        assert!(
            matches!(rx.try_recv(), Ok(PlayerEvent::Unspliced)),
            "the caller was not told"
        );
        assert!(
            boundaries.is_empty(),
            "the dropped splice is still owed a `Loaded`"
        );
        let back = track.expect("a track");
        assert_eq!(back.source_rate, 44_100);
        assert!(
            back.resampler.is_some(),
            "the heard track came back without its resampler"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// **A seek inside the last second replays this track, not the next one** — #388.
    ///
    /// Once the next track is spliced on, the decoder's `track` is a file nobody has heard,
    /// and the seek used to land there: seeking back to replay an ending started the following
    /// song at that offset. Driven with a paced sink so the playhead really is a ring's depth
    /// behind the decoder — A is shorter than the ring, so B is spliced at once and A is what
    /// is sounding when the seek arrives.
    ///
    /// **Asserted on the audio**: A's window at the seek point must come out twice, once
    /// played and once replayed. Under the bug it comes out once, and B starts mid-way.
    #[test]
    fn a_seek_before_the_join_replays_the_track_being_heard() {
        let dir = gapless_dir("seek-before-join");
        let (rate, channels) = (44_100u32, 2usize);
        // A under the pattern's period (30,000 frames), so a window of it occurs in A once.
        // B longer than what the one-second ring has left after A (15,100 frames), by enough
        // that B is still being read when the seek arrives: one splice outstanding, not two.
        let (a_frames, b_frames) = (29_000u32, 25_000u32);
        let (a, b) = (dir.join("a.wav"), dir.join("b.wav"));
        write_seeded_wav(&a, a_frames, channels as u16, rate, 1);
        // Seed 6, because most seeds' B holds A's window somewhere; the instrument below checks.
        write_seeded_wav(&b, b_frames, channels as u16, rate, 6);
        // Early, so the playhead passes the window before B's remainder fits in the ring.
        let (seek_frame, window) = (1_000usize, 2_000usize);
        let want = expected_pcm(a_frames, channels as u16, 1)
            [seek_frame * channels..(seek_frame + window) * channels]
            .to_vec();
        let occurrences = |hay: &[f32]| {
            hay.windows(want.len())
                .step_by(channels)
                .filter(|w| *w == want.as_slice())
                .count()
        };
        // **The instrument, from the generator alone**: B cannot be mistaken for A here.
        assert_eq!(occurrences(&expected_pcm(a_frames, channels as u16, 1)), 1);
        assert_eq!(occurrences(&expected_pcm(b_frames, channels as u16, 6)), 0);

        let (mut producer, mut consumer) = super::super::ring::new(rate, channels);
        let shared = Arc::new(Shared::new());
        let (cmd_tx, cmd_rx) = crossbeam_channel::bounded::<PlayerCmd>(64);
        let (evt_tx, evt_rx) = crossbeam_channel::bounded::<PlayerEvent>(64);
        let dec_shared = Arc::clone(&shared);
        let decoder = std::thread::spawn(move || {
            run(
                cmd_rx,
                evt_tx,
                &mut producer,
                dec_shared,
                rate,
                channels,
                Quality::Balanced,
                super::super::route::Route::on(None),
            );
        });
        let out = Arc::new(std::sync::Mutex::new(Vec::<f32>::new()));
        let stop = Arc::new(AtomicBool::new(false));
        // **Where the playhead waits for the seek**, so the test is not a race: past A's
        // window, short of the join, and too early for B's remainder to fit in the ring.
        let seek_at = (seek_frame + window + 1_000) as u64;
        let held = Arc::new(AtomicBool::new(true));
        let sink = {
            let (out, stop, shared, held) = (
                Arc::clone(&out),
                Arc::clone(&stop),
                Arc::clone(&shared),
                Arc::clone(&held),
            );
            std::thread::spawn(move || {
                let mut ack = 0u64;
                while !stop.load(Ordering::Relaxed) {
                    // The flush first, even while held: the seek waits on it.
                    let seq = shared.flush_seq.load(Ordering::Acquire);
                    if seq != ack {
                        while consumer.pop().is_ok() {}
                        shared.position_frames.store(
                            shared.flush_position.load(Ordering::Relaxed),
                            Ordering::Relaxed,
                        );
                        ack = seq;
                        shared.flush_ack.store(seq, Ordering::Release);
                        continue;
                    }
                    if held.load(Ordering::Acquire)
                        && shared.position_frames.load(Ordering::Relaxed) >= seek_at
                    {
                        std::thread::sleep(Duration::from_millis(1));
                        continue;
                    }
                    let mut n = consumer.slots().min(50 * channels);
                    n -= n % channels;
                    if n == 0 {
                        std::thread::sleep(Duration::from_millis(1));
                        continue;
                    }
                    let chunk = consumer.read_chunk(n).expect("slots were just counted");
                    let (x, y) = chunk.as_slices();
                    out.lock().unwrap().extend_from_slice(x);
                    out.lock().unwrap().extend_from_slice(y);
                    chunk.commit_all();
                    shared
                        .position_frames
                        .fetch_add((n / channels) as u64, Ordering::Relaxed);
                    std::thread::sleep(Duration::from_millis(1));
                }
            })
        };

        cmd_tx
            .send(PlayerCmd::Load(TrackSource::plain(&a)))
            .unwrap();
        let mut asked = 0;
        let mut loaded_b = 0;
        let mut unspliced = 0;
        let mut sought = false;
        let deadline = std::time::Instant::now() + Duration::from_secs(30);
        loop {
            // Seek once B is spliced and the playhead is past the window but short of the join.
            let at = shared.position_frames.load(Ordering::Relaxed);
            if !sought && at >= seek_at {
                assert_eq!(
                    asked, 1,
                    "B's remainder was read before the seek, so two splices"
                );
                assert!(
                    at < u64::from(a_frames),
                    "the join was crossed before the seek: {at}"
                );
                assert_eq!(loaded_b, 0, "B was announced before the seek");
                let to = Duration::from_secs_f64(seek_frame as f64 / f64::from(rate));
                cmd_tx.send(PlayerCmd::Seek(SeekTo::Absolute(to))).unwrap();
                sought = true;
                held.store(false, Ordering::Release);
            }
            match evt_rx.recv_timeout(Duration::from_millis(1)) {
                Ok(PlayerEvent::NeedNext) => {
                    asked += 1;
                    // B for the splice and for its re-offer; after B, nothing.
                    let next = (asked <= 2).then(|| TrackSource::plain(&b));
                    cmd_tx.send(PlayerCmd::SetNext(next)).unwrap();
                }
                Ok(PlayerEvent::Loaded { path, .. }) if path == b => loaded_b += 1,
                Ok(PlayerEvent::Unspliced) => unspliced += 1,
                Ok(PlayerEvent::Finished) => break,
                Ok(_) => {}
                Err(_) if std::time::Instant::now() > deadline => panic!("never finished"),
                Err(_) => {}
            }
        }
        cmd_tx.send(PlayerCmd::Shutdown).unwrap();
        decoder.join().unwrap();
        stop.store(true, Ordering::Relaxed);
        sink.join().unwrap();

        assert!(sought, "the seek was never sent, so this asks nothing");
        let heard = out.lock().unwrap().clone();
        assert_eq!(
            occurrences(&heard),
            2,
            "A's audio at the seek point was not replayed, so the seek went somewhere else"
        );
        // Three: the splice, its re-offer after the seek, and the end of B.
        assert_eq!(asked, 3, "the dropped splice was not asked for again");
        assert_eq!(loaded_b, 1, "B was announced {loaded_b} times");
        assert_eq!(unspliced, 1, "the dropped splice was not reported");
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn gapless_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("gmuse-gapless-{name}"));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// The M7 acceptance criterion, stated as audio rather than as timing: the
    /// samples coming out of the ring are the two tracks concatenated, exactly,
    /// with nothing inserted and nothing lost.
    ///
    /// A gap would show up as zeroes at the join — neither file contains a
    /// zero-crossing pattern that could be mistaken for one — and a dropped or
    /// duplicated frame would shift everything after the boundary. Checking
    /// only "no silence" would pass while the join was one frame short, which
    /// is why this compares the whole stream.
    #[test]
    fn a_gapless_transition_splices_the_two_tracks_exactly() {
        let dir = gapless_dir("exact");
        let (rate, channels) = (44_100u32, 2usize);
        let (a_frames, b_frames) = (30_000u32, 20_000u32);
        let a = dir.join("a.wav");
        let b = dir.join("b.wav");
        write_seeded_wav(&a, a_frames, channels as u16, rate, 1);
        write_seeded_wav(&b, b_frames, channels as u16, rate, 2);

        let (got, _) = play_through(&[a, b], rate, channels, Quality::Balanced);

        let mut expected = expected_pcm(a_frames, channels as u16, 1);
        expected.extend(expected_pcm(b_frames, channels as u16, 2));

        assert_eq!(
            got.len(),
            expected.len(),
            "stream is {} frames long, expected {}",
            got.len() / channels,
            expected.len() / channels
        );
        let mismatch = got.iter().zip(&expected).position(|(x, y)| x != y);
        assert_eq!(
            mismatch,
            None,
            "first differing frame {} (the join is at frame {})",
            mismatch.unwrap_or(0) / channels,
            a_frames
        );
    }

    /// A resampled join must be identical to resampling the two tracks as the
    /// single continuous signal they are.
    ///
    /// This is the criterion the resampler makes fiddly. Ending a track flushes
    /// the filter, which zero-pads the final chunk; starting the next one
    /// builds a fresh filter, which discards its own delay. Neither is audible
    /// as *silence* — the padding comes back out as filter ringing, so looking
    /// for runs of zeroes at the join finds nothing and passes while the bug is
    /// plainly there. Comparing against the continuous reference does not.
    #[test]
    fn a_resampled_transition_matches_resampling_the_two_tracks_as_one() {
        let dir = gapless_dir("resampled");
        let (src_rate, dev_rate, channels) = (44_100u32, 48_000u32, 2usize);
        let (a_frames, b_frames) = (30_000u32, 20_000u32);
        let a = dir.join("a.wav");
        let b = dir.join("b.wav");
        write_seeded_wav(&a, a_frames, channels as u16, src_rate, 1);
        write_seeded_wav(&b, b_frames, channels as u16, src_rate, 2);

        let (got, _) = play_through(&[a, b], dev_rate, channels, Quality::Balanced);

        // The reference: both tracks' source samples through one filter, which
        // is what "gapless" means for a resampled stream.
        let mut src = expected_pcm(a_frames, channels as u16, 1);
        src.extend(expected_pcm(b_frames, channels as u16, 2));
        let mut r = Resampler::new(src_rate, dev_rate, channels, Quality::Balanced).unwrap();
        let mut expected = Vec::new();
        r.process(&src, &mut expected).unwrap();
        r.flush(&mut expected).unwrap();

        assert_eq!(
            got.len() / channels,
            expected.len() / channels,
            "resampled stream is the wrong length"
        );
        let mismatch = got.iter().zip(&expected).position(|(x, y)| x != y);
        assert_eq!(
            mismatch,
            None,
            "first differing frame {} — the join is near frame {}",
            mismatch.unwrap_or(0) / channels,
            (a_frames as f64 * dev_rate as f64 / src_rate as f64) as usize
        );
    }

    /// `Loaded` marks the moment a track becomes audible, so for a spliced
    /// track it must arrive when the playhead *reaches* the join — not when
    /// the decoder crossed it, a ring's depth earlier.
    ///
    /// Without this the title on screen changes about a second early and the
    /// elapsed time jumps before the audio does. The sink is paced here for
    /// that reason: draining the ring instantly would keep the decoder and the
    /// playhead in lockstep, and an event sent a second early would look
    /// identical to one sent on time.
    #[test]
    fn the_second_loaded_arrives_only_once_its_audio_has_played() {
        let dir = gapless_dir("timing");
        let (rate, channels) = (44_100u32, 2usize);
        // A must be longer than the ring is deep, or there is no lag to detect.
        let (a_frames, b_frames) = (66_150u32, 22_050u32);
        let a = dir.join("a.wav");
        let b = dir.join("b.wav");
        write_seeded_wav(&a, a_frames, channels as u16, rate, 1);
        write_seeded_wav(&b, b_frames, channels as u16, rate, 2);

        // 20x real time: fast enough to keep the test short, slow enough that
        // the decoder stays a full ring ahead.
        let (got, events) = play_through_paced(
            &[TrackSource::plain(a), TrackSource::plain(b.clone())],
            rate,
            channels,
            Quality::Balanced,
            Some(rate as usize / 50),
        );

        let loaded: Vec<(&PathBuf, u64)> = events
            .iter()
            .filter_map(|(e, pos)| match e {
                PlayerEvent::Loaded { path, .. } => Some((path, *pos)),
                _ => None,
            })
            .collect();
        assert_eq!(loaded.len(), 2, "expected one Loaded per track: {events:?}");

        let (path, at) = loaded[1];
        assert_eq!(path, &b);
        assert!(
            at >= u64::from(a_frames),
            "the second Loaded arrived at frame {at}, {} frames before its own \
             audio started playing at {a_frames}",
            u64::from(a_frames) - at
        );

        // Exactly one Finished, at the very end — a splice is not an ending.
        let finished = events
            .iter()
            .filter(|(e, _)| matches!(e, PlayerEvent::Finished))
            .count();
        assert_eq!(finished, 1, "a spliced track must not report Finished");

        // And pacing must not have cost any audio.
        let mut expected = expected_pcm(a_frames, channels as u16, 1);
        expected.extend(expected_pcm(b_frames, channels as u16, 2));
        assert_eq!(got, expected, "paced playback lost or inserted samples");
    }

    /// A per-track gain must change exactly at the join, not when the decoder
    /// reaches it — those are a ring's depth apart after M7.
    ///
    /// This is why the gain is applied in the decoder rather than at the
    /// output: it travels with the frames it belongs to, so alignment is not
    /// something anyone has to maintain. Applying it in the callback would put
    /// the next track's gain on the last second of the current one, which no
    /// test of the gain's *value* would catch.
    #[test]
    fn a_spliced_track_takes_its_own_gain_from_the_join() {
        let dir = gapless_dir("gain");
        let (rate, channels) = (44_100u32, 2usize);
        let (a_frames, b_frames) = (30_000u32, 20_000u32);
        let a = dir.join("a.wav");
        let b = dir.join("b.wav");
        write_seeded_wav(&a, a_frames, channels as u16, rate, 1);
        write_seeded_wav(&b, b_frames, channels as u16, rate, 2);

        // A at unity, B at exactly half.
        let sources = vec![
            TrackSource {
                path: a,
                gain: 1.0,
                speed: None,
            },
            TrackSource {
                path: b,
                gain: 0.5,
                speed: None,
            },
        ];
        let (got, _) = play_sources(&sources, rate, channels, Quality::Balanced);

        let mut expected = expected_pcm(a_frames, channels as u16, 1);
        expected.extend(
            expected_pcm(b_frames, channels as u16, 2)
                .iter()
                .map(|s| s * 0.5),
        );

        assert_eq!(got.len(), expected.len(), "the join moved");
        let mismatch = got.iter().zip(&expected).position(|(x, y)| x != y);
        assert_eq!(
            mismatch,
            None,
            "first differing frame {} — the join is at frame {a_frames}, so a \
             gain applied early shows up before it and one applied late after",
            mismatch.unwrap_or(0) / channels
        );
    }

    /// `Loaded` reports the gain the decoder is actually applying, not the one
    /// the caller asked for. The distinction matters for a log: it should
    /// record what happened, and the two could diverge if the splice ever
    /// stopped carrying the gain across.
    #[test]
    fn loaded_reports_the_gain_the_decoder_applied() {
        let dir = gapless_dir("loaded-gain");
        let (rate, channels) = (44_100u32, 2usize);
        let a = dir.join("a.wav");
        let b = dir.join("b.wav");
        write_seeded_wav(&a, 30_000, channels as u16, rate, 1);
        write_seeded_wav(&b, 20_000, channels as u16, rate, 2);

        let sources = vec![
            TrackSource {
                path: a,
                gain: 1.0,
                speed: None,
            },
            TrackSource {
                path: b,
                gain: 0.5,
                speed: None,
            },
        ];
        let (_, events) = play_sources(&sources, rate, channels, Quality::Balanced);

        let gains: Vec<f32> = events
            .iter()
            .filter_map(|e| match e {
                PlayerEvent::Loaded { gain, .. } => Some(*gain),
                _ => None,
            })
            .collect();
        assert_eq!(gains, vec![1.0, 0.5], "events: {events:?}");
    }

    /// Answering `NeedNext` with `None` is how playback stops, and it must
    /// still produce every sample of the last track.
    #[test]
    fn declining_to_splice_still_plays_the_track_out() {
        let dir = gapless_dir("decline");
        let (rate, channels) = (44_100u32, 2usize);
        let a = dir.join("a.wav");
        write_seeded_wav(&a, 30_000, channels as u16, rate, 1);

        let (got, events) = play_through(&[a], rate, channels, Quality::Balanced);

        let expected = expected_pcm(30_000, channels as u16, 1);
        assert_eq!(got, expected, "the last track was not played to its end");
        assert!(matches!(events.last(), Some(PlayerEvent::Finished)));
    }

    /// **#318 at the decoder: a reroute judged, and the pause it makes.**
    ///
    /// No sound card can be unplugged in a test, so [`Look`] hands over lists; what
    /// is under test is everything after the lists — the flag consumed, the rule
    /// asked, the store made, the event sent.
    mod device_gone {
        use super::*;
        use crate::audio::route::{Output, RECHECK, Route};

        fn id(s: &str) -> cpal::DeviceId {
            cpal::DeviceId::new(cpal::default_host().id(), s)
        }
        fn named(s: &str) -> Output {
            Output {
                id: id(s),
                name: s.to_string(),
            }
        }
        fn speakers() -> Option<Output> {
            Some(named("speakers"))
        }
        fn headphones() -> Option<Output> {
            Some(named("headphones"))
        }
        fn only_speakers() -> Option<Vec<cpal::DeviceId>> {
            Some(vec![id("speakers")])
        }
        fn both() -> Option<Vec<cpal::DeviceId>> {
            Some(vec![id("speakers"), id("headphones")])
        }

        /// The headphones left and the stream went to the speakers.
        const OFF: Look = Look {
            default: speakers,
            present: only_speakers,
        };
        /// The headphones arrived, and the speakers are still there.
        const ON: Look = Look {
            default: headphones,
            present: both,
        };

        /// A stream that is playing, on `on`, with a reroute waiting to be judged.
        fn playing_on(on: Option<Output>) -> (Shared, Route) {
            let shared = Shared::new();
            shared.state.store(State::Playing as u8, Ordering::Relaxed);
            shared.device_rerouted.store(true, Ordering::Release);
            (shared, Route::on(on))
        }

        fn state(shared: &Shared) -> State {
            State::from_u8(shared.state.load(Ordering::Relaxed))
        }

        #[test]
        fn headphones_leaving_pauses_what_was_playing() {
            let (shared, mut route) = playing_on(headphones());
            let (tx, rx) = crossbeam_channel::bounded(8);
            assert_eq!(
                state(&shared),
                State::Playing,
                "the instrument: it was playing"
            );

            judge_device(&shared, &tx, &mut route, std::time::Instant::now(), &OFF);

            assert_eq!(state(&shared), State::Paused);
            assert!(
                matches!(
                    rx.try_recv(),
                    Ok(PlayerEvent::DeviceGone { ref left, paused: true }) if left == "headphones"
                ),
                "the pause is said, with the device that left"
            );
        }

        #[test]
        fn headphones_arriving_plays_on() {
            let (shared, mut route) = playing_on(speakers());
            let (tx, rx) = crossbeam_channel::bounded(8);

            judge_device(&shared, &tx, &mut route, std::time::Instant::now(), &ON);

            assert_eq!(state(&shared), State::Playing);
            assert!(matches!(rx.try_recv(), Ok(PlayerEvent::DeviceChanged)));
        }

        /// **`continue` is the behaviour before #318**: said, and not acted on.
        #[test]
        fn continue_says_the_device_left_and_plays_on() {
            let (shared, mut route) = playing_on(headphones());
            shared.pause_when_gone.store(false, Ordering::Relaxed);
            let (tx, rx) = crossbeam_channel::bounded(8);

            judge_device(&shared, &tx, &mut route, std::time::Instant::now(), &OFF);

            assert_eq!(state(&shared), State::Playing);
            assert!(matches!(
                rx.try_recv(),
                Ok(PlayerEvent::DeviceGone { paused: false, .. })
            ));
        }

        /// **A departure the first look missed is paused by the second** — the list
        /// still held the headphones when the default had already moved.
        #[test]
        fn a_stale_list_is_caught_by_the_recheck() {
            let (shared, mut route) = playing_on(headphones());
            let (tx, rx) = crossbeam_channel::bounded(8);
            let t = std::time::Instant::now();
            const STALE: Look = Look {
                default: speakers,
                present: both,
            };

            judge_device(&shared, &tx, &mut route, t, &STALE);
            assert_eq!(state(&shared), State::Playing, "the first look was fooled");
            assert!(matches!(rx.try_recv(), Ok(PlayerEvent::DeviceChanged)));

            judge_device(&shared, &tx, &mut route, t + RECHECK, &OFF);
            assert_eq!(state(&shared), State::Paused);
            assert!(matches!(
                rx.try_recv(),
                Ok(PlayerEvent::DeviceGone { paused: true, .. })
            ));
        }
    }
}
