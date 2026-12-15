//! The audio subsystem: `PlayerHandle` is the whole public API the UI talks to.
//!
//! Threading follows DESIGN §3 (INVARIANT):
//!
//! ```text
//!   caller (UI)            decoder thread            audio callback (cpal, RT)
//!   ───────────            ──────────────            ─────────────────────────
//!   PlayerHandle    cmd    demux, decode, resample   drain rtrb consumer
//!   methods        ───▶    push frames to rtrb  ───▶ apply gain, write output
//!   reads atomics  ◀───                              update atomics only
//!                   evt
//! ```

pub mod deck;
mod decode;
pub mod device;
mod lock;
pub mod meter;
pub mod mix;
pub mod mixing;
pub mod null;
pub mod record;
pub mod resample;
mod ring;
pub mod route;
pub mod strip;
pub mod sync;

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, Ordering};
use std::time::Duration;

use crossbeam_channel::{Receiver, Sender, TrySendError, bounded};

/// Everything the player needs from the command line, parsed once.
#[derive(Debug, Clone, Default)]
pub struct PlayerConfig {
    /// Substring match against the output device id. `None` picks the default.
    pub device: Option<String>,
    /// Force the device rate. `None` uses whatever the device prefers.
    pub rate: Option<u32>,
    pub resample: resample::Quality,
    pub volume: f32,
    /// What to do when the output we were playing on leaves — #318.
    pub on_device_gone: OnDeviceGone,
    /// **Where `record` writes**, a directory — #412. `None` refuses to record rather than
    /// guess somewhere to put an hour of audio.
    pub recordings: Option<std::path::PathBuf>,
}

/// **What to do when the output we were playing on leaves** — #318.
///
/// Headphones going to sleep make the OS move the stream to the speakers. Apple
/// pauses there (`oldDeviceUnavailable`) and Android tells a player to
/// (`AUDIO_BECOMING_NOISY`), and that is the default; `Continue` is the behaviour
/// before #318, for anyone who wants the music to follow the OS wherever it goes.
///
/// **Only the leaving direction.** A device arriving, or a default switched by hand,
/// is followed either way: plugging headphones in mid-song is not a reason to stop.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum OnDeviceGone {
    #[default]
    Pause,
    Continue,
}

impl OnDeviceGone {
    pub const ALL: [OnDeviceGone; 2] = [OnDeviceGone::Pause, OnDeviceGone::Continue];

    pub fn label(self) -> &'static str {
        match self {
            OnDeviceGone::Pause => "pause",
            OnDeviceGone::Continue => "continue",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|v| v.label() == s)
    }
}

/// **How the program and cue buses reach the outputs** — #412, `decks.md` §2.
///
/// **Listening or mixing** — #453, `decks.md` §1 as revised 2026-12-01. Listen mode is the
/// player alone; DJ mode is two decks. The engine keeps all three channels; the mode says
/// which are live, and every client reads it, so they agree on what play addresses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    #[default]
    Listen,
    Dj,
}

impl Mode {
    pub fn label(self) -> &'static str {
        match self {
            Mode::Listen => "listen",
            Mode::Dj => "dj",
        }
    }

    fn from_u8(v: u8) -> Self {
        if v == Mode::Dj as u8 {
            Mode::Dj
        } else {
            Mode::Listen
        }
    }
}

/// A setting over one bus graph, not three mixers: the program bus, which the recorder hears,
/// is the same in all three, and only what the device is handed differs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Routing {
    /// **Program and cue on one stereo out**, blended by the cue mix — a laptop. The default,
    /// because it is the one that works with nothing plugged in; the room hears the cue too.
    #[default]
    Combined,
    /// **Left the program in mono, right the cue in mono** — headphones on one stereo out.
    Split,
    /// **Program on outputs 1–2, cue on 3–4** — a four-output interface, live.
    Separate,
}

impl Routing {
    pub const ALL: [Routing; 3] = [Routing::Combined, Routing::Split, Routing::Separate];

    pub fn label(self) -> &'static str {
        match self {
            Routing::Combined => "combined",
            Routing::Split => "split",
            Routing::Separate => "separate",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|v| v.label() == s)
    }

    /// How many outputs the device needs for this routing.
    pub fn outputs(self) -> usize {
        match self {
            Routing::Separate => 4,
            Routing::Combined | Routing::Split => 2,
        }
    }

    fn from_u8(v: u8) -> Self {
        match v {
            1 => Routing::Split,
            2 => Routing::Separate,
            _ => Routing::Combined,
        }
    }
}

/// **Which transport verb** — #225, `transport-keymap-spec.md` D-6 to D-8.
///
/// The audio layer's own spelling. `Instruction` is a layer above this one and
/// `gmuse_proto::request::Transport` is the wire's; all three say the same three words,
/// because the distinction has to survive every hop or the sender ends up resolving it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verb {
    Play,
    Pause,
    Toggle,
}

/// **What one press of cue does**, given where the transport is — #229, D-14.
///
/// Cue is two meanings in one key and **the state chooses between them**, which is
/// why this is resolved here rather than by whoever pressed it: a sender deciding
/// "am I playing? then return" reads a snapshot that may already be wrong, and that
/// is D-8's race with a different verb's name on it.
///
/// D-14 is what makes the player and the DJ readings the same verb: **the reference
/// point starts at the top of the track**, so on a player that has never marked
/// anything, cue is "back to the start and wait" — cmus's stop, minus the stopping.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cueing {
    /// Paused, so the playhead is where the reference should be.
    MarkHere,
    /// Running, so go back to the reference and wait there.
    ReturnAndPause,
    /// Nothing loaded: no playhead to mark, nowhere to return to.
    Nothing,
}

/// The rule, as a function of state alone. See [`Cueing`].
pub fn cued(state: State, loaded: bool) -> Cueing {
    match (loaded, state) {
        (false, _) => Cueing::Nothing,
        (true, State::Playing) => Cueing::ReturnAndPause,
        // Stopped counts as not running. Its playhead is the top of the track,
        // so marking there is the default it already had — harmless, and one
        // case fewer than treating it as its own thing.
        (true, State::Paused | State::Stopped) => Cueing::MarkHere,
    }
}

/// **What one press of prev does** — #391.
///
/// What nearly every player does: past a few seconds into a track, back means "from the
/// top"; near its start, it means the track before. A second press therefore goes back a
/// track with no mechanism of its own, because the first left the playhead at zero.
///
/// **Resolved where the playhead is**, for the reason [`cued`] is: a sender deciding "am I
/// past three seconds?" reads a snapshot that may already be wrong — and the media keys are
/// a sender in another process.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Backing {
    /// Back to the top of this track, keeping the run state: paused stays paused, which
    /// is what keeps this apart from cue.
    Restart,
    /// The track before this one.
    Previous,
}

/// How long `prev_restarts_after` is when nothing set it: Apple Music's and Spotify's three
/// seconds, which is what a hand already expects.
pub const PREV_RESTARTS_AFTER: Duration = Duration::from_secs(3);

/// The rule, as a function of what decides it. See [`Backing`].
///
/// `heard` is how far into the track the playhead is. A threshold of zero is cmus's `prev`,
/// which always goes back a track. Nothing loaded has no top to go back to.
pub fn backed(loaded: bool, heard: Duration, restarts_after: Duration) -> Backing {
    if loaded && !restarts_after.is_zero() && heard >= restarts_after {
        Backing::Restart
    } else {
        Backing::Previous
    }
}

/// **What a transport verb does to the run state** — #225, D-7 and D-8.
///
/// A pure function of the three things that decide it, so idempotence is testable without a
/// decoder thread, a device or a sound card — the shape `which_key_due` takes, for the same
/// reason.
///
/// **One store, never a read-modify-write.** The caller stores what this returns, and the
/// render callback reads `State::from_u8` every buffer: a transition applied as read-then-write
/// is one the callback can observe mid-flight, and D-8's whole argument is about who is allowed
/// to resolve a state question.
///
/// `loaded` is whether a track is open. Nothing starts without one, which is what makes `Play`
/// safe to send at anything.
pub fn transported(state: State, verb: Verb, loaded: bool) -> State {
    match verb {
        // **Idempotent**: already playing stays playing, and a held key without the kitty
        // protocol arrives as repeats.
        Verb::Play if loaded => State::Playing,
        Verb::Play => state,
        // **Idempotent**, and the verb a broadcast needs: pausing what is already paused must
        // leave it paused, where toggling it would start it.
        Verb::Pause if state == State::Playing => State::Paused,
        Verb::Pause => state,
        Verb::Toggle => match state {
            State::Playing => State::Paused,
            _ if loaded => State::Playing,
            _ => State::Stopped,
        },
    }
}

/// What the player is doing. Stored as a `u8` so the RT callback can read it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum State {
    Stopped = 0,
    Playing = 1,
    Paused = 2,
}

impl State {
    fn from_u8(v: u8) -> Self {
        match v {
            1 => State::Playing,
            2 => State::Paused,
            _ => State::Stopped,
        }
    }
}

/// Where to seek to.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SeekTo {
    /// An absolute position from the start of the track.
    Absolute(Duration),
    /// Forwards (positive) or backwards (negative) from the current position.
    Relative(f64),
}

/// A track to play, and the gain to play it at.
///
/// The gain is applied by the *decoder*, not the callback, so it travels
/// through the ring with the audio it belongs to. That is what makes it land
/// exactly at a gapless join, where the decoder is a ring's depth ahead of
/// what the listener is hearing — a per-track gain applied at the output
/// would otherwise hit the last second of the previous track.
///
/// It is just a number here. The audio layer does not know it came from a
/// ReplayGain tag.
#[derive(Debug, Clone, PartialEq)]
pub struct TrackSource {
    pub path: PathBuf,
    pub gain: f32,
    /// **The speed to play this track at**, or `None` for the player's pitch fader — #407.
    /// A tempo target sends each track's own, computed from its tempo.
    pub speed: Option<f64>,
}

impl TrackSource {
    /// Play a file untouched, at unity gain.
    ///
    /// **Test-only, and that is the point.** Every source in the running
    /// program is built from a `Track` by `source_for`, so nothing plays that
    /// the library does not know — the shadow "playing something untracked"
    /// state that `--repl` and a bare file argument created is gone with them.
    ///
    /// The decoder's own tests still want it, and may have it: this layer sits
    /// *below* the store and is deliberately ignorant of `CopyId`. A path and
    /// a gain is the whole of what it needs, which is why testing it does not
    /// require a library.
    #[cfg(test)]
    pub fn plain(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            gain: 1.0,
            speed: None,
        }
    }
}

/// Commands sent to the decoder thread.
#[derive(Debug, Clone)]
pub enum PlayerCmd {
    Load(TrackSource),
    Play,
    Pause,
    Toggle,
    Stop,
    /// Return to the reference point, or set it — [`cued`] decides which.
    Cue,
    /// **Play from the reference without moving it** — #228, §5's third case.
    ///
    /// The start of a preview. There is no matching `end`, and that is not an
    /// omission: during a preview the deck is *running*, so [`cued`] already
    /// answers `ReturnAndPause` — which is the snap back, exactly. One command
    /// rather than a pair that could disagree about where the reference is.
    CuePreview,
    Seek(SeekTo),
    /// **Play faster or slower, pitch moving with it** — vinyl mode, #405. A factor: 1.0 is
    /// the record as cut, 1.04 is +4%. Clamped to [`SPEED_RANGE`] by the decoder, and it
    /// persists across tracks as a turntable's pitch fader does.
    Speed(f64),
    /// **Key lock on the player** — #501: its speed then moves without its pitch.
    KeyLock(bool),
    /// The answer to [`PlayerEvent::NeedNext`]: what follows the current
    /// track, or `None` if nothing does.
    ///
    /// Sent *in reply*, never speculatively, so the resolution is made at the
    /// moment it is needed and cannot go stale — see `decode::run`.
    SetNext(Option<TrackSource>),
    Shutdown,
}

/// Things the decoder thread reports back.
///
/// Position is deliberately *not* an event: it comes from an atomic the RT
/// callback updates, so the UI can read it at whatever rate it renders rather
/// than being driven by a message per frame.
#[derive(Debug, Clone)]
pub enum PlayerEvent {
    /// A track became audible.
    ///
    /// For an ordinary load this is immediate. For a gapless transition it is
    /// deliberately held back until the playhead crosses the join, so it
    /// always means "this is what you are hearing now" rather than "this is
    /// what the decoder is working on" — the two are a ring's depth apart.
    Loaded {
        path: PathBuf,
        duration: Option<Duration>,
        source_rate: u32,
        channels: usize,
        /// True when the file's rate differs from the device's and is being converted.
        resampling: bool,
        /// The gain actually being applied to this track's samples. Reported
        /// by the decoder rather than remembered by the caller, so the log
        /// records what happened rather than what was asked for.
        gain: f32,
    },
    /// The current track has been decoded to its end and the ring still holds
    /// the last of it. Reply with [`PlayerCmd::SetNext`] to have the next
    /// track spliced on without a gap; reply `None` to let playback stop.
    ///
    /// The reply is needed within [`decode::NEXT_REPLY_TIMEOUT`]; after that
    /// the decoder gives up and finishes the track, which is simply the
    /// non-gapless behaviour rather than a failure.
    NeedNext,
    /// **The track spliced on last was let go, unheard** — #388.
    ///
    /// A seek in the last second goes back to the track being heard, and the one spliced
    /// behind it is dropped: its `Loaded` will never come. The next `NeedNext` should offer
    /// it again rather than whatever follows it. Said, not inferred: a second `NeedNext`
    /// with no `Loaded` between is also what a track shorter than the ring produces, and
    /// that one wants the track *after*.
    Unspliced,
    /// The loaded track played to its end and nothing followed it.
    Finished,
    /// Decoding or demuxing failed; the track was abandoned.
    Error(String),
    /// The output device went away (unplugged, or the stream errored).
    DeviceLost(String),
    /// The OS moved playback to a different output and the stream survived.
    /// Worth telling the user; not worth treating as a failure.
    DeviceChanged,
    /// **The output we were playing on left**, and the OS moved the stream
    /// elsewhere — #318.
    ///
    /// `paused` says whether this pause was ours: `false` under
    /// [`OnDeviceGone::Continue`], or when nothing was playing to pause.
    DeviceGone { left: String, paused: bool },
    /// **What the recorder did** — #412: started, stopped with how much, or failed.
    Recorder(record::Recorder),
    /// **What a deck's loader did** — #416: the track is on the deck, or it could not be.
    Deck {
        deck: deck::DeckId,
        news: deck::DeckNews,
    },
}

/// Decibels spanned by the fader, from silence to unity.
///
/// The fader position maps *linearly onto decibels*, which is the only mapping
/// that makes every step of `+`/`-` change the level by the same amount. A raw
/// amplitude multiplier does not: at a ±5% step it moves 0.45dB at the top of
/// the range and 6dB near the bottom, a thirteenfold spread, so the first
/// presses are below the ~1dB a listener can notice and the last are a cliff.
///
/// A power law (`gain = position^n`) does not fix this either — the exponent
/// scales every step by the same factor, leaving the unevenness untouched.
/// This is why mpv's cubic mapping has the same 13x spread as a linear one.
///
/// 60dB matches librespot's default and lands a 5% step on exactly 3dB. cmus
/// takes the same approach through a table copied from alsa-lib, over ~48dB.
const VOLUME_DB_RANGE: f32 = 60.0;

/// The largest gain the fader can reach: +6dB, or twice the amplitude.
///
/// Unchanged from when the fader *was* the gain — this alters the shape of the
/// control, not how loud it can get.
const MAX_GAIN: f32 = 2.0;

/// Fader position at unity gain. Above this the fader boosts, to `MAX_GAIN`.
const MAX_POSITION: f32 = 1.0 + 6.0206 / VOLUME_DB_RANGE;

/// Linear gain for a fader position, where 1.0 is unity.
///
/// Zero is true silence rather than the -60dB the formula would give: a fader
/// wound to the bottom is expected to be *off*.
pub fn gain_for(position: f32) -> f32 {
    let position = position.clamp(0.0, MAX_POSITION);
    if position <= 0.0 {
        return 0.0;
    }
    let db = VOLUME_DB_RANGE * (position - 1.0);
    (10.0f32.powf(db / 20.0)).min(MAX_GAIN)
}

/// **The bus is stereo**, whatever the file and whatever the device — #412.
///
/// The ring carries frames this wide, the decoder spreads a mono file onto it, and the strip
/// and the fade run on it; only the render step's last move knows how many outputs the
/// device has. It had been the device's own width, which refused a mono file on a stereo
/// device and everything on a four-output interface — the one the mixer's separate routing
/// needs (`docs/design/decks.md` §2).
pub const BUS_CHANNELS: usize = 2;

/// **How far a speed may move from the record as cut**: ±16%, the wide range on DJ
/// software, and inside the varispeed resampler's headroom.
pub const SPEED_RANGE: std::ops::RangeInclusive<f64> = 0.84..=1.16;

/// **A band of the channel strip's isolator** — #409, `strip`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Band {
    Low,
    Mid,
    High,
}

impl Band {
    pub const ALL: [Band; 3] = [Band::Low, Band::Mid, Band::High];

    /// Its place in [`Self::ALL`].
    pub fn index(self) -> usize {
        self as usize
    }

    pub fn label(self) -> &'static str {
        match self {
            Band::Low => "low",
            Band::Mid => "mid",
            Band::High => "high",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        Some(match text {
            "low" | "bass" => Band::Low,
            "mid" => Band::Mid,
            "high" | "treble" => Band::High,
            _ => return None,
        })
    }
}

/// **The speed that brings a track to a target tempo** — #407.
///
/// `target ÷ tempo`, across octaves as DJ sync does: a 64 BPM track to a 128 target plays
/// at 1.0, as double time, and a 170 drum-and-bass track to 85 does too. Of the octaves
/// inside [`SPEED_RANGE`], the one nearest the record as cut.
///
/// **As cut where none fits, or nothing says the tempo.** A clamped speed would be neither
/// the target nor the record, and a track played at the edge of the range sounding like
/// neither is worse than one honestly not matched.
pub fn speed_for(target: f64, tempo: Option<f64>) -> f64 {
    let Some(tempo) = tempo.filter(|t| *t > 0.0) else {
        return 1.0;
    };
    [1.0, 2.0, 0.5]
        .iter()
        .map(|octave| target / (tempo * octave))
        .filter(|speed| SPEED_RANGE.contains(speed))
        .min_by(|a, b| (a - 1.0).abs().total_cmp(&(b - 1.0).abs()))
        .unwrap_or(1.0)
}

/// A stretch of output at one speed — #405. See [`Shared::segment_device`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Segment {
    /// `position_frames` where it began.
    pub device: u64,
    /// The track frame there.
    pub track: u64,
    pub speed: f64,
}

impl Segment {
    /// The track frame `device_frames` stands at. Before the segment began it is the
    /// segment's own start, which is what a reader racing a flush should see.
    pub fn track_at(self, device_frames: u64) -> u64 {
        let elapsed = device_frames.saturating_sub(self.device) as f64;
        self.track + (elapsed * self.speed) as u64
    }
}

/// State shared with the real-time callback.
///
/// **INVARIANT (DESIGN §3):** the callback may touch nothing but these atomics
/// and the ring buffer. No allocation, no locks, no syscalls, no panics.
pub struct Shared {
    /// Authoritative playback position, in device-rate frames, counted since
    /// the last flush rather than since the start of the current track.
    ///
    /// A gapless transition deliberately does *not* flush, so this keeps
    /// running across the join; the **segment** below says where in the current
    /// track that count stands, and [`Shared::track_frames`] reads it.
    pub position_frames: AtomicU64,
    /// **Where the current segment began, in `position_frames`** — #405, and it replaces
    /// `track_base`, which was this field at a speed of 1 and a track frame of 0.
    ///
    /// A segment is a stretch of output at one speed: it starts at a flush (a load, a seek,
    /// a speed change) or at a gapless join, and the track frame there is
    /// `segment_track`. Written only by the decoder thread, under `segment_seq`.
    pub segment_device: AtomicU64,
    /// The track frame (device-rate frames of track time) at `segment_device`.
    pub segment_track: AtomicU64,
    /// The playback speed through the segment, as `f64` bits; 1.0 is the record as cut.
    pub segment_speed: AtomicU64,
    /// **A seqlock over the three above**: odd while they are being written. A reader
    /// that sees it change, or odd, reads again — so a position is never assembled from
    /// one segment's start and another's speed. Nothing on the RT callback reads these.
    pub segment_seq: AtomicU64,
    /// Times the ring ran dry while audio was still owed.
    pub underruns: AtomicU32,
    /// **The callback's time, and the time its buffers lasted** — #486, nanoseconds summed
    /// since a reader last took them: their ratio is how much of the deadline the callback
    /// spends, which is the CPU figure in the corner. See [`Shared::account`].
    pub busy_nanos: AtomicU64,
    pub budget_nanos: AtomicU64,
    /// Callbacks that took longer than their buffer lasted, since the engine started.
    pub late: AtomicU64,
    /// **Callbacks run, since the stream opened** — #679. The control thread reads it to tell
    /// a stream that stopped calling back from one that is quiet: on 2026-12-14 an engine's
    /// CoreAudio thread had gone after many sleeps, with no error from cpal, and every load
    /// was accepted and never taken.
    pub renders: AtomicU64,
    /// Frames missing at the most recent underrun, and the ring's capacity in
    /// frames. Recorded by the callback as plain atomic stores — the log is
    /// written elsewhere, because the callback may not touch a file.
    pub last_short_frames: AtomicU32,
    /// A `State`, as `u8`.
    pub state: AtomicU8,
    /// Linear gain, as `f32` bits. Derived from `position` — the callback
    /// reads it because it may not compute a power (DESIGN §3).
    pub volume: AtomicU32,
    /// **The channel strip's band gains**, linear, as `f32` bits — #409. 1.0 is untouched
    /// and 0.0 a kill. Linear for the reason `volume` is: the render step reads a number
    /// rather than computing a power.
    pub eq_low: AtomicU32,
    pub eq_mid: AtomicU32,
    pub eq_high: AtomicU32,
    /// The strip's filter knob, −1 (low-pass) to +1 (high-pass), as `f32` bits; 0 is none.
    pub filter: AtomicU32,
    /// Fader position, as `f32` bits. The value the user set, and the one the
    /// UI shows; the gain above is a function of it.
    pub position: AtomicU32,
    /// **Pre-fader listen on the player's channel** — #412: the channel, after its strip and
    /// before its fader, also goes to the cue bus.
    pub pfl: AtomicBool,
    /// **Key lock on the player** — #501, as the handle last set it; the decoder has its own.
    pub keylock: AtomicBool,
    /// **The cue mix**, 0.0 all program to 1.0 all cue, as `f32` bits; at 0.5 both are at
    /// full level. Only combined routing has one output to blend onto.
    pub cue_mix: AtomicU32,
    /// **A synced start lands 1 on 1** — #509: off, it takes the other deck's next beat, for a
    /// track brought in off the bar on purpose. On unless set otherwise.
    pub sync_bars: AtomicBool,
    /// A [`Routing`], as `u8`.
    pub routing: AtomicU8,
    /// A [`Mode`], as `u8` — #453. Not read by the render step: a mode is which channels are
    /// played, and that is done by playing and pausing them.
    pub mode: AtomicU8,
    /// **The focus target** — #516: a [`mixing::Focus`]'s place in [`mixing::Focus::ALL`].
    /// The handle's; the render step never reads it.
    pub focus: AtomicU8,
    /// **Whether the focus was put where it is on purpose** — #546, by `tab` or `:focus`.
    /// A motion on a playing deck goes to its ghost unless its deck was chosen so (E-1).
    pub focus_chosen: AtomicBool,
    /// **The knobs linked between the decks** — #677, a [`mixing::Linked::bit`] each. The
    /// handle's; the render step never reads it, since a link is resolved into two moves.
    pub links: AtomicU8,
    /// **A deck being handed back to the player** — #456: 0 for none, else the deck's index
    /// and one. The handle sets it once the player is paused on that deck's track; the render
    /// step clears it in the buffer that swaps them.
    pub handback: AtomicU8,
    /// **The recorder's tap is open** — #412. Set by the writer once its file exists, cleared
    /// to stop; the render step copies the program bus only while it is up.
    pub recording: AtomicBool,
    /// **The meters** — #426: what the render step measured, for whoever reads them.
    pub meters: meter::MeterShared,
    /// What the render step last saw `recording` as, so the writer knows when the last
    /// buffer it may be owed has been taken.
    pub record_heard: AtomicBool,
    /// Frames the tap could not fit in its ring this recording.
    pub record_dropped: AtomicU64,
    /// **How many outputs the device has**, written by the renderer that opens it, so a view
    /// can say when a routing needs more than there are.
    pub device_channels: AtomicU32,
    /// **Each deck's knobs and readouts** — #416.
    pub decks: [deck::DeckShared; deck::DECKS],
    /// Bumped by the decoder to ask the callback to discard buffered audio.
    pub flush_seq: AtomicU64,
    /// Echoed back by the callback once it has discarded and repositioned.
    pub flush_ack: AtomicU64,
    /// Position to adopt when servicing the flush. Written before `flush_seq`.
    pub flush_position: AtomicU64,
    /// Set by the stream error callback for a *fatal* device failure; the
    /// decoder turns it into an event.
    pub device_lost: AtomicBool,
    /// The decoder has pushed the last of the current track and is waiting for
    /// the ring to play out.
    ///
    /// The ring going dry then is the *end of the track*, not a failure to
    /// keep up, and counting it makes the underrun figure meaningless: it
    /// becomes a count of tracks played.
    pub draining: AtomicBool,
    /// Set when the OS rerouted the stream to a different output (headphones
    /// plugged in, default device switched). Informational: playback carries
    /// on, so this must not be reported as an error.
    pub device_rerouted: AtomicBool,
    /// **Whether a departed output pauses playback** — #318. An
    /// [`OnDeviceGone`] as a flag, so a setting can change it while a stream
    /// runs; only the decoder reads it, never the callback.
    pub pause_when_gone: AtomicBool,

    /// **Which stream the frame counter is counting in** — #212.
    ///
    /// `position_frames` counts from the start of a stream, so it restarts at
    /// zero when a stream does, and a device disappearing is the likeliest
    /// hardware event in this design. Without a generation, a consumer
    /// extrapolating a position cannot tell a restart from a seek to the
    /// beginning: both look like the clock going backwards. `engine_generation`
    /// covers an engine restart and does not cover this one.
    ///
    /// Zero means no stream has run yet. Bumped once per stream, before the
    /// first render.
    pub stream_generation: AtomicU32,

    /// Seqlock sequence for the mapping below. Odd while it is being written.
    ///
    /// The four values are one fact — *this frame sounds at this instant* — and
    /// a reader that caught half of one and half of the next would compute a
    /// position that was never true. A seqlock rather than a mutex because the
    /// writer is the render step, which may not lock; the writer never waits
    /// and the reader retries.
    pub map_seq: AtomicU64,
    /// The frame index the mapping is about: the first frame of the buffer.
    pub map_frame: AtomicU64,
    /// When that frame reaches the output, in the stream's timebase.
    pub map_at_nanos: AtomicU64,
    /// The stream generation the two values above belong to. A mapping from a
    /// previous generation is refused, never reinterpreted.
    pub map_generation: AtomicU32,
    /// How far ahead of the sound the render step runs — the callback instant
    /// subtracted from the playback instant.
    ///
    /// **This is what makes a reported position the sounding one (I13).**
    /// `position_frames` counts frames *handed to the device*, which are not
    /// yet audible; without subtracting this, a playhead sits visibly ahead of
    /// what you can hear, and every beat-relative decision inherits the error.
    pub map_latency_nanos: AtomicU64,
}

/// Where the stream had got to, and when that will be audible — #212.
///
/// Read as one value or not at all, which is the whole point of publishing it
/// under a sequence: the frame and the instant are only meaningful together.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Sounding {
    /// The stream this belongs to. A consumer that sees this change discards
    /// whatever it had extrapolated and asks again.
    pub generation: u32,
    /// The first frame of the buffer the mapping describes.
    pub frame: u64,
    /// When that frame reaches the output, in the stream's timebase.
    pub at_nanos: u64,
    /// How far ahead of the sound the render step is running.
    pub latency_nanos: u64,
}

impl Shared {
    /// **One callback's cost, counted** — #486: `spent` nanoseconds rendering `frames` at
    /// `rate`. Three atomic adds, so the callback may call it; the clock read that gives
    /// `spent` is the callback's, beside it.
    pub fn account(&self, spent: u64, frames: usize, rate: u32) {
        let budget = (frames as u64).saturating_mul(1_000_000_000) / u64::from(rate.max(1));
        self.renders.fetch_add(1, Ordering::Relaxed);
        self.busy_nanos.fetch_add(spent, Ordering::Relaxed);
        self.budget_nanos.fetch_add(budget, Ordering::Relaxed);
        if spent > budget {
            self.late.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// The most recent frame-to-instant mapping, or `None` if no stream has
    /// published one yet.
    ///
    /// Retries a bounded number of times rather than spinning: the writer is
    /// the render step and never waits, so a torn read means it published
    /// again while we were looking, and the next attempt gets the newer value.
    /// An unbounded loop here would be the same mistake the callback is
    /// forbidden from making.
    ///
    /// **The bound is a backstop, not a tuning knob.** A device publishes once
    /// per buffer — a few milliseconds apart — so a reader wins on the first
    /// attempt essentially always. It was 8, which was enough for that and not
    /// enough for [`null::Pace::Fast`], where the renderer publishes in a tight
    /// loop and a reader could lose eight times in a row and report *no
    /// mapping* while one plainly existed. Losing 128 in a row means something
    /// far stranger than contention.
    pub fn sounding(&self) -> Option<Sounding> {
        for _ in 0..128 {
            let before = self.map_seq.load(Ordering::Acquire);
            if before == 0 || before & 1 == 1 {
                if before == 0 {
                    return None;
                }
                continue;
            }
            let frame = self.map_frame.load(Ordering::Relaxed);
            let at_nanos = self.map_at_nanos.load(Ordering::Relaxed);
            let latency_nanos = self.map_latency_nanos.load(Ordering::Relaxed);
            let generation = self.map_generation.load(Ordering::Relaxed);
            std::sync::atomic::fence(Ordering::Acquire);
            if self.map_seq.load(Ordering::Relaxed) == before {
                return Some(Sounding {
                    generation,
                    frame,
                    at_nanos,
                    latency_nanos,
                });
            }
        }
        None
    }

    /// Which stream is running. Zero before the first one starts.
    pub fn generation(&self) -> u32 {
        self.stream_generation.load(Ordering::Acquire)
    }

    /// **`pub(crate)`, so the control thread's tests can state a stream's state.**
    ///
    /// Every field here is already `pub` — the render step writes them from a
    /// callback that may not lock, so there is nothing to encapsulate. Only the
    /// constructor was private, which left a test wanting to describe "48,000 frames
    /// in, the track began at 47,616" with no way to say it except by borrowing a
    /// live player's `Shared` and racing its renderer.
    /// **Begin a segment** — the decoder thread's, and only its (#405).
    pub fn set_segment(&self, segment: Segment) {
        self.segment_seq.fetch_add(1, Ordering::AcqRel);
        self.segment_device.store(segment.device, Ordering::Relaxed);
        self.segment_track.store(segment.track, Ordering::Relaxed);
        self.segment_speed
            .store(segment.speed.to_bits(), Ordering::Relaxed);
        self.segment_seq.fetch_add(1, Ordering::Release);
    }

    /// The current segment, never torn: read again while a write is in progress.
    pub fn segment(&self) -> Segment {
        loop {
            let before = self.segment_seq.load(Ordering::Acquire);
            if before % 2 == 1 {
                std::hint::spin_loop();
                continue;
            }
            let segment = Segment {
                device: self.segment_device.load(Ordering::Relaxed),
                track: self.segment_track.load(Ordering::Relaxed),
                speed: f64::from_bits(self.segment_speed.load(Ordering::Relaxed)),
            };
            if self.segment_seq.load(Ordering::Acquire) == before {
                return segment;
            }
        }
    }

    /// **The segment, if it can be read in one go** — #453, for the render step, which may
    /// not spin. `None` while a writer is mid-update; the caller tries again next buffer.
    pub fn try_segment(&self) -> Option<Segment> {
        let before = self.segment_seq.load(Ordering::Acquire);
        if before % 2 == 1 {
            return None;
        }
        let segment = Segment {
            device: self.segment_device.load(Ordering::Relaxed),
            track: self.segment_track.load(Ordering::Relaxed),
            speed: f64::from_bits(self.segment_speed.load(Ordering::Relaxed)),
        };
        (self.segment_seq.load(Ordering::Acquire) == before).then_some(segment)
    }

    /// **The track frame the given device frame stands at** — what `track_base` used to be
    /// subtracted for, now with the speed in it (#405).
    pub fn track_frames(&self, device_frames: u64) -> u64 {
        self.segment().track_at(device_frames)
    }

    pub(crate) fn new() -> Self {
        Self {
            position_frames: AtomicU64::new(0),
            segment_device: AtomicU64::new(0),
            segment_track: AtomicU64::new(0),
            segment_speed: AtomicU64::new(1.0f64.to_bits()),
            segment_seq: AtomicU64::new(0),
            underruns: AtomicU32::new(0),
            busy_nanos: AtomicU64::new(0),
            budget_nanos: AtomicU64::new(0),
            late: AtomicU64::new(0),
            renders: AtomicU64::new(0),
            last_short_frames: AtomicU32::new(0),
            state: AtomicU8::new(State::Stopped as u8),
            volume: AtomicU32::new(1.0f32.to_bits()),
            eq_low: AtomicU32::new(1.0f32.to_bits()),
            eq_mid: AtomicU32::new(1.0f32.to_bits()),
            eq_high: AtomicU32::new(1.0f32.to_bits()),
            filter: AtomicU32::new(0.0f32.to_bits()),
            position: AtomicU32::new(1.0f32.to_bits()),
            pfl: AtomicBool::new(false),
            keylock: AtomicBool::new(false),
            cue_mix: AtomicU32::new(0.5f32.to_bits()),
            sync_bars: AtomicBool::new(true),
            routing: AtomicU8::new(Routing::Combined as u8),
            mode: AtomicU8::new(Mode::Listen as u8),
            focus: AtomicU8::new(0),
            focus_chosen: AtomicBool::new(false),
            links: AtomicU8::new(0),
            handback: AtomicU8::new(0),
            recording: AtomicBool::new(false),
            meters: meter::MeterShared::default(),
            record_heard: AtomicBool::new(false),
            record_dropped: AtomicU64::new(0),
            device_channels: AtomicU32::new(BUS_CHANNELS as u32),
            decks: [deck::DeckShared::new(), deck::DeckShared::new()],
            flush_seq: AtomicU64::new(0),
            flush_ack: AtomicU64::new(0),
            flush_position: AtomicU64::new(0),
            device_lost: AtomicBool::new(false),
            device_rerouted: AtomicBool::new(false),
            pause_when_gone: AtomicBool::new(true),
            draining: AtomicBool::new(false),
            stream_generation: AtomicU32::new(0),
            map_seq: AtomicU64::new(0),
            map_frame: AtomicU64::new(0),
            map_at_nanos: AtomicU64::new(0),
            map_generation: AtomicU32::new(0),
            map_latency_nanos: AtomicU64::new(0),
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum AudioError {
    #[error("no output device available")]
    NoDevice,
    #[error("device error: {0}")]
    Device(String),
    #[error("output stream: {0}")]
    Stream(#[from] cpal::Error),
}

/// Where rendered audio goes.
///
/// An enum rather than a trait, and deliberately: §12 asks for explicit typed
/// layers, the two cases are a closed set, and `cpal::Stream` is not `Send` on
/// every platform — which a `Box<dyn _>` would have to pretend about. The
/// renderer itself is shared either way; this only decides what drives it.
enum Sink {
    /// A real device. Dropping it stops the stream.
    ///
    /// Held and never read: the value *is* the effect, and dropping it is what
    /// stops rendering.
    Device(#[allow(dead_code, reason = "held to keep the stream alive")] cpal::Stream),
    /// A virtual clock, for headless runs and tests. Held for the same reason.
    Null(#[allow(dead_code, reason = "held to keep the renderer running")] null::Sink),
}

/// The handle the rest of the application uses to drive playback.
///
/// Dropping it shuts the decoder thread down and tears the stream down.
///
/// Not `Send`: it owns the cpal stream, which is not `Send` on every platform.
/// Create and use it from one thread; the decoder does the work anyway.
pub struct PlayerHandle {
    cmds: Sender<PlayerCmd>,
    events: Receiver<PlayerEvent>,
    shared: Arc<Shared>,
    device_rate: u32,
    /// Kept alive: dropping it stops rendering.
    _sink: Sink,
    decoder: Option<std::thread::JoinHandle<()>>,
    /// **The recorder's writer** — #412. `None` once dropped, which is what ends it.
    record: Option<Sender<record::RecordCmd>>,
    recorder: Option<std::thread::JoinHandle<()>>,
    recordings: Option<std::path::PathBuf>,
    /// **The decks' loader** — #416. `None` once dropped, which is what ends it.
    deck_loads: Option<Sender<deck::LoadCmd>>,
    loader: Option<std::thread::JoinHandle<()>>,
    /// **Each deck's overview** — #426, kept by the loader for anyone to ask.
    overviews: deck::Overviews,
    /// **Each deck's beat grid** — #442, kept the same way.
    grids: deck::Grids,
    /// **Each deck's hot cues, as marks** — #467: a seconds-into-the-track for each letter,
    /// kept against the load they were set on, so a new track's marks start empty without
    /// anyone clearing them.
    marks: std::sync::Mutex<[(u64, Marks); deck::DECKS]>,
    /// **The hot cues the library kept for the track each deck is loading** — #658, with the
    /// recording they are of. The load's id is the loader's, unknown here, so they wait beside
    /// the load and are adopted by the first look at the deck's marks after it lands — and only
    /// if the recording that landed is theirs, so a load overtaken by another never hands its
    /// cues to the wrong track.
    kept_marks: std::sync::Mutex<[Option<(deck::Recording, Marks)>; deck::DECKS]>,
    /// **Each target's jumplist** — #520, `deck-navigation.md` §5: deck a, its ghost, deck b, its
    /// ghost, in [`mixing::Focus::ALL`]'s order, each kept by the buffer id its deck held when
    /// it was made, so a load starts it again as it does the marks.
    jumps: std::sync::Mutex<[(u64, Jumps); 4]>,
    /// **The last CPU figure, and when it was taken** — #486, [`PlayerHandle::load`].
    load: std::sync::Mutex<(Option<std::time::Instant>, Load)>,
}

/// **How often the CPU figure moves** — #486, vimtracker's half second: steady enough to
/// read, quick enough to see a deck engage.
pub const LOAD_EVERY: Duration = Duration::from_millis(500);

/// **How hard the audio is working** — #486.
#[derive(Debug, Clone, Copy, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Load {
    /// The callback's time as a percentage of the time its buffers last: 100 is the
    /// deadline, and past it the device is fed late.
    pub cpu: f32,
    /// Callbacks over their deadline, since the engine started.
    pub late: u64,
    /// Times the player's ring ran dry, since the engine started.
    pub underruns: u64,
}

/// **A load refused**, because the deck is playing and the load was not forced — #416,
/// `decks.md` §7: a mistyped load mid-mix cannot be taken back.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("deck {} is playing; load it with force to replace what is playing", .0.label())]
pub struct DeckPlaying(pub deck::DeckId);

/// **A deck's hot cues**: seconds into its track, by letter, `a` to `z` — #467.
pub type Marks = [Option<f32>; 26];

/// Which of the 26 a letter is, or why it is none of them.
/// **The hot cue a rehearsal is kept as** — #533, decided with the author 2026-12-05: `o`, for
/// "out", always — so the beat line knows which mark to count down to, and `'o` goes there.
pub const MIX_OUT: char = 'o';

fn mark_slot(letter: char) -> Result<usize, DeckRefused> {
    if letter.is_ascii_lowercase() {
        Ok(usize::from(letter as u8 - b'a'))
    } else {
        Err(DeckRefused::NotAMark(letter))
    }
}

/// **Why a deck cannot do what it was asked** — a sync (#444) or a beatjump (#445). Said,
/// never guessed around: a sync that silently did nothing would leave two decks drifting
/// with the light on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum DeckRefused {
    #[error("deck {} is empty", .0.label())]
    Empty(deck::DeckId),
    #[error("deck {}'s track has no beat grid; `gmuse-tools beats` measures one", .0.label())]
    NoGrid(deck::DeckId),
    #[error("deck {}'s tempo is out of the pitch fader's reach of deck {}'s", .0.label(), .1.label())]
    OutOfReach(deck::DeckId, deck::DeckId),
    #[error("deck {} has no mark {}", .0.label(), .1)]
    NoMark(deck::DeckId, char),
    #[error("{0:?} is not a mark: a to z")]
    NotAMark(char),
    #[error("this gmuse was built without key lock (the `keylock` feature)")]
    NoKeyLock,
    #[error("deck {} has no ghost to focus", .0.label())]
    NoGhost(deck::DeckId),
    #[error("deck {} has no jump to go back to", .0.label())]
    NoJump(deck::DeckId),
    #[error("deck {} has no loop to turn on", .0.label())]
    NoLoop(deck::DeckId),
    /// **The room is hearing it** (#532): a rehearsal holds the other deck out of the program,
    /// and doing that to a deck that is playing with its fader up would cut it out of a mix.
    #[error("deck {} is in the room — bring its fader down or pause it to rehearse", .0.label())]
    Audible(deck::DeckId),
    /// **Nothing to land on** (#623): the other deck is not moving, so it has no next phrase.
    #[error("deck {} is not playing — there is no phrase of it to land on", .0.label())]
    NotPlaying(deck::DeckId),
    /// A mark before the cue cannot be reached by playing on from it.
    #[error("deck {}'s mark {} is before its cue — cue the deck before it", .0.label(), .1)]
    BehindCue(deck::DeckId, char),
    /// At half or double the other's tempo a beat of one is not a beat of the other.
    #[error("deck {} is at half or double deck {}'s tempo — a landing needs them as they are", .0.label(), .1.label())]
    HalfOrDouble(deck::DeckId, deck::DeckId),
    /// **Bar 1 always starts a phrase** (#635): the count's implicit first, never stored.
    #[error("deck {}'s first bar always starts a phrase", .0.label())]
    FirstBar(deck::DeckId),
    #[error("deck {} has all its {} phrase starts", .0.label(), gmuse_ids::phrasing::MOST)]
    TooManyStarts(deck::DeckId),
}

impl PlayerHandle {
    /// Open the default output device and start the decoder thread.
    ///
    /// The device is opened **once**, at its preferred rate, and stays open for
    /// the life of the handle. Tracks whose rate differs are resampled — see
    /// the note on `device::preferred_config`.
    pub fn new(cfg: PlayerConfig) -> Result<Self, AudioError> {
        let (device, config) = device::preferred_config(&cfg)?;
        let device_rate = config.sample_rate;
        let route = route::Route::on(device::output_of(&device));

        let (mut producer, consumer) = ring::new(device_rate, BUS_CHANNELS);
        let shared = Arc::new(Shared::new());
        shared
            .pause_when_gone
            .store(cfg.on_device_gone == OnDeviceGone::Pause, Ordering::Relaxed);
        let position = cfg.volume.clamp(0.0, MAX_POSITION);
        shared.position.store(position.to_bits(), Ordering::Relaxed);
        shared
            .volume
            .store(gain_for(position).to_bits(), Ordering::Relaxed);

        let (tap, taken) = record::ring(device_rate);
        let (handoff, decks) = deck::rings();
        let stream = device::build_stream(
            &device,
            config,
            consumer,
            record::Tap::new(tap),
            decks,
            Arc::clone(&shared),
        )?;
        cpal::traits::StreamTrait::play(&stream)?;
        let sink = Sink::Device(stream);

        // Bounded: a UI that spams commands should never grow this without
        // limit. Sends are non-blocking (see `send`).
        let (cmd_tx, cmd_rx) = bounded::<PlayerCmd>(64);
        let (evt_tx, evt_rx) = bounded::<PlayerEvent>(64);

        let (record, recorder) =
            Self::recorder(taken, Arc::clone(&shared), device_rate, evt_tx.clone());
        let overviews = deck::Overviews::default();
        let grids = deck::Grids::default();
        let (deck_loads, loader) = Self::loader(
            handoff,
            Arc::clone(&shared),
            evt_tx.clone(),
            Arc::clone(&overviews),
            Arc::clone(&grids),
        );
        let dec_shared = Arc::clone(&shared);
        let decoder = std::thread::Builder::new()
            .name("gmuse-decode".into())
            .spawn(move || {
                decode::run(
                    cmd_rx,
                    evt_tx,
                    &mut producer,
                    dec_shared,
                    device_rate,
                    BUS_CHANNELS,
                    cfg.resample,
                    route,
                );
            })
            .expect("failed to spawn decoder thread");

        Ok(Self {
            cmds: cmd_tx,
            events: evt_rx,
            shared,
            device_rate,
            _sink: sink,
            decoder: Some(decoder),
            record: Some(record),
            recorder: Some(recorder),
            recordings: cfg.recordings,
            deck_loads: Some(deck_loads),
            loader: Some(loader),
            overviews,
            grids,
            marks: std::sync::Mutex::new([(0, Marks::default()); deck::DECKS]),
            kept_marks: std::sync::Mutex::new([None; deck::DECKS]),
            jumps: std::sync::Mutex::default(),
            load: std::sync::Mutex::new((None, Load::default())),
        })
    }

    /// A player with **no audio device**, rendering into nothing — #210.
    ///
    /// The same decoder, ring and render step as [`PlayerHandle::new`]; only
    /// what drives the render step differs. That is the whole value: a test
    /// that loads a track and watches the position advance is exercising the
    /// code that ships, not a mock of it.
    ///
    /// `pace` decides whether the virtual clock runs at wall speed or as fast
    /// as it can. A headless engine wants the first, because everything
    /// downstream reads positions as time. A test wants the second, because
    /// six minutes is six minutes.
    pub fn headless(cfg: PlayerConfig, pace: null::Pace) -> Result<Self, AudioError> {
        // A device would tell us these. Nothing is listening, so they are
        // only the units the rest of the player works in.
        const RATE: u32 = 48_000;
        const CHANNELS: usize = 2;
        const PERIOD: usize = 512;

        let (mut producer, consumer) = ring::new(RATE, BUS_CHANNELS);
        let shared = Arc::new(Shared::new());
        shared
            .pause_when_gone
            .store(cfg.on_device_gone == OnDeviceGone::Pause, Ordering::Relaxed);
        let position = cfg.volume.clamp(0.0, MAX_POSITION);
        shared.position.store(position.to_bits(), Ordering::Relaxed);
        shared
            .volume
            .store(gain_for(position).to_bits(), Ordering::Relaxed);

        let (tap, taken) = record::ring(RATE);
        let (handoff, decks) = deck::rings();
        let rt = device::Rt::new(consumer, Arc::clone(&shared), CHANNELS, RATE)
            .tapped(record::Tap::new(tap))
            .with_decks(decks);
        let sink = Sink::Null(null::Sink::start(rt, CHANNELS, RATE, PERIOD, pace));

        let (cmd_tx, cmd_rx) = bounded::<PlayerCmd>(64);
        let (evt_tx, evt_rx) = bounded::<PlayerEvent>(64);
        let (record, recorder) = Self::recorder(taken, Arc::clone(&shared), RATE, evt_tx.clone());
        let overviews = deck::Overviews::default();
        let grids = deck::Grids::default();
        let (deck_loads, loader) = Self::loader(
            handoff,
            Arc::clone(&shared),
            evt_tx.clone(),
            Arc::clone(&overviews),
            Arc::clone(&grids),
        );
        let dec_shared = Arc::clone(&shared);
        let decoder = std::thread::Builder::new()
            .name("gmuse-decode".into())
            .spawn(move || {
                decode::run(
                    cmd_rx,
                    evt_tx,
                    &mut producer,
                    dec_shared,
                    RATE,
                    BUS_CHANNELS,
                    cfg.resample,
                    // Nothing is listening, so no output can leave.
                    route::Route::on(None),
                );
            })
            .expect("failed to spawn decoder thread");

        Ok(Self {
            cmds: cmd_tx,
            events: evt_rx,
            shared,
            device_rate: RATE,
            _sink: sink,
            decoder: Some(decoder),
            record: Some(record),
            recorder: Some(recorder),
            recordings: cfg.recordings,
            deck_loads: Some(deck_loads),
            loader: Some(loader),
            overviews,
            grids,
            marks: std::sync::Mutex::new([(0, Marks::default()); deck::DECKS]),
            kept_marks: std::sync::Mutex::new([None; deck::DECKS]),
            jumps: std::sync::Mutex::default(),
            load: std::sync::Mutex::new((None, Load::default())),
        })
    }

    /// The recorder's writer thread, beside the decoder — #412.
    fn recorder(
        taken: rtrb::Consumer<f32>,
        shared: Arc<Shared>,
        rate: u32,
        events: Sender<PlayerEvent>,
    ) -> (Sender<record::RecordCmd>, std::thread::JoinHandle<()>) {
        let (tx, rx) = bounded::<record::RecordCmd>(8);
        let writer = std::thread::Builder::new()
            .name("gmuse-record".into())
            .spawn(move || record::run(rx, taken, shared, rate, events))
            .expect("failed to spawn recorder thread");
        (tx, writer)
    }

    /// The decks' loader thread — #416.
    fn loader(
        handoff: deck::Handoff,
        shared: Arc<Shared>,
        events: Sender<PlayerEvent>,
        overviews: deck::Overviews,
        grids: deck::Grids,
    ) -> (Sender<deck::LoadCmd>, std::thread::JoinHandle<()>) {
        let (tx, rx) = bounded::<deck::LoadCmd>(8);
        let loader = std::thread::Builder::new()
            .name("gmuse-deck-load".into())
            .spawn(move || deck::run(rx, handoff, shared, events, overviews, grids))
            .expect("failed to spawn deck loader thread");
        (tx, loader)
    }

    fn deck(&self, deck: deck::DeckId) -> &deck::DeckShared {
        &self.shared.decks[deck.index()]
    }

    /// **Load a file onto a deck** — #416. Decoded whole on the loader thread; a
    /// [`PlayerEvent::Deck`] says when it is on the deck, paused at its start. Refused while
    /// the deck plays unless `force`.
    pub fn load_deck(
        &self,
        deck: deck::DeckId,
        path: PathBuf,
        known: deck::Known,
        force: bool,
    ) -> Result<(), DeckPlaying> {
        if !force && self.deck_playing(deck) {
            return Err(DeckPlaying(deck));
        }
        // **Its kept hot cues wait for it** (#658).
        self.keep_marks_for(deck, &known);
        // A load takes the deck's ghost away (#514), and with it the focus on the ghost.
        self.unfocus_ghost(deck);
        // **A loop is the deck's until the next load** (#574, `loops.md` L-4): cleared here,
        // by the seqlock's one writer, and read again by the render step as the track lands.
        self.deck(deck).post_loop(0.0, 0.0, false);
        self.deck(deck).ghost_loop.post(0.0, 0.0, false);
        if let Some(tx) = &self.deck_loads {
            let _ = tx.try_send(deck::LoadCmd::Load {
                deck,
                path,
                grid: known.grid,
                trim_db: known.trim_db,
                handover: false,
                recording: known.recording,
                phrase: known.phrase.unwrap_or(0),
                phrase_starts: known.phrase_starts,
                downbeat: known.downbeat,
            });
        }
        Ok(())
    }

    /// **Do one thing to a deck**, resolved against the deck as it is — #416. Only sync and
    /// a beatjump can be refused; everything else is done.
    pub fn deck_do(
        &self,
        deck: deck::DeckId,
        op: crate::instruction::DeckOp,
    ) -> Result<(), DeckRefused> {
        // **A motion that leaves an active loop leaves it** (#577, `loops.md` §3): the loop the
        // deck was inside before, and where the motion has it going after — off if that is
        // outside, kept for a reloop. Beats and bars wrap inside it instead (`deck_moved`).
        let target = mixing::Focus::of(deck, false);
        let inside = is_motion(&op).then(|| self.inside_loop(target)).flatten();
        let done = self.deck_did(deck, op);
        self.left_the_loop(target, inside);
        done
    }

    /// **The loop a target is inside while it is on**, in seconds, with its ends as kept — or
    /// `None` out of it, off, or with none. The deck's (#577), or its ghost's (#578).
    fn inside_loop(&self, target: mixing::Focus) -> Option<(f64, f64, (f64, f64))> {
        let d = self.deck(target.deck());
        let (from, to, on) = self.target_loop(target).read()?;
        let rate = f64::from(d.source_rate.load(Ordering::Relaxed)).max(1.0);
        let at = self.target_at(target)?;
        let (a, b) = (from / rate, to / rate);
        (on && (a..b).contains(&at)).then_some((a, b, (from, to)))
    }

    /// **Off, if a motion took the target out of the loop it was in** (#577), kept for a reloop.
    fn left_the_loop(&self, target: mixing::Focus, inside: Option<(f64, f64, (f64, f64))>) {
        if let Some((from, to, kept)) = inside {
            let at = self.target_at(target).unwrap_or(from);
            if !(from..to).contains(&at) {
                self.target_loop(target).post(kept.0, kept.1, false);
            }
        }
    }

    fn deck_did(
        &self,
        deck: deck::DeckId,
        op: crate::instruction::DeckOp,
    ) -> Result<(), DeckRefused> {
        use crate::instruction::{DeckOp, Fader, Switch};
        // **A jump is remembered before it is made** (#520): where the deck was goes on its list.
        let target = mixing::Focus::of(deck, false);
        if is_jump(&op)
            && let Some(here) = self.target_place(target)
        {
            self.with_jumps(target, |jumps| jumps.push(here));
        }
        match op {
            DeckOp::Play => self.deck_play(deck, true),
            DeckOp::Pause => self.deck_play(deck, false),
            // **Toggle while armed cancels the arm** (transport-keymap-spec D-9): it returns
            // to paused, and does not start.
            DeckOp::Toggle => {
                self.deck_play(deck, !self.deck_playing(deck) && !self.deck_armed(deck))
            }
            // A cue cancels a start that is waiting, as a pause does.
            DeckOp::Cue => {
                self.deck(deck).armed.store(false, Ordering::Relaxed);
                self.deck_cue(deck);
            }
            DeckOp::Jump(jump) => return self.deck_jumped(deck, jump),
            DeckOp::Trim(db) => self.set_deck_trim(deck, db),
            // **A move of a linked knob moves the other deck's** (#677); a kill never does.
            DeckOp::Eq(band, gain) => self.move_bands(mixing::Focus::of(deck, false), band, gain),
            DeckOp::Kill(band) => self.kill_band(mixing::Focus::of(deck, false), band),
            DeckOp::Filter(knob) => self.move_filter(mixing::Focus::of(deck, false), knob),
            DeckOp::Mark(letter) => return self.set_deck_mark(deck, letter),
            DeckOp::Unmark(letters) => self.unmark_deck(deck, letters),
            DeckOp::Speed(rate) => self.set_deck_rate(deck, rate),
            DeckOp::Fader(Fader::To(at)) => self.move_fader(deck, at),
            DeckOp::Fader(Fader::By(by)) => self.move_fader(deck, self.deck_fader(deck) + by),
            DeckOp::Pfl(Switch::On) => self.set_deck_pfl(deck, true),
            DeckOp::Pfl(Switch::Off) => self.set_deck_pfl(deck, false),
            DeckOp::Pfl(Switch::Flip) => self.set_deck_pfl(deck, !self.deck_pfl(deck)),
            DeckOp::KeyLock(Switch::On) => return self.set_deck_keylock(deck, true),
            DeckOp::KeyLock(Switch::Off) => return self.set_deck_keylock(deck, false),
            DeckOp::KeyLock(Switch::Flip) => {
                return self.set_deck_keylock(deck, !self.deck_keylock(deck));
            }
            DeckOp::Land(mark) => return self.deck_land(deck, mark),
            DeckOp::Runway(phrases) => return self.deck_runway(deck, phrases),
            DeckOp::PhraseStart => return self.deck_phrase_start(deck),
            DeckOp::Downbeat => return self.deck_downbeat(deck),
            DeckOp::Sync(Switch::On) => return self.set_deck_sync(deck, true),
            DeckOp::Sync(Switch::Off) => return self.set_deck_sync(deck, false),
            DeckOp::Sync(Switch::Flip) => return self.set_deck_sync(deck, !self.deck_sync(deck)),
            DeckOp::Ghost(ghost) => return self.deck_ghost(deck, ghost),
            DeckOp::Phrase(bars) => self
                .deck(deck)
                .phrase_bars
                .store(bars.max(1), Ordering::Relaxed),
            DeckOp::Loop(op) => return self.loop_do(mixing::Focus::of(deck, false), op),
            DeckOp::Rehearse(to) => return self.rehearse(deck, to),
        }
        Ok(())
    }

    /// **Go somewhere in the track** — #226, every motion a deck has: *where*, worked out here
    /// against the deck as it is, and *when*, made by the render step at the boundary asked for
    /// (D-12).
    ///
    /// **A distance or a place.** A motion — steps, an address, beats, seconds on — is a distance
    /// from where the deck is, and made at a boundary it keeps the phase it had (N-1, #522). A
    /// hot cue, a time or a jump back is a place, and made at a boundary the deck *is* there —
    /// a quantized hot cue lands on the cue, on the bar.
    fn deck_jumped(
        &self,
        deck: deck::DeckId,
        jump: crate::instruction::Jump,
    ) -> Result<(), DeckRefused> {
        use crate::instruction::{Address, To, Unit, When};
        enum Dest {
            /// Be here, in seconds.
            Place(f64),
            /// Go this far, in seconds, from `from`.
            Distance { from: f64, by: f64 },
        }
        let target = mixing::Focus::of(deck, false);
        let d = self.deck(deck);
        let Some(here) = d.place() else {
            return Err(DeckRefused::Empty(deck));
        };
        let rate = f64::from(d.source_rate.load(Ordering::Relaxed));
        let at = d.playhead() / rate.max(1.0);
        let playing = self.deck_playing(deck);
        let grid = self.deck_grid(deck);
        let (dest, natural) = match jump.to {
            To::Time(SeekTo::Absolute(to)) => (Dest::Place(to.as_secs_f64()), When::Now),
            To::Time(SeekTo::Relative(by)) => (Dest::Distance { from: at, by }, When::Now),
            // **Whole beats** (#445), so a deck kept on the other's beat is still on it after.
            // Refused without a grid, the only thing that says how long a beat is.
            To::Beats(beats) => {
                let grid = grid.ok_or(DeckRefused::NoGrid(deck))?;
                let by = beats * grid.period();
                (Dest::Distance { from: at, by }, When::Now)
            }
            // **A jog is beats with a grid, seconds without** (#467), and with a grid it lands
            // on the grid (#477), where a beatjump keeps the phase it had.
            To::Jog(by) => match grid {
                Some(grid) => (
                    Dest::Place(grid.beat_seconds(jog_to(&grid, at, by))),
                    When::Now,
                ),
                None => (Dest::Distance { from: at, by }, When::Now),
            },
            To::By(unit, by) => {
                let to = self.moved(deck, here, playing, unit, by);
                // **A beat or a bar inside an active loop stays inside it** (#577): wrapped by
                // whole laps, which are whole beats, so the phase is what the motion gave it.
                let to = match self.inside_loop(target) {
                    Some((a, b, _)) if unit != Unit::Phrase => a + (to - a).rem_euclid(b - a),
                    _ => to,
                };
                // A beat or a bar at the next beat, a phrase at the next bar (#522).
                let natural = When::Next(if unit == Unit::Phrase {
                    Unit::Bar
                } else {
                    Unit::Beat
                });
                (
                    Dest::Distance {
                        from: here,
                        by: to - here,
                    },
                    natural,
                )
            }
            To::Address(address) => {
                // Counted from where a jump still waiting will leave it (#522).
                let from = here + d.jump_waiting();
                let to = self.addressed(deck, from, playing, address);
                // An address is whole beats from where the deck is, and a bar is what one is
                // counted in — except a hot cue's, which is where it is (#520).
                let natural = if matches!(address, Address::NextMark | Address::PrevMark) {
                    When::Now
                } else {
                    When::Next(Unit::Bar)
                };
                (
                    Dest::Distance {
                        from,
                        by: to - from,
                    },
                    natural,
                )
            }
            To::Mark(letter) => {
                let slot = mark_slot(letter)?;
                let to = self.deck_marks(deck)[slot].ok_or(DeckRefused::NoMark(deck, letter))?;
                // A mark in the lead-in (#475) is a moment before the top.
                (Dest::Place(f64::from(to)), When::Now)
            }
            To::Back | To::Older => {
                let to = self
                    .jumped_back(target, jump.to == To::Older)
                    .ok_or(DeckRefused::NoJump(deck))?;
                (Dest::Place(to), When::Now)
            }
        };
        let when = match jump.when {
            When::Natural => natural,
            asked => asked,
        };
        // **Waiting needs a beat to wait for**: playing, on a grid. Otherwise at once.
        let unit = match (when, playing, grid) {
            (When::Next(unit), true, Some(_)) => unit,
            _ => {
                d.seek(
                    match dest {
                        Dest::Place(to) => to,
                        Dest::Distance { from, by } => from + by,
                    } * rate,
                );
                return Ok(());
            }
        };
        // **A phrase's first is the control side's to find** (#635), through its phrase starts.
        let boundary = match unit {
            Unit::Phrase => {
                let phrasing = self.deck_phrasing(deck).ok_or(DeckRefused::NoGrid(deck))?;
                let grid = grid.ok_or(DeckRefused::NoGrid(deck))?;
                Some(phrasing.boundary_at_or_after(grid.beats_at(here)))
            }
            _ => None,
        };
        let beats = if unit == Unit::Beat { 1 } else { 4 };
        match (dest, boundary) {
            (Dest::Distance { by, .. }, None) => d.jump_on_the_beat(by * rate, beats),
            (Dest::Distance { by, .. }, Some(at)) => d.jump_at_the_beat(by * rate, at),
            (Dest::Place(to), None) => d.jump_to_on_the_beat(to * rate, beats),
            (Dest::Place(to), Some(at)) => d.jump_to_at_the_beat(to * rate, at),
        }
        Ok(())
    }

    /// **A target's loop** — #574, `loops.md` L-1 and L-3, and a ghost's of its own (#578, L-2).
    /// A range is snapped to the deck's grid, each end to its nearest beat, and is at least a
    /// beat long; with no grid a beat is a second. Turned off it is kept, for `on` or `toggle`
    /// to bring back.
    fn loop_do(
        &self,
        target: mixing::Focus,
        op: crate::instruction::LoopOp,
    ) -> Result<(), DeckRefused> {
        use crate::instruction::LoopOp;
        let deck = target.deck();
        let d = self.deck(deck);
        if d.place().is_none() {
            return Err(DeckRefused::Empty(deck));
        }
        if target.ghost() && d.ghost_place().is_none() {
            return Err(DeckRefused::NoGhost(deck));
        }
        let rate = f64::from(d.source_rate.load(Ordering::Relaxed));
        let length = self.deck_duration(deck).map_or(0.0, |l| l.as_secs_f64());
        let held = self.target_loop(target);
        let kept = held.read();
        let grid = self.deck_grid(deck);
        let bars = |n: f64| {
            let at = self.target_at(target).unwrap_or_default();
            let (from, to) = loop_of_bars(grid.as_ref(), at, n, length);
            (from * rate, to * rate)
        };
        let (from, to, on) = match op {
            LoopOp::Range(from, to) => {
                let (from, to) = loop_on_grid(grid.as_ref(), from, to, length);
                (from * rate, to * rate, true)
            }
            LoopOp::Bars(n) => {
                let (from, to) = bars(n);
                (from, to, true)
            }
            LoopOp::Off => match kept {
                Some((from, to, _)) => (from, to, false),
                None => return Ok(()),
            },
            LoopOp::On => match kept {
                Some((from, to, _)) => (from, to, true),
                None => return Err(DeckRefused::NoLoop(deck)),
            },
            LoopOp::Toggle => match kept {
                Some((from, to, on)) => (from, to, !on),
                None => {
                    let (from, to) = bars(1.0);
                    (from, to, true)
                }
            },
            LoopOp::Half | LoopOp::Double | LoopOp::Move(_) => {
                let Some((from, to, on)) = kept else {
                    return Err(DeckRefused::NoLoop(deck));
                };
                return self.change_loop(target, op, (from / rate, to / rate, on), length);
            }
        };
        held.post(from, to, on);
        if on {
            self.go_to_the_loop(target, from / rate, to / rate);
        }
        Ok(())
    }

    /// **Rehearse against a deck's ghost, or stop** — #532, `decks.md` §10 step 3, decided with
    /// the author 2026-12-05: **explicit**, so nothing leaves the room unless asked; **refused
    /// while the other deck is in the room** — playing with its fader up — since holding it out
    /// would cut it out of a mix. On, the deck's ghost is brought in if it has none and focused,
    /// its strip **set to the deck's** so it sounds as the room does, and the other deck held
    /// out of the program. Off, the other deck goes back to the room **at its cue, paused**,
    /// ready for the moment it was practised for.
    pub fn rehearse(
        &self,
        deck: deck::DeckId,
        to: crate::instruction::Switch,
    ) -> Result<(), DeckRefused> {
        use crate::instruction::{Ghost, Switch};
        let d = self.deck(deck);
        let other = deck::DeckId::ALL[1 - deck.index()];
        let o = self.deck(other);
        let on = match to {
            Switch::On => true,
            Switch::Off => false,
            Switch::Flip => !d.rehearsing.load(Ordering::Relaxed),
        };
        if !on {
            if d.rehearsing.swap(false, Ordering::Relaxed) {
                o.held.store(false, Ordering::Relaxed);
                self.deck_play(other, false);
                o.seek(f64::from_bits(o.cue.load(Ordering::Relaxed)));
            }
            return Ok(());
        }
        if !self.deck_loaded(deck) {
            return Err(DeckRefused::Empty(deck));
        }
        let in_the_room = self.deck_playing(other)
            && self.deck_fader(other) > 0.0
            && !o.held.load(Ordering::Relaxed);
        if in_the_room {
            return Err(DeckRefused::Audible(other));
        }
        if d.ghost_place().is_none() {
            self.deck_ghost(deck, Ghost::Switch(Switch::On))?;
        }
        self.shared.focus.store(
            Self::focus_index(mixing::Focus::of(deck, true)),
            Ordering::Relaxed,
        );
        self.shared.focus_chosen.store(true, Ordering::Relaxed);
        for (from, to) in [
            (&d.eq_low, &d.ghost_eq_low),
            (&d.eq_mid, &d.ghost_eq_mid),
            (&d.eq_high, &d.ghost_eq_high),
            (&d.filter, &d.ghost_filter),
        ] {
            to.store(from.load(Ordering::Relaxed), Ordering::Relaxed);
        }
        // **One rehearsal at a time**: the other deck's, if it was one, ends without moving it.
        o.rehearsing.store(false, Ordering::Relaxed);
        d.held.store(false, Ordering::Relaxed);
        o.held.store(true, Ordering::Relaxed);
        d.rehearsing.store(true, Ordering::Relaxed);
        Ok(())
    }

    /// **A band of a strip**, the deck's or its ghost's (#532), as a linear gain.
    fn band_slot(&self, strip: mixing::Focus, band: Band) -> &AtomicU32 {
        let d = self.deck(strip.deck());
        match (strip.ghost(), band) {
            (false, Band::Low) => &d.eq_low,
            (false, Band::Mid) => &d.eq_mid,
            (false, Band::High) => &d.eq_high,
            (true, Band::Low) => &d.ghost_eq_low,
            (true, Band::Mid) => &d.ghost_eq_mid,
            (true, Band::High) => &d.ghost_eq_high,
        }
    }

    fn strip_band(&self, strip: mixing::Focus, band: Band) -> f32 {
        f32::from_bits(self.band_slot(strip, band).load(Ordering::Relaxed))
    }

    /// **Set one band of a strip**, within its range. **A band taken to the kill keeps where it
    /// was** (#507), however it got there — the kill switch, `dd`, a knob turned all the way
    /// down, or a link — so the kill switch brings it back there.
    fn put_band(&self, strip: mixing::Focus, band: Band, gain: f32) {
        let gain = gain.clamp(0.0, strip::BAND_MAX);
        let was = self
            .band_slot(strip, band)
            .swap(gain.to_bits(), Ordering::Relaxed);
        if gain == 0.0 && f32::from_bits(was) > 0.0 {
            let d = self.deck(strip.deck());
            let kept = if strip.ghost() {
                &d.ghost_unkilled
            } else {
                &d.unkilled
            };
            kept[band.index()].store(was, Ordering::Relaxed);
        }
    }

    /// **Link a knob between the decks, or unlink it** — #677; `None` is every knob, where a
    /// flip unlinks them all if any is linked.
    pub fn set_link(&self, knob: Option<mixing::Linked>, to: crate::instruction::Switch) {
        use crate::instruction::Switch;
        let bits = knob.map_or(
            mixing::Linked::ALL.iter().fold(0, |all, k| all | k.bit()),
            mixing::Linked::bit,
        );
        let links = &self.shared.links;
        let on = match to {
            Switch::On => true,
            Switch::Off => false,
            Switch::Flip => links.load(Ordering::Relaxed) & bits == 0,
        };
        if on {
            links.fetch_or(bits, Ordering::Relaxed);
        } else {
            links.fetch_and(!bits, Ordering::Relaxed);
        }
    }

    pub fn links(&self) -> mixing::Links {
        mixing::Links::of_bits(self.shared.links.load(Ordering::Relaxed))
    }

    /// **The strip a linked knob moves with** — #677: the other deck's. **A link never moves
    /// the room during a rehearsal** (#532): the deck held out is linked with the ghost it
    /// rehearses against, the rehearsed deck's own strip with nothing, and a fader with
    /// nothing, since a ghost has none. A ghost's strip outside a rehearsal is heard by nobody
    /// the other deck is mixed with, so it is linked with nothing either.
    fn partner(&self, strip: mixing::Focus, knob: mixing::Linked) -> Option<mixing::Focus> {
        if !self.links().has(knob) {
            return None;
        }
        let other = deck::DeckId::ALL[1 - strip.deck().index()];
        let fader = knob == mixing::Linked::Fader;
        if self.deck(strip.deck()).rehearsing.load(Ordering::Relaxed) {
            return (strip.ghost() && !fader).then(|| mixing::Focus::of(other, false));
        }
        if self.deck(other).rehearsing.load(Ordering::Relaxed) {
            return (!strip.ghost() && !fader).then(|| mixing::Focus::of(other, true));
        }
        (!strip.ghost()).then(|| mixing::Focus::of(other, false))
    }

    /// **Where a strip's knob is, in its travel** — #677: a band −100 to 100 on its taper, the
    /// filter −1 to 1, the fader 0 to 1. `None` for a ghost's fader, which it has none of.
    fn travel_at(&self, strip: mixing::Focus, knob: mixing::Linked) -> Option<f64> {
        let d = self.deck(strip.deck());
        Some(match (knob, strip.ghost()) {
            (mixing::Linked::Fader, true) => return None,
            (mixing::Linked::Fader, false) => f64::from(self.deck_fader(strip.deck())),
            (mixing::Linked::Filter, ghost) => {
                let slot = if ghost { &d.ghost_filter } else { &d.filter };
                f64::from(f32::from_bits(slot.load(Ordering::Relaxed)))
            }
            (band, _) => strip::taper::position(self.strip_band(strip, Self::band_of(band)?)),
        })
    }

    fn travel_put(&self, strip: mixing::Focus, knob: mixing::Linked, at: f64) {
        let d = self.deck(strip.deck());
        match knob {
            mixing::Linked::Fader => self.set_deck_fader(strip.deck(), at as f32),
            mixing::Linked::Filter => {
                let slot = if strip.ghost() {
                    &d.ghost_filter
                } else {
                    &d.filter
                };
                slot.store((at as f32).clamp(-1.0, 1.0).to_bits(), Ordering::Relaxed);
            }
            band => {
                if let Some(band) = Self::band_of(band) {
                    self.put_band(strip, band, strip::taper::gain(at));
                }
            }
        }
    }

    fn band_of(knob: mixing::Linked) -> Option<Band> {
        match knob {
            mixing::Linked::Low => Some(Band::Low),
            mixing::Linked::Mid => Some(Band::Mid),
            mixing::Linked::High => Some(Band::High),
            _ => None,
        }
    }

    /// **The travel a knob has** — #677, as [`Self::travel_at`] reads it.
    fn travel(knob: mixing::Linked) -> (f64, f64) {
        match knob {
            mixing::Linked::Fader => (0.0, 1.0),
            mixing::Linked::Filter => (-1.0, 1.0),
            _ => (-100.0, 100.0),
        }
    }

    /// **A knob moved to `to`, and its linked one the other way** — #677, decided with the
    /// author 2026-12-14: **an opposite step from wherever both stand**, so linking moves
    /// nothing, and **both stop at an end**: the move is shortened to what both knobs can take,
    /// so a swap from kill and flat ends at flat and kill and neither goes into a boost.
    /// Returns where the moved knob goes, in its travel: `to`, or short of it.
    fn carry(&self, strip: mixing::Focus, knob: mixing::Linked, to: f64) -> f64 {
        let Some(partner) = self.partner(strip, knob) else {
            return to;
        };
        let (Some(from), Some(other)) =
            (self.travel_at(strip, knob), self.travel_at(partner, knob))
        else {
            return to;
        };
        let (lo, hi) = Self::travel(knob);
        let by = (to.clamp(lo, hi) - from).clamp(other - hi, other - lo);
        self.travel_put(partner, knob, other - by);
        from + by
    }

    /// **A band of a strip moved** — #677: set as asked, or short of it if a linked band
    /// reached an end first. Unlinked, the gain is set exactly as sent.
    fn move_band(&self, strip: mixing::Focus, band: Band, gain: f32) {
        let asked = strip::taper::position(gain.clamp(0.0, strip::BAND_MAX));
        let at = self.carry(strip, mixing::Linked::of_band(band), asked);
        self.put_band(
            strip,
            band,
            if at == asked {
                gain
            } else {
                strip::taper::gain(at)
            },
        );
    }

    /// **A strip's bands moved**, one or all three — #677, each carried by its own link.
    fn move_bands(&self, strip: mixing::Focus, band: Option<Band>, gain: f32) {
        for which in Band::ALL {
            if band.is_none_or(|b| b == which) {
                self.move_band(strip, which, gain);
            }
        }
    }

    /// **A strip's filter moved** — #677, carried by its link.
    fn move_filter(&self, strip: mixing::Focus, knob: f32) {
        let at = self.carry(
            strip,
            mixing::Linked::Filter,
            f64::from(knob.clamp(-1.0, 1.0)),
        );
        self.travel_put(strip, mixing::Linked::Filter, at);
    }

    /// **A deck's fader moved** — #677, carried by its link.
    fn move_fader(&self, deck: deck::DeckId, position: f32) {
        let strip = mixing::Focus::of(deck, false);
        let at = self.carry(
            strip,
            mixing::Linked::Fader,
            f64::from(position.clamp(0.0, 1.0)),
        );
        self.set_deck_fader(deck, at as f32);
    }

    /// **A band's kill switch** (#507): a band that sounds is killed, and one that is killed goes
    /// back to where it was, or flat with nothing kept. Never carried by a link (#677).
    fn kill_band(&self, strip: mixing::Focus, band: Band) {
        if self.strip_band(strip, band) > 0.0 {
            self.put_band(strip, band, 0.0);
            return;
        }
        let d = self.deck(strip.deck());
        let kept = if strip.ghost() {
            &d.ghost_unkilled
        } else {
            &d.unkilled
        };
        let back = f32::from_bits(kept[band.index()].swap(0, Ordering::Relaxed));
        self.put_band(strip, band, if back > 0.0 { back } else { 1.0 });
    }

    /// **The loop a target holds** — the deck's, or its ghost's (#578).
    fn target_loop(&self, target: mixing::Focus) -> &deck::Looped {
        let d = self.deck(target.deck());
        if target.ghost() {
            &d.ghost_loop
        } else {
            &d.deck_loop
        }
    }

    /// **Where a target is going**, in seconds: the deck's place with a jump still waiting for
    /// its beat counted in (#522), or its ghost's.
    fn target_at(&self, target: mixing::Focus) -> Option<f64> {
        let d = self.deck(target.deck());
        if target.ghost() {
            d.ghost_place()
        } else {
            d.place().map(|at| at + d.jump_waiting())
        }
    }

    /// **Whether a target plays** — the deck's transport, or its ghost's own.
    fn target_playing(&self, target: mixing::Focus) -> bool {
        if target.ghost() {
            self.deck(target.deck())
                .ghost_playing
                .load(Ordering::Relaxed)
        } else {
            self.deck_playing(target.deck())
        }
    }

    /// **Put a target at `at` seconds** — a seek, or the ghost moved there.
    fn target_put(&self, target: mixing::Focus, at: f64) {
        let deck = target.deck();
        if target.ghost() {
            let _ = self.deck_ghost(deck, crate::instruction::Ghost::At(at));
        } else {
            let d = self.deck(deck);
            d.seek(at * f64::from(d.source_rate.load(Ordering::Relaxed)));
        }
    }

    /// **Halve, double or move a loop** — #577, `loops.md` §3. Halving and doubling keep the in;
    /// a playhead past a halved loop's new out comes round at once, by the new length, so it
    /// keeps its phase. Moving takes the playhead with it, the same place in the next stretch.
    fn change_loop(
        &self,
        target: mixing::Focus,
        op: crate::instruction::LoopOp,
        (from, to, on): (f64, f64, bool),
        length: f64,
    ) -> Result<(), DeckRefused> {
        use crate::instruction::LoopOp;
        let deck = target.deck();
        let rate = f64::from(self.deck(deck).source_rate.load(Ordering::Relaxed));
        let beat = self.deck_grid(deck).map_or(1.0, |g| g.period());
        let end = if length > 0.0 { length } else { f64::INFINITY };
        let len = to - from;
        let was = self.target_at(target).unwrap_or(from);
        let (from, to, at) = match op {
            LoopOp::Half => {
                let len = (len / 2.0).max(beat / 32.0);
                let at = if on && was >= from + len && was < to {
                    from + (was - from) % len
                } else {
                    was
                };
                (from, from + len, at)
            }
            LoopOp::Double => (
                from,
                (from + (len * 2.0).min(64.0 * 4.0 * beat)).min(end),
                was,
            ),
            LoopOp::Move(laps) => {
                let by = laps * len;
                if from + by < 0.0 || from + by >= end {
                    return Ok(());
                }
                let inside = (from..to).contains(&was);
                (
                    from + by,
                    (to + by).min(end),
                    if inside { was + by } else { was },
                )
            }
            _ => (from, to, was),
        };
        self.target_loop(target).post(from * rate, to * rate, on);
        if (at - was).abs() > 1e-9 {
            self.target_put(target, at);
        }
        Ok(())
    }

    /// **A loop turned on away from its stretch** — #575, `loops.md` L-8. Playing, from before
    /// the in it plays into it, and from past the out it goes back whole laps — a deck on its
    /// next beat, a ghost at once — so it lands in the loop at the phase it had; paused, it is
    /// put at the in.
    fn go_to_the_loop(&self, target: mixing::Focus, from: f64, to: f64) {
        let Some(at) = self.target_at(target) else {
            return;
        };
        if self.target_playing(target) {
            if at >= to {
                let back = ((at - from) / (to - from)).floor() * (to - from);
                if target.ghost() {
                    self.target_put(target, at - back);
                } else {
                    let d = self.deck(target.deck());
                    d.jump_on_the_beat(-back * f64::from(d.source_rate.load(Ordering::Relaxed)), 1);
                }
            }
        } else if !(from..to).contains(&at) {
            self.target_put(target, from);
        }
    }

    /// **Where a motion from `from` lands**, in seconds — #518, deck-navigation N-1. With a
    /// grid: **paused, on the grid** — the next beat, bar or phrase boundary, counting the one
    /// you are in as the first step back, as a jog does; **playing, whole units from where it
    /// is**, so the phase it had is kept. Bars and phrases count from the grid's first downbeat.
    /// With no grid a beat is a second and a bar four.
    fn moved(
        &self,
        deck: deck::DeckId,
        from: f64,
        playing: bool,
        unit: crate::instruction::Unit,
        by: f64,
    ) -> f64 {
        use crate::instruction::Unit;
        let bars = |unit: Unit| match unit {
            Unit::Beat => 0.25,
            Unit::Bar => 1.0,
            Unit::Phrase => f64::from(self.deck(deck).phrase()),
        };
        let beats = 4.0 * bars(unit);
        match self.deck_grid(deck) {
            Some(grid) if playing => from + by * beats * grid.period(),
            // **Paused, a phrase is to its boundary** (#635), through the phrase starts: the
            // next one on, or the start of the one it is in as the first step back.
            Some(grid) if unit == Unit::Phrase => {
                let Some(phrasing) = self.deck_phrasing(deck) else {
                    return from;
                };
                let mut at = grid.beats_at(from);
                for _ in 0..(by.abs().round() as u32) {
                    let phrase = phrasing.phrase_at(at);
                    at = if by > 0.0 {
                        phrase.end
                    } else if at - phrase.start > 1e-6 {
                        phrase.start
                    } else {
                        phrasing.phrase_at(at - 0.5).start
                    };
                }
                grid.beat_seconds(at)
            }
            Some(grid) => {
                let phase = if unit == Unit::Beat {
                    0.0
                } else {
                    f64::from(grid.bar_phase)
                };
                grid.beat_seconds(land_on(grid.beats_at(from), beats, phase, by))
            }
            None => from + by * beats,
        }
    }

    /// **Where a bar address from `from` lands**, in seconds — #519, deck-navigation §1. Bar 1 is
    /// the grid's first downbeat and bar n the (n−1)th after it, as the beat line counts; `0` the
    /// downbeat of the bar `from` is in, `$` its last beat, `G` the last bar the track starts.
    /// **A playing target keeps its phase** (N-1): it lands as far past the address as it was
    /// past a beat, so a synced deck stays on the beat. With no grid a bar is four seconds.
    fn addressed(
        &self,
        deck: deck::DeckId,
        from: f64,
        playing: bool,
        address: crate::instruction::Address,
    ) -> f64 {
        use crate::instruction::Address;
        // **The next or previous hot cue** (#520), by time; none that way is staying put.
        if matches!(address, Address::NextMark | Address::PrevMark) {
            let marks = self.deck_marks(deck);
            let times = marks.iter().flatten().map(|at| f64::from(*at));
            return match address {
                Address::NextMark => times
                    .filter(|t| *t > from + 1e-3)
                    .fold(None, |m: Option<f64>, t| Some(m.map_or(t, |m| m.min(t)))),
                _ => times
                    .filter(|t| *t < from - 1e-3)
                    .fold(None, |m: Option<f64>, t| Some(m.map_or(t, |m| m.max(t)))),
            }
            .unwrap_or(from);
        }
        let length = self.deck_duration(deck).map_or(0.0, |l| l.as_secs_f64());
        match self.deck_grid(deck) {
            Some(grid) => {
                let phase = f64::from(grid.bar_phase);
                let here = grid.beats_at(from);
                // The bar `from` is in, as an index from bar 1 at 0.
                let bar = ((here - phase) / 4.0 + 1e-6).floor();
                // A hair before the end, so a track ending on a downbeat has its last bar before it.
                let last = ((grid.beats_at(length - 1e-6) - phase) / 4.0).floor();
                let beat = match address {
                    Address::BarStart => bar * 4.0 + phase,
                    Address::BarEnd => bar * 4.0 + phase + 3.0,
                    Address::First => phase,
                    Address::Last => last * 4.0 + phase,
                    Address::Bar(n) => (n as f64 - 1.0) * 4.0 + phase,
                    Address::NextMark | Address::PrevMark => here,
                };
                let past = if playing { here - here.floor() } else { 0.0 };
                grid.beat_seconds(beat + past)
            }
            None => {
                let bar = (from / 4.0 + 1e-6).floor();
                let past = if playing { from - from.floor() } else { 0.0 };
                past + match address {
                    Address::BarStart => bar * 4.0,
                    Address::BarEnd => bar * 4.0 + 3.0,
                    Address::First => 0.0,
                    Address::Last => ((length - 1e-6).max(0.0) / 4.0).floor() * 4.0,
                    Address::Bar(n) => (n as f64 - 1.0) * 4.0,
                    Address::NextMark | Address::PrevMark => from,
                }
            }
        }
    }

    /// **Do one thing to the deck that is not focused** — #523, `o` once. The other deck of the
    /// focus's own — deck b while a or a's ghost is focused — and the deck itself, not its
    /// ghost: naming it is the deliberate act, so a motion on it playing is its own. The focus
    /// does not move. Returns the deck it acted on, for a refusal to name.
    pub fn other_do(
        &self,
        op: crate::instruction::DeckOp,
    ) -> (deck::DeckId, Result<(), DeckRefused>) {
        let other = deck::DeckId::ALL[1 - self.focus().deck().index()];
        (other, self.deck_do(other, op))
    }

    /// **Do one thing to the focused target** — #517, deck mode's keys, resolved here against
    /// the focus this holds (transport-keymap-spec D-5). Focused on a deck it is [`Self::deck_do`];
    /// focused on a ghost, **the transport verbs are the ghost's** — play, pause, toggle and cue
    /// its own transport, a jump or a jog or a seek its place — and the channel's knobs (fader,
    /// EQ, pfl, trim, sync, key lock, marks) stay its deck's, a ghost having none of its own.
    /// Returns the deck it acted on, for a refusal to name.
    pub fn focused_do(
        &self,
        op: crate::instruction::DeckOp,
    ) -> (deck::DeckId, Result<(), DeckRefused>) {
        use crate::instruction::{DeckOp, Ghost, Switch, To};
        let focus = self.focus();
        let deck = focus.deck();
        // **The ghost brought in or taken away from deck mode** (#521): on the focused deck or
        // its ghost, and the focus follows it — on to a ghost brought in, so the keys move it at
        // once; back to the deck from one taken away (`unfocus_ghost`).
        if let DeckOp::Ghost(Ghost::Switch(_)) = op {
            let done = self.deck_do(deck, op);
            if done.is_ok() && self.deck(deck).ghost.load(Ordering::Relaxed) {
                self.shared.focus.store(
                    Self::focus_index(mixing::Focus::of(deck, true)),
                    Ordering::Relaxed,
                );
                self.shared.focus_chosen.store(true, Ordering::Relaxed);
            }
            return (deck, done);
        }
        // **A motion on a playing deck goes to its ghost** (#546, deck-editor E-1): moving what
        // the room hears is more often a mistake than not. The focus moves to the ghost —
        // brought in, paused, at the playhead if there is none — and the motion moves that.
        // **A deck chosen by `tab` or `:focus` keeps its motions**, so moving a playing deck is
        // still there, and deliberate.
        if !focus.ghost()
            && matches!(
                op,
                DeckOp::Jump(crate::instruction::Jump {
                    to: crate::instruction::To::By(..)
                        | crate::instruction::To::Address(_)
                        | crate::instruction::To::Back
                        | crate::instruction::To::Older,
                    ..
                })
            )
            && self.deck_playing(deck)
            && !self.shared.focus_chosen.load(Ordering::Relaxed)
        {
            if !self.deck(deck).ghost.load(Ordering::Relaxed) {
                let at = self.deck(deck).place().unwrap_or_default();
                if let Err(why) = self.deck_ghost(deck, Ghost::At(at)) {
                    return (deck, Err(why));
                }
            }
            self.shared.focus.store(
                Self::focus_index(mixing::Focus::of(deck, true)),
                Ordering::Relaxed,
            );
            return self.focused_do(op);
        }
        if !focus.ghost() {
            return (deck, self.deck_do(deck, op));
        }
        // **Whether the ghost was inside its loop** (#578), for a motion to stay in it or leave.
        let inside = is_motion(&op).then(|| self.inside_loop(focus)).flatten();
        // **The ghost's jumps are its own** (#520), remembered before it moves.
        if is_jump(&op)
            && let Some(here) = self.target_place(focus)
        {
            self.with_jumps(focus, |jumps| jumps.push(here));
        }
        let ghost = match op {
            DeckOp::Play => Ghost::Play(Switch::On),
            DeckOp::Pause => Ghost::Play(Switch::Off),
            DeckOp::Toggle => Ghost::Play(Switch::Flip),
            DeckOp::Cue => Ghost::Cue,
            // **A ghost's jumps are made at once** (#226): it is heard on the cue, where there is
            // no bar for the room to keep — so its `when` is the deck's business, not its own.
            DeckOp::Jump(crate::instruction::Jump { to, .. }) => match to {
                To::Beats(by) | To::Jog(by) => Ghost::By(by),
                // **A motion on a ghost is one on its own transport** (#518): its play state,
                // not its deck's, says whether it lands on the grid or keeps the phase.
                To::By(unit, by) => {
                    let d = self.deck(deck);
                    let from = d.ghost_place().unwrap_or_else(|| {
                        let length = self.deck_duration(deck).map_or(0.0, |l| l.as_secs_f64());
                        ghost_home(self.deck_grid(deck).as_ref(), length)
                    });
                    let playing = d.ghost_playing.load(Ordering::Relaxed);
                    let to = self.moved(deck, from, playing, unit, by);
                    // **A beat or a bar inside its loop stays inside it** (#578), as the deck's do.
                    Ghost::At(match inside {
                        Some((a, b, _)) if unit != crate::instruction::Unit::Phrase => {
                            a + (to - a).rem_euclid(b - a)
                        }
                        _ => to,
                    })
                }
                To::Back | To::Older => match self.jumped_back(focus, to == To::Older) {
                    Some(to) => Ghost::At(to),
                    None => return (deck, Err(DeckRefused::NoJump(deck))),
                },
                To::Address(address) => {
                    let d = self.deck(deck);
                    let from = d.ghost_place().unwrap_or_default();
                    let playing = d.ghost_playing.load(Ordering::Relaxed);
                    Ghost::At(self.addressed(deck, from, playing, address))
                }
                To::Time(SeekTo::Absolute(to)) => Ghost::At(to.as_secs_f64()),
                To::Time(SeekTo::Relative(by)) => {
                    Ghost::At(self.deck(deck).ghost_place().unwrap_or_default() + by)
                }
                // A hot cue moves the deck, as it did (#520).
                To::Mark(_) => return (deck, self.deck_do(deck, op)),
            },
            // **The ghost's strip is its own** (#532): focused on it, the EQ and filter keys turn
            // its bands, so a rehearsal's bass swap is practised on both sides; the trim stays
            // the deck's, which the ghost has always taken.
            // **Carried by a link to the deck held out of a rehearsal** (#677).
            DeckOp::Eq(band, gain) => {
                self.move_bands(focus, band, gain);
                return (deck, Ok(()));
            }
            DeckOp::Kill(band) => {
                self.kill_band(focus, band);
                return (deck, Ok(()));
            }
            DeckOp::Filter(knob) => {
                self.move_filter(focus, knob);
                return (deck, Ok(()));
            }
            // **The ghost's loop is its own** (#578, `loops.md` L-2).
            DeckOp::Loop(op) => return (deck, self.loop_do(focus, op)),
            other => return (deck, self.deck_do(deck, other)),
        };
        let done = self.deck_ghost(deck, ghost);
        self.left_the_loop(focus, inside);
        (deck, done)
    }

    /// **A deck's ghost** — #514, `decks.md` §10. Refused on an empty deck, which has no
    /// track for it to be somewhere in.
    ///
    /// **It arrives paused**, to be lined up before it plays, and has its own transport apart
    /// from the deck's. **A ghost moved while paused takes its cue point with it**, so where it
    /// was left is where its cue returns to; moved while playing, the cue point stays.
    pub fn deck_ghost(
        &self,
        deck: deck::DeckId,
        ghost: crate::instruction::Ghost,
    ) -> Result<(), DeckRefused> {
        use crate::instruction::{Ghost, Switch};
        if !self.deck_loaded(deck) {
            return Err(DeckRefused::Empty(deck));
        }
        let d = self.deck(deck);
        let rate = f64::from(d.source_rate.load(Ordering::Relaxed));
        let on = d.ghost.load(Ordering::Relaxed);
        let playing = on && d.ghost_playing.load(Ordering::Relaxed);
        let length = self.deck_duration(deck).map_or(0.0, |d| d.as_secs_f64());
        let grid = self.deck_grid(deck);
        let home = || ghost_home(grid.as_ref(), length);
        // Where it is, or where it starts from if it is off.
        let from = || match d.ghost_place() {
            Some(at) if on => at,
            _ => home(),
        };
        let put = |at: f64| {
            d.ghost_seek(at * rate);
            if !playing {
                d.ghost_cue.store((at * rate).to_bits(), Ordering::Relaxed);
            }
            d.ghost.store(true, Ordering::Relaxed);
        };
        let off = || {
            d.ghost.store(false, Ordering::Relaxed);
            d.ghost_playing.store(false, Ordering::Relaxed);
            // **Its loop goes with it** (#578): the next ghost brought in starts with none.
            d.ghost_loop.post(0.0, 0.0, false);
            self.unfocus_ghost(deck);
        };
        match ghost {
            Ghost::Switch(Switch::Off) => off(),
            Ghost::Switch(Switch::Flip) if on => off(),
            Ghost::Switch(Switch::On) if on => {}
            Ghost::Switch(_) => {
                d.ghost_playing.store(false, Ordering::Relaxed);
                put(home());
            }
            Ghost::At(at) => put(at),
            Ghost::By(by) => put(match &grid {
                Some(grid) => grid.beat_seconds(jog_to(grid, from(), by)),
                None => from() + by,
            }),
            Ghost::Play(to) => {
                let play = match to {
                    Switch::On => true,
                    Switch::Off => false,
                    Switch::Flip => !playing,
                };
                if play && !on {
                    put(home());
                }
                d.ghost_playing.store(play, Ordering::Relaxed);
            }
            Ghost::Cue if !on => {}
            Ghost::Cue if playing => {
                d.ghost_playing.store(false, Ordering::Relaxed);
                d.ghost_seek(f64::from_bits(d.ghost_cue.load(Ordering::Relaxed)));
            }
            Ghost::Cue => d
                .ghost_cue
                .store(d.ghost_at.load(Ordering::Relaxed), Ordering::Relaxed),
            Ghost::Keep if !on => return Err(DeckRefused::NoGhost(deck)),
            Ghost::Keep => {
                let at = f64::from_bits(d.ghost_cue.load(Ordering::Relaxed)) / rate.max(1.0);
                return self.set_deck_mark_at(deck, MIX_OUT, at);
            }
        }
        Ok(())
    }

    /// **Keep a deck on the other's beat, or stop** — #444. On: both decks must hold a
    /// measured track whose tempos are within the pitch fader of each other. The other deck
    /// keeps its sync (#491): with both on, the one the room is hearing leads and the other
    /// follows, whichever that is, so a mix goes back and forth without a press per track.
    /// Off: the deck stays at the speed sync had it at.
    pub fn set_deck_sync(&self, deck: deck::DeckId, on: bool) -> Result<(), DeckRefused> {
        let d = self.deck(deck);
        if !on {
            if d.sync.swap(false, Ordering::Relaxed) {
                d.rate
                    .store(d.synced_rate.load(Ordering::Relaxed), Ordering::Relaxed);
            }
            return Ok(());
        }
        let other = deck::DeckId::ALL[1 - deck.index()];
        for which in [deck, other] {
            if !self.deck_loaded(which) {
                return Err(DeckRefused::Empty(which));
            }
        }
        let grid = |which| self.deck_grid(which).ok_or(DeckRefused::NoGrid(which));
        let (mine, theirs) = (grid(deck)?, grid(other)?);
        let to = sync::follow(self.deck_rate(other), &theirs, &mine)
            .ok_or(DeckRefused::OutOfReach(deck, other))?;
        d.synced_rate.store(to.rate.to_bits(), Ordering::Relaxed);
        d.sync.store(true, Ordering::Relaxed);
        Ok(())
    }

    /// **Key lock on a deck, or off** — #482: its speed then moves without its pitch. The
    /// deck's, not its track's, so it stays across loads. Refused in a build without it.
    pub fn set_deck_keylock(&self, deck: deck::DeckId, on: bool) -> Result<(), DeckRefused> {
        if on && !deck::KEY_LOCK {
            return Err(DeckRefused::NoKeyLock);
        }
        self.deck(deck).keylock.store(on, Ordering::Relaxed);
        Ok(())
    }

    /// Whether a deck's key is locked.
    pub fn deck_keylock(&self, deck: deck::DeckId) -> bool {
        self.deck(deck).keylock.load(Ordering::Relaxed)
    }

    /// Whether a deck is kept on the other's beat.
    pub fn deck_sync(&self, deck: deck::DeckId) -> bool {
        self.deck(deck).sync.load(Ordering::Relaxed)
    }

    /// Whether a deck holds a track.
    pub fn deck_loaded(&self, deck: deck::DeckId) -> bool {
        self.deck(deck).loaded.load(Ordering::Acquire) != 0
    }

    pub fn deck_playing(&self, deck: deck::DeckId) -> bool {
        self.deck(deck).playing.load(Ordering::Relaxed)
    }

    /// Play or pause a deck. Playing a deck at its end does nothing until it is moved.
    ///
    /// **A synced deck started while the other plays waits for its beat** — #445, D-9's
    /// `Armed`. The render step starts it on the frame the other deck's next beat falls on,
    /// so a cue set on a beat lands on a beat. Pausing cancels the wait.
    pub fn deck_play(&self, deck: deck::DeckId, play: bool) {
        let d = self.deck(deck);
        // A start asked for now is not a landing asked for before it (#623).
        d.land_at.store(f64::NAN.to_bits(), Ordering::Relaxed);
        if !play {
            d.armed.store(false, Ordering::Relaxed);
            d.playing.store(false, Ordering::Relaxed);
        } else if self.deck_sync(deck) && self.deck_playing(deck::DeckId::ALL[1 - deck.index()]) {
            d.armed.store(true, Ordering::Relaxed);
        } else {
            d.playing.store(true, Ordering::Relaxed);
        }
    }

    /// **Land the deck** — #623, `phrasing.md` §5, PH-3: start it so its cue, or its hot cue
    /// `mark`, meets the other deck's next phrase.
    ///
    /// The other deck's beat to start on is worked out here, from where the other deck is — its
    /// ghost while that plays, as sync's leader is (#531) — and handed to the render step with
    /// the deck armed, as a synced start is (#445): the render step starts it on that frame,
    /// sample-accurately, never a key pressed at the moment. The deck is synced to do it, since
    /// a landing counted in beats needs the two beating together. The next phrase far enough
    /// off for the deck to play from its cue to its mark first; if the beat has passed by the
    /// time the render step looks, a phrase later.
    pub fn deck_land(&self, deck: deck::DeckId, mark: Option<char>) -> Result<(), DeckRefused> {
        let other = deck::DeckId::ALL[1 - deck.index()];
        let mixing = self.mixing();
        let (x, y) = (&mixing.decks[deck.index()], &mixing.decks[other.index()]);
        if x.length.is_none() {
            return Err(DeckRefused::Empty(deck));
        }
        let gx = x.grid.ok_or(DeckRefused::NoGrid(deck))?;
        let gy = y.grid.ok_or(DeckRefused::NoGrid(other))?;
        let their_at = if y.ghost_playing {
            y.ghost
        } else {
            y.at.filter(|_| y.playing)
        }
        .ok_or(DeckRefused::NotPlaying(other))?;
        let follow = sync::follow(y.rate, &gy, &gx).ok_or(DeckRefused::OutOfReach(deck, other))?;
        if follow.ratio != 1.0 {
            return Err(DeckRefused::HalfOrDouble(deck, other));
        }
        let cue = x.at.unwrap_or(0.0);
        let anchor = match mark {
            None => cue,
            Some(m) => {
                let slot = usize::from(
                    u8::try_from(m)
                        .ok()
                        .and_then(|b| b.checked_sub(b'a'))
                        .ok_or(DeckRefused::NotAMark(m))?,
                );
                let at = x
                    .marks
                    .get(slot)
                    .ok_or(DeckRefused::NotAMark(m))?
                    .ok_or(DeckRefused::NoMark(deck, m))?;
                f64::from(at)
            }
        };
        if anchor + 1e-6 < cue {
            return Err(DeckRefused::BehindCue(deck, mark.unwrap_or('?')));
        }
        // Beats from the cue to the mark: as many of the other deck's, synced.
        let ahead = gx.beats_at(anchor) - gx.beats_at(cue);
        let every = f64::from(y.phrase.max(1)) * 4.0;
        // A beat's grace, so the start is not already behind by the time the render step reads it.
        let earliest = gy.beats_at(their_at) + ahead + 1.0;
        // **The other deck's next phrase, through its phrase starts** (#635).
        let phrase = gmuse_ids::phrasing::Phrasing::new(&gy, y.phrase, &y.phrase_starts)
            .boundary_at_or_after(earliest);
        let d = self.deck(deck);
        self.set_deck_sync(deck, true)?;
        d.playing.store(false, Ordering::Relaxed);
        d.land_every.store(every.to_bits(), Ordering::Relaxed);
        d.land_at
            .store((phrase - ahead).to_bits(), Ordering::Relaxed);
        d.armed.store(true, Ordering::Relaxed);
        Ok(())
    }

    /// **The runway a phrase longer or shorter** — #624, `phrasing.md` PH-4. A jump of whole
    /// phrases, back for longer and on for shorter, posted as a motion is (#522) to be made on
    /// the deck's next phrase boundary: so `+1` hears the phrase it is in once more and comes
    /// out on the boundary it went back from, and `-1` goes from the end of this phrase to the
    /// start of the one after next. Two before the boundary add up, as two motions do. A paused
    /// deck moves at once, as a motion does there.
    pub fn deck_runway(&self, deck: deck::DeckId, phrases: i32) -> Result<(), DeckRefused> {
        if !self.deck_loaded(deck) {
            return Err(DeckRefused::Empty(deck));
        }
        let grid = self.deck_grid(deck).ok_or(DeckRefused::NoGrid(deck))?;
        let phrasing = self.deck_phrasing(deck).ok_or(DeckRefused::NoGrid(deck))?;
        let d = self.deck(deck);
        let here = d.place().ok_or(DeckRefused::Empty(deck))?;
        // **The next boundary, through the deck's phrase starts** (#635), and where a jump
        // already waiting for it will leave the deck: from there, whole phrases back or on —
        // each its own length, so a short phrase is a short step.
        let boundary = phrasing.boundary_at_or_after(grid.beats_at(here));
        let lands = boundary + d.jump_waiting() / grid.period();
        let mut to = lands;
        for _ in 0..phrases.unsigned_abs() {
            to = if phrases > 0 {
                // Half a beat back: a phrase is whole bars, and closer than the phrasing's
                // own allowance would count as on the boundary itself.
                phrasing.phrase_at(to - 0.5).start
            } else {
                phrasing.phrase_at(to).end
            };
        }
        let rate = f64::from(d.source_rate.load(Ordering::Relaxed));
        d.jump_at_the_beat((to - lands) * grid.period() * rate, boundary);
        Ok(())
    }

    /// **A deck's phrases** — #635: its grid, its length and its phrase starts, for anything
    /// that asks where a phrase begins. `None` with no grid.
    pub fn deck_phrasing(&self, deck: deck::DeckId) -> Option<gmuse_ids::phrasing::Phrasing> {
        let grid = self.deck_grid(deck)?;
        let d = self.deck(deck);
        Some(gmuse_ids::phrasing::Phrasing::new(
            &grid,
            d.phrase(),
            &d.phrase_starts(),
        ))
    }

    /// **A phrase starts here, or no longer does** — #635, `phrasing.md` §9: the bar under the
    /// deck's ghost while it has one, else under its playhead, put down as a phrase start or,
    /// on a bar that has one, taken away. Bar 1 is the count's implicit first and is refused.
    pub fn deck_phrase_start(&self, deck: deck::DeckId) -> Result<(), DeckRefused> {
        if !self.deck_loaded(deck) {
            return Err(DeckRefused::Empty(deck));
        }
        let grid = self.deck_grid(deck).ok_or(DeckRefused::NoGrid(deck))?;
        let d = self.deck(deck);
        let at = d
            .ghost_seconds()
            .or_else(|| d.place())
            .ok_or(DeckRefused::Empty(deck))?;
        let phase = f64::from(grid.bar_phase);
        // **The nearest bar line** (#638), not the bar it is in: pressed on a 1 while listening,
        // a hair early is the 1 coming, not the bar before.
        let downbeat = phase + ((grid.beats_at(at) - phase) / 4.0).round() * 4.0;
        if downbeat <= phase + 1e-6 {
            return Err(DeckRefused::FirstBar(deck));
        }
        let mut starts = d.phrase_starts();
        let here = starts
            .iter_mut()
            .find(|s| s.is_some_and(|s| (grid.beats_at(f64::from(s)) - downbeat).abs() < 2.0));
        match here {
            Some(slot) => *slot = None,
            None => {
                let slot = starts
                    .iter_mut()
                    .find(|s| s.is_none())
                    .ok_or(DeckRefused::TooManyStarts(deck))?;
                *slot = Some(grid.beat_seconds(downbeat) as f32);
            }
        }
        d.set_phrase_starts(&starts);
        Ok(())
    }

    /// **This beat is the 1** — #638: the beat nearest the deck's ghost while it has one, else
    /// its playhead, made a downbeat. Only which beat opens a bar moves — the tempo and the beats
    /// are the analyser's — and everything counted in bars moves with it: the pips, bar numbers,
    /// phrases and their starts, a synced start's 1 on 1. On the analyser's own 1 the bars are
    /// the analyser's again, and that is kept as the person's.
    pub fn deck_downbeat(&self, deck: deck::DeckId) -> Result<(), DeckRefused> {
        if !self.deck_loaded(deck) {
            return Err(DeckRefused::Empty(deck));
        }
        let landed = self.landed(deck).ok_or(DeckRefused::Empty(deck))?;
        let grid = landed.grid.ok_or(DeckRefused::NoGrid(deck))?;
        let d = self.deck(deck);
        let at = d
            .ghost_seconds()
            .or_else(|| d.place())
            .ok_or(DeckRefused::Empty(deck))?;
        // **Always the person's, even on the analyser's own 1**: said, it is kept as said, so a
        // keep after it puts back a 1 kept before rather than leaving it standing.
        let beat = grid.beats_at(at).round();
        d.set_downbeat(Some(grid.beat_seconds(beat) as f32));
        Ok(())
    }

    /// Whether a deck is waiting to land (#623).
    pub fn deck_landing(&self, deck: deck::DeckId) -> bool {
        let d = self.deck(deck);
        d.armed.load(Ordering::Relaxed)
            && f64::from_bits(d.land_at.load(Ordering::Relaxed)).is_finite()
    }

    /// **Which target the deck keys move** — #516, `deck-navigation.md` N-3. Focus on a ghost
    /// that has gone is its deck's, and is put back so: a ghost brought in again later does not
    /// take the focus with it.
    pub fn focus(&self) -> mixing::Focus {
        let held = self.shared.focus.load(Ordering::Relaxed);
        let focus = mixing::Focus::ALL[usize::from(held) % mixing::Focus::ALL.len()];
        if focus.ghost() && !self.deck(focus.deck()).ghost.load(Ordering::Relaxed) {
            let deck = mixing::Focus::of(focus.deck(), false);
            let _ = self.shared.focus.compare_exchange(
                held,
                Self::focus_index(deck),
                Ordering::Relaxed,
                Ordering::Relaxed,
            );
            return deck;
        }
        focus
    }

    /// **A focus on `deck`'s ghost goes to the deck** — #516, as the ghost goes. Done where the
    /// ghost is taken away, so a ghost brought back before anyone reads the focus does not take
    /// it back with it; [`Self::focus`] does it too, for a ghost that went some other way.
    fn unfocus_ghost(&self, deck: deck::DeckId) {
        // A focus that falls back to a deck was not chosen there (#546).
        if self.focus() == mixing::Focus::of(deck, true) {
            self.shared.focus_chosen.store(false, Ordering::Relaxed);
        }
        let _ = self.shared.focus.compare_exchange(
            Self::focus_index(mixing::Focus::of(deck, true)),
            Self::focus_index(mixing::Focus::of(deck, false)),
            Ordering::Relaxed,
            Ordering::Relaxed,
        );
    }

    fn focus_index(focus: mixing::Focus) -> u8 {
        mixing::Focus::ALL
            .iter()
            .position(|f| *f == focus)
            .unwrap_or(0) as u8
    }

    /// **Move the focus** — #516: to a target, or the next (N-4). Refused onto a ghost that is
    /// not there.
    pub fn set_focus(&self, to: crate::instruction::FocusTo) -> Result<(), DeckRefused> {
        use crate::instruction::FocusTo;
        let there = |deck: deck::DeckId| self.deck(deck).ghost.load(Ordering::Relaxed);
        let focus = match to {
            FocusTo::Next => self.focus().next(there),
            FocusTo::To(focus) if focus.ghost() && !there(focus.deck()) => {
                return Err(DeckRefused::NoGhost(focus.deck()));
            }
            FocusTo::To(focus) => focus,
        };
        self.shared
            .focus
            .store(Self::focus_index(focus), Ordering::Relaxed);
        self.shared.focus_chosen.store(true, Ordering::Relaxed);
        Ok(())
    }

    /// **Listening or mixing** — #453.
    pub fn mode(&self) -> Mode {
        Mode::from_u8(self.shared.mode.load(Ordering::Relaxed))
    }

    pub fn set_mode(&self, mode: Mode) {
        self.shared.mode.store(mode as u8, Ordering::Relaxed);
    }

    /// **Hand what the player is playing to a deck, without a gap** — #453, the way into DJ
    /// mode. The deck takes the player's channel as it is — its speed, its level, its strip
    /// — and loads `path` with `known`'s grid and trim; when the buffer lands, the render
    /// step starts it at the player's position and pauses the player in the same buffer,
    /// the two transport fades crossing. Until then the player plays on. The deck is loaded
    /// over whatever it held: this is the gesture that starts a mix.
    pub fn hand_over(&self, deck: deck::DeckId, path: PathBuf, known: deck::Known) {
        // **Its kept hot cues wait for it** (#658), as a load's do.
        self.keep_marks_for(deck, &known);
        let d = self.deck(deck);
        d.armed.store(false, Ordering::Relaxed);
        d.pfl.store(false, Ordering::Relaxed);
        self.set_deck_rate(deck, self.speed());
        // **And its key lock** (#501): a track going into a mix at +4% without its pitch keeps
        // its pitch on the deck — changing it there would move the pitch you were hearing. **At
        // its own speed there is no pitch to keep**, so the deck keeps its own, on by default
        // (the author's, 2026-12-06): the player's is off unless asked, and copied every time it
        // took key lock off every deck a handover started.
        if (self.speed() - 1.0).abs() > 1e-9 {
            d.keylock.store(self.keylock(), Ordering::Relaxed);
        }
        // **The level carries**: the fader where the player's was, and what the deck's
        // fader cannot reach — it stops at unity, the player's volume does not — in the trim.
        let volume = self.volume();
        self.set_deck_fader(deck, volume.min(1.0));
        let above = if volume > 1.0 {
            20.0 * gain_for(volume).log10()
        } else {
            0.0
        };
        let player = &self.shared;
        for (from, to) in [
            (&player.eq_low, &d.eq_low),
            (&player.eq_mid, &d.eq_mid),
            (&player.eq_high, &d.eq_high),
            (&player.filter, &d.filter),
        ] {
            to.store(from.load(Ordering::Relaxed), Ordering::Relaxed);
        }
        // **A loop is the deck's until the next load** (#574, `loops.md` L-4): cleared here,
        // by the seqlock's one writer, and read again by the render step as the track lands.
        self.deck(deck).post_loop(0.0, 0.0, false);
        self.deck(deck).ghost_loop.post(0.0, 0.0, false);
        if let Some(tx) = &self.deck_loads {
            let _ = tx.try_send(deck::LoadCmd::Load {
                deck,
                path,
                grid: known.grid,
                trim_db: known.trim_db + above,
                handover: true,
                recording: known.recording,
                phrase: known.phrase.unwrap_or(0),
                phrase_starts: known.phrase_starts,
                downbeat: known.downbeat,
            });
        }
        self.set_mode(Mode::Dj);
    }

    /// **A deck's marks, for the track on it now** — #467: empty for a track that has had
    /// none set, whatever the last one had.
    /// **The target's jumplist, as of its deck's track**, to read or change — #520. A track the
    /// list was not made on is a list started again.
    fn with_jumps<T>(&self, target: mixing::Focus, f: impl FnOnce(&mut Jumps) -> T) -> Option<T> {
        let on = self.deck(target.deck()).loaded.load(Ordering::Acquire);
        let index = Self::focus_index(target) as usize;
        let mut held = self.jumps.lock().ok()?;
        let (made_on, jumps) = &mut held[index];
        if *made_on != on {
            *made_on = on;
            *jumps = Jumps::default();
        }
        Some(f(jumps))
    }

    /// **Where a target is going**: the deck's playhead or its ghost's, a pending move counted.
    fn target_place(&self, target: mixing::Focus) -> Option<f64> {
        let d = self.deck(target.deck());
        if target.ghost() {
            d.ghost_place()
        } else {
            d.place()
        }
    }

    /// **Where `''` or `C-o` takes a target** — #520, and the jumplist moved on for it.
    fn jumped_back(&self, target: mixing::Focus, older: bool) -> Option<f64> {
        let here = self.target_place(target)?;
        self.with_jumps(target, |jumps| {
            if older {
                jumps.older()
            } else {
                jumps.back(here)
            }
        })
        .flatten()
    }

    pub fn deck_marks(&self, deck: deck::DeckId) -> Marks {
        match self.marks.lock() {
            Ok(mut held) => *self.current_marks(deck, &mut held),
            Err(_) => Marks::default(),
        }
    }

    /// **The kept hot cues waiting for this load** — #658: the library's, or none.
    fn keep_marks_for(&self, deck: deck::DeckId, known: &deck::Known) {
        let kept = known
            .recording
            .filter(|_| known.cues.iter().any(Option::is_some))
            .map(|recording| (recording, known.cues));
        if let Ok(mut waiting) = self.kept_marks.lock() {
            waiting[deck.index()] = kept;
        }
    }

    /// **The marks of the track the deck holds now**, starting them if it is new: empty, or the
    /// kept cues waiting for it when the recording that landed is theirs (#658).
    fn current_marks<'a>(
        &self,
        deck: deck::DeckId,
        held: &'a mut [(u64, Marks); deck::DECKS],
    ) -> &'a mut Marks {
        let on = self.deck(deck).loaded.load(Ordering::Acquire);
        let (load, marks) = &mut held[deck.index()];
        if *load != on {
            *load = on;
            let landed = self.deck_recording(deck);
            *marks = self
                .kept_marks
                .lock()
                .ok()
                .and_then(|waiting| waiting[deck.index()])
                .filter(|(recording, _)| on != 0 && Some(*recording) == landed)
                .map(|(_, cues)| cues)
                .unwrap_or_default();
        }
        marks
    }

    /// **Set a hot cue at the playhead**, as vim's `m` sets a mark — #467.
    pub fn set_deck_mark(&self, deck: deck::DeckId, letter: char) -> Result<(), DeckRefused> {
        // **Where the deck is going**, a move not yet landed counted (#520): `m a` straight after a
        // motion marks where the motion put it, not where the render step had got to.
        let at = self.deck(deck).place().ok_or(DeckRefused::Empty(deck))?;
        self.set_deck_mark_at(deck, letter, at)
    }

    /// **Hot cue `letter` at `at` seconds** — the mark itself, wherever it was found: the deck's
    /// place (#467), or a rehearsal's (#533).
    fn set_deck_mark_at(
        &self,
        deck: deck::DeckId,
        letter: char,
        at: f64,
    ) -> Result<(), DeckRefused> {
        let slot = mark_slot(letter)?;
        let at = at as f32;
        if let Ok(mut held) = self.marks.lock() {
            self.current_marks(deck, &mut held)[slot] = Some(at);
        }
        Ok(())
    }

    /// **Take hot cues away**, as vim's `:delmarks` does: each letter whose bit is set, `a` the
    /// lowest, on the track the deck holds now. A mark of the track before is already gone.
    pub fn unmark_deck(&self, deck: deck::DeckId, letters: u32) {
        if let Ok(mut held) = self.marks.lock() {
            for (slot, mark) in self.current_marks(deck, &mut held).iter_mut().enumerate() {
                if letters & (1 << slot) != 0 {
                    *mark = None;
                }
            }
        }
    }

    /// **Go to a hot cue**, as vim's `'` goes to a mark — #467. A seek, under the deck's
    /// declick; refused, and said, for a letter this track has no mark for.
    pub fn recall_deck_mark(&self, deck: deck::DeckId, letter: char) -> Result<(), DeckRefused> {
        let slot = mark_slot(letter)?;
        let at = self.deck_marks(deck)[slot].ok_or(DeckRefused::NoMark(deck, letter))?;
        // A mark in the lead-in (#475) is a moment before the top, and a seek is in frames.
        let d = self.deck(deck);
        d.seek(f64::from(at) * f64::from(d.source_rate.load(Ordering::Relaxed)));
        Ok(())
    }

    /// **Hand a deck back to the player** — #456. The player must already hold that deck's
    /// track, paused near where the deck is; the render step skips it on to exactly where
    /// the deck has got to, starts it, and stops the deck, in one buffer, the two fades
    /// crossing.
    pub fn hand_back(&self, deck: deck::DeckId) {
        self.shared
            .handback
            .store(deck.index() as u8 + 1, Ordering::Release);
    }

    /// Whether a deck is still being handed back.
    pub fn handing_back(&self) -> bool {
        self.shared.handback.load(Ordering::Acquire) != 0
    }

    /// When a deck last started, as a count across both — #456.
    pub fn deck_started(&self, deck: deck::DeckId) -> u64 {
        self.deck(deck).started.load(Ordering::Relaxed)
    }

    /// **A deck's trim, in dB** — #452, within [`deck::TRIM_DB`].
    pub fn set_deck_trim(&self, deck: deck::DeckId, db: f32) {
        let db = db.clamp(deck::TRIM_DB.0, deck::TRIM_DB.1);
        let d = self.deck(deck);
        d.trim_db.store(db.to_bits(), Ordering::Relaxed);
        d.trim
            .store(deck::trim_gain(db).to_bits(), Ordering::Relaxed);
    }

    pub fn deck_trim(&self, deck: deck::DeckId) -> f32 {
        f32::from_bits(self.deck(deck).trim_db.load(Ordering::Relaxed))
    }

    /// **A band of a deck's isolator, or all three** — #452, as [`Self::set_band`].
    pub fn set_deck_band(&self, deck: deck::DeckId, band: Option<Band>, gain: f32) {
        let strip = mixing::Focus::of(deck, false);
        for which in Band::ALL {
            if band.is_none_or(|b| b == which) {
                self.put_band(strip, which, gain);
            }
        }
    }

    /// Whether a deck is waiting for the other's beat to start.
    pub fn deck_armed(&self, deck: deck::DeckId) -> bool {
        self.deck(deck).armed.load(Ordering::Relaxed)
    }

    /// **Move a deck by whole beats** — #445, beatjump: `-8` is two bars back. Whole beats,
    /// so a deck kept on the other's beat is still on it after the jump. Refused without a
    /// grid, which is the only thing that says how long a beat is.
    pub fn deck_jump(&self, deck: deck::DeckId, beats: f64) -> Result<(), DeckRefused> {
        if !self.deck_loaded(deck) {
            return Err(DeckRefused::Empty(deck));
        }
        let grid = self.deck_grid(deck).ok_or(DeckRefused::NoGrid(deck))?;
        let d = self.deck(deck);
        let rate = f64::from(d.source_rate.load(Ordering::Relaxed));
        d.seek(d.playhead() + beats * grid.period() * rate);
        Ok(())
    }

    /// **Cue, as the player's cue** (D-14): a running deck returns to its cue point and
    /// pauses; a stopped one marks where it is as the cue point.
    pub fn deck_cue(&self, deck: deck::DeckId) {
        let d = self.deck(deck);
        let state = if self.deck_playing(deck) {
            State::Playing
        } else {
            State::Paused
        };
        match cued(state, self.deck_loaded(deck)) {
            Cueing::ReturnAndPause => {
                d.playing.store(false, Ordering::Relaxed);
                d.seek(f64::from_bits(d.cue.load(Ordering::Relaxed)));
            }
            Cueing::MarkHere => d.cue.store(d.playhead().to_bits(), Ordering::Relaxed),
            Cueing::Nothing => {}
        }
    }

    /// Move a deck's playhead to a time into its track.
    pub fn deck_seek(&self, deck: deck::DeckId, to: Duration) {
        let d = self.deck(deck);
        let rate = d.source_rate.load(Ordering::Relaxed);
        d.seek(to.as_secs_f64() * f64::from(rate));
    }

    /// **A deck's rate**, 1.0 as cut, within the pitch fader's range. Continuous: the next
    /// buffer reads at the new rate from where the playhead is, with no seek.
    ///
    /// **A hand on a synced deck's speed takes it off sync** (#444): the two cannot both
    /// say what its speed is.
    pub fn set_deck_rate(&self, deck: deck::DeckId, rate: f64) {
        let rate = rate.clamp(*SPEED_RANGE.start(), *SPEED_RANGE.end());
        let d = self.deck(deck);
        d.sync.store(false, Ordering::Relaxed);
        d.rate.store(rate.to_bits(), Ordering::Relaxed);
    }

    /// A deck's speed: its own, or the one sync has it at.
    pub fn deck_rate(&self, deck: deck::DeckId) -> f64 {
        let d = self.deck(deck);
        if d.sync.load(Ordering::Relaxed) {
            f64::from_bits(d.synced_rate.load(Ordering::Relaxed))
        } else {
            d.rate()
        }
    }

    /// A deck's channel fader, by position as the player's volume is.
    ///
    /// **The top is unity** (#452), as on a DJ mixer: a fader pushed all the way up is the
    /// channel at its trimmed level, and gain past that is the trim's job. The player's
    /// volume keeps its headroom; it has no trim.
    pub fn set_deck_fader(&self, deck: deck::DeckId, position: f32) {
        let position = position.clamp(0.0, 1.0);
        let d = self.deck(deck);
        d.position.store(position.to_bits(), Ordering::Relaxed);
        d.fader
            .store(gain_for(position).to_bits(), Ordering::Relaxed);
    }

    pub fn deck_fader(&self, deck: deck::DeckId) -> f32 {
        f32::from_bits(self.deck(deck).position.load(Ordering::Relaxed))
    }

    pub fn set_deck_pfl(&self, deck: deck::DeckId, on: bool) {
        self.deck(deck).pfl.store(on, Ordering::Relaxed);
    }

    pub fn deck_pfl(&self, deck: deck::DeckId) -> bool {
        self.deck(deck).pfl.load(Ordering::Relaxed)
    }

    /// **How hard the audio is working** — #486: the callback's share of its deadline since
    /// the figure was last taken, at most every [`LOAD_EVERY`], and the counts of late
    /// callbacks and underruns. Asked more often, it says the last figure again, so a reader
    /// that asks every frame and one that asks twice a second see the same number.
    pub fn cpu_load(&self) -> Load {
        let mut held = self.load.lock().unwrap_or_else(|e| e.into_inner());
        let now = std::time::Instant::now();
        if held.0.is_none_or(|at| now - at >= LOAD_EVERY) {
            let busy = self.shared.busy_nanos.swap(0, Ordering::Relaxed);
            let budget = self.shared.budget_nanos.swap(0, Ordering::Relaxed);
            let cpu = if budget > 0 {
                (busy as f64 / budget as f64 * 100.0) as f32
            } else {
                0.0
            };
            *held = (
                Some(now),
                Load {
                    cpu,
                    late: self.shared.late.load(Ordering::Relaxed),
                    underruns: u64::from(self.shared.underruns.load(Ordering::Relaxed)),
                },
            );
        }
        held.1
    }

    /// Where a deck's playhead is, and how long its track is; `None` with nothing loaded.
    pub fn deck_position(&self, deck: deck::DeckId) -> Option<Duration> {
        self.deck(deck).position()
    }

    /// **Where a deck's playhead is, in seconds** — negative in its lead-in (#475).
    pub fn deck_seconds(&self, deck: deck::DeckId) -> Option<f64> {
        self.deck(deck).seconds()
    }

    /// **The length of what is on a deck**, by the id it holds (#539) — so it is the same track's
    /// as [`Self::deck_detail`] and [`Self::deck_grid`] say, whenever it is asked.
    pub fn deck_duration(&self, deck: deck::DeckId) -> Option<Duration> {
        self.landed(deck).map(|landed| landed.duration)
    }

    /// **Record the program bus**, into a new file in the recordings directory named for
    /// when it started — #412. What happened comes back as [`PlayerEvent::Recorder`]:
    /// already recording is nothing, and no directory is a failure said, not a guess.
    pub fn record(&self) {
        if let Some(tx) = &self.record {
            let _ = tx.try_send(record::RecordCmd::Start(self.recordings.clone()));
        }
    }

    /// Stop recording, keeping everything taken so far.
    pub fn stop_recording(&self) {
        if let Some(tx) = &self.record {
            let _ = tx.try_send(record::RecordCmd::Stop);
        }
    }

    /// Whether the tap is open.
    pub fn recording(&self) -> bool {
        self.shared.recording.load(Ordering::Relaxed)
    }

    /// Non-blocking send. A full queue means the decoder is wedged; dropping
    /// the command is better than blocking a render loop (DESIGN §3).
    fn send(&self, cmd: PlayerCmd) {
        match self.cmds.try_send(cmd) {
            Ok(()) | Err(TrySendError::Disconnected(_)) => {}
            Err(TrySendError::Full(dropped)) => {
                debug_assert!(false, "player command queue full, dropped {dropped:?}");
            }
        }
    }

    pub fn load(&self, source: TrackSource) {
        self.send(PlayerCmd::Load(source));
    }
    pub fn play(&self) {
        self.send(PlayerCmd::Play);
    }
    pub fn pause(&self) {
        self.send(PlayerCmd::Pause);
    }
    pub fn toggle(&self) {
        self.send(PlayerCmd::Toggle);
    }
    /// **Not reachable from a view, and kept on purpose** — #229.
    ///
    /// `stop` is gone as a *verb*: D-10 argues it is pause plus a return to the
    /// reference, which is cue, and the bottom row now spends `v` on next. What
    /// stays is this, because stop is not only that. It tears the pipeline down
    /// — clears the outbox, drops the answer to `NeedNext`, cancels draining —
    /// which is the **queue-level** condition #224's O-4 named: the queue not
    /// advancing, which a deck has no concept of. The engine reaches it on its
    /// own at the end of a programme and when a device is lost; this is the door
    /// for when the queue itself is what stops.
    pub fn stop(&self) {
        self.send(PlayerCmd::Stop);
    }

    pub fn cue(&self) {
        self.send(PlayerCmd::Cue);
    }

    pub fn cue_preview(&self) {
        self.send(PlayerCmd::CuePreview);
    }
    pub fn seek(&self, to: SeekTo) {
        self.send(PlayerCmd::Seek(to));
    }
    /// Answer a [`PlayerEvent::NeedNext`]. Ignored at any other time.
    pub fn set_next(&self, next: Option<TrackSource>) {
        self.send(PlayerCmd::SetNext(next));
    }

    /// Events from the decoder. Drain with `try_recv` from a render loop.
    pub fn events(&self) -> &Receiver<PlayerEvent> {
        &self.events
    }

    pub fn state(&self) -> State {
        State::from_u8(self.shared.state.load(Ordering::Relaxed))
    }

    /// Current playback position.
    ///
    /// Derived from the frame counter the callback maintains, not from a timer,
    /// so it cannot drift from what is actually coming out of the speakers.
    /// A seek repositions the counter as part of the flush handshake, so this
    /// never reports a stale position afterwards.
    /// How far into the current track the sound has got — **what you can
    /// hear, not what has been handed over** (#212, I13).
    ///
    /// `position_frames` counts frames written to the device, and those are
    /// not audible yet: they sit in the device's buffer for the output
    /// latency, which the render step publishes from the gap between its
    /// callback and playback instants. Subtracting it is the difference
    /// between a playhead that tracks the music and one that runs visibly
    /// ahead of it.
    ///
    /// Saturating at zero, which is what the first buffer of a track wants:
    /// the sound has not started, so the position is the start rather than a
    /// negative time wrapped into an enormous one.
    ///
    /// **In track time** (#405): at a speed of 1.04 a minute of listening is 62.4 s of the
    /// track, and every reader — a seek, "counts as played", a resume — means the track.
    /// The latency is taken off in device frames first, because that is what it is.
    pub fn position(&self) -> Duration {
        let latency = (self.output_latency().as_secs_f64() * self.device_rate as f64) as u64;
        let heard = self
            .shared
            .position_frames
            .load(Ordering::Relaxed)
            .saturating_sub(latency);
        let frames = self.shared.track_frames(heard);
        Duration::from_secs_f64(frames as f64 / self.device_rate as f64)
    }

    /// Play faster or slower, pitch moving with it — #405. See [`PlayerCmd::Speed`].
    pub fn set_speed(&self, speed: f64) {
        self.send(PlayerCmd::Speed(speed));
    }

    /// The speed the current segment plays at.
    pub fn speed(&self) -> f64 {
        self.shared.segment().speed
    }

    /// How far ahead of the sound the render step is running. Zero until a
    /// stream has published a mapping.
    pub fn output_latency(&self) -> Duration {
        match self.shared.sounding() {
            Some(map) if map.generation == self.shared.generation() => {
                Duration::from_nanos(map.latency_nanos)
            }
            // **A mapping from a previous stream is refused, not reinterpreted**
            // (#212). Its latency belonged to a device that is no longer the
            // one playing, and guessing that it still applies is exactly the
            // silent wrongness the generation exists to prevent.
            _ => Duration::ZERO,
        }
    }

    /// The frame-to-instant mapping the running stream last published, or
    /// `None` if none has or it belongs to a stream that has been replaced.
    pub fn sounding(&self) -> Option<Sounding> {
        self.shared
            .sounding()
            .filter(|map| map.generation == self.shared.generation())
    }

    /// Which stream is running. Bumped once per stream; zero before the first.
    /// The atomics the render step publishes into.
    ///
    /// **Handed out so another thread can read them** — §1's feedback path
    /// needs the control thread to see state, position and the frame-to-instant
    /// mapping without asking the decoder anything. Every field is an atomic
    /// and `Shared` is already `pub`; what this adds is reaching them from a
    /// thread that does not own the handle, which is what makes a `playback`
    /// event possible at all.
    pub fn shared(&self) -> Arc<Shared> {
        Arc::clone(&self.shared)
    }

    pub fn stream_generation(&self) -> u32 {
        self.shared.generation()
    }

    pub fn underruns(&self) -> u32 {
        self.shared.underruns.load(Ordering::Relaxed)
    }

    /// Frames missing at the most recent underrun — how *badly* it starved,
    /// which a bare count cannot tell you.
    pub fn last_short_frames(&self) -> u32 {
        self.shared.last_short_frames.load(Ordering::Relaxed)
    }

    pub fn device_rate(&self) -> u32 {
        self.device_rate
    }

    /// Fader position, where 1.0 is unity. This is the value to show and to
    /// step, not the gain — see [`gain_for`].
    pub fn volume(&self) -> f32 {
        f32::from_bits(self.shared.position.load(Ordering::Relaxed))
    }

    /// Set the fader position, clamped to a sane range.
    ///
    /// The mapping to gain happens here, so the callback only ever multiplies
    /// by a number it was handed. Applied in the callback rather than the
    /// decoder, so a change is audible immediately instead of after the ~1s
    /// already sitting in the ring.
    /// **A band of the strip to this gain**, linear: 0.0 kills it, 1.0 leaves it, 2.0 is
    /// +6 dB — #409. `None` is every band. Read by the render step on its next buffer,
    /// and glided there, so it neither waits for the ring nor clicks.
    pub fn set_band(&self, band: Option<Band>, gain: f32) {
        let gain = gain.clamp(0.0, strip::BAND_MAX).to_bits();
        let shared = &self.shared;
        for (which, slot) in [
            (Band::Low, &shared.eq_low),
            (Band::Mid, &shared.eq_mid),
            (Band::High, &shared.eq_high),
        ] {
            if band.is_none_or(|b| b == which) {
                slot.store(gain, Ordering::Relaxed);
            }
        }
    }

    /// The strip's filter knob: −1 low-pass, 0 none, +1 high-pass — #409.
    pub fn set_filter(&self, knob: f32) {
        self.shared
            .filter
            .store(knob.clamp(-1.0, 1.0).to_bits(), Ordering::Relaxed);
    }

    pub fn set_volume(&self, position: f32) {
        let position = position.clamp(0.0, MAX_POSITION);
        self.shared
            .position
            .store(position.to_bits(), Ordering::Relaxed);
        self.shared
            .volume
            .store(gain_for(position).to_bits(), Ordering::Relaxed);
    }

    /// **Pre-fader listen on the player's channel**, on or off — #412.
    pub fn set_pfl(&self, on: bool) {
        self.shared.pfl.store(on, Ordering::Relaxed);
    }

    pub fn pfl(&self) -> bool {
        self.shared.pfl.load(Ordering::Relaxed)
    }

    /// **Key lock on the player, or off** — #501: its speed then moves without its pitch, as a
    /// deck's does. It stays as set across tracks, as the speed does. Refused in a build
    /// without it.
    pub fn set_keylock(&self, on: bool) -> Result<(), DeckRefused> {
        if on && !deck::KEY_LOCK {
            return Err(DeckRefused::NoKeyLock);
        }
        self.shared.keylock.store(on, Ordering::Relaxed);
        self.send(PlayerCmd::KeyLock(on));
        Ok(())
    }

    /// Whether the player's key is locked.
    pub fn keylock(&self) -> bool {
        self.shared.keylock.load(Ordering::Relaxed)
    }

    /// **The cue mix**, 0.0 all program to 1.0 all cue — #412.
    pub fn set_cue_mix(&self, mix: f32) {
        self.shared
            .cue_mix
            .store(mix.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
    }

    pub fn cue_mix(&self) -> f32 {
        f32::from_bits(self.shared.cue_mix.load(Ordering::Relaxed))
    }

    /// **Whether a synced start waits for the same place in the bar** — #509: on, 1 on 1; off,
    /// the other deck's next beat.
    /// **Sync a deck as a track lands on it** — the `sync_on_load` setting, on by default.
    pub fn set_sync_on_load(&self, on: bool) {
        for d in &self.shared.decks {
            d.sync_on_load.store(on, Ordering::Relaxed);
        }
    }

    /// Whether a track landing on a deck is synced to the other.
    pub fn sync_on_load(&self) -> bool {
        self.shared.decks[0].sync_on_load.load(Ordering::Relaxed)
    }

    pub fn set_sync_bars(&self, on: bool) {
        self.shared.sync_bars.store(on, Ordering::Relaxed);
    }

    pub fn sync_bars(&self) -> bool {
        self.shared.sync_bars.load(Ordering::Relaxed)
    }

    /// **How the buses reach the outputs** — #412. Kept even when this device has too few
    /// outputs for it, which then plays combined: a routing is a choice about the setup, and
    /// a four-output interface plugged in later should find it made. [`Self::outputs`] says
    /// whether it is in effect now.
    pub fn set_routing(&self, to: Routing) {
        self.shared.routing.store(to as u8, Ordering::Relaxed);
    }

    /// **How many outputs this device has**, as the renderer that opened it found.
    pub fn outputs(&self) -> usize {
        self.shared.device_channels.load(Ordering::Relaxed) as usize
    }

    pub fn routing(&self) -> Routing {
        Routing::from_u8(self.shared.routing.load(Ordering::Relaxed))
    }

    /// **Where the beats fall on what is on a deck** — #442, or `None` with nothing loaded or
    /// nothing measured.
    pub fn deck_grid(&self, deck: deck::DeckId) -> Option<deck::Grid> {
        // As the deck counts it (#638): the 1 where a person heard it, if anyone did.
        Some(self.deck(deck).corrected(self.landed(deck)?.grid?))
    }

    /// What is known about the buffer a deck holds now — #495, by its id.
    fn landed(&self, deck: deck::DeckId) -> Option<deck::Landed> {
        let on = self.deck(deck).loaded.load(Ordering::Acquire);
        deck::on_deck(&self.grids.lock().ok()?[deck.index()], on)
    }

    /// Every overview of the buffer a deck holds now — #495, by its id.
    fn glance(&self, deck: deck::DeckId) -> Option<deck::Glance> {
        let on = self.deck(deck).loaded.load(Ordering::Acquire);
        deck::on_deck(&self.overviews.lock().ok()?[deck.index()], on)
    }

    /// **Which recording is on a deck** — #464, or `None` with nothing loaded or a file the
    /// library was not asked about.
    pub fn deck_recording(&self, deck: deck::DeckId) -> Option<deck::Recording> {
        self.landed(deck)?.recording
    }

    /// **The overview of what is on a deck** — #426, or `None` with nothing loaded yet.
    pub fn deck_overview(&self, deck: deck::DeckId) -> Option<deck::Overview> {
        self.glance(deck).map(|(whole, _, _)| whole)
    }

    /// **The detail of what is on a deck** — #468: a peak each fiftieth of a second, for the
    /// view that scrolls it past a playhead.
    pub fn deck_detail(&self, deck: deck::DeckId) -> Option<deck::Overview> {
        self.glance(deck).map(|(_, detail, _)| detail)
    }

    /// **The peaks of a window of what is on a deck, at a width** — #545, for the deck editor's
    /// zoom: `width` peaks across `from` to `to` seconds, each the loudest of the fine overview's
    /// bins under it, or the nearest bin where the window is finer than they are. Silence before
    /// the top and past the end. Off the render step: the fine overview is the loader's, kept by
    /// the buffer's id as the others are.
    pub fn deck_peaks(
        &self,
        deck: deck::DeckId,
        from: f64,
        to: f64,
        width: usize,
    ) -> Option<deck::Overview> {
        let (_, _, fine) = self.glance(deck)?;
        Some(window_peaks(&fine, deck::FINE_PER_SECOND, from, to, width))
    }

    /// **Every meter since the last read, and a fresh window** — #426. One reader: the
    /// control thread in an engine, the view in a player that is its own.
    pub fn take_meters(&self) -> meter::Meters {
        self.shared.meters.take()
    }

    /// **Every knob, as the engine has it** — #419. The tempo target is the control
    /// thread's and this side never sees it, so it reads `None` here.
    pub fn mixing(&self) -> mixing::Mixing {
        let shared = &self.shared;
        let band = |slot: &AtomicU32| f32::from_bits(slot.load(Ordering::Relaxed));
        let secs = |d: Option<Duration>| d.map(|d| d.as_secs_f64());
        mixing::Mixing {
            speed: self.speed(),
            tempo: None,
            eq: mixing::Eq {
                low: band(&shared.eq_low),
                mid: band(&shared.eq_mid),
                high: band(&shared.eq_high),
            },
            filter: band(&shared.filter),
            pfl: self.pfl(),
            keylock: self.keylock(),
            cue_mix: self.cue_mix(),
            sync_bars: self.sync_bars(),
            sync_on_load: self.sync_on_load(),
            routing: self.routing(),
            outputs: self.outputs(),
            recording: self.recording(),
            decks: deck::DeckId::ALL.map(|d| mixing::Deck {
                playing: self.deck_playing(d),
                at: self.deck_seconds(d),
                length: secs(self.deck_duration(d)),
                rate: self.deck_rate(d),
                fader: self.deck_fader(d),
                pfl: self.deck_pfl(d),
                grid: self.deck_grid(d),
                sync: self.deck_sync(d),
                keylock: self.deck_keylock(d),
                armed: self.deck_armed(d),
                landing: self.deck_landing(d),
                recording: self.deck_recording(d),
                marks: self.deck_marks(d),
                trim: self.deck_trim(d),
                eq: mixing::Eq {
                    low: band(&self.deck(d).eq_low),
                    mid: band(&self.deck(d).eq_mid),
                    high: band(&self.deck(d).eq_high),
                },
                filter: band(&self.deck(d).filter),
                ghost: self.deck(d).ghost_seconds(),
                phrase: self.deck(d).phrase(),
                phrase_starts: self.deck(d).phrase_starts(),
                downbeat: self.deck(d).downbeat(),
                looped: self.deck(d).looped().map(|(from, to, on)| {
                    let rate = f64::from(self.deck(d).source_rate.load(Ordering::Relaxed).max(1));
                    mixing::Loop {
                        from: from / rate,
                        to: to / rate,
                        on,
                    }
                }),
                held: self.deck(d).held.load(Ordering::Relaxed),
                rehearsing: self.deck(d).rehearsing.load(Ordering::Relaxed),
                ghost_eq: mixing::Eq {
                    low: band(&self.deck(d).ghost_eq_low),
                    mid: band(&self.deck(d).ghost_eq_mid),
                    high: band(&self.deck(d).ghost_eq_high),
                },
                ghost_filter: band(&self.deck(d).ghost_filter),
                ghost_loop: self
                    .deck(d)
                    .ghost_place()
                    .and_then(|_| self.deck(d).ghost_loop.read())
                    .map(|(from, to, on)| {
                        let rate =
                            f64::from(self.deck(d).source_rate.load(Ordering::Relaxed).max(1));
                        mixing::Loop {
                            from: from / rate,
                            to: to / rate,
                            on,
                        }
                    }),
                cue: {
                    let deck = self.deck(d);
                    let rate = f64::from(deck.source_rate.load(Ordering::Relaxed).max(1));
                    f64::from_bits(deck.cue.load(Ordering::Relaxed)) / rate
                },
                ghost_playing: self.deck(d).ghost_seconds().is_some()
                    && self.deck(d).ghost_playing.load(Ordering::Relaxed),
            }),
            mode: self.mode(),
            focus: self.focus(),
            links: mixing::Links::of_bits(self.shared.links.load(Ordering::Relaxed)),
        }
    }

    /// What a departed output does to playback from now on — #318.
    pub fn set_on_device_gone(&self, to: OnDeviceGone) {
        self.shared
            .pause_when_gone
            .store(to == OnDeviceGone::Pause, Ordering::Relaxed);
    }

    /// What a departed output does to playback now.
    pub fn on_device_gone(&self) -> OnDeviceGone {
        if self.shared.pause_when_gone.load(Ordering::Relaxed) {
            OnDeviceGone::Pause
        } else {
            OnDeviceGone::Continue
        }
    }
}

impl Drop for PlayerHandle {
    fn drop(&mut self) {
        let _ = self.cmds.send(PlayerCmd::Shutdown);
        if let Some(handle) = self.decoder.take() {
            let _ = handle.join();
        }
        // Disconnecting the recorder finishes a recording still going, so quitting keeps it.
        drop(self.record.take());
        if let Some(handle) = self.recorder.take() {
            let _ = handle.join();
        }
        // The decks' buffers are the loader's to free, and it frees what it holds as it ends.
        drop(self.deck_loads.take());
        if let Some(handle) = self.loader.take() {
            let _ = handle.join();
        }
    }
}
/// **Cue means two things and the state picks** — #229, D-14.
///
/// Running returns to the reference; not running marks one. The point of
/// asserting it as a table is that the two are exhaustive over the states
/// that can reach it, so a fourth behaviour cannot appear without this
/// changing.
#[test]
fn cue_returns_while_running_and_marks_while_not() {
    assert_eq!(cued(State::Playing, true), Cueing::ReturnAndPause);
    assert_eq!(cued(State::Paused, true), Cueing::MarkHere);
    assert_eq!(cued(State::Stopped, true), Cueing::MarkHere);
}

/// **A target tempo, across octaves, inside the range** — #407.
#[test]
fn a_track_is_brought_to_the_target_or_left_as_cut() {
    let near = |got: f64, want: f64| (got - want).abs() < 1e-9;
    assert!(near(speed_for(128.0, Some(125.0)), 128.0 / 125.0));
    assert!(
        near(speed_for(128.0, Some(127.96)), 128.0 / 127.96),
        "the hundredth matters"
    );
    assert!(
        near(speed_for(128.0, Some(64.0)), 1.0),
        "double time is the same tempo"
    );
    assert!(near(speed_for(85.0, Some(170.0)), 1.0), "and so is half");
    assert!(
        near(speed_for(128.0, Some(66.0)), 128.0 / 132.0),
        "an octave up, then matched"
    );
    // Out of reach in every octave, or nothing known: as cut, not clamped.
    assert!(
        near(speed_for(128.0, Some(95.0)), 1.0),
        "95 is 35% from 128 and 33% from 64"
    );
    assert!(near(speed_for(128.0, None), 1.0));
    assert!(near(speed_for(128.0, Some(0.0)), 1.0));
    // The instrument: a reachable one is not left alone, so `1.0` above is a decision.
    assert!(!near(speed_for(128.0, Some(120.0)), 1.0));
}

/// **Past the threshold prev restarts; under it, it goes back** — #391.
///
/// Either side of the line and on it, because `>=` against `>` is the off-by-one a
/// threshold invites, and a person at exactly three seconds has heard three seconds.
#[test]
fn prev_restarts_past_the_threshold_and_goes_back_under_it() {
    let three = PREV_RESTARTS_AFTER;
    let ms = Duration::from_millis;
    assert_eq!(backed(true, ms(2_999), three), Backing::Previous);
    assert_eq!(backed(true, ms(3_000), three), Backing::Restart);
    assert_eq!(backed(true, ms(90_000), three), Backing::Restart);
    assert_eq!(backed(true, Duration::ZERO, three), Backing::Previous);
}

/// **Nothing loaded, or a threshold of zero, always goes back** — #391.
///
/// Zero is the setting that asks for cmus's `prev`; unloaded has no top to return to. Each
/// is asked at a position that *would* restart, so the case is decided by the thing named
/// rather than by the position.
#[test]
fn prev_goes_back_with_nothing_loaded_or_a_zero_threshold() {
    let deep = Duration::from_secs(90);
    assert_eq!(
        backed(true, deep, PREV_RESTARTS_AFTER),
        Backing::Restart,
        "the position used below would not restart anyway, so it decides nothing"
    );
    assert_eq!(backed(false, deep, PREV_RESTARTS_AFTER), Backing::Previous);
    assert_eq!(backed(true, deep, Duration::ZERO), Backing::Previous);
}

/// **With nothing loaded, cue does nothing at all** — #229.
///
/// There is no playhead to mark and nowhere to return to. Checked over
/// every state rather than one, because "not loaded" has to win against all
/// of them — a `cued` that read the state first would still pass a single
/// case.
///
/// The count is the instrument: an empty `State::ALL` would satisfy a
/// for-loop of assertions without executing one.
#[test]
fn cue_does_nothing_with_nothing_loaded() {
    let states = [State::Stopped, State::Playing, State::Paused];
    assert!(states.len() >= 3, "not every state was tried");
    for state in states {
        assert_eq!(
            cued(state, false),
            Cueing::Nothing,
            "cue acted from {state:?} with nothing loaded"
        );
    }
}

/// **Marking is idempotent where it matters** — #229.
///
/// Cue twice from paused and the second press marks the same frame, because
/// the playhead has not moved. That is what makes "return, then press again"
/// safe on a CDJ, and it falls out of the rule rather than needing a guard —
/// so this is the assertion that the rule *keeps* falling out that way.
#[test]
fn cue_from_paused_is_the_same_answer_twice() {
    assert_eq!(cued(State::Paused, true), cued(State::Paused, true));
    assert_eq!(cued(State::Paused, true), Cueing::MarkHere);
}

/// **Where a jog of `by` beats from `at` seconds lands** (#477), as a beat of `grid`: on the
/// grid, so a deck cued by jogging is on a beat and its playhead can sit on the 1. Off the
/// grid, the first step is to the beat it is moving towards; on it, a step is a beat. A
/// whole number of bars steps by bars, onto the bars' own lines — the downbeats.
/// **Where a ghost starts** — #514: **32 bars before the last downbeat**, which is where an
/// outro begins, or a minute before the end with no grid; never before the top. The mix out is
/// what a ghost is for, and the end of a track is where that is.
pub fn ghost_home(grid: Option<&deck::Grid>, length: f64) -> f64 {
    const BARS: f64 = 32.0;
    let at = match grid {
        Some(grid) => {
            let phase = f64::from(grid.bar_phase);
            // The last beat in the track, then back to the bar it opens or is in.
            let last = grid.beats_at(length).floor();
            let downbeat = phase + ((last - phase) / 4.0).floor() * 4.0;
            grid.beat_seconds(downbeat - BARS * 4.0)
        }
        None => length - 60.0,
    };
    at.max(0.0)
}

/// **A target's jumplist** — #520, `deck-navigation.md` §5: where it was before each jump, the
/// newest last, fifty at most, as vim keeps. `walk` is how far `C-o` has gone back.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Jumps {
    list: Vec<f64>,
    walk: usize,
}

impl Jumps {
    const MOST: usize = 50;

    /// **Remember a place jumped from**; a new jump starts the walk back again from the newest.
    /// **The same place twice running is kept once**, as vim keeps a line: a `]'` with no hot
    /// cue past it jumps nowhere, and `C-o` should not step through it again and again.
    pub fn push(&mut self, at: f64) {
        self.walk = self.list.len();
        if self
            .list
            .last()
            .is_some_and(|last| (last - at).abs() < 1e-3)
        {
            return;
        }
        self.list.push(at);
        if self.list.len() > Self::MOST {
            self.list.remove(0);
        }
        self.walk = self.list.len();
    }

    /// **`''`**: the place jumped from last, which becomes `here` — so `''` again returns.
    pub fn back(&mut self, here: f64) -> Option<f64> {
        let last = self.list.last_mut()?;
        let to = *last;
        *last = here;
        self.walk = self.list.len();
        Some(to)
    }

    /// **`C-o`**: one older than the last `C-o` reached, or the newest to begin with.
    pub fn older(&mut self) -> Option<f64> {
        self.walk = self.walk.checked_sub(1)?;
        self.list.get(self.walk).copied()
    }
}

/// **Whether an operation is a jump** (#520), as vim counts them: a phrase or more, a bar
/// address that is not the bar's own ends, a hot cue — not a beat or a bar, and not `0` or `$`.
/// **Whether `op` moves a deck's playhead** — #577: what can take it out of a loop.
fn is_motion(op: &crate::instruction::DeckOp) -> bool {
    use crate::instruction::DeckOp;
    matches!(op, DeckOp::Jump(_))
}

fn is_jump(op: &crate::instruction::DeckOp) -> bool {
    use crate::instruction::{Address, DeckOp, Jump, To, Unit};
    match op {
        DeckOp::Jump(Jump {
            to: To::By(Unit::Phrase, _) | To::Mark(_),
            ..
        }) => true,
        DeckOp::Jump(Jump {
            to: To::Address(address),
            ..
        }) => !matches!(address, Address::BarStart | Address::BarEnd),
        _ => false,
    }
}

/// **`width` peaks across `from` to `to` seconds of `peaks`**, `per_second` of them a second —
/// #545. Each is the loudest bin under its stretch, or the bin it falls in where a stretch is
/// narrower than a bin; nothing outside the track.
pub fn window_peaks(
    peaks: &[u8],
    per_second: usize,
    from: f64,
    to: f64,
    width: usize,
) -> deck::Overview {
    let bin = |t: f64| t * per_second as f64;
    let span = (to - from).max(0.0) / width.max(1) as f64;
    (0..width)
        .map(|x| {
            let (a, b) = (
                bin(from + x as f64 * span),
                bin(from + (x + 1) as f64 * span),
            );
            let first = a.floor();
            let last = (b.ceil() as i64 - 1).max(first as i64);
            (first as i64..=last)
                .filter(|i| *i >= 0 && (*i as usize) < peaks.len())
                .map(|i| peaks[i as usize])
                .max()
                .unwrap_or(0)
        })
        .collect()
}

/// **`n` bars from the bar `at` is in** — #575, `loops.md` L-5: from that bar's downbeat,
/// counted from the grid's first downbeat as the bars are; a bar of four seconds with no grid.
/// A fraction of a bar is a fraction of its beats. Kept inside the track.
fn loop_of_bars(grid: Option<&deck::Grid>, at: f64, n: f64, length: f64) -> (f64, f64) {
    let n = n.max(1.0 / 128.0);
    let (from, to) = match grid {
        Some(grid) => {
            let phase = f64::from(grid.bar_phase);
            let bar = ((grid.beats_at(at) - phase) / 4.0 + 1e-9).floor();
            let first = bar * 4.0 + phase;
            let beat = |b: f64| grid.beat(0) + b * grid.period();
            (beat(first), beat(first + 4.0 * n))
        }
        None => {
            let from = (at / 4.0 + 1e-9).floor() * 4.0;
            (from, from + 4.0 * n)
        }
    };
    let end = if length > 0.0 { length } else { f64::INFINITY };
    (from.max(0.0), to.min(end))
}

/// **A loop's ends on the grid** — #574, `loops.md` L-3: each end to its nearest beat, the
/// pair the right way round, at least a beat long, and inside the track. With no grid a beat
/// is a second, as the motions take it.
fn loop_on_grid(grid: Option<&deck::Grid>, from: f64, to: f64, length: f64) -> (f64, f64) {
    let (from, to) = (from.min(to), from.max(to));
    let (a, b, beat) = match grid {
        Some(grid) => {
            let at = |t: f64| grid.beat(grid.beats_at(t).round() as i64);
            (at(from), at(to), grid.period())
        }
        None => (from.round(), to.round(), 1.0),
    };
    let to = if b - a < beat * 0.5 { a + beat } else { b };
    let end = if length > 0.0 { length } else { f64::INFINITY };
    (a.clamp(0.0, end), to.min(end))
}

/// **Where `steps` of `unit` beats from beat `here` lands, on the grid** — #518, the jog's rule
/// for any unit: boundaries every `unit` beats from `phase`; forward goes to the next one and
/// on, back counts the boundary at or before `here` as the first step. A hair either side of a
/// boundary is on it, as a playhead set from a beat's seconds comes back a rounding off.
fn land_on(here: f64, unit: f64, phase: f64, steps: f64) -> f64 {
    const ON: f64 = 1e-6;
    let at = (here - phase) / unit;
    let to = if steps > 0.0 {
        (at + ON).floor() + steps
    } else {
        (at - ON).ceil() + steps
    };
    to * unit + phase
}

fn jog_to(grid: &deck::Grid, at: f64, by: f64) -> f64 {
    // **A whole number of bars lands on a bar**, a 1; anything else on a beat (#477).
    let bars = by.abs() >= 4.0 && (by / 4.0).fract() == 0.0;
    if bars {
        land_on(grid.beats_at(at), 4.0, f64::from(grid.bar_phase), by / 4.0)
    } else {
        land_on(grid.beats_at(at), 1.0, 0.0, by)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    /// **A callback's cost is its time over its buffer's** — #486. 512 frames at 48 kHz last
    /// 10,666,666 ns, worked out here; two callbacks of 2 ms and one of 12 ms are 16 ms over
    /// 32 ms of buffers, and the 12 ms one ran late. Read back from the atomics themselves.
    #[test]
    fn a_callbacks_cost_is_its_time_over_its_buffers() {
        let shared = Shared::new();
        let budget = 512u64 * 1_000_000_000 / 48_000;
        assert_eq!(budget, 10_666_666);
        shared.account(2_000_000, 512, 48_000);
        shared.account(2_000_000, 512, 48_000);
        assert_eq!(
            shared.late.load(Ordering::Relaxed),
            0,
            "nothing was late yet"
        );
        shared.account(12_000_000, 512, 48_000);
        assert_eq!(shared.busy_nanos.load(Ordering::Relaxed), 16_000_000);
        assert_eq!(shared.budget_nanos.load(Ordering::Relaxed), 3 * budget);
        assert_eq!(shared.late.load(Ordering::Relaxed), 1, "the 12 ms callback");
    }

    /// **The CPU figure moves twice a second, and says the same in between** — #486. A
    /// headless engine's own callbacks give a figure between nothing and the deadline; a
    /// second of callback time put in by hand does not show until [`LOAD_EVERY`] has passed,
    /// and then it does — so the hold is the reason it did not, and not a figure that never
    /// moves.
    #[test]
    fn the_cpu_figure_moves_twice_a_second() {
        let player = PlayerHandle::headless(PlayerConfig::default(), null::Pace::RealTime).unwrap();
        let first = player.cpu_load();
        std::thread::sleep(LOAD_EVERY + Duration::from_millis(100));
        let measured = player.cpu_load();
        assert!(
            measured.cpu > 0.0 && measured.cpu < 100.0,
            "a headless engine idling costs {}% of its deadline",
            measured.cpu
        );
        assert_ne!(first, measured, "the figure never moved");
        player.shared.account(1_000_000_000, 512, 48_000);
        assert_eq!(
            player.cpu_load(),
            measured,
            "it moved before its half second"
        );
        std::thread::sleep(LOAD_EVERY + Duration::from_millis(100));
        let after = player.cpu_load();
        assert!(
            after.cpu > 100.0,
            "a second of work in half a second reads {}%",
            after.cpu
        );
        assert!(after.late >= 1, "the long callback was not counted late");
    }

    /// **Key lock is a deck's, said, and on by default** — #482; and a build without it
    /// refuses it rather than saying it is on. Asked of the handle, read back from what
    /// the engine says of its decks.
    #[test]
    fn key_lock_is_a_decks_and_says_so() {
        use crate::instruction::{DeckOp, Switch};
        use deck::DeckId;
        let player = PlayerHandle::headless(PlayerConfig::default(), null::Pace::RealTime).unwrap();
        let a = DeckId::A;
        // **On by default** (the author's, 2026-12-06), where the build has it.
        let both = || {
            (
                player.mixing().decks[0].keylock,
                player.mixing().decks[1].keylock,
            )
        };
        assert_eq!(
            both(),
            (deck::KEY_LOCK, deck::KEY_LOCK),
            "not on by default"
        );
        let asked = player.deck_do(a, DeckOp::KeyLock(Switch::Flip));
        if deck::KEY_LOCK {
            assert_eq!(asked, Ok(()));
            assert_eq!(both(), (false, true), "a's flip is not a's alone");
            player.deck_do(a, DeckOp::KeyLock(Switch::On)).unwrap();
            assert!(player.mixing().decks[0].keylock, "on is not on");
        } else {
            assert_eq!(asked, Err(DeckRefused::NoKeyLock));
            assert!(!player.mixing().decks[0].keylock);
        }
    }

    /// **A jog lands on the grid** — #477: by a beat, onto beats; by a bar, onto the bar's
    /// downbeat. A 120 grid whose first beat is at 0.1 s and whose bars open on beat 1, so
    /// beat n is at 0.1 + n/2 s and the downbeats are beats 1, 5, 9 — worked by hand here.
    /// From two-tenths past beat 2 a beat on is beat 3, not 3.3; from beat 3 itself it is
    /// beat 4. A bar on from there is beat 5, the next 1, and back into the lead-in is
    /// below zero.
    #[test]
    fn a_jog_lands_on_the_grid() {
        let grid = deck::Grid {
            bpm_milli: 120_000,
            first_beat_us: 100_000,
            bar_phase: 1,
            analyser: 1,
        };
        let at = |beat: f64| 0.1 + beat * 0.5;
        let cases = [
            (at(2.3), 1.0, 3.0, "a beat on, off the grid"),
            (at(2.3), -1.0, 2.0, "a beat back, off the grid"),
            (at(3.0), 1.0, 4.0, "a beat on, on it"),
            (at(3.0), -1.0, 2.0, "a beat back, on it"),
            (at(2.3), 4.0, 5.0, "a bar on, onto the 1"),
            (at(2.3), -4.0, 1.0, "a bar back, onto the 1"),
            (at(5.0), 8.0, 13.0, "two bars on from a 1"),
            (at(0.0), -2.0, -2.0, "back into the lead-in"),
        ];
        for (from, by, want, what) in cases {
            let got = jog_to(&grid, from, by);
            assert!((got - want).abs() < 1e-9, "{what}: beat {got}, not {want}");
        }
    }

    /// **Play and Pause are idempotent, from every state** — #225, acceptance criterion 3.
    ///
    /// Over every initial state and both load conditions, because the argument for carrying
    /// three verbs rather than one is exactly that two of them are no-ops when the stream is
    /// already where they would put it. A held key without the kitty keyboard protocol arrives
    /// as repeated presses; `Play` twice must be one change, where a toggle would flutter.
    #[test]
    fn play_and_pause_are_idempotent_from_every_state() {
        use super::{State, Verb, transported};

        let states = [State::Stopped, State::Playing, State::Paused];
        let mut moved = 0;
        for loaded in [false, true] {
            for start in states {
                for verb in [Verb::Play, Verb::Pause] {
                    let once = transported(start, verb, loaded);
                    let twice = transported(once, verb, loaded);
                    assert_eq!(
                        once, twice,
                        "{verb:?} from {start:?} (loaded {loaded}) moved again on the second"
                    );
                    moved += usize::from(once != start);
                }
            }
        }
        // **The instrument.** A `transported` that returned its input would satisfy every
        // assertion above, and idempotence would be proven of a function that does nothing.
        assert!(
            moved >= 2,
            "{moved} of the twelve cases changed anything, so this proves nothing"
        );
    }

    /// **Toggle twice is one change** — #225, acceptance criterion 4, the D-8 regression.
    ///
    /// The race the sender-resolved toggle had: two presses arriving faster than the snapshot
    /// refresh both read `paused`, both decide "so play", and the second undoes nothing. Here
    /// the engine resolves it, so the second press sees the first one's result.
    #[test]
    fn toggle_twice_returns_to_where_it_started() {
        use super::{State, Verb, transported};

        for start in [State::Playing, State::Paused] {
            let once = transported(start, Verb::Toggle, true);
            assert_ne!(once, start, "toggle from {start:?} changed nothing");
            assert_eq!(
                transported(once, Verb::Toggle, true),
                start,
                "toggling twice from {start:?} did not come back"
            );
        }
    }

    /// **Nothing starts without a track**, which is what makes `Play` safe to send at anything.
    #[test]
    fn play_does_nothing_with_nothing_loaded() {
        use super::{State, Verb, transported};

        for start in [State::Stopped, State::Paused] {
            assert_eq!(transported(start, Verb::Play, false), start);
        }
        // And with one, it starts — or the assertion above is about a function that never
        // starts anything.
        assert_eq!(
            transported(State::Paused, Verb::Play, true),
            State::Playing,
            "a loaded track did not start"
        );
    }

    use super::*;

    /// A real WAV, so there is audio to decode rather than a stub to mock. Shared with the
    /// control thread's tests, which need a track to play.
    pub(crate) fn wav(path: &std::path::Path, frames: usize) {
        use std::io::Write;
        let bytes = 4 * frames;
        // Buffered, or a track of any length takes seconds to write a sample at a time.
        let mut f = std::io::BufWriter::new(std::fs::File::create(path).unwrap());
        f.write_all(b"RIFF").unwrap();
        f.write_all(&((36 + bytes) as u32).to_le_bytes()).unwrap();
        f.write_all(b"WAVEfmt ").unwrap();
        f.write_all(&16u32.to_le_bytes()).unwrap();
        f.write_all(&1u16.to_le_bytes()).unwrap();
        f.write_all(&2u16.to_le_bytes()).unwrap();
        f.write_all(&48_000u32.to_le_bytes()).unwrap();
        f.write_all(&192_000u32.to_le_bytes()).unwrap();
        f.write_all(&4u16.to_le_bytes()).unwrap();
        f.write_all(&16u16.to_le_bytes()).unwrap();
        f.write_all(b"data").unwrap();
        f.write_all(&(bytes as u32).to_le_bytes()).unwrap();
        for n in 0..frames {
            let v = ((n as f32 * 0.01).sin() * 8000.0) as i16;
            f.write_all(&v.to_le_bytes()).unwrap();
            f.write_all(&v.to_le_bytes()).unwrap();
        }
        f.flush().unwrap();
    }

    /// **A deck's new track is never shown with the last one's waveform or grid** — #495. A two
    /// second track at 128 is on deck b; a three second one at 100 is loaded over it, and the
    /// deck is asked, as fast as it will answer, until the loader says it landed. Whenever the
    /// mixing says three seconds, the detail must be three seconds' worth and the grid the new
    /// one. The instrument is the news: some of those asks must come before it, or the window
    /// the race lived in was never looked at.
    #[test]
    fn a_decks_new_track_comes_with_its_own_waveform() {
        use deck::{DeckId, DeckNews, Grid};
        let dir = std::env::temp_dir().join(format!("gmuse-landing-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (short, long) = (dir.join("two.wav"), dir.join("three.wav"));
        wav(&short, 48_000 * 2);
        wav(&long, 48_000 * 3);
        let grid = |bpm: u32| Grid {
            bpm_milli: bpm * 1000,
            first_beat_us: 0,
            bar_phase: 0,
            analyser: 1,
        };
        let player = PlayerHandle::headless(PlayerConfig::default(), null::Pace::RealTime).unwrap();
        let load = |path: &std::path::Path, bpm: u32| {
            player
                .load_deck(
                    DeckId::B,
                    path.to_path_buf(),
                    deck::Known {
                        grid: Some(grid(bpm)),
                        ..Default::default()
                    },
                    true,
                )
                .unwrap();
        };
        let landed = |player: &PlayerHandle| {
            matches!(
                player.events().try_recv(),
                Ok(PlayerEvent::Deck {
                    deck: DeckId::B,
                    news: DeckNews::Loaded { .. },
                })
            )
        };
        load(&short, 128);
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !landed(&player) {
            assert!(
                std::time::Instant::now() < deadline,
                "the first never landed"
            );
            std::thread::sleep(Duration::from_millis(1));
        }

        load(&long, 100);
        let mut early = 0;
        loop {
            assert!(
                std::time::Instant::now() < deadline,
                "the second never landed"
            );
            if landed(&player) {
                break;
            }
            if player.mixing().decks[1]
                .length
                .is_some_and(|l| (l - 3.0).abs() < 1e-6)
            {
                early += 1;
                let detail = player.deck_detail(DeckId::B).map(|d| d.len());
                assert_eq!(
                    detail,
                    Some(3 * deck::DETAIL_PER_SECOND),
                    "three seconds on the deck, and the detail of another"
                );
                assert_eq!(player.deck_grid(DeckId::B), Some(grid(100)));
            }
        }
        assert!(early > 0, "the deck was never asked before the news");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// **A deck says it is loaded when it has the track, and plays it** — #416. The news
    /// comes from the loader once the render step holds the buffer; the length it gives is
    /// checked against the frames written into the file, and the playhead must then move
    /// once the deck plays. A second load while it plays is refused, and forced it is taken.
    #[test]
    fn a_deck_says_it_is_loaded_when_it_has_the_track() {
        use deck::{DeckId, DeckNews};
        let dir = std::env::temp_dir().join(format!("gmuse-deck-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let track = dir.join("sine.wav");
        wav(&track, 48_000 * 2);
        let player = PlayerHandle::headless(PlayerConfig::default(), null::Pace::RealTime).unwrap();
        assert!(!player.deck_loaded(DeckId::B));

        let loaded = |player: &PlayerHandle| -> Duration {
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            loop {
                assert!(
                    std::time::Instant::now() < deadline,
                    "the deck never said it loaded"
                );
                match player.events().recv_timeout(Duration::from_millis(100)) {
                    Ok(PlayerEvent::Deck {
                        deck: DeckId::B,
                        news: DeckNews::Loaded { duration, .. },
                    }) => {
                        break duration;
                    }
                    Ok(PlayerEvent::Deck {
                        news: DeckNews::Failed { why, .. },
                        ..
                    }) => panic!("{why}"),
                    _ => {}
                }
            }
        };
        assert_eq!(
            player.deck_overview(DeckId::B),
            None,
            "an overview of nothing"
        );
        // **With its grid** (#442), which the deck holds once the track lands.
        let grid = deck::Grid {
            bpm_milli: 128_000,
            first_beat_us: 250_000,
            bar_phase: 1,
            analyser: 1,
        };
        player
            .load_deck(
                DeckId::B,
                track.clone(),
                deck::Known {
                    grid: Some(grid),
                    recording: Some(gmuse_ids::id::Id::derived(b"on deck b")),
                    ..Default::default()
                },
                false,
            )
            .unwrap();
        assert_eq!(loaded(&player), Duration::from_secs(2));
        assert_eq!(player.deck_grid(DeckId::B), Some(grid));
        // **And which recording it is** (#464), on deck b and in the mixing, and not on a.
        let named = Some(gmuse_ids::id::Id::derived(b"on deck b"));
        assert_eq!(player.deck_recording(DeckId::B), named);
        assert_eq!(player.mixing().decks[1].recording, named);
        assert_eq!(player.deck_recording(DeckId::A), None);
        assert_eq!(
            player.mixing().decks[1].grid,
            Some(grid),
            "the mixing does not say it"
        );
        assert_eq!(
            player.deck_grid(DeckId::A),
            None,
            "deck a has deck b's grid"
        );
        // **And its detail** (#468): a peak each fiftieth of a second of its two seconds.
        let detail = player.deck_detail(DeckId::B).expect("no detail kept");
        assert_eq!(detail.len(), 2 * deck::DETAIL_PER_SECOND);
        assert_eq!(
            player.deck_detail(DeckId::A),
            None,
            "deck a has deck b's detail"
        );
        // **And its overview is kept for asking** (#426): on deck b, and only deck b.
        let glance = player.deck_overview(DeckId::B).expect("no overview kept");
        assert_eq!(glance.len(), deck::OVERVIEW_BINS);
        assert!(
            glance.iter().any(|b| *b > 0),
            "an overview of a tone is silent"
        );
        assert_eq!(
            player.deck_overview(DeckId::A),
            None,
            "deck a has deck b's overview"
        );
        assert!(
            player.deck_loaded(DeckId::B),
            "said loaded with nothing on the deck"
        );
        assert_eq!(
            player.deck_duration(DeckId::B),
            Some(Duration::from_secs(2))
        );
        assert!(
            !player.deck_loaded(DeckId::A),
            "the load went to both decks"
        );

        player.deck_play(DeckId::B, true);
        std::thread::sleep(Duration::from_millis(300));
        let at = player.deck_position(DeckId::B).unwrap();
        assert!(
            at > Duration::from_millis(100),
            "the deck did not play: {at:?}"
        );

        assert_eq!(
            player.load_deck(DeckId::B, track.clone(), deck::Known::default(), false),
            Err(DeckPlaying(DeckId::B))
        );
        player
            .load_deck(DeckId::B, track.clone(), deck::Known::default(), true)
            .unwrap();
        loaded(&player);
        assert_eq!(
            player.deck_grid(DeckId::B),
            None,
            "an unmeasured track kept the last one's grid"
        );
        assert_eq!(
            player.deck_recording(DeckId::B),
            None,
            "a file the library was not asked about kept the last one's name"
        );
        assert!(
            !player.deck_playing(DeckId::B),
            "a forced load arrives paused"
        );
        assert!(
            player.deck_position(DeckId::B).unwrap() < at,
            "a load starts at the top"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// **A window's peaks are the loudest under each pixel, or the nearest bin** — #545. Ten
    /// bins a second, rising 0, 10, 20 …: two pixels across a second take the louder of each
    /// half (40 and 90); a window finer than a bin repeats the bin it falls in; before the top
    /// and past the end is silence.
    #[test]
    fn a_windows_peaks_are_the_loudest_under_each_pixel() {
        let peaks: Vec<u8> = (0..30).map(|i| i * 10).collect();
        assert_eq!(&*window_peaks(&peaks, 10, 0.0, 1.0, 2), &[40, 90]);
        assert_eq!(&*window_peaks(&peaks, 10, 1.0, 1.05, 2), &[100, 100]);
        assert_eq!(
            &*window_peaks(&peaks, 10, -1.0, 0.0, 2),
            &[0, 0],
            "before the top"
        );
        assert_eq!(
            &*window_peaks(&peaks, 10, 3.0, 4.0, 2),
            &[0, 0],
            "past the end"
        );
        assert_eq!(window_peaks(&peaks, 10, 0.0, 3.0, 700).len(), 700);
    }

    /// **A loop is halved, doubled and moved, and a motion stays in it or leaves it** — #577,
    /// `loops.md` §3. At 120 a bar is two seconds; a paused deck at 7.3 s looping 4 s to 8 s:
    /// halved, 4 to 6, and the deck past the new out comes round to 5.3 s; doubled, 4 to 8 again;
    /// moved on, 8 to 12, the deck at 9.3 s. Two bars on from 9.3 s lands on 12 s, the out, and
    /// wraps to the in at 8 s, the loop still on; a phrase on leaves it, off and kept.
    #[test]
    fn a_loop_is_halved_doubled_and_moved_and_a_motion_stays_in_it_or_leaves_it() {
        use crate::instruction::{DeckOp, LoopOp, Unit};
        use deck::{DeckId, DeckNews, Grid, Known};
        let dir = std::env::temp_dir().join(format!("gmuse-change-loop-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let track = dir.join("sine.wav");
        wav(&track, 48_000 * 40);
        let player = PlayerHandle::headless(PlayerConfig::default(), null::Pace::RealTime).unwrap();
        let a = DeckId::A;
        player
            .load_deck(
                a,
                track.clone(),
                Known {
                    grid: Some(Grid {
                        bpm_milli: 120_000,
                        first_beat_us: 0,
                        bar_phase: 0,
                        analyser: 1,
                    }),
                    ..Default::default()
                },
                true,
            )
            .unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        loop {
            assert!(std::time::Instant::now() < deadline, "never loaded");
            if let Ok(PlayerEvent::Deck {
                news: DeckNews::Loaded { .. },
                ..
            }) = player.events().recv_timeout(Duration::from_millis(100))
            {
                break;
            }
        }
        let said = || {
            player.mixing().decks[0]
                .looped
                .map(|l| (l.from, l.to, l.on))
        };
        let place = || player.deck(a).place().unwrap();
        let close = |got: f64, want: f64, what: &str| {
            assert!((got - want).abs() < 1e-6, "{what}: {got}, not {want}")
        };
        let lp = |op| player.deck_do(a, DeckOp::Loop(op)).unwrap();
        lp(LoopOp::Range(4.0, 8.0));
        player
            .deck_do(
                a,
                DeckOp::jump(crate::instruction::To::Time(SeekTo::Absolute(
                    Duration::from_secs_f64(7.3),
                ))),
            )
            .unwrap();
        close(place(), 7.3, "the fixture's seek");

        lp(LoopOp::Half);
        assert_eq!(said(), Some((4.0, 6.0, true)), "halved, not keeping its in");
        close(place(), 5.3, "past a halved loop's out, not come round");
        lp(LoopOp::Double);
        assert_eq!(said(), Some((4.0, 8.0, true)), "doubled");
        close(place(), 5.3, "doubling moved the deck");
        lp(LoopOp::Move(1.0));
        assert_eq!(said(), Some((8.0, 12.0, true)), "moved on its length");
        close(place(), 9.3, "the deck did not go with its loop");

        player
            .deck_do(a, DeckOp::jump(crate::instruction::To::By(Unit::Bar, 2.0)))
            .unwrap();
        close(
            place(),
            8.0,
            "two bars on from 9.3 s is 12 s, the out — wrapped to the in",
        );
        assert_eq!(
            said(),
            Some((8.0, 12.0, true)),
            "a motion inside turned the loop off"
        );
        player
            .deck_do(
                a,
                DeckOp::jump(crate::instruction::To::By(Unit::Phrase, 1.0)),
            )
            .unwrap();
        assert!(place() >= 12.0, "the phrase on did not leave: {}", place());
        assert_eq!(
            said(),
            Some((8.0, 12.0, false)),
            "a motion out did not turn the loop off"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// **A hot cue on the next bar waits for it on a playing deck, and goes at once otherwise** —
    /// #226. At 120 a bar is two seconds; cue `b` at 30 s. Playing, `Next(Bar)` posts the place
    /// for the render step and leaves the deck where it is; paused, the same jump is a seek, and
    /// so is a plain recall on the playing deck — its own time is now. Each read from the deck's
    /// own state, not from where it ends up, so a bar passing during the test cannot pass it.
    #[test]
    fn a_hot_cue_on_the_next_bar_waits_for_it_on_a_playing_deck() {
        use crate::instruction::{DeckOp, Jump, To, Unit, When};
        use deck::{DeckId, DeckNews, Grid, Known};
        let dir = std::env::temp_dir().join(format!("gmuse-quantized-cue-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let track = dir.join("sine.wav");
        wav(&track, 48_000 * 40);
        let player = PlayerHandle::headless(PlayerConfig::default(), null::Pace::RealTime).unwrap();
        let a = DeckId::A;
        player
            .load_deck(
                a,
                track.clone(),
                Known {
                    grid: Some(Grid {
                        bpm_milli: 120_000,
                        first_beat_us: 0,
                        bar_phase: 0,
                        analyser: 1,
                    }),
                    ..Default::default()
                },
                true,
            )
            .unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        loop {
            assert!(std::time::Instant::now() < deadline, "never loaded");
            if let Ok(PlayerEvent::Deck {
                news: DeckNews::Loaded { .. },
                ..
            }) = player.events().recv_timeout(Duration::from_millis(100))
            {
                break;
            }
        }
        let d = player.deck(a);
        let rate = f64::from(d.source_rate.load(Ordering::Relaxed));
        assert!(rate > 0.0, "the instrument: no source rate");
        let to =
            |secs: f64| DeckOp::jump(To::Time(SeekTo::Absolute(Duration::from_secs_f64(secs))));
        player.deck_do(a, to(30.0)).unwrap();
        player.set_deck_mark(a, 'b').unwrap();
        player.deck_do(a, to(5.0)).unwrap();
        let on_the_bar = DeckOp::Jump(Jump {
            to: To::Mark('b'),
            when: When::Next(Unit::Bar),
        });
        let place = || d.place().unwrap();
        let waiting_for = || {
            let posted = d.jump_seq.load(Ordering::Acquire) != d.jump_done.load(Ordering::Acquire)
                || f64::from_bits(d.jump_to.load(Ordering::Relaxed)).is_finite();
            posted.then(|| f64::from_bits(d.jump_to.load(Ordering::Relaxed)) / rate)
        };

        // Paused: at once.
        player.deck_do(a, on_the_bar).unwrap();
        assert!(
            (place() - 30.0).abs() < 1e-6,
            "paused, it waited: {}",
            place()
        );

        // Playing: the place posted for the bar, the deck not moved.
        player.deck_do(a, to(5.0)).unwrap();
        player.deck_play(a, true);
        player.deck_do(a, on_the_bar).unwrap();
        assert_eq!(waiting_for(), Some(30.0), "no place posted for the bar");
        assert_eq!(
            d.jump_unit.load(Ordering::Relaxed),
            4,
            "not the bar's boundary"
        );
        assert!(place() < 10.0, "playing, it went at once: {}", place());

        // A plain recall on the playing deck: its own time is now.
        player.deck_play(a, false);
        player.deck_do(a, to(5.0)).unwrap();
        player.deck_play(a, true);
        player.deck_do(a, DeckOp::jump(To::Mark('b'))).unwrap();
        assert!(place() >= 30.0 - 1e-6, "a plain recall waited: {}", place());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// **A ghost's loop is its own, and its motions stay in it or leave it** — #578, `loops.md`
    /// L-2 and §3. At 120 a bar is two seconds. The deck paused, its ghost focused at 5.0 s and
    /// looping 4 to 8: two bars on lands on 8 s, the out, and wraps to the in at 4 s; a phrase on
    /// leaves it, and the ghost's loop turns off and is kept. The deck has no loop all along.
    #[test]
    fn a_ghosts_loop_is_its_own_and_its_motions_stay_in_it_or_leave_it() {
        use crate::instruction::{DeckOp, Ghost, LoopOp, Switch, Unit};
        use deck::{DeckId, DeckNews, Grid, Known};
        let dir = std::env::temp_dir().join(format!("gmuse-ghost-loop-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let track = dir.join("sine.wav");
        wav(&track, 48_000 * 40);
        let player = PlayerHandle::headless(PlayerConfig::default(), null::Pace::RealTime).unwrap();
        let a = DeckId::A;
        player
            .load_deck(
                a,
                track.clone(),
                Known {
                    grid: Some(Grid {
                        bpm_milli: 120_000,
                        first_beat_us: 0,
                        bar_phase: 0,
                        analyser: 1,
                    }),
                    ..Default::default()
                },
                true,
            )
            .unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        loop {
            assert!(std::time::Instant::now() < deadline, "never loaded");
            if let Ok(PlayerEvent::Deck {
                news: DeckNews::Loaded { .. },
                ..
            }) = player.events().recv_timeout(Duration::from_millis(100))
            {
                break;
            }
        }
        player
            .focused_do(DeckOp::Ghost(Ghost::Switch(Switch::On)))
            .1
            .unwrap();
        player.deck_ghost(a, Ghost::At(5.0)).unwrap();
        assert!(
            player.focus().ghost(),
            "the fixture did not focus the ghost"
        );
        let ghost = || player.deck(a).ghost_place().unwrap();
        let said = || {
            player.mixing().decks[0]
                .ghost_loop
                .map(|l| (l.from, l.to, l.on))
        };
        player
            .focused_do(DeckOp::Loop(LoopOp::Range(4.0, 8.0)))
            .1
            .unwrap();
        assert_eq!(said(), Some((4.0, 8.0, true)), "the ghost has no loop");
        assert!(
            player.mixing().decks[0].looped.is_none(),
            "the ghost's loop is the deck's"
        );
        player
            .focused_do(DeckOp::jump(crate::instruction::To::By(Unit::Bar, 2.0)))
            .1
            .unwrap();
        assert!(
            (ghost() - 4.0).abs() < 1e-6,
            "not wrapped to the in: {}",
            ghost()
        );
        assert_eq!(
            said(),
            Some((4.0, 8.0, true)),
            "a motion inside turned it off"
        );
        player
            .focused_do(DeckOp::jump(crate::instruction::To::By(Unit::Phrase, 1.0)))
            .1
            .unwrap();
        assert!(ghost() >= 8.0, "the phrase did not leave: {}", ghost());
        assert_eq!(
            said(),
            Some((4.0, 8.0, false)),
            "a motion out did not turn it off"
        );
        assert!(
            player.mixing().decks[0].looped.is_none(),
            "the deck took a loop"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// **A rehearsal is kept as hot cue `o`** — #533. With no ghost, refused; with deck a's
    /// ghost lined up at 5.5 s (paused, so its cue moves with it) and then played on, `ghost keep`
    /// marks `o` at 5.5 s — where it was lined up, not where it has got to.
    #[test]
    fn a_rehearsal_is_kept_as_hot_cue_o() {
        use crate::instruction::{DeckOp, Ghost};
        use deck::{DeckId, DeckNews, Known};
        let dir = std::env::temp_dir().join(format!("gmuse-keep-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let track = dir.join("sine.wav");
        wav(&track, 48_000 * 20);
        let player = PlayerHandle::headless(PlayerConfig::default(), null::Pace::RealTime).unwrap();
        let a = DeckId::A;
        player
            .load_deck(a, track.clone(), Known::default(), true)
            .unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        loop {
            assert!(std::time::Instant::now() < deadline, "never loaded");
            if let Ok(PlayerEvent::Deck {
                news: DeckNews::Loaded { .. },
                ..
            }) = player.events().recv_timeout(Duration::from_millis(100))
            {
                break;
            }
        }
        let o = |player: &PlayerHandle| player.deck_marks(a)[usize::from(b'o' - b'a')];
        assert_eq!(
            player.deck_do(a, DeckOp::Ghost(Ghost::Keep)),
            Err(DeckRefused::NoGhost(a)),
            "kept with no ghost"
        );
        player.deck_ghost(a, Ghost::At(5.5)).unwrap();
        player
            .deck_ghost(a, Ghost::Play(crate::instruction::Switch::On))
            .unwrap();
        std::thread::sleep(Duration::from_millis(300));
        assert!(
            player.deck(a).ghost_place().unwrap() > 5.6,
            "the ghost did not play on from where it was lined up"
        );
        player.deck_do(a, DeckOp::Ghost(Ghost::Keep)).unwrap();
        assert_eq!(
            o(&player),
            Some(5.5),
            "o is not where the ghost was lined up"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// **A rehearsal holds the other deck out, and gives it back on its cue** — #532. Deck b
    /// playing with its fader up refuses it; paused, `rehearse` on deck a brings a's ghost in,
    /// focused, with a's EQ as its own, and holds b out. Off, b is back in the room, paused at its
    /// cue — 3.0 s, where it was cued, though it was moved since.
    #[test]
    fn a_rehearsal_holds_the_other_deck_out_and_gives_it_back_on_its_cue() {
        use crate::instruction::{DeckOp, Switch};
        use deck::{DeckId, DeckNews, Known};
        let dir = std::env::temp_dir().join(format!("gmuse-rehearse-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let track = dir.join("sine.wav");
        wav(&track, 48_000 * 20);
        let player = PlayerHandle::headless(PlayerConfig::default(), null::Pace::RealTime).unwrap();
        let (a, b) = (DeckId::A, DeckId::B);
        for deck in [a, b] {
            player
                .load_deck(deck, track.clone(), Known::default(), true)
                .unwrap();
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            loop {
                assert!(std::time::Instant::now() < deadline, "never loaded");
                if let Ok(PlayerEvent::Deck {
                    news: DeckNews::Loaded { .. },
                    deck: landed,
                }) = player.events().recv_timeout(Duration::from_millis(100))
                    && landed == deck
                {
                    break;
                }
            }
        }
        player.deck_do(b, DeckOp::Play).unwrap();
        assert_eq!(
            player.deck_do(a, DeckOp::Rehearse(Switch::On)),
            Err(DeckRefused::Audible(b)),
            "a rehearsal was not refused with b in the room"
        );
        assert!(!player.mixing().decks[1].held, "a refused rehearsal held b");

        player.deck_do(b, DeckOp::Pause).unwrap();
        player
            .deck_do(
                b,
                DeckOp::jump(crate::instruction::To::Time(SeekTo::Absolute(
                    Duration::from_secs(3),
                ))),
            )
            .unwrap();
        // The cue marks where the render step has the playhead, so the seek lands first.
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while player
            .deck(b)
            .seconds()
            .is_none_or(|s| (s - 3.0).abs() > 1e-3)
        {
            assert!(
                std::time::Instant::now() < deadline,
                "the seek never landed"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        player.deck_do(b, DeckOp::Cue).unwrap();
        player.set_deck_band(a, Some(crate::audio::Band::Low), 0.0);
        player.deck_do(a, DeckOp::Rehearse(Switch::On)).unwrap();
        let m = player.mixing();
        assert!(
            m.decks[1].held && m.decks[0].rehearsing,
            "the rehearsal is not said"
        );
        assert!(m.decks[0].ghost.is_some(), "the ghost was not brought in");
        assert!(player.focus().ghost(), "the ghost was not focused");
        assert_eq!(
            m.decks[0].ghost_eq.low, 0.0,
            "the ghost's strip is not deck a's"
        );

        player
            .deck_do(
                b,
                DeckOp::jump(crate::instruction::To::Time(SeekTo::Absolute(
                    Duration::from_secs(9),
                ))),
            )
            .unwrap();
        player.deck_do(b, DeckOp::Play).unwrap();
        player.deck_do(a, DeckOp::Rehearse(Switch::Off)).unwrap();
        let m = player.mixing();
        assert!(
            !m.decks[1].held && !m.decks[0].rehearsing,
            "the rehearsal did not end"
        );
        assert!(!player.deck_playing(b), "b was not paused");
        let at = player.deck(b).place().unwrap();
        assert!(
            (at - 3.0).abs() < 1e-6,
            "b is at {at}, not back on its cue at 3.0"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// **A loop of bars is from the bar the deck is in, and a loop turned on away is gone to** —
    /// #575, `loops.md` L-5 to L-8. At 120 a bar is two seconds: paused at 5.3 s, in bar 3
    /// (4 s to 6 s), two bars is 4 s to 8 s and the playhead stays where it was. With no loop a
    /// bare toggle is a bar from here. A loop turned on away from a paused deck puts it at the in;
    /// one turned on behind a playing deck brings it back into the loop on a beat.
    #[test]
    fn a_loop_of_bars_is_from_the_bar_it_is_in_and_a_loop_away_is_gone_to() {
        use crate::instruction::{DeckOp, LoopOp};
        use deck::{DeckId, DeckNews, Grid, Known};
        let dir = std::env::temp_dir().join(format!("gmuse-bars-loop-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let track = dir.join("sine.wav");
        wav(&track, 48_000 * 20);
        let player = PlayerHandle::headless(PlayerConfig::default(), null::Pace::RealTime).unwrap();
        let a = DeckId::A;
        player
            .load_deck(
                a,
                track.clone(),
                Known {
                    grid: Some(Grid {
                        bpm_milli: 120_000,
                        first_beat_us: 0,
                        bar_phase: 0,
                        analyser: 1,
                    }),
                    ..Default::default()
                },
                true,
            )
            .unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        loop {
            assert!(std::time::Instant::now() < deadline, "never loaded");
            if let Ok(PlayerEvent::Deck {
                news: DeckNews::Loaded { .. },
                ..
            }) = player.events().recv_timeout(Duration::from_millis(100))
            {
                break;
            }
        }
        let said = || {
            player.mixing().decks[0]
                .looped
                .map(|l| (l.from, l.to, l.on))
        };
        let place = || player.deck(a).place().unwrap();
        let close = |got: f64, want: f64, what: &str| {
            assert!((got - want).abs() < 1e-6, "{what}: {got}, not {want}")
        };

        player.deck_do(a, DeckOp::Loop(LoopOp::Toggle)).unwrap();
        assert_eq!(
            said(),
            Some((0.0, 2.0, true)),
            "a bare toggle with no loop is not a bar"
        );

        player
            .deck_do(
                a,
                DeckOp::jump(crate::instruction::To::Time(SeekTo::Absolute(
                    Duration::from_secs_f64(5.3),
                ))),
            )
            .unwrap();
        close(place(), 5.3, "the fixture's seek");
        player.deck_do(a, DeckOp::Loop(LoopOp::Bars(2.0))).unwrap();
        assert_eq!(
            said(),
            Some((4.0, 8.0, true)),
            "not two bars from the bar it is in"
        );
        close(place(), 5.3, "making a loop moved the playhead");

        player
            .deck_do(a, DeckOp::Loop(LoopOp::Range(10.0, 12.0)))
            .unwrap();
        close(place(), 10.0, "a paused deck was not put at the in");

        player.deck_do(a, DeckOp::Loop(LoopOp::Off)).unwrap();
        player
            .deck_do(
                a,
                DeckOp::jump(crate::instruction::To::Time(SeekTo::Absolute(
                    Duration::from_secs_f64(15.3),
                ))),
            )
            .unwrap();
        player.deck_do(a, DeckOp::Play).unwrap();
        player.deck_do(a, DeckOp::Loop(LoopOp::On)).unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        while !(10.0..12.0).contains(&place()) {
            assert!(
                std::time::Instant::now() < deadline,
                "a playing deck past the loop never came back to it: at {}",
                place()
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// **A loop is set on the grid, kept while off, and gone with the track** — #574, `loops.md`
    /// L-1, L-3, L-4. At 120 a beat is half a second: 2.3 s to 4.1 s is 2.5 to 4.0; a stretch
    /// shorter than a beat, 3.1 to 3.2, is the beat at 3.0; off keeps its ends, `toggle` turns it
    /// on again, and the snapshot says each. With no loop `on` is refused; the deck's ghost
    /// focused, a loop is the ghost's and not the deck's (#578); a load clears it.
    #[test]
    fn a_loop_is_set_on_the_grid_kept_while_off_and_gone_with_the_track() {
        use crate::instruction::{DeckOp, Ghost, LoopOp, Switch};
        use deck::{DeckId, DeckNews, Grid, Known};
        let dir = std::env::temp_dir().join(format!("gmuse-loop-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let track = dir.join("sine.wav");
        wav(&track, 48_000 * 20);
        let player = PlayerHandle::headless(PlayerConfig::default(), null::Pace::RealTime).unwrap();
        let a = DeckId::A;
        let load = || {
            player
                .load_deck(
                    a,
                    track.clone(),
                    Known {
                        grid: Some(Grid {
                            bpm_milli: 120_000,
                            first_beat_us: 0,
                            bar_phase: 0,
                            analyser: 1,
                        }),
                        ..Default::default()
                    },
                    true,
                )
                .unwrap();
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            loop {
                assert!(std::time::Instant::now() < deadline, "never loaded");
                if let Ok(PlayerEvent::Deck {
                    news: DeckNews::Loaded { .. },
                    ..
                }) = player.events().recv_timeout(Duration::from_millis(100))
                {
                    break;
                }
            }
        };
        let said = || {
            player.mixing().decks[0]
                .looped
                .map(|l| (l.from, l.to, l.on))
        };
        assert_eq!(
            player.deck_do(a, DeckOp::Loop(LoopOp::Range(1.0, 2.0))),
            Err(DeckRefused::Empty(a)),
            "an empty deck took a loop"
        );
        load();
        assert_eq!(
            player.deck_do(a, DeckOp::Loop(LoopOp::On)),
            Err(DeckRefused::NoLoop(a))
        );
        player
            .deck_do(a, DeckOp::Loop(LoopOp::Range(2.3, 4.1)))
            .unwrap();
        assert_eq!(said(), Some((2.5, 4.0, true)), "not snapped to the beats");
        player
            .deck_do(a, DeckOp::Loop(LoopOp::Range(3.2, 3.1)))
            .unwrap();
        assert_eq!(
            said(),
            Some((3.0, 3.5, true)),
            "less than a beat is not a beat"
        );
        player.deck_do(a, DeckOp::Loop(LoopOp::Off)).unwrap();
        assert_eq!(said(), Some((3.0, 3.5, false)), "off lost the loop");
        player.deck_do(a, DeckOp::Loop(LoopOp::Toggle)).unwrap();
        assert_eq!(
            said(),
            Some((3.0, 3.5, true)),
            "toggle did not turn it on again"
        );

        let (_, ghost) = player.focused_do(DeckOp::Ghost(Ghost::Switch(Switch::On)));
        ghost.unwrap();
        assert!(
            player.focus().ghost(),
            "the fixture did not focus the ghost"
        );
        // **The ghost's loop is its own** (#578, L-2): asked of the focused ghost it is the
        // ghost's, a bar from where the ghost is, and the deck's is as it was.
        player.focused_do(DeckOp::Loop(LoopOp::Toggle)).1.unwrap();
        assert!(
            player.mixing().decks[0].ghost_loop.is_some_and(|l| l.on),
            "the ghost has no loop of its own"
        );
        assert_eq!(
            said(),
            Some((3.0, 3.5, true)),
            "the ghost's loop went to the deck"
        );

        load();
        assert_eq!(said(), None, "the loop outlived its track");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// **A motion lands on the grid paused and keeps the phase playing** — #518, deck-navigation
    /// N-1, worked out by hand at 120 (a beat half a second) with the 1 on beat 1, so bars
    /// start at 0.5 s, 2.5 s, 4.5 s. From 2.3 s — beat 4.6, just short of bar 2's 1 at 2.5 s:
    /// paused, a beat on is beat 5 (2.5 s), a beat back beat 4 (2.0 s), a bar on bar 2's 1
    /// (2.5 s), a bar back bar 1's (0.5 s), a phrase on bar 9's (16.5 s); playing, each is the
    /// unit's length on from 2.3 s exactly. No grid: a beat a second, a bar four.
    #[test]
    fn a_motion_lands_on_the_grid_paused_and_keeps_the_phase_playing() {
        use crate::instruction::Unit;
        use deck::{DeckId, DeckNews, Grid, Known};
        let dir = std::env::temp_dir().join(format!("gmuse-motion-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let track = dir.join("sine.wav");
        wav(&track, 48_000 * 60);
        let player = PlayerHandle::headless(PlayerConfig::default(), null::Pace::RealTime).unwrap();
        let load = |grid: Option<Grid>| {
            player
                .load_deck(
                    DeckId::A,
                    track.clone(),
                    Known {
                        grid,
                        ..Default::default()
                    },
                    true,
                )
                .unwrap();
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            loop {
                assert!(std::time::Instant::now() < deadline, "never loaded");
                if let Ok(PlayerEvent::Deck {
                    news: DeckNews::Loaded { .. },
                    ..
                }) = player.events().recv_timeout(Duration::from_millis(100))
                {
                    break;
                }
            }
        };
        load(Some(Grid {
            bpm_milli: 120_000,
            first_beat_us: 0,
            bar_phase: 1,
            analyser: 1,
        }));
        let a = DeckId::A;
        let close = |got: f64, want: f64, what: &str| {
            assert!((got - want).abs() < 1e-9, "{what}: {got}, not {want}")
        };
        for (unit, by, paused, playing) in [
            (Unit::Beat, 1.0, 2.5, 2.8),
            (Unit::Beat, -1.0, 2.0, 1.8),
            (Unit::Bar, 1.0, 2.5, 4.3),
            (Unit::Bar, -1.0, 0.5, 0.3),
            (Unit::Phrase, 1.0, 16.5, 18.3),
        ] {
            let what = format!("{} {by:+}", unit.label());
            close(
                player.moved(a, 2.3, false, unit, by),
                paused,
                &format!("paused, {what}"),
            );
            close(
                player.moved(a, 2.3, true, unit, by),
                playing,
                &format!("playing, {what}"),
            );
        }
        // **On a boundary, a step is a whole step**, not a hair.
        close(
            player.moved(a, 2.5, false, Unit::Bar, 1.0),
            4.5,
            "a bar on from a 1",
        );
        close(
            player.moved(a, 2.5, false, Unit::Bar, -1.0),
            0.5,
            "a bar back from a 1",
        );
        // **`:phrase 16`**: the brace moves sixteen bars, and a load puts eight back.
        player
            .deck_do(a, crate::instruction::DeckOp::Phrase(16))
            .unwrap();
        close(
            player.moved(a, 2.3, false, Unit::Phrase, 1.0),
            32.5,
            "a phrase of sixteen",
        );
        assert_eq!(player.mixing().decks[0].phrase, 16);
        load(None);
        assert_eq!(player.mixing().decks[0].phrase, 8, "the load kept sixteen");
        close(
            player.moved(a, 2.3, false, Unit::Bar, 1.0),
            6.3,
            "no grid: a bar is four seconds",
        );
        close(
            player.moved(a, 2.3, true, Unit::Beat, -1.0),
            1.3,
            "no grid: a beat a second",
        );
        // **Two motions faster than a callback add up** (the pending seek): from the top, two
        // bars on with no grid is eight seconds, not four.
        let deck_move = |by| {
            player
                .deck_do(
                    a,
                    crate::instruction::DeckOp::jump(crate::instruction::To::By(Unit::Bar, by)),
                )
                .unwrap()
        };
        deck_move(1.0);
        deck_move(1.0);
        std::thread::sleep(Duration::from_millis(60));
        close(
            player.deck_seconds(a).unwrap(),
            8.0,
            "two bars on from the top",
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// **`o` is the other deck, once, and the focus stays** — #523. Focused on a, `other_do`
    /// plays b and the focus is still a; focused on a's ghost, the other is deck b, not a ghost.
    /// The instrument is deck a, untouched.
    #[test]
    fn the_other_deck_once_leaves_the_focus() {
        use crate::instruction::{DeckOp, FocusTo, Ghost, Switch};
        use deck::{DeckId, DeckNews, Known};
        use mixing::Focus;
        let dir = std::env::temp_dir().join(format!("gmuse-other-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let track = dir.join("sine.wav");
        wav(&track, 48_000 * 30);
        let player = PlayerHandle::headless(PlayerConfig::default(), null::Pace::RealTime).unwrap();
        for deck in DeckId::ALL {
            player
                .load_deck(deck, track.clone(), Known::default(), true)
                .unwrap();
        }
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        let mut loaded = 0;
        while loaded < 2 {
            assert!(std::time::Instant::now() < deadline, "never loaded");
            if let Ok(PlayerEvent::Deck {
                news: DeckNews::Loaded { .. },
                ..
            }) = player.events().recv_timeout(Duration::from_millis(100))
            {
                loaded += 1;
            }
        }
        assert_eq!(player.other_do(DeckOp::Toggle), (DeckId::B, Ok(())));
        assert!(player.deck_playing(DeckId::B), "o x did not start b");
        assert!(!player.deck_playing(DeckId::A), "o x started a");
        assert_eq!(player.mixing().focus, Focus::A, "the focus moved");
        player
            .deck_do(DeckId::A, DeckOp::Ghost(Ghost::Switch(Switch::On)))
            .unwrap();
        player.set_focus(FocusTo::To(Focus::AGhost)).unwrap();
        assert_eq!(player.other_do(DeckOp::Toggle), (DeckId::B, Ok(())));
        assert!(
            !player.deck_playing(DeckId::B),
            "from a's ghost, the other is not b"
        );
        assert_eq!(player.mixing().focus, Focus::AGhost);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// **The focused target takes deck mode's verbs** — #517. Focused on deck a, `toggle` plays
    /// and pauses the deck. Focused on a's ghost, the transport verbs are the ghost's — `toggle`
    /// plays the ghost and **not the deck**, a jump moves the ghost — while the fader, a channel
    /// knob, is still the deck's. On an empty deck b the refusal names b.
    #[test]
    fn the_focused_target_takes_deck_modes_verbs() {
        use crate::instruction::{DeckOp, Fader, FocusTo, Ghost, Switch};
        use deck::{DeckId, DeckNews, Known};
        use mixing::Focus;
        let dir = std::env::temp_dir().join(format!("gmuse-focused-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let track = dir.join("sine.wav");
        wav(&track, 48_000 * 90);
        let player = PlayerHandle::headless(PlayerConfig::default(), null::Pace::RealTime).unwrap();
        player
            .load_deck(DeckId::A, track.clone(), Known::default(), true)
            .unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        loop {
            assert!(std::time::Instant::now() < deadline, "never loaded");
            if let Ok(PlayerEvent::Deck {
                news: DeckNews::Loaded { .. },
                ..
            }) = player.events().recv_timeout(Duration::from_millis(100))
            {
                break;
            }
        }
        let a = || player.mixing().decks[0];
        assert_eq!(player.focused_do(DeckOp::Toggle), (DeckId::A, Ok(())));
        assert!(a().playing, "focused on a, toggle did not play a");
        player.focused_do(DeckOp::Toggle).1.unwrap();
        assert!(!a().playing);

        player
            .deck_do(DeckId::A, DeckOp::Ghost(Ghost::Switch(Switch::On)))
            .unwrap();
        player.set_focus(FocusTo::To(Focus::AGhost)).unwrap();
        player.focused_do(DeckOp::Toggle).1.unwrap();
        assert!(
            a().ghost_playing,
            "focused on the ghost, toggle did not play it"
        );
        assert!(!a().playing, "focused on the ghost, toggle played the deck");
        player.focused_do(DeckOp::Toggle).1.unwrap();
        // A jump moves the ghost — a bar back with no grid is four seconds, from 30 s.
        player
            .focused_do(DeckOp::jump(crate::instruction::To::Beats(-4.0)))
            .1
            .unwrap();
        std::thread::sleep(Duration::from_millis(60));
        assert!(
            a().ghost.is_some_and(|at| (at - 26.0).abs() < 1e-6),
            "the ghost is at {:?}",
            a().ghost
        );
        assert!(a().at.is_some_and(|at| at < 1.0), "the jump moved the deck");
        player.focused_do(DeckOp::Fader(Fader::To(0.5))).1.unwrap();
        assert_eq!(
            a().fader,
            0.5,
            "the fader is a channel knob, and the deck's"
        );

        player.set_focus(FocusTo::To(Focus::B)).unwrap();
        assert_eq!(
            player.focused_do(DeckOp::jump(crate::instruction::To::Beats(4.0))),
            (DeckId::B, Err(DeckRefused::Empty(DeckId::B)))
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// **`gh` brings a ghost in and focuses it, and takes it away back to the deck** — #521.
    /// Focused on deck a, the ghost comes in and the focus is on it; a motion then moves the
    /// ghost, not the deck. `gh` again — focused on the ghost — takes it away and the focus is
    /// the deck's. The instrument is the deck's own place, unmoved by the ghost's motion.
    #[test]
    fn gh_brings_a_ghost_in_and_focuses_it() {
        use crate::instruction::{DeckOp, Ghost, Switch, Unit};
        use deck::{DeckId, DeckNews, Known};
        use mixing::Focus;
        let dir = std::env::temp_dir().join(format!("gmuse-gh-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let track = dir.join("sine.wav");
        wav(&track, 48_000 * 60);
        let player = PlayerHandle::headless(PlayerConfig::default(), null::Pace::RealTime).unwrap();
        player
            .load_deck(DeckId::A, track.clone(), Known::default(), true)
            .unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        loop {
            assert!(std::time::Instant::now() < deadline, "never loaded");
            if let Ok(PlayerEvent::Deck {
                news: DeckNews::Loaded { .. },
                ..
            }) = player.events().recv_timeout(Duration::from_millis(100))
            {
                break;
            }
        }
        let gh = DeckOp::Ghost(Ghost::Switch(Switch::Flip));
        assert_eq!(player.mixing().focus, Focus::A);
        player.focused_do(gh).1.unwrap();
        assert_eq!(
            player.mixing().focus,
            Focus::AGhost,
            "the ghost came in unfocused"
        );
        let ghost = player.mixing().decks[0].ghost.expect("no ghost");
        player
            .focused_do(DeckOp::jump(crate::instruction::To::By(Unit::Bar, 1.0)))
            .1
            .unwrap();
        std::thread::sleep(Duration::from_millis(60));
        let a = player.mixing().decks[0];
        assert!(
            a.ghost.is_some_and(|g| (g - ghost - 4.0).abs() < 1e-6),
            "the motion did not move the ghost: {:?} from {ghost}",
            a.ghost
        );
        assert!(a.at.is_some_and(|at| at < 1.0), "the motion moved the deck");
        player.focused_do(gh).1.unwrap();
        assert_eq!(
            player.mixing().decks[0].ghost,
            None,
            "gh on the ghost left it"
        );
        assert_eq!(
            player.mixing().focus,
            Focus::A,
            "the focus stayed on a ghost gone"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// **The jumplist: `''` toggles, `C-o` walks back, a bar is not a jump** — #520, on a paused
    /// deck a with no grid (60 s; a bar is four seconds) and hot cues at 10 s and 30 s. From 5 s:
    /// `G` to 56 and `''` back to 5, `''` again to 56; `'a` to 10, `]'` to 30, `['` to 10. Then
    /// `C-o` walks back through where each jump came from — 30, 10, 56, 5 — and past the oldest
    /// is refused. A bar's motion between is not on the list. A load starts it again.
    #[test]
    fn the_jumplist_toggles_walks_back_and_skips_small_motions() {
        use crate::instruction::{Address, DeckOp, Unit};
        use deck::{DeckId, DeckNews, Known};
        let dir = std::env::temp_dir().join(format!("gmuse-jumps-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let track = dir.join("sine.wav");
        wav(&track, 48_000 * 60);
        let player = PlayerHandle::headless(PlayerConfig::default(), null::Pace::RealTime).unwrap();
        let load = || {
            player
                .load_deck(DeckId::A, track.clone(), Known::default(), true)
                .unwrap();
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            loop {
                assert!(std::time::Instant::now() < deadline, "never loaded");
                if let Ok(PlayerEvent::Deck {
                    news: DeckNews::Loaded { .. },
                    ..
                }) = player.events().recv_timeout(Duration::from_millis(100))
                {
                    break;
                }
            }
        };
        load();
        let a = DeckId::A;
        let at = || player.deck(a).place().unwrap();
        let go = |op: DeckOp, want: f64| {
            player.deck_do(a, op).unwrap();
            assert!(
                (at() - want).abs() < 1e-6,
                "{op:?} went to {}, not {want}",
                at()
            );
        };
        go(
            DeckOp::jump(crate::instruction::To::Time(SeekTo::Absolute(
                Duration::from_secs(10),
            ))),
            10.0,
        );
        player.deck_do(a, DeckOp::Mark('a')).unwrap();
        go(
            DeckOp::jump(crate::instruction::To::Time(SeekTo::Absolute(
                Duration::from_secs(30),
            ))),
            30.0,
        );
        player.deck_do(a, DeckOp::Mark('b')).unwrap();
        go(
            DeckOp::jump(crate::instruction::To::Time(SeekTo::Absolute(
                Duration::from_secs(5),
            ))),
            5.0,
        );
        go(
            DeckOp::jump(crate::instruction::To::Address(Address::Last)),
            56.0,
        );
        go(DeckOp::jump(crate::instruction::To::Back), 5.0);
        go(DeckOp::jump(crate::instruction::To::Back), 56.0);
        go(
            DeckOp::jump(crate::instruction::To::By(Unit::Bar, -1.0)),
            52.0,
        );
        go(DeckOp::jump(crate::instruction::To::Mark('a')), 10.0);
        go(
            DeckOp::jump(crate::instruction::To::Address(Address::NextMark)),
            30.0,
        );
        // No hot cue past 30: it stays, and 30 — already the newest jumped from — is not kept
        // twice, nor again by the `['` from it.
        go(
            DeckOp::jump(crate::instruction::To::Address(Address::NextMark)),
            30.0,
        );
        go(
            DeckOp::jump(crate::instruction::To::Address(Address::PrevMark)),
            10.0,
        );
        // Jumped from, newest last: 5, 52, 10, 30. (56 was `''`'s, and 52 is where the bar's
        // motion left it when `'a` jumped.)
        go(DeckOp::jump(crate::instruction::To::Older), 30.0);
        go(DeckOp::jump(crate::instruction::To::Older), 10.0);
        go(DeckOp::jump(crate::instruction::To::Older), 52.0);
        go(DeckOp::jump(crate::instruction::To::Older), 5.0);
        assert_eq!(
            player.deck_do(a, DeckOp::jump(crate::instruction::To::Older)),
            Err(DeckRefused::NoJump(a))
        );
        load();
        assert_eq!(
            player.deck_do(a, DeckOp::jump(crate::instruction::To::Back)),
            Err(DeckRefused::NoJump(a)),
            "a load kept the last track's jumps"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// **A playing deck's motion waits for the beat** — #522: on a grid it posts a jump rather
    /// than seeking — `seek_seq` unmoved, `jump_seq` on — and two posted before the beat add
    /// up, a bar's two seconds at 120 twice to four, the unit the larger of the two. Paused, the
    /// same motion seeks at once: the instrument that the post is the playing deck's.
    #[test]
    fn a_playing_decks_motion_waits_for_the_beat() {
        use crate::instruction::{DeckOp, Unit};
        use deck::{DeckId, DeckNews, Grid, Known};
        let dir = std::env::temp_dir().join(format!("gmuse-on-beat-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let track = dir.join("sine.wav");
        wav(&track, 48_000 * 60);
        let player = PlayerHandle::headless(PlayerConfig::default(), null::Pace::Fast).unwrap();
        player
            .load_deck(
                DeckId::A,
                track.clone(),
                Known {
                    grid: Some(Grid {
                        bpm_milli: 120_000,
                        first_beat_us: 0,
                        bar_phase: 0,
                        analyser: 1,
                    }),
                    ..Default::default()
                },
                true,
            )
            .unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        loop {
            assert!(std::time::Instant::now() < deadline, "never loaded");
            if let Ok(PlayerEvent::Deck {
                news: DeckNews::Loaded { .. },
                ..
            }) = player.events().recv_timeout(Duration::from_millis(100))
            {
                break;
            }
        }
        let a = DeckId::A;
        let d = player.deck(a);
        let seeks = d.seek_seq.load(Ordering::Acquire);
        player
            .deck_do(a, DeckOp::jump(crate::instruction::To::By(Unit::Bar, 1.0)))
            .unwrap();
        assert_eq!(
            d.seek_seq.load(Ordering::Acquire),
            seeks + 1,
            "paused, it seeks"
        );
        // Playing: posted, and nothing seeks. The render step may make it at once, but it only
        // marks it done — the amount and the unit stay as posted.
        d.playing.store(true, Ordering::Relaxed);
        let (seeks, jumps) = (
            d.seek_seq.load(Ordering::Acquire),
            d.jump_seq.load(Ordering::Acquire),
        );
        player
            .deck_do(
                a,
                DeckOp::jump(crate::instruction::To::By(Unit::Phrase, 1.0)),
            )
            .unwrap();
        assert_eq!(
            d.seek_seq.load(Ordering::Acquire),
            seeks,
            "playing, it sought"
        );
        assert_eq!(
            d.jump_seq.load(Ordering::Acquire),
            jumps + 1,
            "playing, no jump posted"
        );
        // A phrase at 120 is 16 s, worked out from where the deck happens to be: so to a
        // rounding, not to the bit.
        let posted = f64::from_bits(d.jump_by.load(Ordering::Relaxed)) / 48_000.0;
        assert!((posted - 16.0).abs() < 1e-9, "posted {posted}, not 16");
        assert_eq!(
            d.jump_unit.load(Ordering::Relaxed),
            4,
            "a phrase waits for the bar"
        );
        // **Two before the beat add up** — on a deck's own atomics, with no render step to make
        // the first in between: a bar (2 s) and a quarter phrase (4 s), at the bar.
        let alone = deck::DeckShared::new();
        alone.source_rate.store(48_000, Ordering::Relaxed);
        alone.jump_on_the_beat(2.0 * 48_000.0, 1);
        alone.jump_on_the_beat(4.0 * 48_000.0, 4);
        assert_eq!(alone.jump_waiting(), 6.0);
        assert_eq!(alone.jump_unit.load(Ordering::Relaxed), 4);
        alone
            .jump_done
            .store(alone.jump_seq.load(Ordering::Acquire), Ordering::Release);
        assert_eq!(alone.jump_waiting(), 0.0, "a jump made is not waiting");
        alone.jump_on_the_beat(2.0 * 48_000.0, 1);
        assert_eq!(
            alone.jump_waiting(),
            2.0,
            "a new one started from the last made"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// **A bar address lands on its downbeat, or keeps the phase playing** — #519, worked out by
    /// hand at 120 with the 1 on beat 1 (bars at 0.5 s, 2.5 s, 4.5 s …) on a 60 s track. From
    /// 3.3 s — beat 6.6, in bar 2 — paused: `0` bar 2's 1 (2.5 s), `$` its last beat (4.0 s),
    /// `gg` bar 1 (0.5 s), `G` the last bar the track starts, bar 30 (58.5 s), `10G` 18.5 s;
    /// playing, each 0.3 s later, as far past as 3.3 s was past its beat. No grid, from 9 s: bars
    /// of four seconds, the last starting at 56 s for a track of exactly 60.
    #[test]
    fn a_bar_address_lands_on_its_downbeat() {
        use crate::instruction::Address;
        use deck::{DeckId, DeckNews, Grid, Known};
        let dir = std::env::temp_dir().join(format!("gmuse-address-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let track = dir.join("sine.wav");
        wav(&track, 48_000 * 60);
        let player = PlayerHandle::headless(PlayerConfig::default(), null::Pace::RealTime).unwrap();
        let load = |grid: Option<Grid>| {
            player
                .load_deck(
                    DeckId::A,
                    track.clone(),
                    Known {
                        grid,
                        ..Default::default()
                    },
                    true,
                )
                .unwrap();
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            loop {
                assert!(std::time::Instant::now() < deadline, "never loaded");
                if let Ok(PlayerEvent::Deck {
                    news: DeckNews::Loaded { .. },
                    ..
                }) = player.events().recv_timeout(Duration::from_millis(100))
                {
                    break;
                }
            }
        };
        load(Some(Grid {
            bpm_milli: 120_000,
            first_beat_us: 0,
            bar_phase: 1,
            analyser: 1,
        }));
        let a = DeckId::A;
        let close = |got: f64, want: f64, what: &str| {
            assert!((got - want).abs() < 1e-6, "{what}: {got}, not {want}")
        };
        for (address, paused) in [
            (Address::BarStart, 2.5),
            (Address::BarEnd, 4.0),
            (Address::First, 0.5),
            (Address::Last, 58.5),
            (Address::Bar(10), 18.5),
        ] {
            let what = address.label();
            close(
                player.addressed(a, 3.3, false, address),
                paused,
                &format!("paused, {what}"),
            );
            close(
                player.addressed(a, 3.3, true, address),
                paused + 0.3,
                &format!("playing, {what}"),
            );
        }
        close(
            player.addressed(a, 2.5, false, Address::BarStart),
            2.5,
            "on a 1, its own bar",
        );
        load(None);
        close(
            player.addressed(a, 9.0, false, Address::BarStart),
            8.0,
            "no grid, 0",
        );
        close(
            player.addressed(a, 9.0, false, Address::BarEnd),
            11.0,
            "no grid, $",
        );
        close(
            player.addressed(a, 9.0, false, Address::Last),
            56.0,
            "no grid, G",
        );
        close(
            player.addressed(a, 9.0, false, Address::Bar(3)),
            8.0,
            "no grid, 3G",
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// **A motion on a playing deck goes to its ghost, unless the deck was chosen** — #546,
    /// deck-editor E-1. Deck a playing, its focus not chosen: `move bar +1` brings a ghost in at
    /// the playhead, paused, moves it a bar (four seconds with no grid), focuses it, and leaves
    /// the deck playing where it was. Chosen by `:focus a`, the same motion moves the deck. The
    /// instrument is a paused deck, whose motion is its own whatever the focus.
    #[test]
    fn a_motion_on_a_playing_deck_goes_to_its_ghost() {
        use crate::instruction::{DeckOp, FocusTo, Unit};
        use deck::{DeckId, DeckNews, Known};
        use mixing::Focus;
        let dir = std::env::temp_dir().join(format!("gmuse-to-ghost-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let track = dir.join("sine.wav");
        wav(&track, 48_000 * 60);
        let player = PlayerHandle::headless(PlayerConfig::default(), null::Pace::RealTime).unwrap();
        player
            .load_deck(DeckId::A, track.clone(), Known::default(), true)
            .unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        loop {
            assert!(std::time::Instant::now() < deadline, "never loaded");
            if let Ok(PlayerEvent::Deck {
                news: DeckNews::Loaded { .. },
                ..
            }) = player.events().recv_timeout(Duration::from_millis(100))
            {
                break;
            }
        }
        let a = || player.mixing().decks[0];
        let settle = || std::thread::sleep(Duration::from_millis(60));
        let bar_on = DeckOp::jump(crate::instruction::To::By(Unit::Bar, 1.0));
        // Paused: the deck's own.
        player.focused_do(bar_on).1.unwrap();
        settle();
        assert!(
            a().at.is_some_and(|at| (at - 4.0).abs() < 1e-6),
            "{:?}",
            a().at
        );
        assert_eq!(a().ghost, None, "a paused deck's motion made a ghost");

        // Playing, not chosen: to a ghost brought in at the playhead.
        player.focused_do(DeckOp::Play).1.unwrap();
        std::thread::sleep(Duration::from_millis(200));
        let before = a().at.unwrap();
        player.focused_do(bar_on).1.unwrap();
        settle();
        assert_eq!(
            player.mixing().focus,
            Focus::AGhost,
            "the focus did not go to the ghost"
        );
        let ghost = a().ghost.expect("no ghost brought in");
        assert!(
            ghost > before + 3.9 && ghost < before + 4.2,
            "the ghost is at {ghost}, not a bar past {before}"
        );
        assert!(!a().ghost_playing, "the ghost came in playing");
        assert!(
            a().playing && a().at.is_some_and(|at| at < before + 1.0),
            "the motion moved the playing deck: {:?}",
            a().at
        );

        // Chosen: the deck's again, playing or not.
        player.set_focus(FocusTo::To(Focus::A)).unwrap();
        let before = a().at.unwrap();
        player.focused_do(bar_on).1.unwrap();
        settle();
        assert_eq!(player.mixing().focus, Focus::A);
        assert!(
            a().at.is_some_and(|at| at > before + 3.9),
            "a chosen deck's motion did not move it: {:?} from {before}",
            a().at
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// **The focus is the engine's, and follows the ghosts** — #516, deck-navigation N-3, N-4.
    /// Onto a ghost that is not there is refused; `Next` visits a ghost only while it is
    /// there; focus on a ghost that goes falls back to its deck, and stays there when a ghost
    /// comes back. Read from `mixing()`, which is what every view sees.
    #[test]
    fn the_focus_is_the_engines_and_follows_the_ghosts() {
        use crate::instruction::{DeckOp, FocusTo, Ghost, Switch};
        use deck::{DeckId, DeckNews, Known};
        use mixing::Focus;
        let dir = std::env::temp_dir().join(format!("gmuse-focus-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let track = dir.join("sine.wav");
        wav(&track, 48_000 * 10);
        let player = PlayerHandle::headless(PlayerConfig::default(), null::Pace::RealTime).unwrap();
        let focus = || player.mixing().focus;
        assert_eq!(focus(), Focus::A, "a new engine focuses deck a");
        assert_eq!(
            player.set_focus(FocusTo::To(Focus::AGhost)),
            Err(DeckRefused::NoGhost(DeckId::A))
        );
        assert_eq!(focus(), Focus::A, "a refused focus moved it");
        player.set_focus(FocusTo::Next).unwrap();
        assert_eq!(focus(), Focus::B, "next skips a ghost that is not there");
        player
            .load_deck(DeckId::A, track.clone(), Known::default(), true)
            .unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        loop {
            assert!(std::time::Instant::now() < deadline, "never loaded");
            if let Ok(PlayerEvent::Deck {
                news: DeckNews::Loaded { .. },
                ..
            }) = player.events().recv_timeout(Duration::from_millis(100))
            {
                break;
            }
        }
        let ghost = |op| player.deck_do(DeckId::A, DeckOp::Ghost(op)).unwrap();
        ghost(Ghost::Switch(Switch::On));
        player.set_focus(FocusTo::Next).unwrap();
        assert_eq!(focus(), Focus::A, "from b, next wraps to a");
        player.set_focus(FocusTo::Next).unwrap();
        assert_eq!(focus(), Focus::AGhost, "next visits a ghost that is there");
        // **Gone and back with nobody reading between**: the focus is the deck's, because it
        // moved as the ghost went and not when someone next looked.
        ghost(Ghost::Switch(Switch::Off));
        ghost(Ghost::Switch(Switch::On));
        assert_eq!(focus(), Focus::A, "a ghost brought back took the focus");
        player.set_focus(FocusTo::To(Focus::AGhost)).unwrap();
        ghost(Ghost::Switch(Switch::Off));
        assert_eq!(
            focus(),
            Focus::A,
            "the ghost went and the focus stayed on it"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// **Where a ghost starts** — #514: 32 bars before the last downbeat, a minute before the
    /// end with no grid, and never before the top. At 120 a beat is half a second, so a 300 s
    /// track's last beat is beat 600, a downbeat; 128 beats before it is beat 472, at 236 s.
    #[test]
    fn a_ghost_starts_32_bars_before_the_last_downbeat() {
        let grid = deck::Grid {
            bpm_milli: 120_000,
            first_beat_us: 0,
            bar_phase: 0,
            analyser: 1,
        };
        assert_eq!(ghost_home(Some(&grid), 300.0), 236.0);
        // **A bar's phase moves the downbeats**: with the 1 on beat 1, the last downbeat in
        // 300 s is beat 597, and 32 bars before it beat 469.
        let shifted = deck::Grid {
            bar_phase: 1,
            ..grid
        };
        assert_eq!(ghost_home(Some(&shifted), 300.0), 234.5);
        assert_eq!(ghost_home(None, 300.0), 240.0);
        assert_eq!(ghost_home(Some(&grid), 30.0), 0.0, "not before the top");
        assert_eq!(ghost_home(None, 30.0), 0.0);
    }

    /// **A ghost is placed, played, cued and taken away through the handle** — #514. A 90 s
    /// track at 120: its ghost comes in paused at 26 s (beat 180, back 128) and stays there
    /// until played; its cue returns to where it came in, or to where it was moved or marked
    /// while paused; off takes it away, and a load takes it away too.
    #[test]
    fn a_ghost_is_placed_played_cued_and_taken_away() {
        use crate::instruction::{DeckOp, Ghost, Switch};
        use deck::{DeckId, DeckNews, Grid, Known};
        let dir = std::env::temp_dir().join(format!("gmuse-ghost-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let track = dir.join("sine.wav");
        wav(&track, 48_000 * 90);
        let player = PlayerHandle::headless(PlayerConfig::default(), null::Pace::RealTime).unwrap();
        let a = DeckId::A;
        assert_eq!(
            player.deck_do(a, DeckOp::Ghost(Ghost::Switch(Switch::On))),
            Err(DeckRefused::Empty(a)),
            "an empty deck has nowhere for a ghost to be"
        );
        let load = |grid: Option<Grid>| {
            player
                .load_deck(
                    a,
                    track.clone(),
                    Known {
                        grid,
                        ..Default::default()
                    },
                    true,
                )
                .unwrap();
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            loop {
                assert!(std::time::Instant::now() < deadline, "never loaded");
                if let Ok(PlayerEvent::Deck {
                    news: DeckNews::Loaded { .. },
                    ..
                }) = player.events().recv_timeout(Duration::from_millis(100))
                {
                    break;
                }
            }
        };
        let settle = || std::thread::sleep(Duration::from_millis(60));
        // A paused ghost is where it was put; a playing one runs in real time, so a little past.
        let ghost = || player.mixing().decks[0].ghost;
        let playing = || player.mixing().decks[0].ghost_playing;
        let at = |want: f64| {
            let at = ghost();
            assert!(
                at.is_some_and(|at| (at - want).abs() < 1e-6),
                "the paused ghost is at {at:?}, not {want}"
            );
            assert!(!playing(), "the ghost at {want} is playing");
        };
        let near = |want: f64| {
            let at = ghost();
            assert!(
                at.is_some_and(|at| at > want && at < want + 0.6),
                "the playing ghost is at {at:?}, not just past {want}"
            );
            assert!(playing(), "the ghost past {want} is not playing");
        };
        let ghost_do = |op: Ghost| {
            player.deck_do(a, DeckOp::Ghost(op)).unwrap();
            settle();
        };
        load(Some(Grid {
            bpm_milli: 120_000,
            first_beat_us: 0,
            bar_phase: 0,
            analyser: 1,
        }));
        assert_eq!(ghost(), None, "a ghost before asking");
        // **It arrives paused, and stays put**, to be lined up before it plays.
        ghost_do(Ghost::Switch(Switch::Flip));
        at(26.0);
        std::thread::sleep(Duration::from_millis(250));
        at(26.0);
        // Played, it moves; on while on does not send it home.
        ghost_do(Ghost::Play(Switch::Flip));
        std::thread::sleep(Duration::from_millis(250));
        ghost_do(Ghost::Switch(Switch::On));
        near(26.25);
        // **Its cue, playing, is back to where it came in, paused.**
        ghost_do(Ghost::Cue);
        at(26.0);
        // **Moved while paused, it takes its cue with it**: two bars back from the 1 of bar
        // 13 (beat 52) is beat 44, 22 s, and its cue comes back there and not to 26 s.
        ghost_do(Ghost::By(-8.0));
        at(22.0);
        ghost_do(Ghost::Play(Switch::On));
        std::thread::sleep(Duration::from_millis(250));
        near(22.25);
        ghost_do(Ghost::Cue);
        at(22.0);
        // **Paused, its cue marks where it is**: played on, paused, marked, played again —
        // the cue comes back to the mark, past 22.25, and not to 22.
        ghost_do(Ghost::Play(Switch::On));
        std::thread::sleep(Duration::from_millis(250));
        ghost_do(Ghost::Play(Switch::Off));
        let mark = ghost().unwrap();
        assert!(mark > 22.25, "it did not play on: {mark}");
        ghost_do(Ghost::Cue);
        ghost_do(Ghost::Play(Switch::On));
        std::thread::sleep(Duration::from_millis(250));
        ghost_do(Ghost::Cue);
        at(mark);
        ghost_do(Ghost::Switch(Switch::Off));
        assert_eq!(ghost(), None, "off left it on");
        assert!(!playing(), "off left it playing");
        // **Played with none there, it comes in at home and plays.**
        ghost_do(Ghost::Play(Switch::Flip));
        near(26.0);
        ghost_do(Ghost::At(40.0));
        near(40.0);
        // **A load takes it away**, and with no grid it comes back a minute from the end.
        load(None);
        assert_eq!(ghost(), None, "the load left it on");
        ghost_do(Ghost::Switch(Switch::On));
        at(30.0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// **Hot cues are marks, and a jog is a beat** — #467. A mark set at 2 s comes back to
    /// 2 s after the deck has moved; a letter with none is refused and named; a new load
    /// starts with no marks at all. A jog moves a beat (half a second at 120) with a grid
    /// and a second without one — each measured from where the deck was.
    #[test]
    fn hot_cues_are_marks_and_a_jog_is_a_beat() {
        use crate::instruction::DeckOp;
        use deck::{DeckId, DeckNews, Grid, Known};
        let dir = std::env::temp_dir().join(format!("gmuse-marks-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let track = dir.join("sine.wav");
        wav(&track, 48_000 * 10);
        let player = PlayerHandle::headless(PlayerConfig::default(), null::Pace::RealTime).unwrap();
        let load = |grid: Option<Grid>| {
            player
                .load_deck(
                    DeckId::A,
                    track.clone(),
                    Known {
                        grid,
                        ..Default::default()
                    },
                    true,
                )
                .unwrap();
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            loop {
                assert!(std::time::Instant::now() < deadline, "never loaded");
                if let Ok(PlayerEvent::Deck {
                    news: DeckNews::Loaded { .. },
                    ..
                }) = player.events().recv_timeout(Duration::from_millis(100))
                {
                    break;
                }
            }
        };
        let a = DeckId::A;
        let at = |p: &PlayerHandle| p.deck_position(a).unwrap().as_secs_f64();
        let settle = || std::thread::sleep(Duration::from_millis(60));
        let grid = Grid {
            bpm_milli: 120_000,
            first_beat_us: 0,
            bar_phase: 0,
            analyser: 1,
        };
        load(Some(grid));
        player
            .deck_do(
                a,
                DeckOp::jump(crate::instruction::To::Time(SeekTo::Absolute(
                    Duration::from_secs(2),
                ))),
            )
            .unwrap();
        settle();
        player.deck_do(a, DeckOp::Mark('a')).unwrap();
        assert_eq!(
            player.mixing().decks[0].marks[0],
            Some(2.0),
            "the mark is not said"
        );
        player
            .deck_do(
                a,
                DeckOp::jump(crate::instruction::To::Time(SeekTo::Absolute(
                    Duration::from_secs(5),
                ))),
            )
            .unwrap();
        settle();
        player
            .deck_do(a, DeckOp::jump(crate::instruction::To::Mark('a')))
            .unwrap();
        settle();
        assert!(
            (at(&player) - 2.0).abs() < 1e-3,
            "recalled to {}",
            at(&player)
        );
        assert_eq!(
            player.deck_do(a, DeckOp::jump(crate::instruction::To::Mark('b'))),
            Err(DeckRefused::NoMark(a, 'b'))
        );

        // A jog: a beat with the grid — half a second at 120 — from where it was.
        player
            .deck_do(a, DeckOp::jump(crate::instruction::To::Jog(1.0)))
            .unwrap();
        settle();
        assert!(
            (at(&player) - 2.5).abs() < 1e-3,
            "a beat on is {}",
            at(&player)
        );

        // **Back past the top is the lead-in** (#475): two beats back from the top is a
        // second before it, said negative, and a mark set there comes back there.
        let seconds = |p: &PlayerHandle| p.deck_seconds(a).unwrap();
        player
            .deck_do(
                a,
                DeckOp::jump(crate::instruction::To::Time(SeekTo::Absolute(
                    Duration::ZERO,
                ))),
            )
            .unwrap();
        settle();
        player
            .deck_do(a, DeckOp::jump(crate::instruction::To::Jog(-2.0)))
            .unwrap();
        settle();
        assert!(
            (seconds(&player) + 1.0).abs() < 1e-3,
            "two beats before the top is {}",
            seconds(&player)
        );
        assert!(
            player.mixing().decks[0].at.is_some_and(|at| at < 0.0),
            "the mixing does not say the deck is before its top"
        );
        player.deck_do(a, DeckOp::Mark('c')).unwrap();
        player
            .deck_do(a, DeckOp::jump(crate::instruction::To::Jog(8.0)))
            .unwrap();
        settle();
        assert!(seconds(&player) > 1.0, "the jog on did not move it");
        player
            .deck_do(a, DeckOp::jump(crate::instruction::To::Mark('c')))
            .unwrap();
        settle();
        assert!(
            (seconds(&player) + 1.0).abs() < 1e-3,
            "the mark in the lead-in recalled to {}",
            seconds(&player)
        );

        // **A new track has no marks**, and its jog is a second, having no grid.
        load(None);
        assert_eq!(
            player.deck_marks(a),
            Marks::default(),
            "the last track's marks stayed"
        );
        assert_eq!(
            player.deck_do(a, DeckOp::jump(crate::instruction::To::Mark('a'))),
            Err(DeckRefused::NoMark(a, 'a'))
        );
        player
            .deck_do(a, DeckOp::jump(crate::instruction::To::Jog(1.0)))
            .unwrap();
        settle();
        assert!(
            (at(&player) - 1.0).abs() < 1e-3,
            "a jog with no grid is {}",
            at(&player)
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// **A deck's fader tops out at unity** — #452: all the way up is 0 dB, and asking for
    /// more is the top. The player's volume, beside it, still goes past unity — the
    /// instrument that this is the deck's rule and not a clamp both share.
    #[test]
    fn a_decks_fader_tops_out_at_unity() {
        let player = PlayerHandle::headless(PlayerConfig::default(), null::Pace::RealTime).unwrap();
        player.set_deck_fader(deck::DeckId::A, 1.1);
        assert_eq!(player.deck_fader(deck::DeckId::A), 1.0);
        assert_eq!(
            f32::from_bits(player.deck(deck::DeckId::A).fader.load(Ordering::Relaxed)),
            1.0,
            "the top is not unity gain"
        );
        player.set_volume(1.1);
        assert!(player.volume() > 1.0, "the player lost its headroom");
    }

    /// **The runway posts whole phrases back for longer and on for shorter** — #624, and through
    /// the deck's phrase starts (#635): each phrase its own length, posted to wait for the next
    /// boundary's beat. A deck at 120 with eight-bar phrases. Refused on an empty deck and on one with no grid — the
    /// instrument for both being that the deck with a grid is not refused.
    #[test]
    fn the_runway_posts_whole_phrases_on_the_phrase() {
        use crate::instruction::DeckOp;
        use deck::{DeckId, DeckNews, Grid};
        let dir = std::env::temp_dir().join(format!("gmuse-runway-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let track = dir.join("sine.wav");
        wav(&track, 48_000 * 60);
        let player = PlayerHandle::headless(PlayerConfig::default(), null::Pace::RealTime).unwrap();
        let load = |deck: DeckId, grid: Option<Grid>| {
            player
                .load_deck(
                    deck,
                    track.clone(),
                    deck::Known {
                        grid,
                        ..Default::default()
                    },
                    true,
                )
                .unwrap();
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            loop {
                assert!(std::time::Instant::now() < deadline, "never loaded");
                if let Ok(PlayerEvent::Deck {
                    deck: d,
                    news: DeckNews::Loaded { .. },
                }) = player.events().recv_timeout(Duration::from_millis(100))
                    && d == deck
                {
                    break;
                }
            }
        };
        let runway = |deck, n| player.deck_do(deck, DeckOp::Runway(n));
        assert_eq!(runway(DeckId::B, 1), Err(DeckRefused::Empty(DeckId::B)));
        load(
            DeckId::A,
            Some(Grid {
                bpm_milli: 120_000,
                first_beat_us: 0,
                bar_phase: 0,
                analyser: 1,
            }),
        );
        load(DeckId::B, None);
        assert_eq!(runway(DeckId::B, 1), Err(DeckRefused::NoGrid(DeckId::B)));
        let d = player.deck(DeckId::A);
        // What was posted: seconds to move, and the beat to wait for.
        let posted = || {
            (
                f64::from_bits(d.jump_by.load(Ordering::Relaxed)) / 48_000.0,
                f64::from_bits(d.jump_at.load(Ordering::Relaxed)),
            )
        };
        // Paused, the render step makes a jump at once and marks it done.
        let made = || {
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            while d.jump_seq.load(Ordering::Acquire) != d.jump_done.load(Ordering::Acquire) {
                assert!(std::time::Instant::now() < deadline, "never made");
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        let at = |seconds: f64| {
            player
                .deck_do(
                    DeckId::A,
                    DeckOp::jump(crate::instruction::To::Time(SeekTo::Absolute(
                        Duration::from_secs_f64(seconds),
                    ))),
                )
                .unwrap();
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            while player.mixing().decks[0]
                .at
                .is_none_or(|now| (now - seconds).abs() > 0.01)
            {
                assert!(
                    std::time::Instant::now() < deadline,
                    "the seek never landed"
                );
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        // **Plain eights**: at its top, on phrase 1's 1, `+2` is two phrases back, 32 s.
        assert_eq!(runway(DeckId::A, 2), Ok(()));
        let (by, beat) = posted();
        assert!((by + 32.0).abs() < 1e-9, "+2 posted {by} s, not -32");
        assert_eq!(beat, 0.0, "not posted for the boundary it is on");
        made();

        // **Through phrase starts** (#635): starts on bars 4 and 6 (6 s, 10 s) make phrases of
        // beats 0–12, 12–20 and 20–52. From 10.5 s (beat 21) the next boundary is beat 52 (26 s);
        // `-1` skips the phrase after it, 16 s on.
        d.set_phrase_starts(&gmuse_ids::phrasing::starts_of(&[6_000, 10_000]));
        at(10.5);
        assert_eq!(runway(DeckId::A, -1), Ok(()));
        let (by, beat) = posted();
        assert!((by - 16.0).abs() < 1e-9, "-1 posted {by} s, not 16");
        assert_eq!(
            beat, 52.0,
            "waited for {beat}, not the phrase starts' boundary at 52"
        );
        made();
        // `+2` from there goes back over the eight bars and the two-bar phrase before them —
        // 20 s, where two whole phrases of eight would be 32.
        at(10.5);
        assert_eq!(runway(DeckId::A, 2), Ok(()));
        let (by, beat) = posted();
        assert!(
            (by + 20.0).abs() < 1e-9,
            "+2 posted {by} s, not -20: the short phrase"
        );
        assert_eq!(beat, 52.0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// **A track kept with hot cues lands with them** — #658: loaded with `Known::cues`, the deck's
    /// marks are those once it lands, and a mark set then joins them. A load of another
    /// recording after it starts empty, and so does the same track again once its cues were
    /// kept empty. The instrument is that the first load really landed with a recording.
    #[test]
    fn a_track_kept_with_hot_cues_lands_with_them() {
        use deck::DeckId;
        let dir = std::env::temp_dir().join(format!("gmuse-keptcues-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let track = dir.join("sine.wav");
        wav(&track, 48_000 * 4);
        let player = PlayerHandle::headless(PlayerConfig::default(), null::Pace::RealTime).unwrap();
        let song: deck::Recording = gmuse_ids::id::Id::derived(b"kept");
        let other: deck::Recording = gmuse_ids::id::Id::derived(b"other");
        let mut cues: Marks = Marks::default();
        cues[1] = Some(1.5);
        let load = |recording, cues| {
            let before = player.deck(DeckId::A).loaded.load(Ordering::Acquire);
            let known = deck::Known {
                recording: Some(recording),
                cues,
                ..Default::default()
            };
            player
                .load_deck(DeckId::A, track.clone(), known, true)
                .unwrap();
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            while player.deck(DeckId::A).loaded.load(Ordering::Acquire) == before {
                assert!(std::time::Instant::now() < deadline, "never landed");
                std::thread::sleep(Duration::from_millis(1));
            }
        };

        load(song, cues);
        assert_eq!(
            player.deck_recording(DeckId::A),
            Some(song),
            "the instrument"
        );
        assert_eq!(
            player.deck_marks(DeckId::A)[1],
            Some(1.5),
            "the kept cue is not on the deck"
        );
        player.set_deck_mark(DeckId::A, 'c').unwrap();
        let marks = player.deck_marks(DeckId::A);
        assert!(marks[2].is_some(), "the new mark was not set");
        assert_eq!(marks[1], Some(1.5), "a new mark took the kept one away");

        load(other, Marks::default());
        assert_eq!(
            player.deck_marks(DeckId::A),
            Marks::default(),
            "another track kept the last one's cues"
        );
        // The same track again, its cues since taken away and kept empty: none come back.
        load(song, cues);
        assert_eq!(
            player.deck_marks(DeckId::A)[1],
            Some(1.5),
            "the instrument: kept again"
        );
        load(song, Marks::default());
        assert_eq!(
            player.deck_marks(DeckId::A),
            Marks::default(),
            "cues taken away came back with the track"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// **Two fresh loads, the second follows the first** — the author's default (2026-12-06):
    /// sync on as each lands, deck a loaded at 120 and then deck b at 124, neither played. Deck b
    /// takes a's tempo, as a track loaded beside the master does; it was the other way round,
    /// and deck a's sync was off besides, because it landed with nothing to follow.
    #[test]
    fn two_fresh_loads_have_the_second_follow_the_first() {
        use deck::{DeckId, Grid};
        let dir = std::env::temp_dir().join(format!("gmuse-twofresh-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let track = dir.join("sine.wav");
        wav(&track, 48_000 * 4);
        let player = PlayerHandle::headless(PlayerConfig::default(), null::Pace::RealTime).unwrap();
        let load = |deck: DeckId, bpm: u32| {
            let known = deck::Known {
                grid: Some(Grid {
                    bpm_milli: bpm * 1000,
                    first_beat_us: 0,
                    bar_phase: 0,
                    analyser: 1,
                }),
                ..Default::default()
            };
            player.load_deck(deck, track.clone(), known, true).unwrap();
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            while player.deck_grid(deck).is_none() {
                assert!(
                    std::time::Instant::now() < deadline,
                    "{deck:?} never landed"
                );
                std::thread::sleep(Duration::from_millis(1));
            }
        };
        load(DeckId::A, 120);
        std::thread::sleep(Duration::from_millis(50));
        load(DeckId::B, 124);
        let bpm = |deck: DeckId| player.deck_grid(deck).unwrap().bpm() * player.deck_rate(deck);
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while (bpm(DeckId::B) - 120.0).abs() > 0.01 {
            assert!(
                std::time::Instant::now() < deadline,
                "deck b is at {:.2} and deck a at {:.2}",
                bpm(DeckId::B),
                bpm(DeckId::A)
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(player.deck_sync(DeckId::A), "deck a's sync came off");
        assert!(
            (bpm(DeckId::A) - 120.0).abs() < 0.01,
            "deck a moved to {:.2}",
            bpm(DeckId::A)
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// **A handover at the player's own speed keeps the deck's key lock** — the author's (2026-12-06):
    /// the player's is off unless asked, and copied it took key lock off every deck a mix began
    /// on. At its own speed there is no pitch to keep, so the deck keeps its own, on by default.
    /// Only where the build has key lock; the instrument is the deck's being on before.
    #[test]
    fn a_handover_at_its_own_speed_keeps_the_decks_key_lock() {
        use deck::DeckId;
        if !deck::KEY_LOCK {
            return;
        }
        let dir = std::env::temp_dir().join(format!("gmuse-handlock-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let track = dir.join("sine.wav");
        wav(&track, 48_000 * 4);
        let player = PlayerHandle::headless(PlayerConfig::default(), null::Pace::RealTime).unwrap();
        assert!(
            player.deck_keylock(DeckId::A),
            "the deck's key lock is not on to start with"
        );
        assert!(!player.keylock(), "the player's key lock is on");
        player.hand_over(DeckId::A, track.clone(), deck::Known::default());
        assert!(
            player.deck_keylock(DeckId::A),
            "the handover took the deck's key lock off"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// **Hot cues are taken away by letter, and only those** — vim's `:delmarks`. Marks a, b and o
    /// set on a loaded deck; taking a and o leaves b alone, and taking b, which is there, and c,
    /// which never was, leaves none. The instrument is the first read: all three were set.
    #[test]
    fn hot_cues_are_taken_away_by_letter_and_only_those() {
        use crate::instruction::DeckOp;
        use deck::{DeckId, DeckNews};
        let dir = std::env::temp_dir().join(format!("gmuse-unmark-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let track = dir.join("sine.wav");
        wav(&track, 48_000 * 10);
        let player = PlayerHandle::headless(PlayerConfig::default(), null::Pace::RealTime).unwrap();
        player
            .load_deck(DeckId::A, track.clone(), deck::Known::default(), true)
            .unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        loop {
            assert!(std::time::Instant::now() < deadline, "never loaded");
            if let Ok(PlayerEvent::Deck {
                news: DeckNews::Loaded { .. },
                ..
            }) = player.events().recv_timeout(Duration::from_millis(100))
            {
                break;
            }
        }
        let a = DeckId::A;
        for (letter, at) in [('a', 1.0), ('b', 2.0), ('o', 3.0)] {
            player.set_deck_mark_at(a, letter, at).unwrap();
        }
        let set = || -> Vec<char> {
            player
                .deck_marks(a)
                .iter()
                .enumerate()
                .filter(|(_, m)| m.is_some())
                .map(|(i, _)| char::from(b'a' + i as u8))
                .collect()
        };
        assert_eq!(set(), ['a', 'b', 'o'], "the fixture's marks are not set");
        let bit = |c: char| 1u32 << (c as u8 - b'a');
        player
            .deck_do(a, DeckOp::Unmark(bit('a') | bit('o')))
            .unwrap();
        assert_eq!(set(), ['b'], "not a and o alone");
        player
            .deck_do(a, DeckOp::Unmark(bit('b') | bit('c')))
            .unwrap();
        assert!(set().is_empty(), "b is still there: {:?}", set());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// **A phrase start is put on the bar's 1 and taken away again** — #635. A deck at 120, paused
    /// just before bar 4's 1: `phrase start` puts one there, 6 s; a paused `}` from
    /// there goes to the next boundary, and with a second start on bar 6 that is bar 6 (10 s),
    /// not a whole phrase on (22 s); `{` back to 6 s. Again on bar 4 takes it away. Bar 1 is
    /// refused — the count's implicit first.
    #[test]
    fn a_phrase_start_is_put_on_the_bar_and_taken_away() {
        use crate::instruction::{DeckOp, Unit};
        use deck::{DeckId, DeckNews, Grid};
        let dir = std::env::temp_dir().join(format!("gmuse-starts-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let track = dir.join("sine.wav");
        wav(&track, 48_000 * 60);
        let player = PlayerHandle::headless(PlayerConfig::default(), null::Pace::RealTime).unwrap();
        let grid = Some(Grid {
            bpm_milli: 120_000,
            first_beat_us: 0,
            bar_phase: 0,
            analyser: 1,
        });
        player
            .load_deck(
                DeckId::A,
                track.clone(),
                deck::Known {
                    grid,
                    ..Default::default()
                },
                true,
            )
            .unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        loop {
            assert!(std::time::Instant::now() < deadline, "never loaded");
            if let Ok(PlayerEvent::Deck {
                news: DeckNews::Loaded { .. },
                ..
            }) = player.events().recv_timeout(Duration::from_millis(100))
            {
                break;
            }
        }
        let a = DeckId::A;
        let at = |seconds: f64| {
            player
                .deck_do(
                    a,
                    DeckOp::jump(crate::instruction::To::Time(SeekTo::Absolute(
                        Duration::from_secs_f64(seconds),
                    ))),
                )
                .unwrap();
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            while player.mixing().decks[0]
                .at
                .is_none_or(|now| (now - seconds).abs() > 0.01)
            {
                assert!(
                    std::time::Instant::now() < deadline,
                    "never got to {seconds}"
                );
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        let starts = || -> Vec<f32> {
            player
                .deck(a)
                .phrase_starts()
                .iter()
                .flatten()
                .copied()
                .collect()
        };
        // **The nearest bar line** (#638): pressed a beat before bar 4's 1 (5.6 s, beat 11.2),
        // as a hand does that is a hair early — bar 4, where the bar it is in would be bar 3.
        at(5.6);
        assert_eq!(player.deck_do(a, DeckOp::PhraseStart), Ok(()));
        assert_eq!(starts(), [6.0], "not on the nearest bar's 1");
        at(10.5);
        assert_eq!(player.deck_do(a, DeckOp::PhraseStart), Ok(()));
        assert_eq!(starts(), [6.0, 10.0]);

        // Where a motion left it — waited for, never sought: a seek here would pass whatever
        // the motion did.
        let lands = |seconds: f64| {
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            loop {
                let now = player.mixing().decks[0].at.unwrap_or(f64::NAN);
                if (now - seconds).abs() < 0.01 {
                    return;
                }
                assert!(
                    std::time::Instant::now() < deadline,
                    "the motion left it at {now}, not {seconds}"
                );
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        at(7.0);
        player
            .deck_do(
                a,
                DeckOp::jump(crate::instruction::To::By(Unit::Phrase, 1.0)),
            )
            .unwrap();
        lands(10.0);
        player
            .deck_do(
                a,
                DeckOp::jump(crate::instruction::To::By(Unit::Phrase, -1.0)),
            )
            .unwrap();
        lands(6.0);

        at(6.4);
        assert_eq!(player.deck_do(a, DeckOp::PhraseStart), Ok(()));
        assert_eq!(starts(), [10.0], "bar 4's start not taken away");
        at(0.6);
        assert_eq!(
            player.deck_do(a, DeckOp::PhraseStart),
            Err(DeckRefused::FirstBar(a))
        );

        // **This beat is the 1** (#638): at 1.6 s, nearest beat 3, the 1 there — the deck's grid
        // and the published one count bars from beat 3; at 2.1 s, beat 4, the analyser's own 1
        // again — the bars back where the analyser had them, and kept as the person's.
        let phase = || {
            (
                player.deck_grid(a).map(|g| g.bar_phase),
                player.mixing().decks[0].grid.map(|g| g.bar_phase),
            )
        };
        assert_eq!(
            phase(),
            (Some(0), Some(0)),
            "the fixture's 1 is not on beat 0"
        );
        at(1.6);
        assert_eq!(player.deck_do(a, DeckOp::Downbeat), Ok(()));
        assert_eq!(phase(), (Some(3), Some(3)), "the 1 did not move to beat 3");
        assert_eq!(player.deck(a).downbeat(), Some(1.5));
        at(2.1);
        assert_eq!(player.deck_do(a, DeckOp::Downbeat), Ok(()));
        assert_eq!(phase(), (Some(0), Some(0)));
        assert_eq!(
            player.deck(a).downbeat(),
            Some(2.0),
            "the person's 1 on the analyser's beat was not kept as theirs"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// **Landing works out the other deck's beat, and refuses what it cannot land** — #623.
    ///
    /// Both decks at 120 with their 1 on their first frame, deck b cued on its top and its hot cue
    /// d four beats in (2 s). Refused while a is paused, for a mark not there, and for one before
    /// the cue. Then with a playing: b is armed, synced and landing, and its start beat on a's
    /// grid plus the four beats to d is a phrase of a's — eight bars, 32 beats — still ahead.
    #[test]
    fn landing_works_out_the_other_decks_beat_and_refuses_what_it_cannot() {
        use crate::instruction::DeckOp;
        use deck::{DeckId, DeckNews, Grid};
        let dir = std::env::temp_dir().join(format!("gmuse-land-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let track = dir.join("sine.wav");
        wav(&track, 48_000 * 60);
        let player = PlayerHandle::headless(PlayerConfig::default(), null::Pace::RealTime).unwrap();
        let load = |deck: DeckId| {
            let grid = Some(Grid {
                bpm_milli: 120_000,
                first_beat_us: 0,
                bar_phase: 0,
                analyser: 1,
            });
            player
                .load_deck(
                    deck,
                    track.clone(),
                    deck::Known {
                        grid,
                        ..Default::default()
                    },
                    true,
                )
                .unwrap();
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            loop {
                assert!(std::time::Instant::now() < deadline, "never loaded");
                if let Ok(PlayerEvent::Deck {
                    deck: d,
                    news: DeckNews::Loaded { .. },
                }) = player.events().recv_timeout(Duration::from_millis(100))
                    && d == deck
                {
                    break;
                }
            }
        };
        load(DeckId::A);
        load(DeckId::B);
        player.set_deck_mark_at(DeckId::B, 'd', 2.0).unwrap();
        let land = |mark| player.deck_do(DeckId::B, DeckOp::Land(mark));

        assert_eq!(land(Some('d')), Err(DeckRefused::NotPlaying(DeckId::A)));
        player.deck_do(DeckId::A, DeckOp::Play).unwrap();
        assert_eq!(land(Some('z')), Err(DeckRefused::NoMark(DeckId::B, 'z')));
        // **Through a's phrase starts** (#635): one on bar 4 (6 s, beat 12) puts a's phrases on
        // beats 12 + 32k, which a plain count from beat 0 never meets.
        player
            .deck(DeckId::A)
            .set_phrase_starts(&gmuse_ids::phrasing::starts_of(&[6_000]));

        assert_eq!(land(Some('d')), Ok(()));
        let b = player.deck(DeckId::B);
        let start = f64::from_bits(b.land_at.load(Ordering::Relaxed));
        assert!(
            b.armed.load(Ordering::Relaxed) && player.deck_sync(DeckId::B),
            "not armed and synced"
        );
        assert!(
            player.mixing().decks[1].landing,
            "the mixing does not say it is landing"
        );
        let a_now = player.mixing().decks[0].at.unwrap() * 2.0;
        let met = (start + 4.0 - 12.0) / 32.0;
        assert!(
            (met - met.round()).abs() < 1e-9 && met >= 0.0,
            "d does not meet a phrase of a's, through its start on bar 4: start {start}"
        );
        assert!(
            start + 4.0 > a_now,
            "the phrase it meets is behind a, at beat {a_now}"
        );

        // A cue past the mark cannot reach it by playing on.
        player.deck_do(DeckId::B, DeckOp::Play).unwrap();
        player.deck_do(DeckId::B, DeckOp::Pause).unwrap();
        player
            .deck_do(
                DeckId::B,
                DeckOp::jump(crate::instruction::To::Time(SeekTo::Absolute(
                    Duration::from_secs(3),
                ))),
            )
            .unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while player.mixing().decks[1].at.is_none_or(|at| at < 2.5) {
            assert!(
                std::time::Instant::now() < deadline,
                "the seek never landed"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(land(Some('d')), Err(DeckRefused::BehindCue(DeckId::B, 'd')));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// **Sync is refused where it cannot be kept, and off leaves the speed it had** — #444.
    /// Each refusal names the deck at fault; on, the deck's speed reads as the other's tempo
    /// over its own (128/125, worked out here); syncing the other deck leaves this one synced
    /// (#491); and a hand on a synced deck's speed takes it off.
    #[test]
    fn sync_is_refused_where_it_cannot_be_kept() {
        use crate::instruction::{DeckOp, Switch};
        use deck::{DeckId, DeckNews, Grid};
        let dir = std::env::temp_dir().join(format!("gmuse-sync-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let track = dir.join("sine.wav");
        wav(&track, 48_000);
        let player = PlayerHandle::headless(PlayerConfig::default(), null::Pace::RealTime).unwrap();
        let load = |deck: DeckId, bpm: Option<u32>| {
            let grid = bpm.map(|bpm| Grid {
                bpm_milli: bpm * 1000,
                first_beat_us: 0,
                bar_phase: 0,
                analyser: 1,
            });
            player
                .load_deck(
                    deck,
                    track.clone(),
                    deck::Known {
                        grid,
                        ..Default::default()
                    },
                    true,
                )
                .unwrap();
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            loop {
                assert!(std::time::Instant::now() < deadline, "never loaded");
                if let Ok(PlayerEvent::Deck {
                    deck: d,
                    news: DeckNews::Loaded { .. },
                }) = player.events().recv_timeout(Duration::from_millis(100))
                    && d == deck
                {
                    break;
                }
            }
        };
        let sync = |deck: DeckId| player.deck_do(deck, DeckOp::Sync(Switch::On));

        assert_eq!(sync(DeckId::A), Err(DeckRefused::Empty(DeckId::A)));
        load(DeckId::A, Some(128));
        assert_eq!(sync(DeckId::A), Err(DeckRefused::Empty(DeckId::B)));
        load(DeckId::B, None);
        assert_eq!(sync(DeckId::B), Err(DeckRefused::NoGrid(DeckId::B)));
        assert!(!player.deck_sync(DeckId::B), "refused, and on all the same");

        load(DeckId::B, Some(125));
        assert_eq!(sync(DeckId::B), Ok(()));
        assert!(player.deck_sync(DeckId::B) && player.mixing().decks[1].sync);
        let matched = 128.0 / 125.0;
        assert!((player.deck_rate(DeckId::B) - matched).abs() < 1e-9);
        assert_eq!(
            player.deck(DeckId::B).rate(),
            1.0,
            "sync wrote over the deck's own speed"
        );

        // **The other way round keeps deck b synced** (#491): both on, and a's speed is the
        // one that puts a's 128 on b's 125 played at 128/125 — as cut.
        assert_eq!(sync(DeckId::A), Ok(()));
        assert!(player.deck_sync(DeckId::A) && player.deck_sync(DeckId::B));
        assert!((player.deck_rate(DeckId::A) - 1.0).abs() < 1e-9);
        assert!((player.deck_rate(DeckId::B) - matched).abs() < 1e-9);

        // **A hand on its speed takes it off.**
        player.deck_do(DeckId::A, DeckOp::Speed(1.01)).unwrap();
        assert!(!player.deck_sync(DeckId::A));
        assert_eq!(player.deck_rate(DeckId::A), 1.01);

        // And a tempo past the pitch fader at half, as is and double: 128 beside 90.
        load(DeckId::B, Some(90));
        assert_eq!(
            sync(DeckId::B),
            Err(DeckRefused::OutOfReach(DeckId::B, DeckId::A))
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// **A synced deck started while the other plays waits, and a toggle cancels it** —
    /// #445, transport-keymap-spec D-9. The other deck's grid is one beat a minute with its
    /// first beat thirty seconds in, so the wait cannot end while this test runs, and each
    /// state below is the handle's alone. Toggle, pause and cue each cancel a wait without
    /// starting; a deck that is not synced starts at once; and a beatjump needs a grid.
    #[test]
    fn a_synced_start_waits_and_a_toggle_cancels_it() {
        use crate::instruction::{DeckOp, Switch};
        use deck::{DeckId, DeckNews, Grid};
        let dir = std::env::temp_dir().join(format!("gmuse-armed-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let track = dir.join("sine.wav");
        wav(&track, 48_000 * 10);
        let player = PlayerHandle::headless(PlayerConfig::default(), null::Pace::RealTime).unwrap();
        // Sync by hand here, not as tracks land: this is about the synced start.
        player.set_sync_on_load(false);
        let slow = Grid {
            bpm_milli: 1000,
            first_beat_us: 30_000_000,
            bar_phase: 0,
            analyser: 1,
        };
        for (deck, grid) in [(DeckId::A, Some(slow)), (DeckId::B, Some(slow))] {
            player
                .load_deck(
                    deck,
                    track.clone(),
                    deck::Known {
                        grid,
                        ..Default::default()
                    },
                    true,
                )
                .unwrap();
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            loop {
                assert!(std::time::Instant::now() < deadline, "never loaded");
                if let Ok(PlayerEvent::Deck {
                    deck: d,
                    news: DeckNews::Loaded { .. },
                }) = player.events().recv_timeout(Duration::from_millis(100))
                    && d == deck
                {
                    break;
                }
            }
        }
        let b = DeckId::B;
        let state = |p: &PlayerHandle| (p.deck_armed(b), p.deck_playing(b));

        // Not synced: a start is a start.
        player.deck_do(DeckId::A, DeckOp::Play).unwrap();
        player.deck_do(b, DeckOp::Play).unwrap();
        assert_eq!(state(&player), (false, true), "unsynced, it waited");
        player.deck_do(b, DeckOp::Pause).unwrap();

        player.deck_do(b, DeckOp::Sync(Switch::On)).unwrap();
        for cancel in [DeckOp::Toggle, DeckOp::Pause, DeckOp::Cue] {
            player.deck_do(b, DeckOp::Toggle).unwrap();
            assert_eq!(state(&player), (true, false), "synced, it did not wait");
            assert!(player.mixing().decks[1].armed, "the mixing does not say so");
            player.deck_do(b, cancel).unwrap();
            assert_eq!(
                state(&player),
                (false, false),
                "{cancel:?} did not cancel it"
            );
        }

        // **Beatjump**: a whole beat here is a minute, past this ten-second track, so ask
        // for a tenth of one — six seconds — from the top.
        player
            .deck_do(
                b,
                DeckOp::jump(crate::instruction::To::Time(SeekTo::Absolute(
                    Duration::ZERO,
                ))),
            )
            .unwrap();
        std::thread::sleep(Duration::from_millis(100));
        player
            .deck_do(b, DeckOp::jump(crate::instruction::To::Beats(0.1)))
            .unwrap();
        std::thread::sleep(Duration::from_millis(100));
        let at = player.deck_position(b).unwrap().as_secs_f64();
        assert!(
            (at - 6.0).abs() < 1e-3,
            "a tenth of a 1 BPM beat landed at {at}"
        );
        player
            .load_deck(b, track.clone(), deck::Known::default(), true)
            .unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while player.deck_grid(b).is_some() {
            assert!(std::time::Instant::now() < deadline, "never reloaded");
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(
            player.deck_do(b, DeckOp::jump(crate::instruction::To::Beats(4.0))),
            Err(DeckRefused::NoGrid(b))
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// **A deck does what each op says, resolved against the deck as it is** — #416. A toggle
    /// flips what it is, a relative fader and seek move from where they are, a rate past the
    /// pitch fader stops at its end. Each is read back through the deck's own readout, and
    /// the starting point is read before the op rather than assumed.
    /// **A linked low is a bass swap** — #677, the author's own case. Deck b's low killed and
    /// deck a's flat; linked, b's low turned up moves a's down by the same travel, and turned
    /// past flat it stops at flat, a at the kill: both stop at an end. b's kill switch then
    /// takes b out alone. Each expectation is worked from the travel read before the move, and
    /// the same turn unlinked is the instrument: it must leave a's low where it was.
    #[test]
    fn a_linked_low_turned_up_on_one_deck_goes_down_on_the_other() {
        use crate::instruction::{DeckOp, Switch};
        use deck::DeckId::{A, B};
        use mixing::Linked;
        let player = PlayerHandle::headless(PlayerConfig::default(), null::Pace::RealTime).unwrap();
        let (a, b) = (mixing::Focus::of(A, false), mixing::Focus::of(B, false));
        let low = |strip| player.travel_at(strip, Linked::Low).unwrap();
        let turn = |deck, at: f64| {
            player
                .deck_do(deck, DeckOp::Eq(Some(Band::Low), strip::taper::gain(at)))
                .unwrap()
        };

        // Unlinked, a turn moves one deck.
        turn(B, -100.0);
        let a_before = low(a);
        turn(B, -60.0);
        assert_eq!(low(a), a_before, "unlinked, deck a's low moved");

        turn(B, -100.0);
        player.set_link(Some(Linked::Low), Switch::On);
        assert!(player.links().has(Linked::Low) && !player.links().has(Linked::Mid));
        let (a0, b0) = (low(a), low(b));
        assert_eq!((a0, b0), (0.0, -100.0), "flat and killed to start from");

        turn(B, -60.0);
        assert_eq!(low(b), -60.0);
        assert_eq!(low(a), a0 - (-60.0 - b0), "the same travel, the other way");

        // Asked for +30, which a cannot follow: both stop where a reaches the kill.
        turn(B, 30.0);
        assert_eq!(player.strip_band(a, Band::Low), 0.0, "a at the kill");
        assert_eq!(low(b), b0 + (a0 - -100.0), "b at flat, and no further");

        // The kill switch is one deck's.
        let a_killed = player.strip_band(a, Band::Low);
        player.deck_do(B, DeckOp::Kill(Band::Low)).unwrap();
        assert_eq!(player.strip_band(b, Band::Low), 0.0);
        assert_eq!(player.strip_band(a, Band::Low), a_killed, "a kill carried");
    }

    /// **A linked fader and filter move the other way, and stop at an end** — #677. The
    /// fader's travel is 0 to 1 and the filter's −1 to 1; a relative fader move is carried as
    /// its absolute one is.
    #[test]
    fn a_linked_fader_and_filter_move_the_other_deck_the_other_way() {
        use crate::instruction::{DeckOp, Fader, Switch};
        use deck::DeckId::{A, B};
        use mixing::Linked;
        let player = PlayerHandle::headless(PlayerConfig::default(), null::Pace::RealTime).unwrap();
        let (a, b) = (mixing::Focus::of(A, false), mixing::Focus::of(B, false));
        let at = |strip, knob| player.travel_at(strip, knob).unwrap();

        player.deck_do(A, DeckOp::Fader(Fader::To(1.0))).unwrap();
        player.deck_do(B, DeckOp::Fader(Fader::To(0.0))).unwrap();
        player.set_link(Some(Linked::Fader), Switch::On);
        player.deck_do(B, DeckOp::Fader(Fader::To(0.25))).unwrap();
        assert_eq!(at(a, Linked::Fader), 0.75);
        player.deck_do(B, DeckOp::Fader(Fader::By(0.25))).unwrap();
        assert_eq!(at(a, Linked::Fader), 0.5, "a step carried as a set is");
        player.deck_do(A, DeckOp::Fader(Fader::To(1.0))).unwrap();
        assert_eq!((at(a, Linked::Fader), at(b, Linked::Fader)), (1.0, 0.0));

        player.set_link(Some(Linked::Filter), Switch::On);
        player.deck_do(A, DeckOp::Filter(0.5)).unwrap();
        assert_eq!(at(b, Linked::Filter), -0.5);
        player.deck_do(A, DeckOp::Filter(1.0)).unwrap();
        let (a0, b0) = (at(a, Linked::Filter), at(b, Linked::Filter));
        player.deck_do(A, DeckOp::Filter(-1.0)).unwrap();
        assert_eq!(
            at(b, Linked::Filter),
            b0 - (-1.0 - a0),
            "the travel a moved, the other way"
        );

        player.set_link(None, Switch::Off);
        assert_eq!(
            player.links(),
            mixing::Links::default(),
            "`link off` is every knob"
        );
    }

    /// **A link never moves the room during a rehearsal** — #677, #532. Deck a rehearses
    /// against its ghost, b held out: b's low turned moves a's ghost's and leaves a's own
    /// strip, and b's fader moves nothing else, a ghost having none. The rehearsal is set on
    /// the deck by hand, since this is the link's rule and not the rehearsal's.
    #[test]
    fn a_link_moves_the_ghost_a_rehearsal_is_against() {
        use crate::instruction::{DeckOp, Fader, Switch};
        use deck::DeckId::{A, B};
        use mixing::Linked;
        let player = PlayerHandle::headless(PlayerConfig::default(), null::Pace::RealTime).unwrap();
        let (a, ghost) = (mixing::Focus::of(A, false), mixing::Focus::of(A, true));
        player.deck_do(B, DeckOp::Eq(Some(Band::Low), 0.0)).unwrap();
        player.set_link(Some(Linked::Low), Switch::On);
        player.set_link(Some(Linked::Fader), Switch::On);
        player.deck(A).rehearsing.store(true, Ordering::Relaxed);
        let (room, ghost_before) = (
            player.strip_band(a, Band::Low),
            player.strip_band(ghost, Band::Low),
        );
        assert!(ghost_before > 0.0, "the ghost's low must have room to move");

        player
            .deck_do(B, DeckOp::Eq(Some(Band::Low), strip::taper::gain(-50.0)))
            .unwrap();
        assert_eq!(
            player.travel_at(ghost, Linked::Low),
            Some(-50.0),
            "the ghost's moved"
        );
        assert_eq!(player.strip_band(a, Band::Low), room, "the room's moved");

        let fader = player.deck_fader(A);
        player.deck_do(B, DeckOp::Fader(Fader::To(0.2))).unwrap();
        assert_eq!(player.deck_fader(A), fader, "a fader carried into the room");
    }

    /// **The kill switch brings a band back where it was** — #507, kept by the engine since
    /// #677. Deck a's low at 0.4 is killed and comes back to 0.4; its mid, set to the kill as
    /// `dd` sets it, comes back to where it was before that; and its ghost's low, at 0.7, keeps
    /// its own way back. Each level is read back before the kill and differs from flat and from
    /// the others, so a band brought back flat, or to another strip's level, shows.
    #[test]
    fn the_kill_switch_brings_a_band_back_where_it_was() {
        use crate::instruction::DeckOp;
        use deck::DeckId::A;
        let player = PlayerHandle::headless(PlayerConfig::default(), null::Pace::RealTime).unwrap();
        let (deck, ghost) = (mixing::Focus::of(A, false), mixing::Focus::of(A, true));
        player.deck_do(A, DeckOp::Eq(Some(Band::Low), 0.4)).unwrap();
        player.deck_do(A, DeckOp::Eq(Some(Band::Mid), 1.6)).unwrap();
        player.put_band(ghost, Band::Low, 0.7);
        let low = player.strip_band(deck, Band::Low);
        let mid = player.strip_band(deck, Band::Mid);
        let ghost_low = player.strip_band(ghost, Band::Low);
        let levels = [1.0, low, mid, ghost_low];
        for (i, a) in levels.iter().enumerate() {
            for b in &levels[i + 1..] {
                assert_ne!(a, b, "the levels must differ for a wrong one to show");
            }
        }

        player.deck_do(A, DeckOp::Kill(Band::Low)).unwrap();
        player.deck_do(A, DeckOp::Eq(Some(Band::Mid), 0.0)).unwrap();
        player.kill_band(ghost, Band::Low);
        assert_eq!(player.strip_band(deck, Band::Low), 0.0, "killed");
        assert_eq!(
            player.strip_band(ghost, Band::Low),
            0.0,
            "the ghost's killed"
        );

        player.deck_do(A, DeckOp::Kill(Band::Low)).unwrap();
        player.deck_do(A, DeckOp::Kill(Band::Mid)).unwrap();
        player.kill_band(ghost, Band::Low);
        assert_eq!(player.strip_band(deck, Band::Low), low);
        assert_eq!(player.strip_band(deck, Band::Mid), mid, "back from `dd`");
        assert_eq!(player.strip_band(ghost, Band::Low), ghost_low);
    }

    /// **Every knob reads back as what it was set to** — #419. One of each, each to a value
    /// the snapshot did not already hold — read before, not assumed — and the mid band and
    /// deck b alone, so a reading taken from the wrong band or the wrong deck shows.
    #[test]
    fn the_mixing_reads_back_every_knob() {
        use deck::DeckId;
        let player = PlayerHandle::headless(PlayerConfig::default(), null::Pace::RealTime).unwrap();
        let before = player.mixing();
        let want = (0.0, 0.5, 0.8, Routing::Split, 1.04, 0.3);
        assert_ne!(before.eq.mid, want.0);
        assert_ne!(before.filter, want.1);
        assert_ne!(before.cue_mix, want.2);
        assert_ne!(before.routing, want.3);
        assert_ne!(before.decks[0].rate, want.4);
        assert_ne!(before.decks[1].fader, want.5);
        assert!(!before.pfl && !before.decks[1].pfl);

        player.set_band(Some(Band::Mid), want.0);
        player.set_filter(want.1);
        player.set_cue_mix(want.2);
        player.set_routing(want.3);
        player.set_deck_rate(DeckId::A, want.4);
        player.set_deck_fader(DeckId::B, want.5);
        player.set_pfl(true);
        player.set_deck_pfl(DeckId::B, true);

        let after = player.mixing();
        assert_eq!(
            (after.eq.low, after.eq.mid, after.eq.high),
            (before.eq.low, want.0, before.eq.high)
        );
        assert_eq!(after.filter, want.1);
        assert_eq!(after.cue_mix, want.2);
        assert_eq!(after.routing, want.3);
        assert_eq!(
            (after.decks[0].rate, after.decks[1].rate),
            (want.4, before.decks[1].rate)
        );
        assert_eq!(
            (after.decks[0].fader, after.decks[1].fader),
            (before.decks[0].fader, want.5)
        );
        assert!(after.pfl);
        assert_eq!((after.decks[0].pfl, after.decks[1].pfl), (false, true));
        assert_eq!(
            after.decks[0].at, None,
            "nothing is loaded, so there is no playhead"
        );
    }

    #[test]
    fn a_deck_does_what_each_op_says() {
        use crate::instruction::{DeckOp, Fader, Switch};
        use deck::{DeckId, DeckNews};
        let dir = std::env::temp_dir().join(format!("gmuse-deck-ops-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let track = dir.join("sine.wav");
        wav(&track, 48_000 * 4);
        let player = PlayerHandle::headless(PlayerConfig::default(), null::Pace::RealTime).unwrap();
        player
            .load_deck(DeckId::A, track, deck::Known::default(), false)
            .unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        loop {
            assert!(std::time::Instant::now() < deadline, "never loaded");
            if let Ok(PlayerEvent::Deck {
                news: DeckNews::Loaded { .. },
                ..
            }) = player.events().recv_timeout(Duration::from_millis(100))
            {
                break;
            }
        }
        let a = DeckId::A;
        let settle = || std::thread::sleep(Duration::from_millis(60));

        let was = player.deck_playing(a);
        player.deck_do(a, DeckOp::Toggle).unwrap();
        assert_eq!(player.deck_playing(a), !was);
        player.deck_do(a, DeckOp::Toggle).unwrap();
        assert_eq!(player.deck_playing(a), was);

        let pfl = player.deck_pfl(a);
        player.deck_do(a, DeckOp::Pfl(Switch::Flip)).unwrap();
        assert_eq!(player.deck_pfl(a), !pfl);
        player.deck_do(a, DeckOp::Pfl(Switch::Flip)).unwrap();
        assert_eq!(
            player.deck_pfl(a),
            pfl,
            "a flip from on did not turn it off"
        );

        player.deck_do(a, DeckOp::Fader(Fader::To(0.5))).unwrap();
        let at = player.deck_fader(a);
        player.deck_do(a, DeckOp::Fader(Fader::By(0.1))).unwrap();
        assert!((player.deck_fader(a) - (at + 0.1)).abs() < 1e-6);

        player.deck_do(a, DeckOp::Speed(1.5)).unwrap();
        assert_eq!(player.deck_rate(a), *SPEED_RANGE.end());

        player
            .deck_do(
                a,
                DeckOp::jump(crate::instruction::To::Time(SeekTo::Absolute(
                    Duration::from_secs(2),
                ))),
            )
            .unwrap();
        settle();
        let at = player.deck_position(a).unwrap();
        player
            .deck_do(
                a,
                DeckOp::jump(crate::instruction::To::Time(SeekTo::Relative(-0.5))),
            )
            .unwrap();
        settle();
        let back = player.deck_position(a).unwrap();
        assert!(
            (at.as_secs_f64() - 0.5 - back.as_secs_f64()).abs() < 1e-3,
            "from {at:?} back half a second is not {back:?}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// **Underruns are zero across a playback run** — the standing measurement
    /// rule, and until #210 there was no way to assert it without a sound card.
    ///
    /// At `RealTime` the virtual clock asks for a buffer every buffer's worth
    /// of wall time, exactly as a device does, so the decoder has the same
    /// deadline it has in production. A starved ring here means a starved ring
    /// there.
    ///
    /// (`Pace::Fast` would underrun by construction: the renderer outruns the
    /// decoder on purpose, which is what makes it fast.)
    #[test]
    fn a_real_time_run_starves_nothing() {
        let dir = std::env::temp_dir().join("gmuse-null-underruns");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let track = dir.join("tone.wav");
        wav(&track, 48_000);

        let player = PlayerHandle::headless(
            PlayerConfig {
                device: None,
                rate: None,
                resample: resample::Quality::Fast,
                volume: 1.0,
                on_device_gone: Default::default(),
                recordings: None,
            },
            null::Pace::RealTime,
        )
        .expect("a player with no device");

        player.load(TrackSource::plain(&track));
        player.play();

        // Half a second of the one-second tone: long enough for the ring to
        // have been drained many times, short enough not to dominate the suite.
        let until = std::time::Instant::now() + Duration::from_millis(500);
        while std::time::Instant::now() < until {
            std::thread::sleep(Duration::from_millis(20));
        }

        assert!(
            player.position() > Duration::ZERO,
            "nothing played, so nothing was measured"
        );
        assert_eq!(
            player.underruns(),
            0,
            "the ring starved during ordinary playback"
        );
    }

    /// **A track plays through with no audio device** — #210, and the reason
    /// everything after it can be tested at all.
    ///
    /// Nothing here is a mock. The decoder, the ring and the render step are
    /// the ones that ship; only what drives the render step differs, so a
    /// position that advances is the real counter being advanced by the real
    /// renderer draining the real ring.
    #[test]
    fn a_track_plays_through_with_no_device() {
        let dir = std::env::temp_dir().join("gmuse-null-audio");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let track = dir.join("tone.wav");
        // A quarter second at 48k, which is several hundred buffers of 512.
        wav(&track, 12_000);

        let player = PlayerHandle::headless(
            PlayerConfig {
                device: None,
                rate: None,
                resample: resample::Quality::Fast,
                volume: 1.0,
                on_device_gone: Default::default(),
                recordings: None,
            },
            null::Pace::Fast,
        )
        .expect("a player with no device");

        player.load(TrackSource::plain(&track));
        player.play();

        // The renderer runs flat out, so this is bounded by the decoder rather
        // than by the audio's duration.
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while player.position() == Duration::ZERO && std::time::Instant::now() < deadline {
            std::thread::yield_now();
        }

        assert!(
            player.position() > Duration::ZERO,
            "nothing was rendered, so the position never moved"
        );
        assert_eq!(player.state(), State::Playing);
    }

    /// **A recording is the program bus and nothing else** — #412, `decks.md` §2's rule. A
    /// sine through a real-time headless player, recorded twice: with the fader up the file
    /// holds it, and with the fader down and the channel on the cue the file is silence of
    /// the same kind of length. The instrument is the first recording, made the same way.
    #[test]
    fn a_recording_hears_the_program_and_not_the_cue() {
        let dir = std::env::temp_dir().join(format!("gmuse-recording-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let track = dir.join("sine.wav");
        wav(&track, 48_000 * 4);

        let take = |fader: f32, pfl: bool| -> (record::Recorder, Vec<f32>) {
            let player = PlayerHandle::headless(
                PlayerConfig {
                    volume: fader,
                    recordings: Some(dir.join(format!("takes-{fader}-{pfl}"))),
                    ..Default::default()
                },
                null::Pace::RealTime,
            )
            .unwrap();
            player.set_pfl(pfl);
            player.load(TrackSource {
                path: track.clone(),
                gain: 1.0,
                speed: None,
            });
            player.play();
            player.record();
            std::thread::sleep(Duration::from_millis(600));
            player.stop_recording();
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            let news = loop {
                assert!(
                    std::time::Instant::now() < deadline,
                    "the recorder never said it stopped"
                );
                match player.events().recv_timeout(Duration::from_millis(100)) {
                    Ok(PlayerEvent::NeedNext) => player.set_next(None),
                    Ok(PlayerEvent::Recorder(n @ record::Recorder::Stopped { .. })) => break n,
                    Ok(PlayerEvent::Recorder(record::Recorder::Failed(why))) => panic!("{why}"),
                    _ => {}
                }
            };
            let record::Recorder::Stopped { path, .. } = &news else {
                unreachable!()
            };
            let bytes = std::fs::read(path).unwrap();
            let samples = bytes[94..]
                .as_chunks::<4>()
                .0
                .iter()
                .map(|b| f32::from_le_bytes(*b))
                .collect();
            (news, samples)
        };

        let (news, up) = take(1.0, false);
        let record::Recorder::Stopped {
            frames, dropped, ..
        } = news
        else {
            unreachable!()
        };
        assert_eq!(dropped, 0, "the writer fell behind");
        assert_eq!(
            up.len() as u64,
            frames * 2,
            "the header and the data disagree"
        );
        assert!(frames > 48_000 / 4, "only {frames} frames in 600 ms");
        let loudest = up.iter().fold(0.0f32, |m, s| m.max(s.abs()));
        assert!(
            loudest > 0.2,
            "the instrument: the fader up recorded {loudest}"
        );

        let (news, down) = take(0.0, true);
        let record::Recorder::Stopped { frames, .. } = news else {
            unreachable!()
        };
        assert!(frames > 48_000 / 4, "only {frames} frames in 600 ms");
        let loudest = down.iter().fold(0.0f32, |m, s| m.max(s.abs()));
        assert_eq!(
            loudest, 0.0,
            "the cue, or a faded-out channel, reached the recording"
        );
    }

    /// **The headless player says it has two outputs** — #412, which is what tells a view
    /// that separate routing is not in effect on it.
    #[test]
    fn the_player_knows_how_many_outputs_it_has() {
        let player = racing();
        assert_eq!(player.outputs(), 2);
        player.set_routing(Routing::Separate);
        assert_eq!(
            player.routing(),
            Routing::Separate,
            "a routing is kept on any device"
        );
    }

    /// A headless player at full speed, for the varispeed tests.
    fn racing() -> PlayerHandle {
        PlayerHandle::headless(
            PlayerConfig {
                device: None,
                rate: None,
                resample: resample::Quality::Balanced,
                volume: 1.0,
                on_device_gone: Default::default(),
                recordings: None,
            },
            null::Pace::Fast,
        )
        .expect("a player with no device")
    }

    /// Play to the end, answering "nothing follows"; the device frames it took.
    fn to_the_end(player: &PlayerHandle) -> u64 {
        let deadline = std::time::Instant::now() + Duration::from_secs(20);
        loop {
            match player.events().recv_timeout(Duration::from_millis(50)) {
                Ok(PlayerEvent::NeedNext) => player.set_next(None),
                Ok(PlayerEvent::Finished) => {
                    return player.shared().position_frames.load(Ordering::Relaxed);
                }
                Ok(_) | Err(_) => {}
            }
            assert!(
                std::time::Instant::now() < deadline,
                "the track never finished"
            );
        }
    }

    /// **Faster takes less time, and the position is still the track's** — #405.
    ///
    /// Two seconds at 1.12× is about 1.79 s of output, and the playhead must still end at
    /// two seconds: a position counted in output frames would say 1.79. **The instrument is the
    /// same track at unity**, measured the same way, so the ratio of the two is the speed
    /// whatever the resampler's delay or the ring's last partial buffer add to both.
    #[test]
    fn a_faster_record_plays_in_less_time_and_its_position_is_the_tracks() {
        let dir = std::env::temp_dir().join("gmuse-varispeed");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let track = dir.join("tone.wav");
        wav(&track, 96_000); // two seconds at 48k

        let at_unity = racing();
        at_unity.load(TrackSource::plain(&track));
        let unity_frames = to_the_end(&at_unity);
        assert!(
            unity_frames > 90_000,
            "only {unity_frames} frames at unity, so this measures nothing"
        );

        let faster = racing();
        faster.set_speed(1.12);
        faster.load(TrackSource::plain(&track));
        let fast_frames = to_the_end(&faster);

        let ratio = unity_frames as f64 / fast_frames as f64;
        assert!(
            (ratio - 1.12).abs() < 0.01,
            "played {ratio:.3}x as fast, not 1.12x"
        );
        let at = faster.position().as_secs_f64();
        assert!(
            (at - 2.0).abs() < 0.05,
            "the position ended at {at:.3}s, not the track's 2s"
        );
        assert!((faster.speed() - 1.12).abs() < 1e-9);
    }

    /// **Each side of a join plays at its own speed, and the position follows** — #407.
    ///
    /// Two seconds at 1.0, then two at 1.12 spliced on gaplessly: the output is 2 s plus
    /// 2/1.12 s, the speed changes when the second track is heard, and its position ends at
    /// its own two seconds. A splice opened at the first track's speed would come out 4 s
    /// long; a segment that kept 1.0 across the join would end the position at 1.79 s.
    #[test]
    fn a_gapless_join_changes_speed_when_the_next_track_is_heard() {
        let dir = std::env::temp_dir().join("gmuse-tempo-join");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (a, b) = (dir.join("a.wav"), dir.join("b.wav"));
        wav(&a, 96_000);
        wav(&b, 96_000);

        let player = racing();
        player.load(TrackSource {
            speed: Some(1.0),
            ..TrackSource::plain(&a)
        });
        let mut spliced = false;
        let mut loaded = 0;
        let deadline = std::time::Instant::now() + Duration::from_secs(20);
        let frames = loop {
            match player.events().recv_timeout(Duration::from_millis(50)) {
                Ok(PlayerEvent::NeedNext) if !spliced => {
                    spliced = true;
                    player.set_next(Some(TrackSource {
                        speed: Some(1.12),
                        ..TrackSource::plain(&b)
                    }));
                }
                Ok(PlayerEvent::NeedNext) => player.set_next(None),
                Ok(PlayerEvent::Loaded { .. }) => loaded += 1,
                Ok(PlayerEvent::Finished) => {
                    break player.shared().position_frames.load(Ordering::Relaxed);
                }
                Ok(_) | Err(_) => {}
            }
            assert!(std::time::Instant::now() < deadline, "never finished");
        };
        assert!(
            spliced && loaded == 2,
            "the join never happened, so this asks nothing"
        );
        let want = 96_000.0 + 96_000.0 / 1.12;
        assert!(
            (frames as f64 - want).abs() < 1_500.0,
            "{frames} frames out, wanted {want:.0}"
        );
        assert!(
            (player.speed() - 1.12).abs() < 1e-9,
            "the speed did not follow the join"
        );
        let at = player.position().as_secs_f64();
        assert!(
            (at - 2.0).abs() < 0.05,
            "the second track ended at {at:.3}s, not 2s"
        );
    }

    /// **Key lock holds through gapless joins at three speeds** — #501. Two seconds each at 1.0,
    /// 1.08 and 1.12, key-locked, spliced on as they would be under a tempo target: the first
    /// has no stretcher, the second makes one mid-stream, and the third is stretched on from it.
    /// The output is the sum of each over its speed, and the position ends at the last one's two
    /// seconds — worked here from the speeds; the second join is where the stretcher's read-ahead
    /// has to be counted, 0.15 s of it. That the stretcher is carried rather than started again
    /// is not something these numbers tell apart: both are right in length and place.
    /// And a build without key lock refuses it.
    #[test]
    fn key_lock_holds_through_joins_at_three_speeds() {
        let player = racing();
        if !deck::KEY_LOCK {
            assert_eq!(player.set_keylock(true), Err(DeckRefused::NoKeyLock));
            return;
        }
        let dir = std::env::temp_dir().join(format!("gmuse-lock-joins-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let speeds = [1.0, 1.08, 1.12];
        let paths: Vec<_> = (0..3).map(|i| dir.join(format!("{i}.wav"))).collect();
        for path in &paths {
            wav(path, 96_000);
        }
        let source = |i: usize| TrackSource {
            speed: Some(speeds[i]),
            ..TrackSource::plain(&paths[i])
        };
        assert_eq!(player.set_keylock(true), Ok(()));
        assert!(player.keylock() && player.mixing().keylock);
        player.load(source(0));
        let mut next = 1;
        let mut loaded = 0;
        let deadline = std::time::Instant::now() + Duration::from_secs(30);
        let frames = loop {
            match player.events().recv_timeout(Duration::from_millis(50)) {
                Ok(PlayerEvent::NeedNext) if next < 3 => {
                    player.set_next(Some(source(next)));
                    next += 1;
                }
                Ok(PlayerEvent::NeedNext) => player.set_next(None),
                Ok(PlayerEvent::Loaded { .. }) => loaded += 1,
                Ok(PlayerEvent::Finished) => {
                    break player.shared().position_frames.load(Ordering::Relaxed);
                }
                Ok(_) | Err(_) => {}
            }
            assert!(std::time::Instant::now() < deadline, "never finished");
        };
        assert_eq!(loaded, 3, "the joins never happened, so this asks nothing");
        let want: f64 = speeds.iter().map(|s| 96_000.0 / s).sum();
        assert!(
            (frames as f64 - want).abs() < 1_500.0,
            "{frames} frames out, wanted {want:.0}"
        );
        let at = player.position().as_secs_f64();
        assert!(
            (at - 2.0).abs() < 0.05,
            "the last ended at {at:.3}s, not 2s"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// **Past the pitch fader's range is its end, not an error** — #405. The `:` line
    /// refuses `speed 40` by name; a client sending the factor directly is clamped.
    #[test]
    fn a_speed_past_the_range_is_held_at_its_end() {
        let player = racing();
        for (asked, held) in [(1.25, 1.16), (0.5, 0.84), (1.05, 1.05)] {
            player.set_speed(asked);
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            while (player.speed() - held).abs() > 1e-9 && std::time::Instant::now() < deadline {
                std::thread::yield_now();
            }
            assert!(
                (player.speed() - held).abs() < 1e-9,
                "{asked} became {}",
                player.speed()
            );
        }
    }

    /// **A speed change does not move the playhead** — #405. It is a seek to where the
    /// playhead is, at the new speed: paused at one second, still one second after, and the
    /// track still ends at its own length.
    #[test]
    fn changing_speed_mid_track_keeps_the_place() {
        let dir = std::env::temp_dir().join("gmuse-varispeed-mid");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let track = dir.join("tone.wav");
        wav(&track, 192_000); // four seconds

        let player = racing();
        player.load(TrackSource::plain(&track));
        player.pause();
        player.seek(SeekTo::Absolute(Duration::from_secs(1)));
        let settle = |want: f64| {
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            while (player.position().as_secs_f64() - want).abs() > 0.02
                && std::time::Instant::now() < deadline
            {
                std::thread::yield_now();
            }
            player.position().as_secs_f64()
        };
        let before = settle(1.0);
        assert!(
            (before - 1.0).abs() < 0.02,
            "the seek never landed: {before:.3}s"
        );

        player.set_speed(1.1);
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while (player.speed() - 1.1).abs() > 1e-9 && std::time::Instant::now() < deadline {
            std::thread::yield_now();
        }
        assert!((player.speed() - 1.1).abs() < 1e-9, "the speed never took");
        let after = player.position().as_secs_f64();
        assert!(
            (after - 1.0).abs() < 0.02,
            "a speed change moved the playhead to {after:.3}s"
        );

        player.play();
        to_the_end(&player);
        let end = player.position().as_secs_f64();
        assert!(
            (end - 4.0).abs() < 0.05,
            "ended at {end:.3}s, not the track's 4s"
        );
    }

    fn db(gain: f32) -> f32 {
        20.0 * gain.log10()
    }

    /// The property the whole change exists for: a step of the fader moves the
    /// level by the same number of decibels wherever it is taken.
    ///
    /// Under the old raw-amplitude mapping this failed badly — a 5% step was
    /// 0.45dB at the top and 6dB near the bottom — and that spread *is* the
    /// bug. Testing the curve's shape at a few points would not have caught
    /// it; testing the step does.
    #[test]
    fn every_step_of_the_fader_is_the_same_number_of_decibels() {
        const STEP: f32 = 0.05;
        let mut position = STEP;
        let mut steps = Vec::new();
        while position + STEP <= 1.0 + 1e-6 {
            let change = db(gain_for(position + STEP)) - db(gain_for(position));
            steps.push(change);
            position += STEP;
        }
        assert!(steps.len() > 15, "not enough of the range covered");

        let expected = VOLUME_DB_RANGE * STEP;
        for change in &steps {
            assert!(
                (change - expected).abs() < 0.01,
                "a {STEP} step moved {change:.3}dB, expected {expected:.3}dB; \
                 steps were {steps:?}"
            );
        }
    }

    /// 5% of a 60dB range is 3dB, which is both well above the ~1dB a listener
    /// can notice and small enough to tune with. Pinned because the range and
    /// the default step have to be chosen together to land here.
    #[test]
    fn the_default_step_is_three_decibels() {
        let change = db(gain_for(1.0)) - db(gain_for(0.95));
        assert!((change - 3.0).abs() < 0.01, "a 5% step moved {change:.3}dB");
    }

    #[test]
    fn the_fader_spans_sixty_decibels_below_unity() {
        assert!(
            (gain_for(1.0) - 1.0).abs() < 1e-6,
            "100% must be unity gain"
        );
        assert!(
            (db(gain_for(f32::EPSILON)) + VOLUME_DB_RANGE).abs() < 0.01,
            "the bottom of the fader should be -{VOLUME_DB_RANGE}dB"
        );
    }

    /// A fader wound to the bottom is off, not merely very quiet. The formula
    /// alone would give -60dB, which is audible in a quiet room.
    #[test]
    fn zero_is_true_silence() {
        assert_eq!(gain_for(0.0), 0.0);
        assert_eq!(gain_for(-1.0), 0.0);
    }

    /// The change alters the shape of the control, not how loud it can get:
    /// the ceiling is the +6dB it always was.
    #[test]
    fn the_ceiling_is_unchanged_at_plus_six_decibels() {
        assert!((gain_for(MAX_POSITION) - MAX_GAIN).abs() < 1e-3);
        assert!((db(gain_for(MAX_POSITION)) - 6.02).abs() < 0.01);
        assert_eq!(gain_for(99.0), MAX_GAIN, "the clamp must hold");
    }

    /// Half the fader is a large cut, not the -6dB a raw multiplier gave.
    #[test]
    fn half_the_fader_is_half_the_range() {
        assert!((db(gain_for(0.5)) + 30.0).abs() < 0.01);
    }
}
