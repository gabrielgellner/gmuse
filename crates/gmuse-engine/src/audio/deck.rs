//! **A deck: a whole track in memory, read at a fractional playhead** — #416,
//! `docs/design/decks.md` §1, §6 and §7.
//!
//! The player streams: a decoder thread pushes frames through a ring and the render step
//! drains it, so it can only go forward at the speed it was decoded for. A deck holds the
//! whole recording, decoded once at its own rate, and the render step reads it wherever the
//! playhead is. That is what makes its rate a knob rather than a seek: moving it changes how
//! far the playhead steps per output frame, and nothing is flushed, so nothing clicks.
//!
//! **Three threads touch a deck, and only one of them frees memory.**
//!
//! ```text
//!   handle ──LoadCmd──▶ loader: decode whole file ──Load──▶ render step: swap it in
//!                       loader: drop it          ◀──Box── render step: the one it replaced
//! ```
//!
//! The loader decodes and owns the allocation; the render step only moves a `Box` from one
//! ring into its slot and the old one into the other ring (I2). The knobs are atomics in
//! [`DeckShared`], read once per stretch of the bus.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, Ordering};
use std::time::Duration;

use crossbeam_channel::{Receiver, RecvTimeoutError, Sender};

use super::BUS_CHANNELS as BUS;
use super::device::Fade;
use super::{PlayerEvent, Shared};

/// How many decks there are. Two is what a mix needs and what §1 names.
pub const DECKS: usize = 2;

/// Loads in flight to the render step at once. One per deck, and one spare, so a deck
/// reloaded quickly is not held up by the other's.
const LOAD_SLOTS: usize = DECKS + 1;

/// Buffers coming back to be freed. More than can ever be owed, so the render step never
/// holds one it cannot return: it takes a load only when this has room.
const RETIRE_SLOTS: usize = 2 * LOAD_SLOTS;

/// How often the loader looks for buffers to free and loads that arrived, when nobody is
/// asking it for anything.
const LOADER_TICK: Duration = Duration::from_millis(50);

/// **A phrase, in bars, unless a deck is told otherwise** — #518, `deck-navigation.md` N-10:
/// eight is the common case in the music this is for.
pub const PHRASE_BARS: u8 = 8;

/// Which deck.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DeckId {
    A,
    B,
}

impl DeckId {
    pub const ALL: [DeckId; DECKS] = [DeckId::A, DeckId::B];

    pub fn index(self) -> usize {
        match self {
            DeckId::A => 0,
            DeckId::B => 1,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            DeckId::A => "a",
            DeckId::B => "b",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "a" | "A" => Some(DeckId::A),
            "b" | "B" => Some(DeckId::B),
            _ => None,
        }
    }
}

/// **A track's overview**: the peak of each of [`OVERVIEW_BINS`] equal stretches, scaled so
/// 255 is full scale. Shared, because the news, the handle and a request all hand out the one.
pub type Overview = Arc<[u8]>;

/// How many stretches an overview has: more than any strip is wide, and a few hundred bytes.
pub const OVERVIEW_BINS: usize = 512;

/// **The overview of interleaved stereo `samples`** — #426. On the loader thread, once a load,
/// beside the decode it follows; never on the render step.
pub fn overview(samples: &[f32]) -> Overview {
    let frames = samples.len() / BUS;
    if frames == 0 {
        return Arc::from(vec![0u8; OVERVIEW_BINS]);
    }
    (0..OVERVIEW_BINS)
        .map(|bin| {
            let from = bin * frames / OVERVIEW_BINS;
            let to = ((bin + 1) * frames / OVERVIEW_BINS)
                .max(from + 1)
                .min(frames);
            let peak = samples[from * BUS..to * BUS]
                .iter()
                .fold(0.0f32, |m, s| m.max(s.abs()));
            (peak.min(1.0) * 255.0).round() as u8
        })
        .collect()
}

/// **The whole recording, decoded once**: stereo-interleaved `f32` at the file's own rate.
/// Nothing is resampled here; the playhead reads it at whatever rate the device runs.
#[derive(Debug)]
pub struct Buffer {
    pub samples: Vec<f32>,
    /// The file's sample rate.
    pub rate: u32,
    /// Which load this is, so the loader can tell when the render step has it.
    pub id: u64,
    /// **Where its beats fall** (#442), with the samples, so the render step can keep it on
    /// the other deck's beat (#444) without asking anyone.
    pub grid: Option<Grid>,
    /// **The trim it arrives with**, in dB — #452: its ReplayGain, so a quiet master and a
    /// loud one meet at the fader. Set on the deck when the buffer is, and not before.
    pub trim_db: f32,
    /// **The phrase it arrives with**, in bars — #538: what the library keeps for it, or 0 for
    /// [`PHRASE_BARS`]. Set on the deck when the buffer is, as the trim is.
    pub phrase: u8,
    /// **Where its phrase count restarts** — #635, as the library keeps them.
    pub phrase_starts: PhraseStarts,
    /// **Where a person heard its 1** — #638, as the library keeps it.
    pub downbeat: Option<f32>,
    /// **Taking over from the player** (#453): when it lands it starts at the player's
    /// position, in the buffer that stops the player, rather than paused at its top.
    pub handover: bool,
}

impl Buffer {
    pub fn frames(&self) -> usize {
        self.samples.len() / BUS
    }
}

/// A buffer on its way to a deck.
#[derive(Debug)]
pub struct Load {
    deck: DeckId,
    buffer: Box<Buffer>,
}

/// **A deck's knobs and readouts**, between the handle and the render step.
///
/// Every `f64` and `f32` is stored as its bits. The handle writes the knobs; the render step
/// writes the readouts (`playhead`, `frames`, `source_rate`, `loaded`) and, at the end of the
/// track, `playing`.
#[derive(Debug)]
pub struct DeckShared {
    pub playing: AtomicBool,
    /// The rate, 1.0 as cut. Moves the pitch with the speed, like a record.
    pub rate: AtomicU64,
    /// The channel fader, as a linear gain.
    pub fader: AtomicU32,
    /// The fader position the user set, which the gain above is a function of.
    pub position: AtomicU32,
    /// Pre-fader listen.
    pub pfl: AtomicBool,
    /// A seek: `seek_to` (source frames) is written first, then `seek_seq` is bumped.
    pub seek_seq: AtomicU64,
    pub seek_to: AtomicU64,
    /// The cue point, in source frames. The handle's, but cleared by the render step when a
    /// new track arrives, so a cue never outlives its track.
    pub cue: AtomicU64,
    /// Where the playhead is, in source frames.
    pub playhead: AtomicU64,
    /// The loaded track's length in frames and its rate; zero with nothing loaded.
    pub frames: AtomicU64,
    pub source_rate: AtomicU32,
    /// The id of the buffer the render step holds; 0 for none.
    pub loaded: AtomicU64,
    /// **Kept on the other deck's beat** (#444). The handle sets it; the render step clears
    /// it when it no longer can — a track with no grid, or a tempo past the pitch fader — and
    /// sets it on a track loaded beside a synced deck (#491). With both decks synced, the one
    /// the room is hearing [leads](leads).
    pub sync: AtomicBool,
    /// **Key lock** (#482): its speed moves without its pitch. A deck's, not a track's, so it
    /// stays as set across loads.
    pub keylock: AtomicBool,
    /// **The speed sync has it at**, without the nudge: the render step's, while synced.
    pub synced_rate: AtomicU64,
    /// **Waiting for the other deck's beat to start** (#445). The handle sets it; the render
    /// step clears it and sets `playing` on the frame the beat falls on.
    pub armed: AtomicBool,
    /// **Sync on as a track lands** — the author's default (2026-12-06), the `sync_on_load`
    /// setting: a track landing on this deck is synced to the other, by the render step, which
    /// takes it off again at once if it cannot be kept — the other deck empty or ungridded, or
    /// out of reach — as it always has.
    pub sync_on_load: AtomicBool,
    /// **The other deck's beat to start on, landing** — #623, `phrasing.md` PH-3: `f64` bits in
    /// the other deck's grid, NaN for none. Set with `armed` by `deck_land`; the render step
    /// starts on it as on a synced start's beat, and if it has passed by then, on the same place
    /// [`Self::land_every`] beats on — a phrase — so the landing still lands.
    pub land_at: AtomicU64,
    /// The other deck's phrase in beats, for a landing that has to wait for the next.
    pub land_every: AtomicU64,
    /// **The trim** (#452): as a linear gain for the render step, and in dB as it was set.
    /// The render step writes both when a track arrives with its own.
    pub trim: AtomicU32,
    pub trim_db: AtomicU32,
    /// **The deck's strip** (#452), as the player's: each band a linear gain, the filter
    /// knob −1 to +1.
    pub eq_low: AtomicU32,
    pub eq_mid: AtomicU32,
    pub eq_high: AtomicU32,
    pub filter: AtomicU32,
    /// **When it last started**, as a count of starts across both decks (#456) — so of two
    /// decks sounding, the one started last is the one a mix was heading to.
    pub started: AtomicU64,
    /// **The ghost** (#514, `decks.md` §10): a second playhead on the same buffer, heard on
    /// the cue bus and never the program, so the room hears the deck and the headphones hear
    /// it somewhere else. The handle sets it; a load clears it.
    pub ghost: AtomicBool,
    /// **Whether the ghost plays** — its own transport, apart from the deck's: it arrives
    /// paused, to be lined up first. The render step clears it at the end of the track.
    pub ghost_playing: AtomicBool,
    /// **The ghost's cue point**, in source frames: D-14's, as the deck's `cue` is.
    pub ghost_cue: AtomicU64,
    /// Where to put the ghost, as `seek_to` and `seek_seq` are the playhead's.
    pub ghost_seq: AtomicU64,
    pub ghost_to: AtomicU64,
    /// **Where the ghost is**, in source frames: the render step's.
    pub ghost_at: AtomicU64,
    /// **A motion waiting for its beat** (#522): `jump_by` source frames, made at the next of
    /// this deck's own beats (`jump_unit` 1) or bars (4), posted as a seek is — the amount and
    /// unit first, then `jump_seq` bumped — and `jump_done` the last the render step made.
    pub jump_seq: AtomicU64,
    pub jump_by: AtomicU64,
    /// **Or a place to be at the beat** (#226), in source frames, NaN for none: a quantized hot
    /// cue is "be at `b` on the next bar", and only the render step knows where the deck is when
    /// that bar comes — so it makes the difference then. Added to by a motion posted after it.
    pub jump_to: AtomicU64,
    pub jump_unit: AtomicU32,
    pub jump_done: AtomicU64,
    /// **The last of `seek_seq` the render step has done** (#518), as `ghost_done` is the
    /// ghost's: so a motion made before the last has landed moves on from where it is going.
    pub seek_done: AtomicU64,
    /// **This deck's phrase, in bars** — #518, `deck-navigation.md` N-10: 0 for
    /// [`PHRASE_BARS`], else what `:phrase` set. A load puts the default back.
    pub phrase_bars: AtomicU8,
    /// **Where this deck's phrase count restarts** — #635, `phrasing.md` §9: each a place in
    /// the track in seconds as `f32` bits, NaN for none. A load sets the track's own; `:phrase
    /// start` adds and takes away.
    pub phrase_starts: [AtomicU32; gmuse_ids::phrasing::MOST],
    /// **A jump waiting for a beat rather than a unit** — #635: the beat, in the deck's grid, as
    /// `f64` bits, NaN for none. A runway's jump waits for the next phrase boundary, which phrase
    /// starts make something only the control side can work out.
    pub jump_at: AtomicU64,
    /// **Where a person heard the 1** — #638: a place in the track in seconds as `f32` bits,
    /// NaN for the analyser's. Every reading of the deck's grid takes its `bar_phase` from it, so
    /// bars, phrases and a synced start's 1 on 1 all move with it.
    pub downbeat: AtomicU32,
    /// **The last of `ghost_seq` the render step has done** (#517), so the handle can tell a
    /// move still on its way from one that has landed, and move on from where it is going.
    pub ghost_done: AtomicU64,
    /// **Its loop** (#574, `loops.md` L-1), and **its ghost's** (#578, L-2): each a target's own.
    pub deck_loop: Looped,
    pub ghost_loop: Looped,
    /// **Held out of the program** (#532, `decks.md` §10 step 3): the other deck is being
    /// rehearsed against, so this one's fader and strip are practised in the cue alone, and the
    /// room — and the recorder, which taps the program — never hears it.
    pub held: AtomicBool,
    /// **Its ghost is being rehearsed against** (#532), the other deck held out.
    pub rehearsing: AtomicBool,
    /// **The ghost's own strip** (#532): its bands as linear gains and its filter knob, apart
    /// from the deck's, so a bass swap can be practised on both sides of a rehearsal.
    pub ghost_eq_low: AtomicU32,
    pub ghost_eq_mid: AtomicU32,
    pub ghost_eq_high: AtomicU32,
    pub ghost_filter: AtomicU32,
    /// **Where each band was before it was killed** (#507, kept here since #677): low, mid and
    /// high as linear gains, the deck's and then its ghost's, so the kill switch brings a band
    /// back to where it was. Zero is nothing kept, and the band comes back flat.
    pub unkilled: [AtomicU32; 3],
    pub ghost_unkilled: [AtomicU32; 3],
}

/// **A target's loop** — #574, #578: in and out in source frames, and whether it is on. A
/// seqlock with the handle its one writer — `seq` odd while it writes — so the render step never
/// reads one loop's in with another's out.
#[derive(Debug)]
pub struct Looped {
    seq: AtomicU64,
    from: AtomicU64,
    to: AtomicU64,
    on: AtomicBool,
}

impl Looped {
    fn new() -> Self {
        Looped {
            seq: AtomicU64::new(0),
            from: AtomicU64::new(0.0f64.to_bits()),
            to: AtomicU64::new(0.0f64.to_bits()),
            on: AtomicBool::new(false),
        }
    }

    /// **Set it**: `from` to `to` in source frames, on or off; an empty stretch is no loop.
    pub fn post(&self, from: f64, to: f64, on: bool) {
        self.seq.fetch_add(1, Ordering::AcqRel);
        self.from.store(from.to_bits(), Ordering::Relaxed);
        self.to.store(to.to_bits(), Ordering::Relaxed);
        self.on.store(on && to > from, Ordering::Relaxed);
        self.seq.fetch_add(1, Ordering::Release);
    }

    /// **As last set**: from, to and on, or `None` with none — or while the handle is part way
    /// through setting one, when the render step reads it again next time.
    pub fn read(&self) -> Option<(f64, f64, bool)> {
        let seq = self.seq.load(Ordering::Acquire);
        if !seq.is_multiple_of(2) {
            return None;
        }
        let from = f64::from_bits(self.from.load(Ordering::Relaxed));
        let to = f64::from_bits(self.to.load(Ordering::Relaxed));
        let on = self.on.load(Ordering::Relaxed);
        (self.seq.load(Ordering::Acquire) == seq && to > from).then_some((from, to, on))
    }

    /// **What the render step plays**, read into `looping` when the sequence has moved past
    /// `seen` — and left for next time if the handle is part way through a write.
    fn refresh(&self, seen: &mut u64, looping: &mut Option<(f64, f64)>, frames: f64) {
        let seq = self.seq.load(Ordering::Acquire);
        if seq == *seen || !seq.is_multiple_of(2) {
            return;
        }
        match self.read() {
            Some((from, to, on)) => *looping = on.then_some((from, to.min(frames))),
            None if self.seq.load(Ordering::Acquire) == seq => *looping = None,
            None => return,
        }
        *seen = seq;
    }
}

impl DeckShared {
    pub(super) fn new() -> Self {
        DeckShared {
            playing: AtomicBool::new(false),
            rate: AtomicU64::new(1.0f64.to_bits()),
            fader: AtomicU32::new(1.0f32.to_bits()),
            position: AtomicU32::new(1.0f32.to_bits()),
            pfl: AtomicBool::new(false),
            seek_seq: AtomicU64::new(0),
            seek_to: AtomicU64::new(0),
            cue: AtomicU64::new(0.0f64.to_bits()),
            playhead: AtomicU64::new(0.0f64.to_bits()),
            frames: AtomicU64::new(0),
            source_rate: AtomicU32::new(0),
            loaded: AtomicU64::new(0),
            sync: AtomicBool::new(false),
            // **Key lock on by default** (the author's, 2026-12-06), where this build has it.
            keylock: AtomicBool::new(KEY_LOCK),
            synced_rate: AtomicU64::new(1.0f64.to_bits()),
            armed: AtomicBool::new(false),
            sync_on_load: AtomicBool::new(true),
            land_at: AtomicU64::new(f64::NAN.to_bits()),
            land_every: AtomicU64::new(0.0f64.to_bits()),
            trim: AtomicU32::new(1.0f32.to_bits()),
            trim_db: AtomicU32::new(0.0f32.to_bits()),
            eq_low: AtomicU32::new(1.0f32.to_bits()),
            eq_mid: AtomicU32::new(1.0f32.to_bits()),
            eq_high: AtomicU32::new(1.0f32.to_bits()),
            filter: AtomicU32::new(0.0f32.to_bits()),
            started: AtomicU64::new(0),
            ghost: AtomicBool::new(false),
            ghost_playing: AtomicBool::new(false),
            ghost_cue: AtomicU64::new(0.0f64.to_bits()),
            ghost_seq: AtomicU64::new(0),
            ghost_to: AtomicU64::new(0.0f64.to_bits()),
            ghost_at: AtomicU64::new(0.0f64.to_bits()),
            ghost_done: AtomicU64::new(0),
            deck_loop: Looped::new(),
            ghost_loop: Looped::new(),
            held: AtomicBool::new(false),
            rehearsing: AtomicBool::new(false),
            ghost_eq_low: AtomicU32::new(1.0f32.to_bits()),
            ghost_eq_mid: AtomicU32::new(1.0f32.to_bits()),
            ghost_eq_high: AtomicU32::new(1.0f32.to_bits()),
            ghost_filter: AtomicU32::new(0.0f32.to_bits()),
            unkilled: Default::default(),
            ghost_unkilled: Default::default(),
            seek_done: AtomicU64::new(0),
            jump_seq: AtomicU64::new(0),
            jump_by: AtomicU64::new(0.0f64.to_bits()),
            jump_to: AtomicU64::new(f64::NAN.to_bits()),
            jump_unit: AtomicU32::new(1),
            jump_done: AtomicU64::new(0),
            phrase_bars: AtomicU8::new(0),
            phrase_starts: std::array::from_fn(|_| AtomicU32::new(f32::NAN.to_bits())),
            jump_at: AtomicU64::new(f64::NAN.to_bits()),
            downbeat: AtomicU32::new(f32::NAN.to_bits()),
        }
    }

    pub fn playhead(&self) -> f64 {
        f64::from_bits(self.playhead.load(Ordering::Relaxed))
    }

    pub fn rate(&self) -> f64 {
        f64::from_bits(self.rate.load(Ordering::Relaxed))
    }

    /// Ask the render step to move the playhead, in source frames — as far back as the
    /// [lead-in](LEAD_IN_SECONDS) before the top.
    pub fn seek(&self, to: f64) {
        let earliest = -LEAD_IN_SECONDS * f64::from(self.source_rate.load(Ordering::Relaxed));
        self.seek_to
            .store(to.max(earliest).to_bits(), Ordering::Relaxed);
        self.seek_seq.fetch_add(1, Ordering::Release);
    }

    /// **Where the playhead is going, in seconds** (#518): where it was last sent while the
    /// render step has not yet put it there, and where it is once it has — as
    /// [`Self::ghost_place`] is the ghost's. `None` with nothing loaded.
    pub fn place(&self) -> Option<f64> {
        let rate = self.source_rate.load(Ordering::Relaxed);
        if rate == 0 {
            return None;
        }
        let pending =
            self.seek_seq.load(Ordering::Acquire) != self.seek_done.load(Ordering::Acquire);
        let frames = if pending {
            f64::from_bits(self.seek_to.load(Ordering::Relaxed))
        } else {
            self.playhead()
        };
        Some(frames / f64::from(rate))
    }

    /// **Post a jump for the next beat or bar** (#522): `by` source frames at the next of the
    /// deck's beats (`unit` 1) or bars (4). One not yet made is added to, so two motions faster
    /// than a beat land where both put it, at the later of the two units.
    pub fn jump_on_the_beat(&self, by: f64, unit: u32) {
        let (asked, done) = (
            self.jump_seq.load(Ordering::Acquire),
            self.jump_done.load(Ordering::Acquire),
        );
        let (before, unit) = if asked != done {
            (
                f64::from_bits(self.jump_by.load(Ordering::Relaxed)),
                unit.max(self.jump_unit.load(Ordering::Relaxed)),
            )
        } else {
            // A beat to wait for is a jump's that has been made (#635), and so is a place.
            self.jump_at.store(f64::NAN.to_bits(), Ordering::Relaxed);
            self.jump_to.store(f64::NAN.to_bits(), Ordering::Relaxed);
            (0.0, unit)
        };
        self.add_to_the_jump(before, by);
        self.jump_unit.store(unit, Ordering::Relaxed);
        self.jump_seq.fetch_add(1, Ordering::Release);
    }

    /// **`by` more onto the jump waiting**: onto its place if it is going to one (#226), else
    /// onto its distance — `before`, what it was.
    fn add_to_the_jump(&self, before: f64, by: f64) {
        let to = f64::from_bits(self.jump_to.load(Ordering::Relaxed));
        if to.is_finite() {
            self.jump_to.store((to + by).to_bits(), Ordering::Relaxed);
        } else {
            self.jump_by
                .store((before + by).to_bits(), Ordering::Relaxed);
        }
    }

    /// **Post a place to be at the next beat or bar** (#226): `to` source frames, made at the
    /// next of the deck's beats (`unit` 1) or bars (4) — a quantized hot cue. It replaces any
    /// jump waiting, which it would have overruled when made.
    pub fn jump_to_on_the_beat(&self, to: f64, unit: u32) {
        self.jump_at.store(f64::NAN.to_bits(), Ordering::Relaxed);
        self.post_place(to, unit);
    }

    /// **Post a place to be at beat `at`** of the grid (#226) — a phrase's first, which only the
    /// control side can find.
    pub fn jump_to_at_the_beat(&self, to: f64, at: f64) {
        self.jump_at.store(at.to_bits(), Ordering::Relaxed);
        self.post_place(to, 1);
    }

    fn post_place(&self, to: f64, unit: u32) {
        self.jump_by.store(0.0f64.to_bits(), Ordering::Relaxed);
        self.jump_to.store(to.to_bits(), Ordering::Relaxed);
        self.jump_unit.store(unit, Ordering::Relaxed);
        self.jump_seq.fetch_add(1, Ordering::Release);
    }

    /// **The jump waiting for its beat, in seconds** — #522, 0 with none. A place to be (#226)
    /// counts as how far it is from the playhead now.
    pub fn jump_waiting(&self) -> f64 {
        let rate = self.source_rate.load(Ordering::Relaxed);
        if rate == 0
            || self.jump_seq.load(Ordering::Acquire) == self.jump_done.load(Ordering::Acquire)
        {
            return 0.0;
        }
        let to = f64::from_bits(self.jump_to.load(Ordering::Relaxed));
        let by = if to.is_finite() {
            to - self.playhead()
        } else {
            f64::from_bits(self.jump_by.load(Ordering::Relaxed))
        };
        by / f64::from(rate)
    }

    /// **Where this deck's phrase count restarts** (#635), as the library keeps them.
    pub fn phrase_starts(&self) -> PhraseStarts {
        std::array::from_fn(|i| {
            let at = f32::from_bits(self.phrase_starts[i].load(Ordering::Relaxed));
            at.is_finite().then_some(at)
        })
    }

    /// Put a deck's phrase starts, all of them.
    pub fn set_phrase_starts(&self, starts: &PhraseStarts) {
        for (slot, at) in self.phrase_starts.iter().zip(starts) {
            slot.store(at.unwrap_or(f32::NAN).to_bits(), Ordering::Relaxed);
        }
    }

    /// **Where a person heard the 1** (#638), or `None` for the analyser's.
    pub fn downbeat(&self) -> Option<f32> {
        let at = f32::from_bits(self.downbeat.load(Ordering::Relaxed));
        at.is_finite().then_some(at)
    }

    /// Put the 1 where a person heard it, or back with `None`.
    pub fn set_downbeat(&self, at: Option<f32>) {
        self.downbeat
            .store(at.unwrap_or(f32::NAN).to_bits(), Ordering::Relaxed);
    }

    /// **A grid as this deck counts it** (#638): with its 1 where a person put it, if anyone did.
    pub fn corrected(&self, grid: Grid) -> Grid {
        match self.downbeat() {
            Some(at) => grid.with_downbeat_at(f64::from(at)),
            None => grid,
        }
    }

    /// **Post a jump for a beat** (#635): `by` source frames when the deck reaches beat `at` of
    /// its grid. One not yet made is added to, and waits for the later beat.
    pub fn jump_at_the_beat(&self, by: f64, at: f64) {
        let pending =
            self.jump_seq.load(Ordering::Acquire) != self.jump_done.load(Ordering::Acquire);
        let before = if pending {
            f64::from_bits(self.jump_by.load(Ordering::Relaxed))
        } else {
            self.jump_to.store(f64::NAN.to_bits(), Ordering::Relaxed);
            0.0
        };
        let held = f64::from_bits(self.jump_at.load(Ordering::Relaxed));
        let at = if pending && held.is_finite() {
            at.max(held)
        } else {
            at
        };
        self.add_to_the_jump(before, by);
        self.jump_at.store(at.to_bits(), Ordering::Relaxed);
        self.jump_seq.fetch_add(1, Ordering::Release);
    }

    /// **This deck's phrase, in bars** — #518: what `:phrase` set, or [`PHRASE_BARS`].
    pub fn phrase(&self) -> u8 {
        match self.phrase_bars.load(Ordering::Relaxed) {
            0 => PHRASE_BARS,
            bars => bars,
        }
    }

    /// **Set the loop** (#574): `from` to `to` in source frames, on or off. The handle's alone —
    /// the seqlock has one writer — and an empty stretch (`to <= from`) is no loop.
    pub fn post_loop(&self, from: f64, to: f64, on: bool) {
        self.deck_loop.post(from, to, on);
    }

    /// **The loop as last set** (#574): from, to and on, or `None` with none set — or, from the
    /// render step, while the handle is part way through setting one; it reads again next time.
    pub fn looped(&self) -> Option<(f64, f64, bool)> {
        self.deck_loop.read()
    }

    /// **Ask the render step to put the ghost here** (#514), in source frames — as far back as
    /// the lead-in, as a seek may.
    pub fn ghost_seek(&self, to: f64) {
        let earliest = -LEAD_IN_SECONDS * f64::from(self.source_rate.load(Ordering::Relaxed));
        self.ghost_to
            .store(to.max(earliest).to_bits(), Ordering::Relaxed);
        self.ghost_seq.fetch_add(1, Ordering::Release);
    }

    /// **Where the ghost is going, in seconds** (#517): where it was last put while the render
    /// step has not yet put it there, and where it is once it has — so two moves faster than
    /// a callback add up rather than the second starting from where the first began.
    pub fn ghost_place(&self) -> Option<f64> {
        let rate = self.source_rate.load(Ordering::Relaxed);
        if rate == 0 || !self.ghost.load(Ordering::Relaxed) {
            return None;
        }
        let pending =
            self.ghost_seq.load(Ordering::Acquire) != self.ghost_done.load(Ordering::Acquire);
        let frames = if pending {
            self.ghost_to.load(Ordering::Relaxed)
        } else {
            self.ghost_at.load(Ordering::Relaxed)
        };
        Some(f64::from_bits(frames) / f64::from(rate))
    }

    /// **Where the ghost is, in seconds into the track** — `None` with it off or nothing
    /// loaded.
    pub fn ghost_seconds(&self) -> Option<f64> {
        let rate = self.source_rate.load(Ordering::Relaxed);
        (rate > 0 && self.ghost.load(Ordering::Relaxed))
            .then(|| f64::from_bits(self.ghost_at.load(Ordering::Relaxed)) / f64::from(rate))
    }

    /// Where the playhead is, as time into the track; `None` with nothing loaded. In the
    /// lead-in it is the top: [`Self::seconds`] is where it really is.
    pub fn position(&self) -> Option<Duration> {
        self.seconds()
            .map(|at| Duration::from_secs_f64(at.max(0.0)))
    }

    /// **Where the playhead is, in seconds into the track** — negative in the lead-in.
    pub fn seconds(&self) -> Option<f64> {
        let rate = self.source_rate.load(Ordering::Relaxed);
        (rate > 0).then(|| self.playhead() / f64::from(rate))
    }

    /// The loaded track's length; `None` with nothing loaded.
    pub fn duration(&self) -> Option<Duration> {
        let rate = self.source_rate.load(Ordering::Relaxed);
        let frames = self.frames.load(Ordering::Relaxed);
        (rate > 0).then(|| Duration::from_secs_f64(frames as f64 / f64::from(rate)))
    }
}

/// **Each deck's overviews, for asking** — #426: the whole track at a glance, and its detail
/// at [`DETAIL_PER_SECOND`] (#468). A lock, because it is the loader and whoever asks that
/// share it, and the render step never sees it.
///
/// **Kept by the buffer's id, and written before the buffer is handed over** — #495. They were
/// written when the loader next saw the track had landed, a tick after the render step took
/// it; in between, a deck's length was the new track's and its overview the last one's, or
/// none, and a view asking then cached that answer for the new track. Now whoever asks reads
/// the entry for the id the deck holds, which is there before the deck can hold it.
pub type Overviews = Arc<std::sync::Mutex<[Vec<(u64, Glance)>; DECKS]>>;

/// **A track's three overviews**: the whole at a glance (#426), the detail (#468) and the fine
/// one (#545).
pub type Glance = (Overview, Overview, Overview);

/// **How many peaks a second the fine overview has** — #545: enough for the deck editor's
/// closest zoom, a couple of seconds across a wide terminal, and a few hundred kilobytes a
/// track. The editor asks the engine for a window of it at its own width.
pub const FINE_PER_SECOND: usize = 1000;

/// **The entry for the buffer a deck holds**, of those kept by id — #495.
pub fn on_deck<T: Clone>(kept: &[(u64, T)], loaded: u64) -> Option<T> {
    kept.iter()
        .find(|(id, _)| *id == loaded)
        .map(|(_, t)| t.clone())
}

/// **How far before its top a deck can be put** — #475: silence ahead of the first frame,
/// with the grid carried on back into it, so a track whose music starts on its first beat
/// can still be started a beat or a bar early and come in on the other deck's downbeat, as
/// DJ software lets it. Ten seconds is four bars at 96, more than any lead-in wants.
pub const LEAD_IN_SECONDS: f64 = 10.0;

/// **How finely the detail overview is cut**: peaks a second of the track — #468. Fifty is
/// twenty milliseconds, about a twenty-fifth of a beat at 128: fine enough to see where a
/// kick starts against a beat tick, and six minutes is eighteen thousand bytes.
pub const DETAIL_PER_SECOND: usize = 50;

/// **The detail overview** — #468: the peak of each fiftieth of a second, 255 full scale, for
/// the view that scrolls a deck past a playhead to line two up by eye. On the loader thread,
/// beside [`overview`].
pub fn detail(samples: &[f32], rate: u32) -> Overview {
    peaks_at(samples, rate, DETAIL_PER_SECOND)
}

/// **A peak each `1 / per_second` of a second**, 255 full scale — the detail's and the fine
/// overview's one rule (#468, #545).
///
/// **Bin `i` is the frames from `i × rate / per_second` to the next**, in whole numbers worked
/// from the bin and not stepped by a rounded size. Stepped by `rate / per_second` frames, a
/// thousandth of a second at 44.1 kHz was 44 frames, not 44.1 — every bin 0.23% short, so the
/// waveform ran later than its grid the further into a track it was: 35 ms at 15 s, 0.4 s at
/// three minutes, seen as beat lines drawn before their kicks.
pub fn peaks_at(samples: &[f32], rate: u32, per_second: usize) -> Overview {
    let frames = samples.len() / BUS;
    let (rate, per_second) = (rate.max(1) as u64, per_second.max(1) as u64);
    let start = |bin: u64| ((bin * rate / per_second) as usize).min(frames);
    let bins = (frames as u64 * per_second).div_ceil(rate);
    (0..bins)
        .map(|bin| {
            let stretch = &samples[start(bin) * BUS..start(bin + 1) * BUS];
            let peak = stretch.iter().fold(0.0f32, |m, s| m.max(s.abs()));
            (peak.min(1.0) * 255.0).round() as u8
        })
        .collect()
}

/// **A file's beat grid** — #442, as the library measured it.
pub use gmuse_ids::encoding::Grid;

/// **What the library knows about a file a deck loads** — its beat grid (#442) and the
/// trim to start it at (#452). Plain data; the default is a file nothing has measured.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Known {
    pub grid: Option<Grid>,
    /// **Which recording it is** (#464), so a view can name it from its own library.
    pub recording: Option<Recording>,
    /// In dB: the ReplayGain the copy carries, kept under its peak, or 0.
    pub trim_db: f32,
    /// **What it phrases in, in bars**, as the library keeps it (#538): `:phrase keep` wrote it.
    pub phrase: Option<u8>,
    /// **Where its phrase count restarts** (#635), as `:phrase keep` kept them.
    pub phrase_starts: PhraseStarts,
    /// **Where a person heard its 1** (#638), in seconds, as `:phrase keep` kept it.
    pub downbeat: Option<f32>,
    /// **Its hot cues** (#658), in seconds, as `:phrase keep` kept them — the deck starts with
    /// them when the track lands.
    pub cues: gmuse_ids::phrasing::Marks,
}

/// A track's phrase starts (#635): places in it in seconds, `None` where there is none.
pub type PhraseStarts = gmuse_ids::phrasing::Starts;

/// A recording's id, as the library names it.
pub type Recording = gmuse_ids::id::Id<gmuse_ids::entity::Recording>;

/// **What is known about the track a deck holds** — its grid (#442), which recording it is
/// (#464) and how long it is (#539), set together when it lands, so a deck never has one
/// track's grid and another's name, or one track's length and another's waveform.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Landed {
    pub grid: Option<Grid>,
    pub recording: Option<Recording>,
    /// **Its length, kept by the buffer's id** (#539). It was read from the atomics the render
    /// step writes as a load lands — the frames, then the id — so a reader between the two had
    /// the new track's length and, asking by the old id, the old track's detail.
    pub duration: Duration,
}

/// **Each deck's [`Landed`], for asking** — kept by id as the overviews are (#495).
pub type Grids = Arc<std::sync::Mutex<[Vec<(u64, Landed)>; DECKS]>>;

/// What the loader said about a load.
#[derive(Debug, Clone, PartialEq)]
pub enum DeckNews {
    /// The buffer is on the deck: said when the render step has it, not when it was asked
    /// for (§7).
    Loaded {
        path: PathBuf,
        duration: Duration,
        /// **The whole track at a glance** — #426: [`OVERVIEW_BINS`] peaks, 0 to 255.
        overview: Overview,
    },
    Failed {
        path: PathBuf,
        why: String,
    },
}

/// A request to the loader.
#[derive(Debug)]
pub enum LoadCmd {
    Load {
        deck: DeckId,
        path: PathBuf,
        /// The file's beat grid, if the library has measured it (#442).
        grid: Option<Grid>,
        /// The trim to start it at, in dB (#452): its ReplayGain, or 0.
        trim_db: f32,
        /// Taking over from the player (#453).
        handover: bool,
        /// Which recording it is (#464).
        recording: Option<Recording>,
        /// Its phrase in bars, as the library keeps it (#538), or 0 for the default.
        phrase: u8,
        /// Where its phrase count restarts (#635).
        phrase_starts: PhraseStarts,
        /// Where a person heard its 1 (#638).
        downbeat: Option<f32>,
    },
}

/// The rings between the loader and the render step, made in a pair.
pub(super) fn rings() -> (Handoff, Decks) {
    let (loads, taken) = rtrb::RingBuffer::new(LOAD_SLOTS);
    let (retire, retired) = rtrb::RingBuffer::new(RETIRE_SLOTS);
    (
        Handoff { loads, retired },
        Decks {
            decks: [Deck::new(), Deck::new()],
            loads: taken,
            retire,
            scratch: Vec::new(),
            strips: Vec::new(),
            ghost_strips: Vec::new(),
            handing: None,
            starts: 0,
        },
    )
}

/// The loader's ends of the two rings.
pub(super) struct Handoff {
    loads: rtrb::Producer<Load>,
    retired: rtrb::Consumer<Box<Buffer>>,
}

/// **The loader thread**: decode a whole file, hand it to the render step, say when it
/// arrived, and free what came back. Ends when the handle's sender is dropped.
pub(super) fn run(
    cmds: Receiver<LoadCmd>,
    mut handoff: Handoff,
    shared: Arc<Shared>,
    events: Sender<PlayerEvent>,
    overviews: Overviews,
    grids: Grids,
) {
    let mut next_id = 1u64;
    // Decoded and waiting for room in the ring, in the order they were asked for.
    let mut waiting: VecDeque<(Load, PathBuf, Glance, Landed)> = VecDeque::new();
    // Handed over, and not yet seen on the deck.
    #[allow(
        clippy::type_complexity,
        reason = "one load in flight, its parts named where it is taken apart"
    )]
    let mut handed: Vec<(DeckId, u64, PathBuf, Duration, Overview)> = Vec::new();
    let say = |deck: DeckId, news: DeckNews| {
        let _ = events.try_send(PlayerEvent::Deck { deck, news });
    };
    loop {
        match cmds.recv_timeout(LOADER_TICK) {
            Ok(LoadCmd::Load {
                deck,
                path,
                grid,
                trim_db,
                handover,
                recording,
                phrase,
                phrase_starts,
                downbeat,
            }) => match super::decode::whole(&path) {
                Ok((samples, rate)) => {
                    let glance = (
                        overview(&samples),
                        detail(&samples, rate),
                        peaks_at(&samples, rate, FINE_PER_SECOND),
                    );
                    let buffer = Box::new(Buffer {
                        samples,
                        rate,
                        id: next_id,
                        grid,
                        trim_db,
                        phrase,
                        phrase_starts,
                        downbeat,
                        handover,
                    });
                    next_id += 1;
                    let landed = Landed {
                        grid,
                        recording,
                        duration: Duration::from_secs_f64(
                            buffer.frames() as f64 / f64::from(buffer.rate.max(1)),
                        ),
                    };
                    waiting.push_back((Load { deck, buffer }, path, glance, landed));
                }
                Err(e) => say(
                    deck,
                    DeckNews::Failed {
                        path,
                        why: e.to_string(),
                    },
                ),
            },
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
        while handoff.loads.slots() > 0
            && let Some((load, path, glance, landed)) = waiting.pop_front()
        {
            let duration =
                Duration::from_secs_f64(load.buffer.frames() as f64 / f64::from(load.buffer.rate));
            // **Kept before it is handed over** (#495), so whoever asks about the buffer a deck
            // holds finds it there from the moment the deck holds it.
            let (at, id) = (load.deck.index(), load.buffer.id);
            if let Ok(mut held) = overviews.lock() {
                held[at].push((
                    id,
                    (
                        Arc::clone(&glance.0),
                        Arc::clone(&glance.1),
                        Arc::clone(&glance.2),
                    ),
                ));
            }
            if let Ok(mut held) = grids.lock() {
                held[at].push((id, landed));
            }
            handed.push((load.deck, id, path, duration, glance.0));
            // The ring had a slot, and only this thread pushes.
            let _ = handoff.loads.push(load);
        }
        handed.retain(|(deck, id, path, duration, whole)| {
            let on = shared.decks[deck.index()].loaded.load(Ordering::Acquire);
            if on == *id {
                // **What the tracks before it left is let go** (#495): kept from before it was
                // handed over, and asked for by the id the deck holds, so only older ones are
                // done with — a newer load already kept is on its way.
                if let Ok(mut held) = overviews.lock() {
                    held[deck.index()].retain(|(kept, _)| kept >= id);
                }
                if let Ok(mut held) = grids.lock() {
                    held[deck.index()].retain(|(kept, _)| kept >= id);
                }
                say(
                    *deck,
                    DeckNews::Loaded {
                        path: path.clone(),
                        duration: *duration,
                        overview: Arc::clone(whole),
                    },
                );
            }
            // A later load to the same deck replaced it before it was seen: nothing to say.
            on < *id
        });
        while let Ok(old) = handoff.retired.pop() {
            drop(old);
        }
    }
}

/// One deck as the render step holds it.
#[derive(Debug)]
struct Deck {
    buffer: Option<Box<Buffer>>,
    /// In source frames.
    playhead: f64,
    /// The transport's declick, as the player has.
    fade: Option<Fade>,
    /// The last seek serviced.
    serviced: u64,
    /// **The speed sync last had it at**, kept while it plays alone: a synced deck that is
    /// the only one playing is what the room hears, and holds its tempo rather than taking
    /// a stopped deck's.
    held: Option<f64>,
    /// **Whether it was playing at the last stretch**, so a start is counted as it happens.
    was_playing: bool,
    /// **Its key lock's stretcher** (#482), made by [`Decks::sized`]; `None` built without
    /// the `keylock` feature, or if the library could not make one.
    lock: Option<KeyLock>,
    /// **Its ghost** (#514): the second playhead, heard only on the cue.
    ghost: Ghost,
    /// **The loop it plays**, in source frames, while it is on (#574) — read from the shared
    /// seqlock when `loop_seq` moves past `loop_seen`.
    looping: Option<(f64, f64)>,
    loop_seen: u64,
    /// **A seam being crossfaded** (#574): where the playhead would have been had it not come
    /// round, and the device frames of crossfade left.
    seam: Option<(f64, u32)>,
}

/// **A ghost's render-side state** (#514): its own playhead, declick and seeks on the deck's
/// buffer. Its fade is made by [`Decks::sized`], beside the stream, as the deck's is.
#[derive(Debug, Default)]
struct Ghost {
    /// In source frames.
    playhead: f64,
    fade: Option<Fade>,
    /// The last of its seeks serviced.
    serviced: u64,
    /// **Its own loop** (#578, `loops.md` L-2), read and played as the deck's is.
    looping: Option<(f64, f64)>,
    loop_seen: u64,
    seam: Option<(f64, u32)>,
    /// **Its own stretcher** (#534), made beside the deck's: a key-locked deck's ghost keeps
    /// its pitch at the deck's speed, as the deck does.
    lock: Option<KeyLock>,
}

impl Deck {
    fn new() -> Self {
        Deck {
            buffer: None,
            playhead: 0.0,
            fade: None,
            serviced: 0,
            held: None,
            was_playing: false,
            lock: None,
            ghost: Ghost::default(),
            looping: None,
            loop_seen: 0,
            seam: None,
        }
    }

    /// **The stretcher must start again from the playhead** before it next plays: after a
    /// seek, a jump, a load, a pause, or key lock turned on — anything after which what it
    /// was fed is not what follows.
    fn unlock(&mut self) {
        if let Some(lock) = self.lock.as_mut() {
            lock.running = false;
        }
    }
}

/// **A deck's key lock** (#482): the stretcher, and what it reads and writes, sized beside
/// the stream. It is fed the track at its own speed, resampled to the device's rate, and gives
/// it out at the deck's — so the deck's `playhead` stays where what is heard is, and the
/// stretcher is fed [`seek_length`](gmuse_stretch::Live::seek_length) ahead of it, which is
/// the stretcher's own delay.
#[derive(Debug)]
#[cfg_attr(
    not(feature = "keylock"),
    allow(
        dead_code,
        reason = "never made without the keylock feature, which is what reads it"
    )
)]
struct KeyLock {
    #[cfg(feature = "keylock")]
    live: gmuse_stretch::Live,
    /// The track at its own speed, at the device's rate, left and right.
    input: [Vec<f32>; 2],
    /// What the stretcher gives, left and right.
    output: [Vec<f32>; 2],
    /// **Where it has been fed to**, in source frames.
    feed: f64,
    /// Whether it has been started from where the deck is.
    running: bool,
    /// Whether key lock was on last time this deck rendered, to start it again when it comes on.
    on: bool,
}

/// The fastest a key-locked deck is fed, against its own speed: past the pitch fader and
/// sync's nudge, with room. Sizes the stretcher's input.
#[cfg(feature = "keylock")]
const LOCK_MOST: f64 = 2.0;

impl KeyLock {
    /// One for a device at `rate`, rendering at most `frames` a buffer.
    #[cfg(feature = "keylock")]
    fn new(rate: u32, frames: usize) -> Option<Self> {
        let live = gmuse_stretch::Live::new(rate)?;
        let most = live.seek_length(LOCK_MOST as f32) + (frames as f64 * LOCK_MOST) as usize + 64;
        Some(KeyLock {
            live,
            input: [vec![0.0; most], vec![0.0; most]],
            output: [vec![0.0; frames], vec![0.0; frames]],
            feed: 0.0,
            running: false,
            on: false,
        })
    }

    #[cfg(not(feature = "keylock"))]
    fn new(_rate: u32, _frames: usize) -> Option<Self> {
        None
    }
}

/// Whether key lock can be had in this build — #482, the `keylock` feature.
pub const KEY_LOCK: bool = cfg!(feature = "keylock");

/// **The decks, as the render step holds them**, with the render step's ends of the rings.
#[derive(Debug)]
pub struct Decks {
    decks: [Deck; DECKS],
    loads: rtrb::Consumer<Load>,
    retire: rtrb::Producer<Box<Buffer>>,
    /// Where a deck is rendered before the mixer takes it. Sized by [`Decks::sized`].
    scratch: Vec<f32>,
    /// **Each deck's strip** (#452), built by [`Decks::sized`] at the device's rate: the
    /// player's isolator and filter, one per deck.
    strips: Vec<super::strip::Strip>,
    /// **Each ghost's strip** (#532), made beside the decks' so the render step never allocates.
    ghost_strips: Vec<super::strip::Strip>,
    /// **A deck that has landed to take over from the player** (#453), waiting for the
    /// render step to read where the player is.
    handing: Option<usize>,
    /// How many times a deck has started, for [`DeckShared::started`].
    starts: u64,
}

impl Decks {
    /// Allocate what the render step will use, beside the stream: a scratch as long as the
    /// bus, and each deck's fade at the device's rate.
    pub(super) fn sized(mut self, frames: usize, rate: u32) -> Self {
        self.scratch = vec![0.0; frames * BUS];
        for deck in &mut self.decks {
            deck.fade = Some(Fade::new(rate));
            deck.ghost.fade = Some(Fade::new(rate));
            deck.lock = KeyLock::new(rate, frames);
            deck.ghost.lock = KeyLock::new(rate, frames);
        }
        self.strips = (0..DECKS)
            .map(|_| super::strip::Strip::new(rate, BUS))
            .collect();
        self.ghost_strips = (0..DECKS)
            .map(|_| super::strip::Strip::new(rate, BUS))
            .collect();
        self
    }

    /// **Take what the loader has finished**, once per callback. A load is taken only while
    /// the retire ring has room for the buffer it replaces, so the old one always goes back
    /// rather than being freed here; a load left waiting is taken next callback.
    pub(super) fn take_loads(&mut self, shared: &[DeckShared; DECKS]) {
        for _ in 0..LOAD_SLOTS {
            if self.retire.slots() == 0 {
                return;
            }
            let Ok(Load { deck, buffer }) = self.loads.pop() else {
                return;
            };
            let to = &shared[deck.index()];
            let slot = &mut self.decks[deck.index()];
            // A new track arrives paused, at its start, with no cue.
            to.playing.store(false, Ordering::Relaxed);
            to.armed.store(false, Ordering::Relaxed);
            to.land_at.store(f64::NAN.to_bits(), Ordering::Relaxed);
            to.cue.store(0.0f64.to_bits(), Ordering::Relaxed);
            // **And no ghost** (#514): it was a place in the track this replaces.
            to.ghost.store(false, Ordering::Relaxed);
            to.ghost_playing.store(false, Ordering::Relaxed);
            to.ghost_at.store(0.0f64.to_bits(), Ordering::Relaxed);
            slot.ghost.serviced = to.ghost_seq.load(Ordering::Acquire);
            to.ghost_done.store(slot.ghost.serviced, Ordering::Release);
            slot.ghost.playhead = 0.0;
            if let Some(fade) = slot.ghost.fade.as_mut() {
                fade.cut();
            }
            // **Its own trim** (#452), on the same buffer as its samples: the track before it
            // never plays at this one's gain.
            to.trim_db
                .store(buffer.trim_db.to_bits(), Ordering::Relaxed);
            to.trim
                .store(trim_gain(buffer.trim_db).to_bits(), Ordering::Relaxed);
            to.frames.store(buffer.frames() as u64, Ordering::Relaxed);
            to.source_rate.store(buffer.rate, Ordering::Relaxed);
            to.playhead.store(0.0f64.to_bits(), Ordering::Relaxed);
            // A seek asked for the track this replaces is not one for this track.
            slot.serviced = to.seek_seq.load(Ordering::Acquire);
            to.seek_done.store(slot.serviced, Ordering::Release);
            // **And no jump waiting for a beat** (#522): it was the last track's.
            to.jump_done
                .store(to.jump_seq.load(Ordering::Acquire), Ordering::Release);
            // **The loop read again, from what the handle has said since** (#574): it clears
            // the loop as it posts a load, and may have set one for this track already.
            slot.loop_seen = u64::MAX;
            slot.looping = None;
            slot.seam = None;
            slot.ghost.loop_seen = u64::MAX;
            slot.ghost.looping = None;
            slot.ghost.seam = None;
            // **This track's phrase** (#538), as the library keeps it — or the default again
            // (#518): the last track's was a fact about it.
            to.phrase_bars.store(buffer.phrase, Ordering::Relaxed);
            // **And its phrase starts** (#635), the same way.
            for (slot, at) in to.phrase_starts.iter().zip(&buffer.phrase_starts) {
                slot.store(at.unwrap_or(f32::NAN).to_bits(), Ordering::Relaxed);
            }
            // **Synced as it lands** (the `sync_on_load` setting): kept if it can be, by
            // `keep_time`, and taken off by it if not.
            if to.sync_on_load.load(Ordering::Relaxed) {
                to.sync.store(true, Ordering::Relaxed);
            }
            // **And where a person heard its 1** (#638), or the analyser's again.
            to.downbeat.store(
                buffer.downbeat.unwrap_or(f32::NAN).to_bits(),
                Ordering::Relaxed,
            );
            slot.playhead = 0.0;
            slot.held = None;
            slot.unlock();
            if let Some(fade) = slot.fade.as_mut() {
                fade.cut();
            }
            let id = buffer.id;
            self.handing = if buffer.handover {
                Some(deck.index())
            } else {
                self.handing.filter(|i| *i != deck.index())
            };
            if let Some(old) = slot.buffer.replace(buffer) {
                // Room was checked above; the push cannot fail.
                let _ = self.retire.push(old);
            }
            // **A track loaded beside a synced deck is synced** — #491. Sync is the mix's
            // state rather than one press per track: deck b synced to a, a stopped, and the next
            // track onto a follows b without being told.
            if shared[1 - deck.index()].sync.load(Ordering::Relaxed) {
                to.sync.store(true, Ordering::Relaxed);
            }
            to.loaded.store(id, Ordering::Release);
        }
    }

    /// **Where a deck's playhead is, in seconds into its track** — #456, for the player to
    /// take back from; `None` with nothing on it.
    pub(super) fn seconds(&self, i: usize) -> Option<f64> {
        let deck = self.decks.get(i)?;
        let buffer = deck.buffer.as_ref()?;
        Some(deck.playhead / f64::from(buffer.rate.max(1)))
    }

    /// **Whether a deck is waiting to take over from the player** — #453.
    pub(super) fn handing(&self) -> bool {
        self.handing.is_some()
    }

    /// **Take over from the player** — #453: the waiting deck's playhead to `at` seconds into
    /// its track, which is where the player is, and playing if the player was. Its fade is
    /// at silence, as a track that has just landed's is, so it fades in over the same eight
    /// milliseconds the player fades out over, and the two cross.
    pub(super) fn hand_over(&mut self, shared: &[DeckShared; DECKS], at: f64, playing: bool) {
        let Some(i) = self.handing.take() else {
            return;
        };
        let (deck, to) = (&mut self.decks[i], &shared[i]);
        let Some(buffer) = deck.buffer.as_ref() else {
            return;
        };
        let frame = (at * f64::from(buffer.rate)).clamp(0.0, buffer.frames() as f64);
        deck.playhead = frame;
        deck.unlock();
        deck.serviced = to.seek_seq.load(Ordering::Acquire);
        to.seek_done.store(deck.serviced, Ordering::Release);
        to.playhead.store(frame.to_bits(), Ordering::Relaxed);
        to.playing.store(playing, Ordering::Relaxed);
    }

    /// **Every deck onto the buses** for one stretch: each rendered at its playhead into the
    /// scratch, then through the mixer's channel for it into `program` and `cue`. Returns
    /// whether the cue bus holds anything, given whether it did before.
    #[allow(
        clippy::too_many_arguments,
        reason = "the render step's state and the one setting it reads, each from a different owner; a struct would only rename the list"
    )]
    pub(super) fn mix(
        &mut self,
        shared: &[DeckShared; DECKS],
        // **Whether a synced start waits for the same place in the bar** (#509).
        bars: bool,
        mixer: &mut super::mix::Mixer,
        device_rate: u32,
        program: &mut [f32],
        cue: &mut [f32],
        mut cued: bool,
    ) -> bool {
        let n = program.len();
        // **A start is counted before anything is planned** (#491): which of two synced decks
        // leads turns on which started first, and a deck's first stretch playing must already
        // be the newer one, or for that stretch the room would follow it.
        for (i, deck) in self.decks.iter_mut().enumerate() {
            let playing = shared[i].playing.load(Ordering::Relaxed);
            if playing && !deck.was_playing {
                self.starts += 1;
                shared[i].started.store(self.starts, Ordering::Relaxed);
            }
            deck.was_playing = playing;
        }
        // **Both decks' speeds before either moves**, so a synced deck is compared with
        // where the other was at the start of this stretch, as it is itself.
        let plans: [Plan; DECKS] = std::array::from_fn(|i| self.plan(i, shared));
        // **And which waiting decks start in it, and where** (#445) — from where the other
        // deck is before it moves, as the plans are.
        let starts: [Option<usize>; DECKS] =
            std::array::from_fn(|i| self.start_at(i, shared, bars, &plans, device_rate, n / BUS));
        // **And which motions waiting for their beat are made in it, and where** (#522).
        let jumps: [Option<(usize, f64, u64)>; DECKS] =
            std::array::from_fn(|i| self.jump_at(i, shared, &plans, device_rate, n / BUS));
        let scratch = &mut self.scratch[..n];
        for (i, deck) in self.decks.iter_mut().enumerate() {
            let fader = f32::from_bits(shared[i].fader.load(Ordering::Relaxed));
            let pfl = shared[i].pfl.load(Ordering::Relaxed);
            let from = match starts[i] {
                Some(at) => {
                    shared[i].armed.store(false, Ordering::Relaxed);
                    shared[i]
                        .land_at
                        .store(f64::NAN.to_bits(), Ordering::Relaxed);
                    shared[i].playing.store(true, Ordering::Relaxed);
                    scratch[..at * BUS].fill(0.0);
                    at * BUS
                }
                None => 0,
            };
            let trim = f32::from_bits(shared[i].trim.load(Ordering::Relaxed));
            // **A motion on the beat is two stretches**: up to the beat as planned, and from it
            // with the jump made (#522) — `render` makes a plan's jump first, under its declick.
            let sound = match jumps[i] {
                Some((at, by, asked)) => {
                    shared[i].jump_done.store(asked, Ordering::Release);
                    let at = (at * BUS).max(from);
                    let before = if at > from {
                        let sound = render(
                            deck,
                            &shared[i],
                            device_rate,
                            &mut scratch[from..at],
                            plans[i],
                        );
                        if sound == Sound::Silent {
                            scratch[from..at].fill(0.0);
                        }
                        sound
                    } else {
                        Sound::Silent
                    };
                    // **A place to be is made a distance now** (#226), from wherever the deck
                    // got to: only here is the deck at the boundary.
                    let to = f64::from_bits(shared[i].jump_to.load(Ordering::Relaxed));
                    let by = if to.is_finite() {
                        to - deck.playhead
                    } else {
                        by
                    };
                    let jump = by + if at == from { plans[i].jump } else { 0.0 };
                    let after = render(
                        deck,
                        &shared[i],
                        device_rate,
                        &mut scratch[at..],
                        Plan {
                            rate: plans[i].rate,
                            jump,
                        },
                    );
                    match (before, after) {
                        (Sound::Silent, Sound::Silent) => Sound::Silent,
                        (Sound::Starting, _) | (_, Sound::Starting) => Sound::Starting,
                        _ => Sound::Sounding,
                    }
                }
                None => render(
                    deck,
                    &shared[i],
                    device_rate,
                    &mut scratch[from..],
                    plans[i],
                ),
            };
            if sound == Sound::Silent {
                mixer.deck_at_rest(i, fader, pfl, trim);
                continue;
            }
            // Out of silence, the gains start where they are asked to be, so a fader
            // pulled down as play is pressed is down from the first frame.
            if sound == Sound::Starting {
                mixer.deck_at_rest(i, fader, pfl, trim);
            }
            // **Trim, then the strip, then the fader** (#452) — a DJ mixer's order: the cue
            // hears the trimmed, equalised channel, before its fader.
            mixer.trim(i, scratch, trim);
            if let Some(strip) = self.strips.get_mut(i) {
                let band = |slot: &AtomicU32| f32::from_bits(slot.load(Ordering::Relaxed));
                strip.process(
                    scratch,
                    super::strip::Targets {
                        low: band(&shared[i].eq_low),
                        mid: band(&shared[i].eq_mid),
                        high: band(&shared[i].eq_high),
                        filter: band(&shared[i].filter),
                    },
                );
            }
            let held = shared[i].held.load(Ordering::Relaxed);
            cued = mixer.deck(i, scratch, program, cue, cued, fader, pfl, held);
        }
        // **Then each deck's ghost, onto the cue alone** (#514) — after the decks, so the
        // scratch is free, and whether or not its deck is playing: the room and the
        // headphones are different questions.
        for (i, deck) in self.decks.iter_mut().enumerate() {
            let scratch = &mut self.scratch[..n];
            if ghost(deck, &shared[i], device_rate, scratch, plans[i].rate) {
                // **Through its own strip** (#532), so a rehearsal's bass swap is heard on it.
                if let Some(strip) = self.ghost_strips.get_mut(i) {
                    let band = |slot: &AtomicU32| f32::from_bits(slot.load(Ordering::Relaxed));
                    strip.process(
                        scratch,
                        super::strip::Targets {
                            low: band(&shared[i].ghost_eq_low),
                            mid: band(&shared[i].ghost_eq_mid),
                            high: band(&shared[i].ghost_eq_high),
                            filter: band(&shared[i].ghost_filter),
                        },
                    );
                }
                cued = mixer.ghost(i, scratch, cue, cued);
            }
        }
        cued
    }

    /// **How deck `i` moves this stretch**: at its own speed, or — synced — at the other's
    /// tempo, nudged or jumped onto its beat (#444). Clears sync where it cannot be kept.
    /// **What deck `i` keeps time with on deck `j`**: where it is, in source frames, and whether
    /// it plays — **its ghost while the ghost plays** (#531, `decks.md` §10 step 2), so in a
    /// rehearsal the other deck's sync and synced start follow what the headphones hear and
    /// not the room; the deck otherwise.
    fn leader(&self, j: usize, shared: &[DeckShared; DECKS]) -> (f64, bool) {
        let s = &shared[j];
        if s.ghost.load(Ordering::Relaxed) && s.ghost_playing.load(Ordering::Relaxed) {
            (self.decks[j].ghost.playhead, true)
        } else {
            (self.decks[j].playhead, s.playing.load(Ordering::Relaxed))
        }
    }

    fn plan(&mut self, i: usize, shared: &[DeckShared; DECKS]) -> Plan {
        let own = Plan {
            rate: shared[i].rate(),
            jump: 0.0,
        };
        if !shared[i].sync.load(Ordering::Relaxed) {
            self.decks[i].held = None;
            return own;
        }
        match self.keep_time(i, shared) {
            Some(plan) => {
                shared[i].synced_rate.store(
                    self.decks[i].held.unwrap_or(plan.rate).to_bits(),
                    Ordering::Relaxed,
                );
                plan
            }
            None => {
                shared[i].sync.store(false, Ordering::Relaxed);
                self.decks[i].held = None;
                own
            }
        }
    }

    /// **Where in this stretch a waiting deck starts** (#445), in frames, or `None` to go on
    /// waiting. On the frame the other deck's next beat falls on; at once if there is no
    /// longer a beat to wait for — sync gone, the other deck stopped, a grid missing — since
    /// what was asked for was a start.
    /// **Where deck `i`'s motion waiting for its beat is made this stretch** (#522), as frames
    /// in, with the jump and the ask it answers — or `None` while its beat is still to come. A
    /// deck not playing, or with no grid, makes it at once: there is no beat to wait for.
    fn jump_at(
        &self,
        i: usize,
        shared: &[DeckShared; DECKS],
        plans: &[Plan; DECKS],
        device_rate: u32,
        frames: usize,
    ) -> Option<(usize, f64, u64)> {
        let s = &shared[i];
        let asked = s.jump_seq.load(Ordering::Acquire);
        if asked == s.jump_done.load(Ordering::Acquire) {
            return None;
        }
        let by = f64::from_bits(s.jump_by.load(Ordering::Relaxed));
        let deck = &self.decks[i];
        let (Some(buffer), true) = (deck.buffer.as_ref(), s.playing.load(Ordering::Relaxed)) else {
            return Some((0, by, asked));
        };
        let Some(grid) = buffer.grid.map(|g| s.corrected(g)) else {
            return Some((0, by, asked));
        };
        let unit = f64::from(s.jump_unit.load(Ordering::Relaxed).max(1));
        let phase = if unit > 1.0 {
            f64::from(grid.bar_phase)
        } else {
            0.0
        };
        let source = f64::from(buffer.rate);
        let step = plans[i].rate.max(0.0) * source / f64::from(device_rate.max(1));
        let now = grid.beats_at(deck.playhead / source);
        let then = grid.beats_at((deck.playhead + step * frames as f64) / source);
        // **The next boundary at or after now**: a playhead on a beat makes it there — or the
        // beat the jump was given (#635), which is a phrase boundary only the control side can
        // find; one already passed is made at once.
        let given = f64::from_bits(s.jump_at.load(Ordering::Relaxed));
        let next = if given.is_finite() {
            given.max(now)
        } else {
            ((now - phase) / unit - 1e-9).ceil() * unit + phase
        };
        if next >= then {
            return None;
        }
        let at = ((next - now) / (then - now) * frames as f64 - 1e-6)
            .ceil()
            .max(0.0) as usize;
        Some((at.min(frames - 1), by, asked))
    }

    fn start_at(
        &self,
        i: usize,
        shared: &[DeckShared; DECKS],
        bars: bool,
        plans: &[Plan; DECKS],
        device_rate: u32,
        frames: usize,
    ) -> Option<usize> {
        if !shared[i].armed.load(Ordering::Relaxed) {
            return None;
        }
        let j = 1 - i;
        let (their_head, leading) = self.leader(j, shared);
        let other = &self.decks[j];
        let me = &self.decks[i];
        let beat_of = || {
            let theirs = other.buffer.as_ref()?;
            let grid = shared[j].corrected(theirs.grid?);
            let mine = me.buffer.as_ref()?;
            let my_grid = shared[i].corrected(mine.grid?);
            let source = f64::from(theirs.rate);
            let step = plans[j].rate.max(0.0) * source / f64::from(device_rate.max(1));
            let now = grid.beats_at(their_head / source);
            let then = grid.beats_at((their_head + step * frames as f64) / source);
            // **Where in its bar this deck is waiting** (#509), 0 its 1 to 3 its 4 — and only
            // where the two tempos are as is: at half or double a bar of one is not a bar of the
            // other, and the start stays on the next beat.
            let as_is = bars
                && super::sync::follow(plans[j].rate, &grid, &my_grid)
                    .is_some_and(|f| f.ratio == 1.0);
            let place = as_is.then(|| {
                let mine_at = my_grid.beats_at(me.playhead / f64::from(mine.rate));
                (mine_at - f64::from(my_grid.bar_phase))
                    .round()
                    .rem_euclid(4.0)
            });
            Some((now, then, f64::from(grid.bar_phase), place))
        };
        let waiting = shared[i].sync.load(Ordering::Relaxed) && leading;
        let (now, then, their_phase, place) = match beat_of() {
            Some(span) if waiting => span,
            _ => return Some(0),
        };
        // **On the other deck's beat at the same place in its bar** (#509): a deck cued on its 1
        // comes in on the other's 1, so a synced start is 1 on 1 and not merely on a beat.
        let mut next = now.ceil();
        if let Some(place) = place {
            next += (place - (next - their_phase).rem_euclid(4.0)).rem_euclid(4.0);
        }
        // **Landing: the beat it was given** (#623, PH-3), worked out by `deck_land` so the
        // deck's mark meets the other deck's phrase — or, past it by now, the same place a
        // phrase on, so it still meets one.
        let land = f64::from_bits(shared[i].land_at.load(Ordering::Relaxed));
        if land.is_finite() {
            let every = f64::from_bits(shared[i].land_every.load(Ordering::Relaxed));
            next = if land >= now || every <= 0.0 {
                land
            } else {
                land + ((now - land) / every).ceil() * every
            };
        }
        if next >= then {
            return None;
        }
        // **The first frame at or after the beat**: a beat that falls exactly on a frame is
        // that frame, and arithmetic that puts it a hair before must not make it the last.
        let at = ((next - now) / (then - now) * frames as f64 - 1e-6)
            .ceil()
            .max(0.0) as usize;
        Some(at.min(frames - 1))
    }

    /// Deck `i` kept with the other, or `None` if it cannot be: either deck empty or
    /// unmeasured, or the tempo out of the pitch fader's reach.
    fn keep_time(&mut self, i: usize, shared: &[DeckShared; DECKS]) -> Option<Plan> {
        use super::sync::{Correction, correct, follow, slip};
        let j = 1 - i;
        let (their_head, leading) = self.leader(j, shared);
        let (me, other) = (&self.decks[i], &self.decks[j]);
        let mine = me.buffer.as_ref()?;
        // **Nothing opposite, sync waits** (the author's default, 2026-12-06): a deck synced with
        // the other empty plays at its own speed and stays synced, so a track landing there is
        // followed — or follows — without sync being asked for again. It was taken off, and the
        // first deck loaded never had it. A track there with no grid, or out of reach, still
        // takes it off.
        let Some(theirs) = other.buffer.as_ref() else {
            let rate = me.held.unwrap_or_else(|| shared[i].rate());
            return Some(Plan { rate, jump: 0.0 });
        };
        // As each deck counts it (#638): the 1 where a person heard it.
        let (my_grid, their_grid) = (
            shared[i].corrected(mine.grid?),
            shared[j].corrected(theirs.grid?),
        );
        let playing = shared[i].playing.load(Ordering::Relaxed);
        if playing && !leading {
            // **Playing alone, it is the room**: it keeps the speed it had.
            let rate = me.held.unwrap_or_else(|| shared[i].rate());
            return Some(Plan { rate, jump: 0.0 });
        }
        // **Both synced, the one the room is hearing leads** (#491), at the speed it has.
        if shared[j].sync.load(Ordering::Relaxed) && leads(i, shared) {
            let rate = me.held.unwrap_or_else(|| shared[i].rate());
            return Some(Plan { rate, jump: 0.0 });
        }
        // The leader's speed as it plays: a synced leader's is the one sync had it at.
        let theirs_rate = if shared[j].sync.load(Ordering::Relaxed) {
            f64::from_bits(shared[j].synced_rate.load(Ordering::Relaxed))
        } else {
            shared[j].rate()
        };
        let to = follow(theirs_rate, &their_grid, &my_grid)?;
        let beat = |deck: &Deck, buffer: &Buffer, grid: &Grid| {
            grid.beats_at(deck.playhead / f64::from(buffer.rate))
        };
        let plan = if playing && leading {
            let behind = slip(
                to.ratio,
                their_grid.beats_at(their_head / f64::from(theirs.rate)),
                beat(me, mine, &my_grid),
            );
            match correct(behind) {
                Correction::Nudge(by) => Plan {
                    rate: to.rate * by,
                    jump: 0.0,
                },
                Correction::Jump(beats) => {
                    let beat = my_grid.period() * f64::from(mine.rate);
                    let mut jump = beats * beat;
                    // **Back past the lead-in is forward to the next beat**: a deck started
                    // at the start of it has nowhere behind it to go.
                    if me.playhead + jump < -LEAD_IN_SECONDS * f64::from(mine.rate) {
                        jump += beat;
                    }
                    Plan {
                        rate: to.rate,
                        jump,
                    }
                }
            }
        } else {
            Plan {
                rate: to.rate,
                jump: 0.0,
            }
        };
        self.decks[i].held = Some(to.rate);
        Some(plan)
    }
}

/// **Whether deck `i` leads**, both decks being synced — #491. The one playing, of one; of two
/// playing, the one started first, which is the room and the other the track coming in; of
/// none, the one started last, which was the room most recently. Ties go by the deck's index,
/// so of any two exactly one leads.
pub(super) fn leads(i: usize, shared: &[DeckShared; DECKS]) -> bool {
    let j = 1 - i;
    let playing = |k: usize| shared[k].playing.load(Ordering::Relaxed);
    let started = |k: usize| (shared[k].started.load(Ordering::Relaxed), k);
    match (playing(i), playing(j)) {
        (true, false) => true,
        (false, true) => false,
        (true, true) => started(i) < started(j),
        // **Neither ever heard, deck a leads** (2026-12-06): both at 0, the later index won the
        // tie, so two fresh loads had deck a, loaded first, take deck b's tempo. Now the first
        // deck leads, as a master deck does; once either has played, the last started leads.
        (false, false) => {
            let (mine, theirs) = (started(i).0, started(j).0);
            mine > theirs || (mine == theirs && i < j)
        }
    }
}

/// **How a deck moves for one stretch**: its speed, and a jump first, in source frames.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Plan {
    rate: f64,
    jump: f64,
}

/// **A trim in dB as a linear gain** — #452.
pub fn trim_gain(db: f32) -> f32 {
    10f32.powf(db.clamp(TRIM_DB.0, TRIM_DB.1) / 20.0)
}

/// **The trim a track starts at, from its ReplayGain** — #452, by the player's rule
/// (`control::source_of`): track gain before album gain, since a mix is not an album, and
/// never so far up that the track's peak would clip. No gain is 0 dB — the honest answer
/// for a file nothing measured.
pub fn trim_for(levels: &gmuse_ids::encoding::Levels) -> f32 {
    let Some(db) = levels.track_db().or(levels.album_db()) else {
        return 0.0;
    };
    let peak = levels
        .track_peak()
        .or(levels.album_peak())
        .filter(|p| *p > 0.0);
    // The most a track can go up before its peak reaches full scale, in dB.
    let headroom = peak.map_or(f32::INFINITY, |p| -20.0 * p.log10());
    db.min(headroom).clamp(TRIM_DB.0, TRIM_DB.1)
}

/// **How far a trim goes**, in dB: ±12, centred on unity as a DJ mixer's trim is (#458).
/// Far enough down for nearly every loud master's ReplayGain, and the rare one past it is
/// left a dB or two hot, for the meter to show.
pub const TRIM_DB: (f32, f32) = (-12.0, 12.0);

/// What a deck's stretch sounded like.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Sound {
    /// Nothing loaded, or paused with its fade finished: the mixer can skip it.
    Silent,
    /// Coming out of silence in this stretch.
    Starting,
    Sounding,
}

/// **One deck's stretch, into `out`.**
fn render(
    deck: &mut Deck,
    shared: &DeckShared,
    device_rate: u32,
    out: &mut [f32],
    plan: Plan,
) -> Sound {
    let (Some(buffer), Some(fade)) = (deck.buffer.as_ref(), deck.fade.as_mut()) else {
        return Sound::Silent;
    };
    let frames = buffer.frames() as f64;
    let mut restart = false;
    // **Before the top is silence** (#475): `hermite` reads nothing there.
    let earliest = -LEAD_IN_SECONDS * f64::from(buffer.rate);
    let asked = shared.seek_seq.load(Ordering::Acquire);
    if asked != deck.serviced {
        deck.serviced = asked;
        shared.seek_done.store(asked, Ordering::Release);
        deck.playhead =
            f64::from_bits(shared.seek_to.load(Ordering::Relaxed)).clamp(earliest, frames);
        // The audio either side of a seek is unrelated: fade in rather than splice.
        fade.cut();
        restart = true;
    }
    if plan.jump != 0.0 {
        // **Onto the other deck's beat** (#444): a jump, under the same declick as a seek.
        deck.playhead = (deck.playhead + plan.jump).clamp(earliest, frames);
        fade.cut();
        restart = true;
    }
    // **The loop, read when the handle has moved it** (#574): a seqlock caught part way through
    // a write is read again next stretch.
    shared
        .deck_loop
        .refresh(&mut deck.loop_seen, &mut deck.looping, frames);
    let looping = deck.looping.filter(|(from, to)| to > from);
    // **Key lock on or off** (#482): the stretcher's sound and the plain one are a delay
    // apart, so a change is a cut, and on is a start from the playhead.
    let locked = shared.keylock.load(Ordering::Relaxed) && deck.lock.is_some();
    if let Some(lock) = deck.lock.as_mut() {
        if lock.on != locked {
            lock.on = locked;
            fade.cut();
            restart = true;
        }
        if restart {
            lock.running = false;
        }
    }
    let target = if shared.playing.load(Ordering::Relaxed) {
        1.0
    } else {
        0.0
    };
    if fade.is_silent(target) {
        shared
            .playhead
            .store(deck.playhead.to_bits(), Ordering::Relaxed);
        // Stopped, it is fed nothing; it starts again from wherever play starts.
        if let Some(lock) = deck.lock.as_mut() {
            lock.running = false;
        }
        return Sound::Silent;
    }
    let starting = fade.is_silent(0.0);
    // Source frames per output frame. Never backwards: a negative rate is reverse play,
    // which is a scratch, and not this step.
    let step = plan.rate.max(0.0) * f64::from(buffer.rate) / f64::from(device_rate.max(1));
    let mut at = deck.playhead;
    let stretched = match deck.lock.as_mut() {
        Some(lock) if locked => stretch(lock, buffer, device_rate, plan.rate, at, looping, out),
        _ => false,
    };
    if stretched {
        // **Round the loop under key lock** (#574): the stretcher was fed through the loop
        // already, so the playhead comes round with its feed, whole laps at once.
        let n = out.len() / BUS;
        let next = (at + step * n as f64).min(frames);
        at = match looping {
            Some((from, to)) if at < to && next >= to => {
                let laps = ((next - to) / (to - from)).floor() + 1.0;
                if let Some(lock) = deck.lock.as_mut() {
                    lock.feed -= laps * (to - from);
                }
                next - laps * (to - from)
            }
            _ => next,
        };
    } else {
        // **Round the loop, crossfaded** (#574, `loops.md` L-9): where the playhead reaches the
        // out it goes on from the in, sample-accurate, while what would have followed the out
        // fades under it for [`SEAM_SECONDS`] — a cut every lap would soften the downbeat the
        // in is usually on. A loop shorter than a stretch comes round as often as it must.
        at = looped(buffer, device_rate, at, step, looping, &mut deck.seam, out);
    }
    if at >= frames {
        // The end: stop where it is, and let the fade take the last of it out.
        shared.playing.store(false, Ordering::Relaxed);
    }
    deck.playhead = at;
    fade.apply(out, BUS, target, 1.0);
    shared.playhead.store(at.to_bits(), Ordering::Relaxed);
    if starting {
        Sound::Starting
    } else {
        Sound::Sounding
    }
}

/// **A deck's ghost into `out`** (#514): its deck's buffer read at the ghost's playhead, at
/// the deck's speed, under its own declick. False, with `out` untouched, while it is silent —
/// off or paused and faded, or nothing loaded — so the cue bus is not written for nothing.
///
/// Varispeed only: a key-locked deck's ghost moves its pitch with its speed. The stretcher is
/// the deck's, and a second would be a second of everything it costs (#482).
fn ghost(
    deck: &mut Deck,
    shared: &DeckShared,
    device_rate: u32,
    out: &mut [f32],
    rate: f64,
) -> bool {
    let Ghost {
        playhead,
        fade,
        serviced,
        looping,
        loop_seen,
        seam,
        lock,
    } = &mut deck.ghost;
    let (Some(buffer), Some(fade)) = (deck.buffer.as_ref(), fade.as_mut()) else {
        return false;
    };
    let frames = buffer.frames() as f64;
    let earliest = -LEAD_IN_SECONDS * f64::from(buffer.rate);
    let asked = shared.ghost_seq.load(Ordering::Acquire);
    if asked != *serviced {
        *serviced = asked;
        shared.ghost_done.store(asked, Ordering::Release);
        *playhead = f64::from_bits(shared.ghost_to.load(Ordering::Relaxed)).clamp(earliest, frames);
        // Unrelated audio either side, as a seek's: fade in rather than splice.
        fade.cut();
        if let Some(lock) = lock.as_mut() {
            lock.running = false;
        }
    }
    // **Key lock on or off** (#534), as the deck's (#482): the two sounds are a delay apart, so
    // a change is a cut, and on is a start from where the ghost is.
    let locked = shared.keylock.load(Ordering::Relaxed) && lock.is_some();
    if let Some(lock) = lock.as_mut()
        && lock.on != locked
    {
        lock.on = locked;
        lock.running = false;
        fade.cut();
    }
    // **Its own transport**: on and playing. At the end it stops, as a deck does, and stays
    // there until it is moved, played again or taken away.
    if *playhead >= frames {
        shared.ghost_playing.store(false, Ordering::Relaxed);
    }
    let target = if shared.ghost.load(Ordering::Relaxed)
        && shared.ghost_playing.load(Ordering::Relaxed)
        && *playhead < frames
    {
        1.0
    } else {
        0.0
    };
    if fade.is_silent(target) {
        shared.ghost_at.store(playhead.to_bits(), Ordering::Relaxed);
        // Stopped, it is fed nothing; it starts again from wherever the ghost plays from.
        if let Some(lock) = lock.as_mut() {
            lock.running = false;
        }
        return false;
    }
    // **Round its own loop** (#578), as the deck goes round its.
    shared.ghost_loop.refresh(loop_seen, looping, frames);
    let step = rate.max(0.0) * f64::from(buffer.rate) / f64::from(device_rate.max(1));
    // **Key-locked, through its own stretcher** (#534), round its loop as the deck's is.
    let stretched = match lock.as_mut() {
        Some(lock) if locked => stretch(lock, buffer, device_rate, rate, *playhead, *looping, out),
        _ => false,
    };
    let at = if stretched {
        let n = out.len() / BUS;
        let next = (*playhead + step * n as f64).min(frames);
        match *looping {
            Some((from, to)) if *playhead < to && next >= to => {
                let laps = ((next - to) / (to - from)).floor() + 1.0;
                if let Some(lock) = lock.as_mut() {
                    lock.feed -= laps * (to - from);
                }
                next - laps * (to - from)
            }
            _ => next,
        }
    } else {
        looped(buffer, device_rate, *playhead, step, *looping, seam, out)
    };
    *playhead = at;
    fade.apply(out, BUS, target, 1.0);
    shared.ghost_at.store(at.to_bits(), Ordering::Relaxed);
    true
}

/// **A key-locked deck's buffer** (#482): the track at its own speed, resampled to the
/// device's rate from where the stretcher was fed to, and the stretcher's output at `rate`
/// into `out`. The stretcher is fed its own delay ahead of the playhead, worked out again at
/// this buffer's speed, so a speed that moves keeps what is heard at the playhead. False if
/// the stretcher failed, and the deck plays this buffer as varispeed.
#[cfg(feature = "keylock")]
fn stretch(
    lock: &mut KeyLock,
    buffer: &Buffer,
    device_rate: u32,
    rate: f64,
    playhead: f64,
    looping: Option<(f64, f64)>,
    out: &mut [f32],
) -> bool {
    let rate = rate.clamp(1.0 / LOCK_MOST, LOCK_MOST);
    // Source frames a device frame, at the track's own speed.
    let own = f64::from(buffer.rate) / f64::from(device_rate.max(1));
    let n = out.len() / BUS;
    let capacity = lock.input[0].len();
    let KeyLock {
        live,
        input: [left, right],
        output: [out_left, out_right],
        feed,
        running,
        ..
    } = lock;
    let fill = |left: &mut [f32], right: &mut [f32], from: f64, frames: usize| {
        for k in 0..frames {
            let [l, r] = hermite(&buffer.samples, through(from + k as f64 * own, looping));
            left[k] = l;
            right[k] = r;
        }
    };
    if !*running {
        let seek = live.seek_length(rate as f32).min(capacity);
        fill(left, right, playhead, seek);
        if !live.start(&left[..seek], &right[..seek]) {
            return false;
        }
        *feed = playhead + seek as f64 * own;
        *running = true;
    }
    let heard = playhead + rate * own * n as f64;
    let ahead = live.seek_length(rate as f32) as f64 * own;
    let take = (((heard + ahead) - *feed) / own)
        .round()
        .clamp(0.0, capacity as f64) as usize;
    fill(left, right, *feed, take);
    *feed += take as f64 * own;
    if n > out_left.len()
        || !live.process(
            [&left[..take], &right[..take]],
            [&mut out_left[..n], &mut out_right[..n]],
        )
    {
        *running = false;
        return false;
    }
    for (k, frame) in out.as_chunks_mut::<BUS>().0.iter_mut().enumerate() {
        *frame = [out_left[k], out_right[k]];
    }
    true
}

#[cfg(not(feature = "keylock"))]
fn stretch(
    _lock: &mut KeyLock,
    _buffer: &Buffer,
    _device_rate: u32,
    _rate: f64,
    _playhead: f64,
    _looping: Option<(f64, f64)>,
    _out: &mut [f32],
) -> bool {
    false
}

/// **Read `buffer` into `out` from `at`, round `looping`** — #574's wrap and seam, for a deck
/// and its ghost alike (#578). Where the playhead reaches the out it goes on from the in,
/// sample-accurate, while what would have followed the out fades under it for
/// [`SEAM_SECONDS`]; a loop shorter than a stretch comes round as often as it must. Returns
/// where the playhead is after.
fn looped(
    buffer: &Buffer,
    device_rate: u32,
    mut at: f64,
    step: f64,
    looping: Option<(f64, f64)>,
    seam: &mut Option<(f64, u32)>,
    out: &mut [f32],
) -> f64 {
    let frames = buffer.frames() as f64;
    let seam_frames = (SEAM_SECONDS * f64::from(device_rate)).max(1.0) as u32;
    for frame in out.as_chunks_mut::<BUS>().0 {
        let mut sound = hermite(&buffer.samples, at);
        if let Some((past, left)) = seam.as_mut() {
            let gone = hermite(&buffer.samples, *past);
            let fading = super::device::raised_cosine(*left as f32 / seam_frames as f32);
            for (s, g) in sound.iter_mut().zip(gone) {
                *s = *s * (1.0 - fading) + g * fading;
            }
            *past += step;
            *left -= 1;
            if *left == 0 {
                *seam = None;
            }
        }
        *frame = sound;
        let next = (at + step).min(frames);
        at = match looping {
            Some((from, to)) if at < to && next >= to => {
                *seam = Some((next, seam_frames));
                from + (next - to) % (to - from)
            }
            _ => next,
        };
    }
    at
}

/// **How long a loop's seam is crossfaded**, in seconds (#574): long enough that the two
/// sides of the join do not click, short enough that the out's tail is not heard as an echo.
pub const SEAM_SECONDS: f64 = 0.003;

/// **Where source position `p` is heard, through a loop** (#574): itself before the out, and
/// from the in onward past it — so a reader running ahead of the playhead, as key lock's
/// stretcher does, reads round the loop before the playhead gets there.
fn through(p: f64, looping: Option<(f64, f64)>) -> f64 {
    match looping {
        Some((from, to)) if p >= to && to > from => from + (p - to) % (to - from),
        _ => p,
    }
}

/// **A stereo frame between samples**: four-point cubic Hermite (Catmull–Rom) at a
/// fractional frame. Exact on a whole frame, so a deck at rate 1 on a device at the file's
/// rate is the file. Outside the buffer is silence.
///
/// The interpolator §6 proposes for varispeed and, later, for scratching. It does not
/// band-limit, so a file at twice the device's rate aliases what is above the device's
/// Nyquist; whether that and its treble are good enough is the listening test §6 names.
fn hermite(samples: &[f32], at: f64) -> [f32; BUS] {
    let whole = at.floor();
    let t = (at - whole) as f32;
    let i = whole as i64;
    let frame = |k: i64| -> [f32; BUS] {
        if k < 0 {
            return [0.0; BUS];
        }
        let k = k as usize * BUS;
        match samples.get(k..k + BUS) {
            Some(&[l, r]) => [l, r],
            _ => [0.0; BUS],
        }
    };
    let (y0, y1, y2, y3) = (frame(i - 1), frame(i), frame(i + 1), frame(i + 2));
    let mut out = [0.0; BUS];
    for c in 0..BUS {
        let c1 = 0.5 * (y2[c] - y0[c]);
        let c2 = y0[c] - 2.5 * y1[c] + 2.0 * y2[c] - 0.5 * y3[c];
        let c3 = 0.5 * (y3[c] - y0[c]) + 1.5 * (y1[c] - y2[c]);
        out[c] = ((c3 * t + c2) * t + c1) * t + y1[c];
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::device::{Rt, process};
    use crate::audio::{Routing, Shared};

    const DEVICE: u32 = 48_000;
    const PERIOD: usize = 512;
    const CLOCK: crate::audio::device::RenderClock = crate::audio::device::RenderClock {
        callback_nanos: 0,
        playback_nanos: 0,
    };
    /// Past the transport's 8 ms fade-in, at the device's rate.
    const FADED_IN: usize = 400;

    /// A tone at `hz`, both sides, at the file rate `rate`.
    fn tone(hz: f64, rate: u32, frames: usize, id: u64) -> Box<Buffer> {
        let samples = (0..frames)
            .flat_map(|n| {
                let s =
                    (0.5 * (std::f64::consts::TAU * hz * n as f64 / f64::from(rate)).sin()) as f32;
                [s, s]
            })
            .collect();
        Box::new(Buffer {
            samples,
            rate,
            id,
            grid: None,
            trim_db: 0.0,
            phrase: 0,
            phrase_starts: Default::default(),
            downbeat: None,
            handover: false,
        })
    }

    /// A renderer with decks and nothing in the player's ring, on a device of `channels`.
    fn renderer(channels: usize) -> (Rt, Handoff, Arc<Shared>) {
        let (_producer, consumer) = crate::audio::ring::new(DEVICE, BUS);
        let shared = Arc::new(Shared::new());
        // **Decks as cut** — no sync on load, no key lock: the defaults a person gets are
        // settings, and a test that wants either sets it, so each test says what it is about.
        for d in &shared.decks {
            d.sync_on_load.store(false, Ordering::Relaxed);
            d.keylock.store(false, Ordering::Relaxed);
        }
        let (handoff, decks) = rings();
        let rt = Rt::new(consumer, Arc::clone(&shared), channels, DEVICE).with_decks(decks);
        (rt, handoff, shared)
    }

    fn put(handoff: &mut Handoff, deck: DeckId, buffer: Box<Buffer>) {
        handoff.loads.push(Load { deck, buffer }).unwrap();
    }

    /// Render `periods` periods; every frame out, on a device of `channels`.
    fn run(rt: &mut Rt, channels: usize, periods: usize) -> Vec<f32> {
        let mut all = Vec::new();
        let mut out = vec![0.0f32; PERIOD * channels];
        for _ in 0..periods {
            process(rt, &mut out, CLOCK);
            all.extend_from_slice(&out);
        }
        all
    }

    /// **A deck plays its track at the device's rate, and at its own** — #416. A 1 kHz tone
    /// recorded at 44.1 kHz, read on a 48 kHz device at rate 1 and at +8%: what comes out
    /// must be the tone at 1 kHz × rate, sampled at 48 kHz — computed here from the formula,
    /// not from the deck — and the playhead must have moved `rate × 44.1/48` per frame out.
    #[test]
    fn a_deck_plays_its_track_at_the_devices_rate_and_at_its_own() {
        for rate in [1.0, 1.08] {
            let (mut rt, mut handoff, shared) = renderer(2);
            put(&mut handoff, DeckId::A, tone(1000.0, 44_100, 44_100, 1));
            run(&mut rt, 2, 1);
            let a = &shared.decks[0];
            a.rate.store(f64::to_bits(rate), Ordering::Relaxed);
            a.playing.store(true, Ordering::Relaxed);
            let out = run(&mut rt, 2, 8);
            let worst = out
                .as_chunks::<2>()
                .0
                .iter()
                .enumerate()
                .skip(FADED_IN)
                .map(|(k, [l, _])| {
                    let t = k as f64 / f64::from(DEVICE);
                    let want = 0.5 * (std::f64::consts::TAU * 1000.0 * rate * t).sin();
                    (f64::from(*l) - want).abs()
                })
                .fold(0.0f64, f64::max);
            assert!(worst < 2e-3, "at rate {rate} the tone is off by {worst}");
            let moved = a.playhead();
            let want = (8 * PERIOD) as f64 * rate * 44_100.0 / f64::from(DEVICE);
            assert!(
                (moved - want).abs() < 1e-6,
                "at rate {rate} the playhead is at {moved}, not {want}"
            );
        }
    }

    /// **A rate change is not a seek** — the point of a deck (#416): the playhead carries on
    /// from where it was, so the waveform does too. The step between two frames across the
    /// change must be no larger than the tone's own steepest step at the new rate — the
    /// bound worked out from the tone, `2π · f · rate / device × amplitude`.
    #[test]
    fn a_rate_change_carries_on_from_the_playhead() {
        let (mut rt, mut handoff, shared) = renderer(2);
        put(&mut handoff, DeckId::A, tone(1000.0, 44_100, 44_100, 1));
        run(&mut rt, 2, 1);
        let a = &shared.decks[0];
        a.playing.store(true, Ordering::Relaxed);
        let before = run(&mut rt, 2, 4);
        let at = a.playhead();
        a.rate.store(f64::to_bits(1.12), Ordering::Relaxed);
        let after = run(&mut rt, 2, 4);
        let steepest = 0.5 * std::f64::consts::TAU * 1000.0 * 1.12 / f64::from(DEVICE);
        let last = f64::from(before[before.len() - 2]);
        let first = f64::from(after[0]);
        assert!(
            (first - last).abs() <= steepest * 1.01,
            "the change jumped the waveform by {}, more than the tone moves ({steepest})",
            (first - last).abs()
        );
        // And the change took: from the same playhead, at the new step.
        let want = at + (4 * PERIOD) as f64 * 1.12 * 44_100.0 / f64::from(DEVICE);
        assert!((a.playhead() - want).abs() < 1e-6);
    }

    /// **A load is swapped in without the render step allocating or freeing** — I2. A deck
    /// already holding a track gets a second one: the render step must not free the first,
    /// which goes back to the loader. The instrument is the loader's end of the retire ring:
    /// the first buffer must be in it, so the swap is known to have happened.
    #[test]
    fn a_load_is_swapped_in_without_the_render_step_allocating() {
        let (mut rt, mut handoff, shared) = renderer(2);
        put(&mut handoff, DeckId::B, tone(440.0, 48_000, 4800, 1));
        run(&mut rt, 2, 1);
        shared.decks[1].playing.store(true, Ordering::Relaxed);
        run(&mut rt, 2, 2);
        put(&mut handoff, DeckId::B, tone(440.0, 48_000, 4800, 2));
        let mut out = vec![0.0f32; PERIOD * 2];
        let (_, violations) = crate::rt_guard::forbidden(|| {
            process(&mut rt, &mut out, CLOCK);
        });
        assert_eq!(
            violations, 0,
            "the render step allocated or freed taking a load"
        );
        let returned = handoff.retired.pop().map(|b| b.id);
        assert_eq!(returned, Ok(1), "the replaced buffer did not come back");
        assert_eq!(shared.decks[1].loaded.load(Ordering::Relaxed), 2);
        assert!(
            !shared.decks[1].playing.load(Ordering::Relaxed),
            "a new track arrives paused"
        );
    }

    /// **A deck with its fader down is cued and not in the program** — the rule the recorder
    /// rests on (§2), for a deck. On a four-output device with separate routing, outputs 1–2
    /// are the program and 3–4 the cue. The instrument is the same deck with its fader up:
    /// the program must carry it then, so a silent program is not a silent deck.
    #[test]
    fn a_deck_with_its_fader_down_is_cued_and_not_in_the_program() {
        let level = |fader: f32| -> (f32, f32) {
            let (mut rt, mut handoff, shared) = renderer(4);
            shared
                .routing
                .store(Routing::Separate as u8, Ordering::Relaxed);
            put(&mut handoff, DeckId::A, tone(440.0, 48_000, 48_000, 1));
            run(&mut rt, 4, 1);
            let a = &shared.decks[0];
            a.fader.store(fader.to_bits(), Ordering::Relaxed);
            a.pfl.store(true, Ordering::Relaxed);
            a.playing.store(true, Ordering::Relaxed);
            let out = run(&mut rt, 4, 8);
            let peak = |c: usize| {
                out.as_chunks::<4>().0[FADED_IN..]
                    .iter()
                    .map(|f| f[c].abs())
                    .fold(0.0, f32::max)
            };
            (peak(0), peak(2))
        };
        let (program, cue) = level(1.0);
        assert!(program > 0.45, "with the fader up the program is {program}");
        let (program, cue_down) = level(0.0);
        assert_eq!(
            program, 0.0,
            "a deck with its fader down reached the program"
        );
        assert!(
            (cue_down - cue).abs() < 1e-6 && cue > 0.45,
            "the cue is pre-fader: {cue_down} with it down, {cue} with it up"
        );
    }

    /// **Two tones, a second each**: 440 Hz then 1 kHz, at the device's rate, so where a
    /// playhead is can be heard from what it plays.
    fn two_tones(id: u64) -> Box<Buffer> {
        let samples = (0..2 * DEVICE as usize)
            .flat_map(|n| {
                let hz = if n < DEVICE as usize { 440.0 } else { 1000.0 };
                let s = (0.5 * (std::f64::consts::TAU * hz * n as f64 / f64::from(DEVICE)).sin())
                    as f32;
                [s, s]
            })
            .collect();
        Box::new(Buffer {
            samples,
            rate: DEVICE,
            id,
            grid: None,
            trim_db: 0.0,
            phrase: 0,
            phrase_starts: Default::default(),
            downbeat: None,
            handover: false,
        })
    }

    /// **A ghost is heard on the cue and never in the program** — #514, `decks.md` §10. Deck a
    /// plays its 440 Hz second to the program with its ghost on the 1 kHz one. The program must
    /// be the same samples with the ghost on as off; the instrument is that the program is not
    /// silent, and that the cue carries the ghost — the 1 kHz tone, by the formula, sample by
    /// sample — so an unchanged program is not a ghost that played nowhere.
    #[test]
    fn a_ghost_is_heard_on_the_cue_and_never_in_the_program() {
        let outputs = |ghost: bool, playing: bool| -> (Vec<f32>, Vec<f32>, Arc<Shared>) {
            let (mut rt, mut handoff, shared) = renderer(4);
            shared
                .routing
                .store(Routing::Separate as u8, Ordering::Relaxed);
            put(&mut handoff, DeckId::A, two_tones(1));
            run(&mut rt, 4, 1);
            let a = &shared.decks[0];
            a.playing.store(playing, Ordering::Relaxed);
            if ghost {
                a.ghost_seek(f64::from(DEVICE));
                a.ghost.store(true, Ordering::Relaxed);
                a.ghost_playing.store(true, Ordering::Relaxed);
            }
            let out = run(&mut rt, 4, 8);
            let frames = out.as_chunks::<4>().0;
            let program = frames.iter().map(|f| f[0]).collect();
            let cue = frames.iter().map(|f| f[2]).collect();
            (program, cue, shared)
        };
        let (without, quiet, _) = outputs(false, true);
        let (with, cue, shared) = outputs(true, true);
        let peak = |v: &[f32]| v[FADED_IN..].iter().fold(0.0f32, |m, s| m.max(s.abs()));
        assert!(
            peak(&without) > 0.45,
            "the program is silent: no deck played"
        );
        assert_eq!(with, without, "the ghost reached the program");
        assert_eq!(peak(&quiet), 0.0, "the cue carried something with no ghost");
        // **The ghost, by the formula**: a second in is a whole number of 1 kHz cycles, so the
        // tone it plays starts at phase zero.
        let tone =
            |k: usize| 0.5 * (std::f64::consts::TAU * 1000.0 * k as f64 / f64::from(DEVICE)).sin();
        let worst = cue
            .iter()
            .enumerate()
            .skip(FADED_IN)
            .map(|(k, s)| (f64::from(*s) - tone(k)).abs())
            .fold(0.0f64, f64::max);
        assert!(
            worst < 2e-3,
            "the cue is not the ghost's 1 kHz: off by {worst}"
        );
        let at = shared.decks[0].ghost_seconds().unwrap();
        let want = 1.0 + (8 * PERIOD) as f64 / f64::from(DEVICE);
        assert!((at - want).abs() < 1e-9, "the ghost is at {at}, not {want}");

        // **Whether or not its deck plays**: paused, the program is silent and the ghost
        // still sounds.
        let (program, cue, _) = outputs(true, false);
        assert_eq!(peak(&program), 0.0);
        assert!(peak(&cue) > 0.45, "a paused deck's ghost is silent");
    }

    /// **A load takes the ghost off** (#514): it was a place in the track the load replaced.
    #[test]
    fn a_load_takes_the_ghost_off() {
        let (mut rt, mut handoff, shared) = renderer(2);
        put(&mut handoff, DeckId::A, two_tones(1));
        run(&mut rt, 2, 1);
        let a = &shared.decks[0];
        a.ghost_seek(f64::from(DEVICE));
        a.ghost.store(true, Ordering::Relaxed);
        a.ghost_playing.store(true, Ordering::Relaxed);
        run(&mut rt, 2, 1);
        assert!(
            a.ghost_seconds().is_some_and(|at| at > 1.0),
            "no ghost to take off"
        );
        put(&mut handoff, DeckId::A, two_tones(2));
        run(&mut rt, 2, 1);
        assert_eq!(a.ghost_seconds(), None);
        assert!(
            !a.ghost_playing.load(Ordering::Relaxed),
            "the load left it playing"
        );
    }

    /// **A ghost has its own transport** (#514): put somewhere and not played, it is silent
    /// and stays where it was put, whatever its deck does; played, it sounds and moves; at
    /// the end of the track it stops itself. The instrument is the same ghost played, which
    /// the cue must carry, so a silent cue is a paused ghost and not a broken one.
    #[test]
    fn a_ghost_waits_to_be_played_and_stops_at_the_end() {
        let (mut rt, mut handoff, shared) = renderer(4);
        shared
            .routing
            .store(Routing::Separate as u8, Ordering::Relaxed);
        put(&mut handoff, DeckId::A, two_tones(1));
        run(&mut rt, 4, 1);
        let a = &shared.decks[0];
        a.playing.store(true, Ordering::Relaxed);
        a.ghost_seek(f64::from(DEVICE));
        a.ghost.store(true, Ordering::Relaxed);
        let cue = |out: Vec<f32>| {
            out.as_chunks::<4>().0[FADED_IN..]
                .iter()
                .fold(0.0f32, |m, f| m.max(f[2].abs()))
        };
        assert_eq!(cue(run(&mut rt, 4, 4)), 0.0, "a ghost not played was heard");
        assert_eq!(a.ghost_seconds(), Some(1.0), "a paused ghost moved");
        a.ghost_playing.store(true, Ordering::Relaxed);
        assert!(cue(run(&mut rt, 4, 4)) > 0.45, "a played ghost is silent");
        assert!(
            a.ghost_seconds().is_some_and(|at| at > 1.0),
            "a played ghost did not move"
        );
        // Put a period from the end, it plays out and stops there.
        a.ghost_seek((2 * DEVICE as usize - PERIOD) as f64);
        run(&mut rt, 4, 3);
        assert!(
            !a.ghost_playing.load(Ordering::Relaxed),
            "the ghost played past the end"
        );
        assert_eq!(a.ghost_seconds(), Some(2.0));
    }

    /// **An overview is each stretch's peak, in order** — #426. A track loud for its first
    /// half and silent for its second reads full then empty, with the change at the middle
    /// bin; and the peak is of the magnitude, so a negative excursion counts.
    #[test]
    fn an_overview_is_each_stretchs_peak_in_order() {
        let frames = OVERVIEW_BINS * 10;
        let samples: Vec<f32> = (0..frames)
            .flat_map(|f| {
                let s = if f < frames / 2 { -0.5 } else { 0.0 };
                [s, s]
            })
            .collect();
        let glance = overview(&samples);
        assert_eq!(glance.len(), OVERVIEW_BINS);
        let half = OVERVIEW_BINS / 2;
        assert!(
            glance[..half].iter().all(|b| *b == 128),
            "{:?}",
            &glance[..half]
        );
        assert!(
            glance[half..].iter().all(|b| *b == 0),
            "{:?}",
            &glance[half..]
        );
        // Shorter than the bins, and empty: still the full count, never a panic.
        assert_eq!(overview(&[0.25, 0.25, 1.0, 1.0]).len(), OVERVIEW_BINS);
        assert!(overview(&[]).iter().all(|b| *b == 0));
    }

    /// **The meters say what the outputs carried** — #426. Deck b alone, cued, on separate
    /// routing: its meter and the program's are the program outputs' peak, the cue's is the
    /// cue outputs', and deck a and the player read silence. The outputs are the instrument,
    /// measured from the buffer the device was handed rather than from the meters.
    #[test]
    fn the_meters_say_what_the_outputs_carried() {
        let (mut rt, mut handoff, shared) = renderer(4);
        shared
            .routing
            .store(Routing::Separate as u8, Ordering::Relaxed);
        put(&mut handoff, DeckId::B, tone(440.0, 48_000, 48_000, 1));
        run(&mut rt, 4, 1);
        let b = &shared.decks[1];
        // **Half its fader**, so the program (post-fader) and the cue (pre-fader) differ and
        // a meter reading the wrong bus shows.
        b.fader.store(0.5f32.to_bits(), Ordering::Relaxed);
        b.pfl.store(true, Ordering::Relaxed);
        b.playing.store(true, Ordering::Relaxed);
        let _ = shared.meters.take();
        let out = run(&mut rt, 4, 8);
        let meters = shared.meters.take();
        let peak = |c: usize| {
            out.as_chunks::<4>()
                .0
                .iter()
                .map(|f| f[c].abs())
                .fold(0.0, f32::max)
        };
        // **Side by side**: program left and right are outputs 1 and 2, the cue's 3 and 4.
        let (program, cue) = ([peak(0), peak(1)], [peak(2), peak(3)]);
        assert!(cue[0] > 0.45, "nothing cued: {cue:?}");
        assert!(
            program[0] > 0.2 && program[0] < cue[0] - 0.1,
            "the fader did not halve it: {program:?}, {cue:?}"
        );
        let close = |a: [f32; 2], b: [f32; 2]| (0..2).all(|c| (a[c] - b[c]).abs() < 1e-4);
        assert!(
            close(meters.program.peak, program),
            "{meters:?} vs {program:?}"
        );
        assert!(
            close(meters.decks[1].peak, program),
            "{meters:?} vs {program:?}"
        );
        assert!(close(meters.cue.peak, cue), "{meters:?} vs {cue:?}");
        assert!(meters.decks[0].silent(), "deck a read deck b's level");
        assert!(meters.player.silent(), "the player read deck b's level");
        assert!(meters.program.rms[0] > 0.0 && meters.program.rms[0] < meters.program.peak[0]);
    }

    /// **Two decks cued are both on the cue** — the cue bus is a sum, not the last channel
    /// written to it. The same tone in phase on both decks must cue at twice the level of
    /// one deck cued alone, measured the same way in the same harness.
    #[test]
    fn two_decks_cued_are_both_on_the_cue() {
        let cue_peak = |both: bool| -> f32 {
            let (mut rt, mut handoff, shared) = renderer(4);
            shared
                .routing
                .store(Routing::Separate as u8, Ordering::Relaxed);
            put(&mut handoff, DeckId::A, tone(440.0, 48_000, 48_000, 1));
            put(&mut handoff, DeckId::B, tone(440.0, 48_000, 48_000, 2));
            run(&mut rt, 4, 1);
            for (i, d) in shared.decks.iter().enumerate() {
                d.pfl.store(i == 0 || both, Ordering::Relaxed);
                d.playing.store(true, Ordering::Relaxed);
            }
            let out = run(&mut rt, 4, 8);
            out.as_chunks::<4>().0[FADED_IN..]
                .iter()
                .map(|f| f[2].abs())
                .fold(0.0, f32::max)
        };
        let one = cue_peak(false);
        assert!(one > 0.45, "one deck cued is at {one}");
        let two = cue_peak(true);
        assert!(
            (two - 2.0 * one).abs() < 1e-3,
            "two decks cued at {two}, one at {one}"
        );
    }

    /// **A deck stops at its end**, paused with the playhead on the last frame, and the
    /// render step goes quiet rather than reading past the buffer.
    #[test]
    fn a_deck_stops_at_its_end() {
        let (mut rt, mut handoff, shared) = renderer(2);
        put(&mut handoff, DeckId::A, tone(440.0, 48_000, 1000, 1));
        run(&mut rt, 2, 1);
        let a = &shared.decks[0];
        a.playing.store(true, Ordering::Relaxed);
        let heard = run(&mut rt, 2, 1);
        assert!(heard.iter().any(|s| s.abs() > 0.1), "the deck never played");
        run(&mut rt, 2, 4);
        assert!(
            !a.playing.load(Ordering::Relaxed),
            "the deck ran on past its end"
        );
        assert_eq!(a.playhead(), 1000.0);
        let after = run(&mut rt, 2, 2);
        assert!(
            after.iter().all(|s| *s == 0.0),
            "a deck at its end still sounds"
        );
    }

    /// A track `seconds` long at the device's rate, with a grid at `bpm` whose first beat is
    /// `first` seconds in.
    fn measured(bpm: f64, first: f64, seconds: usize, id: u64) -> Box<Buffer> {
        let mut buffer = tone(440.0, DEVICE, DEVICE as usize * seconds, id);
        buffer.grid = Some(Grid {
            bpm_milli: (bpm * 1000.0).round() as u32,
            first_beat_us: (first * 1e6).round() as u64,
            bar_phase: 0,
            analyser: 1,
        });
        buffer
    }

    /// **A jump given a beat waits for that beat** — #635: a runway's, whose boundary the
    /// control side works out through the phrase starts. A deck at 120 playing from its top is
    /// given beat 12 (6 s, 288,000 frames) — not a bar's or a phrase's multiple from anything the
    /// render step knows — and must play on to it, then be 5 s on from there.
    #[test]
    fn a_jump_given_a_beat_waits_for_that_beat() {
        let (mut rt, mut handoff, shared) = renderer(2);
        put(&mut handoff, DeckId::A, measured(120.0, 0.0, 40, 1));
        run(&mut rt, 2, 1);
        let a = &shared.decks[0];
        a.playing.store(true, Ordering::Relaxed);
        let start = a.playhead();
        a.jump_at_the_beat(240_000.0, 12.0);
        let beat = 288_000.0;
        let mut seen = false;
        for k in 0..600 {
            run(&mut rt, 2, 1);
            let played_to = start + ((k + 1) * PERIOD) as f64;
            let made = a.jump_seq.load(Ordering::Acquire) == a.jump_done.load(Ordering::Acquire);
            if played_to <= beat {
                assert!(!made, "jumped at {played_to}, before beat 12");
            } else {
                assert!(made, "beat 12 passed in period {k} and no jump");
                seen = true;
            }
        }
        assert!(seen, "never reached beat 12");
        let played_to = start + (600 * PERIOD) as f64;
        assert!(
            (a.playhead() - (played_to + 240_000.0)).abs() < 1e-6,
            "playhead {} after the jump",
            a.playhead()
        );
    }

    /// **A runway's jump waits for the phrase** — #624, PH-4. A deck at 120 with its 1 on its
    /// first frame: a phrase of eight bars is 32 beats, 16 s, 768,000 frames. Played from 5 s
    /// with a phrase back posted on a phrase's unit, it plays on through the bars at 6, 8 … 14
    /// s — where a phrase's motion (#522) would already have gone — and is made in the period
    /// holding 16 s, after which the playhead is as far past 0 as the frames past 16 s: the
    /// phrase heard again, from its 1.
    #[test]
    fn a_runways_jump_waits_for_the_phrase() {
        let (mut rt, mut handoff, shared) = renderer(2);
        put(&mut handoff, DeckId::A, measured(120.0, 0.0, 40, 1));
        run(&mut rt, 2, 1);
        let a = &shared.decks[0];
        a.seek(240_000.0);
        run(&mut rt, 2, 1);
        a.playing.store(true, Ordering::Relaxed);
        let start = a.playhead();
        assert_eq!(start, 240_000.0);
        a.jump_on_the_beat(-768_000.0, 32);
        let boundary = 768_000.0;
        let mut made_in = None;
        for k in 0..1100 {
            run(&mut rt, 2, 1);
            let played_to = start + ((k + 1) * PERIOD) as f64;
            let made = a.jump_seq.load(Ordering::Acquire) == a.jump_done.load(Ordering::Acquire);
            if played_to <= boundary {
                assert!(!made, "jumped at {played_to}, before the phrase's end");
            } else if made_in.is_none() {
                assert!(made, "the phrase ended in period {k} and no jump");
                made_in = Some(k);
            }
        }
        assert!(made_in.is_some(), "never reached the boundary");
        let played_to = start + (1100 * PERIOD) as f64;
        assert!(
            (a.playhead() - (played_to - boundary)).abs() < 1e-6,
            "playhead {} after the jump, not {}",
            a.playhead(),
            played_to - boundary
        );
    }

    /// **A bar's motion waits for the bar a person heard** — #638. A deck at 120 with its
    /// analyser's 1 on beat 0, its 1 put on beat 1 (0.5 s): played from beat 2.5 with a bar's
    /// jump posted, it waits for beat 5 (120,000 frames) — the corrected bar — not beat 4
    /// (96,000), which the analyser's bar would have made it at.
    #[test]
    fn a_bars_motion_waits_for_the_bar_a_person_heard() {
        let (mut rt, mut handoff, shared) = renderer(2);
        put(&mut handoff, DeckId::A, measured(120.0, 0.0, 20, 1));
        run(&mut rt, 2, 1);
        let a = &shared.decks[0];
        a.set_downbeat(Some(0.5));
        a.seek(60_000.0);
        run(&mut rt, 2, 1);
        a.playing.store(true, Ordering::Relaxed);
        let start = a.playhead();
        a.jump_on_the_beat(96_000.0, 4);
        for k in 0..130 {
            run(&mut rt, 2, 1);
            let played_to = start + ((k + 1) * PERIOD) as f64;
            let made = a.jump_seq.load(Ordering::Acquire) == a.jump_done.load(Ordering::Acquire);
            if played_to <= 120_000.0 {
                assert!(!made, "jumped at {played_to}, before the heard bar's 1");
            } else {
                assert!(made, "the heard bar's 1 passed and no jump");
            }
        }
    }

    /// **A motion waits for its beat, then jumps** — #522. A deck at 120 on a 48 kHz device: a
    /// beat every 24,000 frames. Played from beat 2.5 (60,000) with four beats posted for the
    /// next beat, it plays on unjumped while beat 3 (72,000) is still to come; in the period
    /// that holds beat 3 the jump is made; after it the playhead is the frames played plus
    /// 96,000, exactly — a whole number of beats, so it lands on beat 7's place in its beat. The
    /// same posted for the next bar waits for beat 4, the 1 of bar 2, rather than beat 3.
    #[test]
    fn a_motion_waits_for_its_beat_then_jumps() {
        let played = |unit: u32| -> (Vec<(f64, bool)>, f64, Vec<f32>) {
            let (mut rt, mut handoff, shared) = renderer(2);
            put(&mut handoff, DeckId::A, measured(120.0, 0.0, 20, 1));
            run(&mut rt, 2, 1);
            let a = &shared.decks[0];
            a.seek(60_000.0);
            run(&mut rt, 2, 1);
            a.playing.store(true, Ordering::Relaxed);
            let start = a.playhead();
            a.jump_on_the_beat(96_000.0, unit);
            let mut seen = Vec::new();
            let mut heard = Vec::new();
            for _ in 0..70 {
                heard.extend(run(&mut rt, 2, 1));
                let made =
                    a.jump_seq.load(Ordering::Acquire) == a.jump_done.load(Ordering::Acquire);
                seen.push((a.playhead(), made));
            }
            (seen, start, heard)
        };
        let (seen, start, heard) = played(1);
        assert_eq!(start, 60_000.0);
        // **On the beat's own frame**: the jump is made under the seek's declick, so the sound
        // is full just before frame 12,000 — beat 3, from 60,000 — and next to nothing after.
        let loudest = |frames: std::ops::Range<usize>| {
            frames.map(|f| heard[f * 2].abs()).fold(0.0f32, f32::max)
        };
        assert!(loudest(11_800..11_990) > 0.4, "not playing before the beat");
        assert!(
            loudest(12_000..12_020) < 0.05,
            "not jumping at the beat's frame"
        );
        let (beat_three, last) = (72_000.0, seen.last().unwrap().0);
        // Before the period holding beat 3, nothing made and the deck where playing put it.
        for (k, (at, made)) in seen.iter().enumerate() {
            let played_to = start + ((k + 1) * PERIOD) as f64;
            if played_to <= beat_three {
                assert!(!made && *at == played_to, "jumped early, period {k}: {at}");
            } else {
                assert!(*made, "beat 3 passed in period {k} and no jump");
                assert_eq!(*at, played_to + 96_000.0, "period {k}");
            }
        }
        assert_eq!(last, start + (70 * PERIOD) as f64 + 96_000.0);
        // **On the next bar**: past beat 3, still waiting, until beat 4 (96,000).
        let (seen, start, _) = played(4);
        for (k, (at, made)) in seen.iter().enumerate() {
            let played_to = start + ((k + 1) * PERIOD) as f64;
            assert_eq!(
                *made,
                played_to > 96_000.0,
                "the bar's jump, period {k}: at {at}"
            );
        }
    }

    /// **A place posted for the bar is where the deck is at the bar** — #226, a quantized hot
    /// cue. At 120 on 48 kHz a beat is 24,000 frames; played from beat 2.5 (60,000) with frame
    /// 480,000 (beat 20) posted for the next bar, it plays on unjumped until beat 4 (96,000), the
    /// 1 of bar 2 — and from the period holding it, the playhead is 480,000 plus what was played
    /// past 96,000, exactly: there at the bar, not a distance from where the post was made. A
    /// beat's motion posted after the place adds onto it, as two motions add.
    #[test]
    fn a_place_posted_for_the_bar_is_where_the_deck_is_at_the_bar() {
        let played = |also: f64| -> (Vec<(f64, bool)>, f64) {
            let (mut rt, mut handoff, shared) = renderer(2);
            put(&mut handoff, DeckId::A, measured(120.0, 0.0, 20, 1));
            run(&mut rt, 2, 1);
            let a = &shared.decks[0];
            a.seek(60_000.0);
            run(&mut rt, 2, 1);
            a.playing.store(true, Ordering::Relaxed);
            let start = a.playhead();
            a.jump_to_on_the_beat(480_000.0, 4);
            if also != 0.0 {
                a.jump_on_the_beat(also, 1);
            }
            let mut seen = Vec::new();
            for _ in 0..(60_000 / PERIOD) {
                run(&mut rt, 2, 1);
                let made =
                    a.jump_seq.load(Ordering::Acquire) == a.jump_done.load(Ordering::Acquire);
                seen.push((a.playhead(), made));
            }
            (seen, start)
        };
        for also in [0.0, 24_000.0] {
            let (seen, start) = played(also);
            assert_eq!(
                start, 60_000.0,
                "the instrument: not where the fixture put it"
            );
            let bar = 96_000.0;
            let mut made_at = None;
            for (k, (at, made)) in seen.iter().enumerate() {
                let played_to = start + ((k + 1) * PERIOD) as f64;
                if played_to <= bar {
                    assert!(!made && *at == played_to, "jumped early, period {k}: {at}");
                } else {
                    assert!(*made, "the bar passed in period {k} and no jump");
                    assert_eq!(
                        *at,
                        480_000.0 + also + (played_to - bar),
                        "not at the place at the bar, period {k} (and {also} more)"
                    );
                    made_at.get_or_insert(k);
                }
            }
            assert!(made_at.is_some(), "the instrument: the bar never came");
        }
    }

    /// **How far deck b's beat is behind deck a's**, in beats, from the two playheads and
    /// each grid worked out by hand — not by `sync::slip`, which is what is being checked.
    fn behind(shared: &Shared, (a_bpm, a_first): (f64, f64), (b_bpm, b_first): (f64, f64)) -> f64 {
        let beats = |i: usize, bpm: f64, first: f64| {
            (shared.decks[i].playhead() / f64::from(DEVICE) - first) * bpm / 60.0
        };
        let d = beats(0, a_bpm, a_first) - beats(1, b_bpm, b_first);
        d - d.round()
    }

    /// **A synced deck jumps onto the other's beat, then plays at its tempo** — #444. Deck a
    /// at 120, deck b a 125 with its first beat three tenths of a second in, both from the
    /// top: three eighths of a beat apart. Synced, b must be on a's beat within a two-hundredth after two
    /// seconds, and moving at 120/125 of its own speed. The instrument is the same two decks
    /// unsynced, measured the same way: they must be measurably apart, so "on the beat" is
    /// not the measure reading nothing. And the render step must not allocate doing it.
    #[test]
    fn a_synced_deck_jumps_onto_the_others_beat_and_plays_at_its_tempo() {
        const A: (f64, f64) = (120.0, 0.0);
        const B: (f64, f64) = (125.0, 0.3);
        let play = |synced: bool| {
            let (mut rt, mut handoff, shared) = renderer(2);
            put(&mut handoff, DeckId::A, measured(A.0, A.1, 6, 1));
            put(&mut handoff, DeckId::B, measured(B.0, B.1, 6, 2));
            run(&mut rt, 2, 1);
            shared.decks[1].sync.store(synced, Ordering::Relaxed);
            for d in &shared.decks {
                d.playing.store(true, Ordering::Relaxed);
            }
            let mut out = vec![0.0f32; PERIOD * 2];
            let (_, violations) = crate::rt_guard::forbidden(|| process(&mut rt, &mut out, CLOCK));
            assert_eq!(violations, 0, "the render step allocated keeping time");
            run(&mut rt, 2, 200);
            let from = shared.decks[1].playhead();
            run(&mut rt, 2, 50);
            let rate = (shared.decks[1].playhead() - from) / (50 * PERIOD) as f64;
            (behind(&shared, A, B), rate, shared)
        };
        let (apart, rate, _) = play(false);
        assert!(apart.abs() > 0.1, "unsynced, the decks were {apart} apart");
        assert_eq!(rate, 1.0);
        let (apart, rate, shared) = play(true);
        assert!(
            apart.abs() < 0.005,
            "synced, deck b is {apart} of a beat off"
        );
        assert!(
            (rate - 120.0 / 125.0).abs() < 1e-3,
            "synced, deck b plays at {rate}"
        );
        assert!(
            (shared.decks[1].rate() - 1.0).abs() < 1e-12,
            "sync wrote over the deck's own speed"
        );
        let said = f64::from_bits(shared.decks[1].synced_rate.load(Ordering::Relaxed));
        assert!((said - 120.0 / 125.0).abs() < 1e-12, "it says {said}");
    }

    /// **In a rehearsal a synced deck follows the ghost** — #531, `decks.md` §10 step 2. Deck a
    /// paused at its top, its ghost playing from 0.37 s (0.74 of a beat at 120); deck b at 120
    /// synced and playing from its own top. Following deck a — paused — b would be the room and
    /// keep its phase, a quarter of a beat off the ghost; following the ghost it is on the ghost's
    /// beat within a two-hundredth. Worked out from the two playheads by hand. The instrument is
    /// that the ghost moved and deck a did not, so only the ghost could have been followed.
    #[test]
    fn in_a_rehearsal_a_synced_deck_follows_the_ghost() {
        let (mut rt, mut handoff, shared) = renderer(2);
        put(&mut handoff, DeckId::A, measured(120.0, 0.0, 6, 1));
        put(&mut handoff, DeckId::B, measured(120.0, 0.0, 6, 2));
        run(&mut rt, 2, 1);
        let (a, b) = (&shared.decks[0], &shared.decks[1]);
        a.ghost.store(true, Ordering::Relaxed);
        a.ghost_seek(0.37 * f64::from(DEVICE));
        a.ghost_playing.store(true, Ordering::Relaxed);
        b.sync.store(true, Ordering::Relaxed);
        b.playing.store(true, Ordering::Relaxed);
        run(&mut rt, 2, 200);
        let ghost = f64::from_bits(a.ghost_at.load(Ordering::Relaxed)) / f64::from(DEVICE);
        assert!(ghost > 1.5, "the ghost did not play: at {ghost} s");
        assert_eq!(
            a.playhead(),
            0.0,
            "deck a moved; the fixture wants it paused"
        );
        let beats = |seconds: f64| seconds * 120.0 / 60.0;
        let d = beats(ghost) - beats(b.playhead() / f64::from(DEVICE));
        let apart = d - d.round();
        assert!(
            apart.abs() < 0.005,
            "deck b is {apart} of a beat off the ghost"
        );
    }

    /// **In a rehearsal a synced start lands on the ghost's 1** — #531, and 1 on 1 as #509's
    /// start does. Deck a paused, its ghost playing from 0.1 s at 120: its bars start at 0, 2 and
    /// 4 s, so its next 1 is at 2.0 s, 1.9 s of playing later — frame 91,200. Deck b, synced,
    /// cued on its own 1 and armed as the ghost starts, must begin on that frame, read back from
    /// b's own playhead; following deck a, paused, it would have started at once.
    #[test]
    fn in_a_rehearsal_a_synced_start_lands_on_the_ghosts_beat() {
        let (mut rt, mut handoff, shared) = renderer(2);
        put(&mut handoff, DeckId::A, measured(120.0, 0.0, 4, 1));
        put(&mut handoff, DeckId::B, measured(120.0, 0.0, 4, 2));
        run(&mut rt, 2, 1);
        let (a, b) = (&shared.decks[0], &shared.decks[1]);
        a.ghost.store(true, Ordering::Relaxed);
        a.ghost_seek(0.1 * f64::from(DEVICE));
        run(&mut rt, 2, 1);
        a.ghost_playing.store(true, Ordering::Relaxed);
        b.sync.store(true, Ordering::Relaxed);
        b.armed.store(true, Ordering::Relaxed);
        let beat = (1.9 * f64::from(DEVICE)) as usize;
        run(&mut rt, 2, beat / PERIOD);
        assert!(
            b.armed.load(Ordering::Relaxed) && !b.playing.load(Ordering::Relaxed),
            "deck b started before the ghost's 1"
        );
        run(&mut rt, 2, 4);
        assert!(b.playing.load(Ordering::Relaxed), "deck b never started");
        let elapsed = (beat / PERIOD + 4) * PERIOD;
        let began = elapsed as f64 - b.playhead();
        assert!(
            (began - beat as f64).abs() < 1e-6,
            "deck b began at frame {began}, not {beat}"
        );
    }

    /// **A mix goes back and forth in sync without a press per track** — #491. Deck b synced
    /// to a's 120 plays at 120/125. A stops; a new track at 126 lands on a and is synced for
    /// being beside a synced deck, following b — the room — to 120/126 while b keeps its 0.96.
    /// A starts, a third of a beat off b's grid: a, the newcomer, jumps onto b's beat and b
    /// does not move, every stretch exactly 0.96 of one. Then b stops, a 118 lands on b, and
    /// it follows a to 120/118. Every speed is worked out here from the tempos.
    #[test]
    fn a_mix_goes_back_and_forth_in_sync() {
        let (mut rt, mut handoff, shared) = renderer(2);
        let rate = |i: usize| f64::from_bits(shared.decks[i].synced_rate.load(Ordering::Relaxed));
        put(&mut handoff, DeckId::A, measured(120.0, 0.0, 8, 1));
        put(&mut handoff, DeckId::B, measured(125.0, 0.0, 8, 2));
        run(&mut rt, 2, 1);
        shared.decks[1].sync.store(true, Ordering::Relaxed);
        for d in &shared.decks {
            d.playing.store(true, Ordering::Relaxed);
        }
        run(&mut rt, 2, 20);
        assert!((rate(1) - 120.0 / 125.0).abs() < 1e-12, "b at {}", rate(1));

        // **A stops; the next track onto it follows b.**
        shared.decks[0].playing.store(false, Ordering::Relaxed);
        assert!(
            !shared.decks[0].sync.load(Ordering::Relaxed),
            "a was never synced"
        );
        put(&mut handoff, DeckId::A, measured(126.0, 0.0, 8, 3));
        run(&mut rt, 2, 2);
        while handoff.retired.pop().is_ok() {}
        assert!(
            shared.decks[0].sync.load(Ordering::Relaxed),
            "a track loaded beside a synced deck was not synced"
        );
        assert!((rate(0) - 120.0 / 126.0).abs() < 1e-12, "a at {}", rate(0));
        assert!(
            (rate(1) - 120.0 / 125.0).abs() < 1e-12,
            "b moved to {}",
            rate(1)
        );

        // **A comes in a third of a beat off; it moves, and b does not.**
        let third = 60.0 / 126.0 / 3.0 * f64::from(DEVICE);
        shared.decks[0].seek(third);
        shared.decks[0].playing.store(true, Ordering::Relaxed);
        let mut worst = 0.0f64;
        for _ in 0..40 {
            let from = shared.decks[1].playhead();
            run(&mut rt, 2, 1);
            let step = (shared.decks[1].playhead() - from) / PERIOD as f64;
            worst = worst.max((step - 120.0 / 125.0).abs());
        }
        assert!(
            worst < 1e-9,
            "the leader moved, by {worst} of a frame a frame"
        );
        let apart = behind(&shared, (126.0, 0.0), (125.0, 0.0));
        assert!(apart.abs() < 0.005, "a is {apart} of a beat off b");

        // **And back: b stops, and its next track follows a.**
        shared.decks[1].playing.store(false, Ordering::Relaxed);
        put(&mut handoff, DeckId::B, measured(118.0, 0.0, 8, 4));
        run(&mut rt, 2, 2);
        assert!(shared.decks[1].sync.load(Ordering::Relaxed));
        assert!((rate(1) - 120.0 / 118.0).abs() < 1e-12, "b at {}", rate(1));
    }

    /// **Of two synced decks exactly one leads** — #491: the one playing; of two playing, the
    /// one started first; of none, the one started last. Started counts are set by hand.
    #[test]
    fn of_two_synced_decks_the_room_leads() {
        let shared = Shared::new();
        let d = &shared.decks;
        let set = |a: (bool, u64), b: (bool, u64)| {
            for (deck, (playing, started)) in d.iter().zip([a, b]) {
                deck.playing.store(playing, Ordering::Relaxed);
                deck.started.store(started, Ordering::Relaxed);
            }
            let who = [leads(0, d), leads(1, d)];
            assert_eq!(
                who.iter().filter(|l| **l).count(),
                1,
                "{a:?} {b:?}: {who:?}"
            );
            who[0]
        };
        assert!(set((true, 1), (false, 2)), "a playing alone");
        assert!(!set((false, 1), (true, 2)), "b playing alone");
        assert!(set((true, 1), (true, 2)), "both: a started first");
        assert!(!set((true, 3), (true, 2)), "both: b started first");
        assert!(!set((false, 1), (false, 2)), "neither: b started last");
        assert!(set((false, 3), (false, 2)), "neither: a started last");
        assert!(
            set((false, 0), (false, 0)),
            "neither ever heard: deck a leads"
        );
        set((true, 0), (true, 0));
    }

    /// **A small slip is pulled in by speed, never jumped** — #444. Two 120s, deck b's first
    /// beat ten milliseconds later than a's: a fiftieth of a beat, under the jump. Every
    /// stretch's step must be within a percent of as cut — a jump would be hundreds of frames
    /// — and the slip must have closed, to under a thousandth, within ten seconds.
    #[test]
    fn a_small_slip_is_pulled_in_by_speed() {
        const A: (f64, f64) = (120.0, 0.0);
        const B: (f64, f64) = (120.0, 0.01);
        let (mut rt, mut handoff, shared) = renderer(2);
        put(&mut handoff, DeckId::A, measured(A.0, A.1, 12, 1));
        put(&mut handoff, DeckId::B, measured(B.0, B.1, 12, 2));
        run(&mut rt, 2, 1);
        shared.decks[1].sync.store(true, Ordering::Relaxed);
        for d in &shared.decks {
            d.playing.store(true, Ordering::Relaxed);
        }
        let at_first = behind(&shared, A, B);
        assert!(
            (at_first - 0.02).abs() < 1e-9,
            "the fixture is {at_first} apart"
        );
        let mut fastest = 0.0f64;
        for _ in 0..(10 * DEVICE as usize / PERIOD) {
            let from = shared.decks[1].playhead();
            run(&mut rt, 2, 1);
            let step = (shared.decks[1].playhead() - from) / PERIOD as f64;
            fastest = fastest.max((step - 1.0).abs());
        }
        assert!(
            fastest <= 0.01 + 1e-9,
            "a stretch moved at {fastest} off as cut"
        );
        assert!(fastest > 1e-4, "nothing was nudged at all");
        let after = behind(&shared, A, B);
        assert!(
            after.abs() < 1e-3,
            "after ten seconds, {after} of a beat apart"
        );
    }

    /// **A track lands synced, when the setting says so** — `sync_on_load`, the author's default
    /// (2026-12-06). Deck a at 120 with a grid; deck b's track at 125 lands with the setting on:
    /// it is synced and plays at a's tempo, 120/125 of its own. With it off, it lands as cut. And
    /// landing with nothing on the other deck it is taken off at once, as sync always is where
    /// it cannot be kept — the other deck's track ungridded or out of reach. With the other deck
    /// empty it waits, synced, at its own speed.
    #[test]
    fn a_track_lands_synced_when_the_setting_says_so() {
        let landed = |on: bool, other: bool| {
            let (mut rt, mut handoff, shared) = renderer(2);
            let b = &shared.decks[1];
            b.sync_on_load.store(on, Ordering::Relaxed);
            if other {
                put(&mut handoff, DeckId::A, measured(120.0, 0.0, 4, 1));
                run(&mut rt, 2, 1);
            }
            put(&mut handoff, DeckId::B, measured(125.0, 0.0, 4, 2));
            run(&mut rt, 2, 1);
            b.playing.store(true, Ordering::Relaxed);
            let from = b.playhead();
            run(&mut rt, 2, 8);
            let rate = (b.playhead() - from) / (8 * PERIOD) as f64;
            (b.sync.load(Ordering::Relaxed), rate)
        };
        let (synced, rate) = landed(true, true);
        assert!(synced, "the setting on, b did not land synced");
        assert!(
            (rate - 120.0 / 125.0).abs() < 1e-6,
            "synced, b plays at {rate}"
        );
        assert_eq!(
            landed(false, true),
            (false, 1.0),
            "the setting off, b landed synced"
        );
        // With nothing to follow it waits, synced, at its own speed — taken off only by a track
        // there it cannot follow (the test above this one).
        let (waiting, rate) = landed(true, false);
        assert!(waiting, "with nothing to follow yet, sync was taken off");
        assert_eq!(rate, 1.0, "waiting, it does not play at its own speed");
    }

    /// **A synced deck playing alone keeps its speed** — #444. Deck b synced to a's 120 plays
    /// at 0.96; a stops and its speed is moved; b is now what the room hears, and must stay
    /// at 0.96 rather than follow a stopped deck. And a track with no grid on the other deck ends sync.
    #[test]
    fn a_synced_deck_playing_alone_keeps_its_speed() {
        let (mut rt, mut handoff, shared) = renderer(2);
        put(&mut handoff, DeckId::A, measured(120.0, 0.0, 4, 1));
        put(&mut handoff, DeckId::B, measured(125.0, 0.0, 4, 2));
        run(&mut rt, 2, 1);
        shared.decks[1].sync.store(true, Ordering::Relaxed);
        for d in &shared.decks {
            d.playing.store(true, Ordering::Relaxed);
        }
        run(&mut rt, 2, 20);
        // **And a's speed moved while it is stopped**: a deck following a stopped one would
        // go to 120 × 1.05 / 125 = 1.008, which the room would hear.
        shared.decks[0].playing.store(false, Ordering::Relaxed);
        shared.decks[0]
            .rate
            .store(1.05f64.to_bits(), Ordering::Relaxed);
        run(&mut rt, 2, 1);
        let from = shared.decks[1].playhead();
        run(&mut rt, 2, 20);
        let rate = (shared.decks[1].playhead() - from) / (20 * PERIOD) as f64;
        assert!((rate - 0.96).abs() < 1e-9, "alone, deck b plays at {rate}");
        assert!(shared.decks[1].sync.load(Ordering::Relaxed));

        put(
            &mut handoff,
            DeckId::A,
            tone(440.0, DEVICE, DEVICE as usize, 3),
        );
        run(&mut rt, 2, 1);
        assert!(
            !shared.decks[1].sync.load(Ordering::Relaxed),
            "synced to a deck with no grid"
        );
        let from = shared.decks[1].playhead();
        run(&mut rt, 2, 4);
        let rate = (shared.decks[1].playhead() - from) / (4 * PERIOD) as f64;
        assert_eq!(rate, 1.0, "off sync, deck b is back at its own speed");
    }

    /// **A waiting deck starts on the frame the other's beat falls on** — #445. Deck a at
    /// 120 plays from its top with its first beat 0.3 s in: frame 14,400 at 48 kHz, worked
    /// out here. Deck b, synced with its own first beat on its first frame, is armed at the
    /// same moment. Through period 28 (frame 14,336) it must still be waiting, and once it
    /// has started its playhead must say it began at frame 14,400 — it has moved exactly as
    /// many frames as have passed since then.
    #[test]
    fn a_waiting_deck_starts_on_the_others_beat() {
        let (mut rt, mut handoff, shared) = renderer(2);
        put(&mut handoff, DeckId::A, measured(120.0, 0.3, 4, 1));
        put(&mut handoff, DeckId::B, measured(120.0, 0.0, 4, 2));
        run(&mut rt, 2, 1);
        let (a, b) = (&shared.decks[0], &shared.decks[1]);
        b.sync.store(true, Ordering::Relaxed);
        a.playing.store(true, Ordering::Relaxed);
        b.armed.store(true, Ordering::Relaxed);
        let beat = (0.3 * f64::from(DEVICE)) as usize;
        run(&mut rt, 2, beat / PERIOD);
        assert!(
            b.armed.load(Ordering::Relaxed) && !b.playing.load(Ordering::Relaxed),
            "deck b started before the beat"
        );
        assert_eq!(b.playhead(), 0.0);
        run(&mut rt, 2, 4);
        assert!(b.playing.load(Ordering::Relaxed), "deck b never started");
        assert!(!b.armed.load(Ordering::Relaxed));
        let elapsed = (beat / PERIOD + 4) * PERIOD;
        let began = elapsed as f64 - b.playhead();
        assert!(
            (began - beat as f64).abs() < 1e-6,
            "deck b began at frame {began}, not {beat}"
        );
    }

    /// **A landing deck starts on the beat it was given** — #623, PH-3. Deck a at 120 plays from
    /// its top, its first beat 0.3 s in; deck b is armed to land with a's beat 9 as its start:
    /// 0.3 + 9 × 0.5 = 4.8 s, frame 230,400 — past several of a's beats a plain synced start
    /// would have taken. Still waiting just before; begun exactly there after. The instrument
    /// is the plain synced start beside it, which takes a's first beat: so the landing's frame
    /// is the target's doing.
    #[test]
    fn a_landing_deck_starts_on_the_beat_it_was_given() {
        let (mut rt, mut handoff, shared) = renderer(2);
        put(&mut handoff, DeckId::A, measured(120.0, 0.3, 8, 1));
        put(&mut handoff, DeckId::B, measured(120.0, 0.0, 8, 2));
        run(&mut rt, 2, 1);
        let (a, b) = (&shared.decks[0], &shared.decks[1]);
        b.sync.store(true, Ordering::Relaxed);
        a.playing.store(true, Ordering::Relaxed);
        b.land_at.store(9.0f64.to_bits(), Ordering::Relaxed);
        b.land_every.store(32.0f64.to_bits(), Ordering::Relaxed);
        b.armed.store(true, Ordering::Relaxed);
        // Frames counted from when a began, as the synced-start test above counts them.
        let start = (4.8 * f64::from(DEVICE)) as usize;
        run(&mut rt, 2, start / PERIOD);
        assert!(
            b.armed.load(Ordering::Relaxed) && !b.playing.load(Ordering::Relaxed),
            "deck b started before the beat it was given — a synced start's first beat?"
        );
        run(&mut rt, 2, 4);
        assert!(b.playing.load(Ordering::Relaxed), "deck b never started");
        let elapsed = (start / PERIOD + 4) * PERIOD;
        let began = elapsed as f64 - b.playhead();
        assert!(
            (began - start as f64).abs() < 1e-6,
            "deck b began at frame {began}, not {start}"
        );
        assert!(
            f64::from_bits(b.land_at.load(Ordering::Relaxed)).is_nan(),
            "a landing that has landed is still waiting"
        );
    }

    /// **A landing whose beat has passed waits a phrase more** — #623. Deck a plays from 2 s
    /// (its beat 3.4); deck b is given a's beat 1, long gone, with a phrase of 8 beats: it must
    /// come in on beat 9 — 4.8 s — and not at once.
    #[test]
    fn a_landing_whose_beat_has_passed_waits_a_phrase_more() {
        let (mut rt, mut handoff, shared) = renderer(2);
        put(&mut handoff, DeckId::A, measured(120.0, 0.3, 8, 1));
        put(&mut handoff, DeckId::B, measured(120.0, 0.0, 8, 2));
        run(&mut rt, 2, 1);
        let (a, b) = (&shared.decks[0], &shared.decks[1]);
        // From 2 s in: run a alone there first.
        a.playing.store(true, Ordering::Relaxed);
        let to = (2.0 * f64::from(DEVICE)) as usize / PERIOD;
        run(&mut rt, 2, to);
        b.sync.store(true, Ordering::Relaxed);
        b.land_at.store(1.0f64.to_bits(), Ordering::Relaxed);
        b.land_every.store(8.0f64.to_bits(), Ordering::Relaxed);
        b.armed.store(true, Ordering::Relaxed);
        let armed_at = to * PERIOD;
        run(&mut rt, 2, 4);
        assert!(
            !b.playing.load(Ordering::Relaxed),
            "a landing whose beat had passed started at once"
        );
        let start = (4.8 * f64::from(DEVICE)) as usize;
        run(&mut rt, 2, (start - armed_at) / PERIOD);
        run(&mut rt, 2, 4);
        assert!(b.playing.load(Ordering::Relaxed), "deck b never started");
        let elapsed = armed_at + (4 + (start - armed_at) / PERIOD + 4) * PERIOD;
        let began = elapsed as f64 - b.playhead();
        assert!(
            (began - start as f64).abs() < 1e-6,
            "deck b began at frame {began}, not {start}"
        );
    }

    /// **A synced start lands 1 on 1** — #509. Deck a at 120, its first beat on its first frame
    /// and a 1, so its beats fall every half second and its bars start at 0, 2 and 4 s; it plays
    /// from 0.1 s, so the next beat it reaches is its 2, at 0.5 s. Deck b at 120 is armed as a
    /// starts. Cued on its own 1, b must let a's 0.5, 1.0 and 1.5 s go by and come in on a's 1 at
    /// 2.0 s; cued a second in, on its 3, on a's 3 at 1.0 s. The beat-only start came in on a's
    /// 0.5 s both times. And where b's 1 is, is b's grid's to say. Each start is read back from b's
    /// own playhead, in a's seconds.
    #[test]
    fn a_synced_start_lands_on_the_same_place_in_the_bar() {
        const FROM: f64 = 0.1;
        let start = |cue_seconds: f64, b_phase: u8, a_phase: u8, b_bpm: f64, bars: bool| -> f64 {
            let (mut rt, mut handoff, shared) = renderer(2);
            shared.sync_bars.store(bars, Ordering::Relaxed);
            let mut a_track = measured(120.0, 0.0, 6, 1);
            if let Some(grid) = a_track.grid.as_mut() {
                grid.bar_phase = a_phase;
            }
            put(&mut handoff, DeckId::A, a_track);
            let mut b_track = measured(b_bpm, 0.0, 6, 2);
            if let Some(grid) = b_track.grid.as_mut() {
                grid.bar_phase = b_phase;
            }
            put(&mut handoff, DeckId::B, b_track);
            run(&mut rt, 2, 1);
            let (a, b) = (&shared.decks[0], &shared.decks[1]);
            b.seek(cue_seconds * f64::from(DEVICE));
            a.seek(FROM * f64::from(DEVICE));
            run(&mut rt, 2, 1);
            assert_eq!(b.playhead(), cue_seconds * f64::from(DEVICE), "b's cue");
            assert_eq!(a.playhead(), FROM * f64::from(DEVICE), "a's place");
            b.sync.store(true, Ordering::Relaxed);
            a.playing.store(true, Ordering::Relaxed);
            b.armed.store(true, Ordering::Relaxed);
            let mut periods = 0;
            while !b.playing.load(Ordering::Relaxed) {
                run(&mut rt, 2, 1);
                periods += 1;
                assert!(periods < 1000, "deck b never started");
            }
            // Where a was when b began: a's start, what has passed, less what b has moved since.
            let moved = b.playhead() - cue_seconds * f64::from(DEVICE);
            (FROM * f64::from(DEVICE) + (periods * PERIOD) as f64 - moved) / f64::from(DEVICE)
        };
        let on_its_one = start(0.0, 0, 0, 120.0, true);
        assert!(
            (on_its_one - 2.0).abs() < 1e-6,
            "cued on its 1, deck b came in at a's {on_its_one} s, not a's 1 at 2 s"
        );
        let on_its_three = start(1.0, 0, 0, 120.0, true);
        assert!(
            (on_its_three - 1.0).abs() < 1e-6,
            "cued on its 3, deck b came in at a's {on_its_three} s, not a's 3 at 1 s"
        );
        // **Its own grid says where its 1 is**: a grid whose bars open on beat 1, cued there
        // (0.5 s in), is cued on its 1, and comes in on a's 1 at 2 s.
        let phased = start(0.5, 1, 0, 120.0, true);
        assert!(
            (phased - 2.0).abs() < 1e-6,
            "cued on its 1 a beat into the track, deck b came in at a's {phased} s, not 2 s"
        );
        // And a's: a grid whose bars open on beat 1 has its next 1 at 0.5 s, so b cued on its 1
        // comes in there, and not at 2 s.
        let theirs = start(0.0, 0, 1, 120.0, true);
        assert!(
            (theirs - 0.5).abs() < 1e-6,
            "deck a's 1 is at 0.5 s by its grid, and deck b came in at a's {theirs} s"
        );
        // **At half the tempo a bar is not a bar**: b at 60 beside a's 120, cued on its 1, comes
        // in on a's next beat at 0.5 s, as a start did before.
        let half = start(0.0, 0, 0, 60.0, true);
        assert!(
            (half - 0.5).abs() < 1e-6,
            "at half the tempo, deck b came in at a's {half} s, not the next beat at 0.5 s"
        );
        // **And it is a setting**: `sync_bars` off, the deck cued on its 1 comes in on a's next
        // beat at 0.5 s, off the bar, as asked.
        let off = start(0.0, 0, 0, 120.0, false);
        assert!(
            (off - 0.5).abs() < 1e-6,
            "with sync_bars off, deck b came in at a's {off} s, not the next beat at 0.5 s"
        );
    }

    /// **A deck waiting on a stopped deck starts at once** — #445: what was asked for was a
    /// start, and there is no longer a beat to wait for.
    #[test]
    fn a_wait_with_nothing_to_wait_for_starts_at_once() {
        let (mut rt, mut handoff, shared) = renderer(2);
        put(&mut handoff, DeckId::A, measured(120.0, 0.3, 4, 1));
        put(&mut handoff, DeckId::B, measured(120.0, 0.0, 4, 2));
        run(&mut rt, 2, 1);
        let b = &shared.decks[1];
        b.sync.store(true, Ordering::Relaxed);
        b.armed.store(true, Ordering::Relaxed);
        run(&mut rt, 2, 1);
        assert!(
            b.playing.load(Ordering::Relaxed),
            "it is waiting on a stopped deck"
        );
        assert_eq!(
            b.playhead(),
            PERIOD as f64,
            "it did not start at the stretch's top"
        );
    }

    /// **A trim is before the cue and the fader, and a load brings its own** — #452. A tone
    /// at 0.5, cued on separate routing with the fader at half: at a trim of −6.02 dB the
    /// cue (pre-fader) is 0.25 and the program 0.125, worked out from the dB; the same deck
    /// at 0 dB is the instrument, 0.5 and 0.25. And a track loaded with a trim of its own
    /// puts it on the deck as it lands.
    #[test]
    fn a_trim_is_before_the_cue_and_the_fader() {
        let levels = |trim_db: f32| -> (f32, f32, f32) {
            let (mut rt, mut handoff, shared) = renderer(4);
            shared
                .routing
                .store(Routing::Separate as u8, Ordering::Relaxed);
            let mut track = tone(440.0, 48_000, 48_000, 1);
            track.trim_db = trim_db;
            put(&mut handoff, DeckId::A, track);
            run(&mut rt, 4, 1);
            let a = &shared.decks[0];
            a.fader.store(0.5f32.to_bits(), Ordering::Relaxed);
            a.pfl.store(true, Ordering::Relaxed);
            a.playing.store(true, Ordering::Relaxed);
            let out = run(&mut rt, 4, 8);
            let peak = |c: usize| {
                out.as_chunks::<4>().0[FADED_IN..]
                    .iter()
                    .map(|f| f[c].abs())
                    .fold(0.0, f32::max)
            };
            let said = f32::from_bits(a.trim_db.load(Ordering::Relaxed));
            (peak(2), peak(0), said)
        };
        let (cue, program, said) = levels(0.0);
        assert!(
            (cue - 0.5).abs() < 1e-3 && (program - 0.25).abs() < 1e-3,
            "{cue} {program}"
        );
        assert_eq!(said, 0.0);
        let (cue, program, said) = levels(-6.0206);
        assert!(
            (cue - 0.25).abs() < 1e-3,
            "the cue did not hear the trim: {cue}"
        );
        assert!((program - 0.125).abs() < 1e-3, "the program: {program}");
        assert_eq!(said, -6.0206, "the load did not bring its trim");
    }

    /// **A track lands at the phrase the library keeps for it** — #538: a buffer arriving with
    /// sixteen sets the deck to sixteen, whatever `:phrase` had said of the track before it;
    /// one arriving with nothing kept puts the default back. Read through `phrase()`, which is
    /// what `{` and `}` move by.
    #[test]
    fn a_track_lands_at_the_phrase_kept_for_it() {
        let (mut rt, mut handoff, shared) = renderer(2);
        let a = &shared.decks[0];
        a.phrase_bars.store(4, Ordering::Relaxed);
        assert_eq!(a.phrase(), 4, "the fixture did not set the deck");
        let mut kept = tone(440.0, 48_000, 4_800, 1);
        kept.phrase = 16;
        kept.phrase_starts = gmuse_ids::phrasing::starts_of(&[5_900]);
        kept.downbeat = Some(1.5);
        put(&mut handoff, DeckId::A, kept);
        run(&mut rt, 2, 1);
        assert_eq!(a.phrase(), 16, "the track did not land at its kept phrase");
        assert_eq!(
            a.phrase_starts()[0],
            Some(5.9),
            "nor with its phrase starts (#635)"
        );
        assert_eq!(a.downbeat(), Some(1.5), "nor with its 1 (#638)");
        put(&mut handoff, DeckId::A, tone(440.0, 48_000, 4_800, 2));
        run(&mut rt, 2, 1);
        assert!(
            a.phrase_starts().iter().all(Option::is_none),
            "a track with no starts kept the last one's"
        );
        assert_eq!(
            a.downbeat(),
            None,
            "a track with the analyser's 1 kept the last one's"
        );
        assert_eq!(
            a.phrase(),
            PHRASE_BARS,
            "a track with nothing kept kept the last one's"
        );
    }

    /// **A deck's strip works on the deck** — #452. A 60 Hz tone with the deck's low band
    /// killed must come out far below the same tone untouched; a 5 kHz tone through the same
    /// kill must not, so a quiet output is the band and not the deck going silent.
    #[test]
    fn a_decks_strip_works_on_the_deck() {
        let peak = |hz: f64, kill: bool| -> f32 {
            let (mut rt, mut handoff, shared) = renderer(2);
            put(&mut handoff, DeckId::B, tone(hz, 48_000, 48_000, 1));
            run(&mut rt, 2, 1);
            let b = &shared.decks[1];
            if kill {
                b.eq_low.store(0.0f32.to_bits(), Ordering::Relaxed);
            }
            b.playing.store(true, Ordering::Relaxed);
            let out = run(&mut rt, 2, 40);
            // Past the strip's glide and the crossfade into it.
            out[out.len() / 2..]
                .iter()
                .fold(0.0f32, |m, s| m.max(s.abs()))
        };
        let (open, killed) = (peak(60.0, false), peak(60.0, true));
        assert!(open > 0.45, "the tone is {open}");
        assert!(killed < open * 0.1, "the low kill left {killed} of {open}");
        let high = peak(5000.0, true);
        assert!(high > 0.4, "the low kill took the highs too: {high}");
    }

    /// **A held deck is in the cue and not the room** — #532. Routing apart (program on outputs
    /// 1–2, cue on 3–4), deck b playing a tone at full fader with pfl: held, the program carries
    /// nothing and the cue the tone; not held, the program carries it too. The instrument is the
    /// cue: the deck sounded either way.
    #[test]
    fn a_held_deck_is_in_the_cue_and_not_the_room() {
        let peaks = |held: bool| -> (f32, f32) {
            let (mut rt, mut handoff, shared) = renderer(4);
            shared
                .routing
                .store(Routing::Separate as u8, Ordering::Relaxed);
            put(&mut handoff, DeckId::B, tone(440.0, 48_000, 48_000, 1));
            run(&mut rt, 4, 1);
            let b = &shared.decks[1];
            b.pfl.store(true, Ordering::Relaxed);
            b.held.store(held, Ordering::Relaxed);
            b.playing.store(true, Ordering::Relaxed);
            let out = run(&mut rt, 4, 8);
            let peak = |c: usize| {
                out.as_chunks::<4>().0[FADED_IN..]
                    .iter()
                    .map(|f| f[c].abs())
                    .fold(0.0, f32::max)
            };
            (peak(0), peak(2))
        };
        let (room, cue) = peaks(true);
        assert!(cue > 0.4, "held, the deck was not in the cue: {cue}");
        assert!(room < 1e-6, "held, the room heard {room}");
        let (room, _) = peaks(false);
        assert!(room > 0.4, "not held, the room did not hear it: {room}");
    }

    /// **A ghost has a strip of its own** — #532. A 60 Hz tone on deck a's ghost, heard on the
    /// cue: with the ghost's low killed it is a tenth of what it is flat, and the deck's own
    /// low, flat throughout, is not what did it.
    #[test]
    fn a_ghost_has_a_strip_of_its_own() {
        let peak = |kill: bool| -> f32 {
            let (mut rt, mut handoff, shared) = renderer(2);
            put(&mut handoff, DeckId::A, tone(60.0, 48_000, 48_000, 1));
            run(&mut rt, 2, 1);
            let a = &shared.decks[0];
            if kill {
                a.ghost_eq_low.store(0.0f32.to_bits(), Ordering::Relaxed);
            }
            a.ghost.store(true, Ordering::Relaxed);
            a.ghost_seek(0.0);
            a.ghost_playing.store(true, Ordering::Relaxed);
            let out = run(&mut rt, 2, 40);
            assert_eq!(f32::from_bits(a.eq_low.load(Ordering::Relaxed)), 1.0);
            out[out.len() / 2..]
                .iter()
                .fold(0.0f32, |m, s| m.max(s.abs()))
        };
        let (open, killed) = (peak(false), peak(true));
        assert!(open > 0.3, "the ghost's tone is {open}");
        assert!(
            killed < open * 0.1,
            "the ghost's low kill left {killed} of {open}"
        );
    }

    /// **A trim from ReplayGain, by hand** — #452: the track's gain, else the album's; never
    /// past the peak's headroom (a peak of 0.8 has 1.94 dB); clamped to the trim's range.
    #[test]
    fn a_trim_comes_from_replaygain_under_its_peak() {
        let levels = |track: Option<i32>, peak: Option<u32>, album: Option<i32>| {
            gmuse_ids::encoding::Levels {
                track_cdb: track,
                track_peak_e4: peak,
                album_cdb: album,
                ..Default::default()
            }
        };
        assert_eq!(trim_for(&levels(Some(-800), Some(9900), None)), -8.0);
        assert_eq!(trim_for(&levels(None, None, Some(-450))), -4.5);
        assert_eq!(trim_for(&levels(None, None, None)), 0.0);
        let up = trim_for(&levels(Some(600), Some(8000), None));
        assert!((up - 1.9382).abs() < 1e-3, "{up}");
        assert_eq!(trim_for(&levels(Some(-3000), None, None)), TRIM_DB.0);
    }

    /// **A deck takes over from the player without a gap** — #453. The player streams a
    /// tone at 0.5 from its ring; the same tone, from its first frame, lands on deck a to
    /// take over. Through the switch the output must stay the tone itself — computed from
    /// the formula, not from either channel — to within a rounding: the deck began where
    /// the player was, and the two fades crossed to a constant. Afterwards the player is
    /// paused and the deck playing. The instrument is the same switch done by hand with no
    /// handover — the player paused, the deck started from its top — which must miss the
    /// tone by far more, so "the tone throughout" is not the measure reading nothing.
    #[test]
    fn a_deck_takes_over_from_the_player_without_a_gap() {
        let tone_at = |n: usize| {
            (0.5 * (std::f64::consts::TAU * 440.0 * n as f64 / f64::from(DEVICE)).sin()) as f32
        };
        let worst = |handover: bool| -> (f64, Arc<Shared>) {
            let (mut producer, consumer) = crate::audio::ring::new(DEVICE, BUS);
            let shared = Arc::new(Shared::new());
            let (mut handoff, decks) = rings();
            let mut rt = Rt::new(consumer, Arc::clone(&shared), 2, DEVICE).with_decks(decks);
            let mut fed = 0usize;
            let mut feed = |producer: &mut rtrb::Producer<f32>, upto: usize| {
                while fed < upto && producer.slots() >= BUS {
                    let s = tone_at(fed);
                    let _ = producer.push(s);
                    let _ = producer.push(s);
                    fed += 1;
                }
            };
            shared
                .state
                .store(crate::audio::State::Playing as u8, Ordering::Relaxed);
            let mut heard: Vec<f32> = Vec::new();
            let mut out = vec![0.0f32; PERIOD * 2];
            for period in 0..40 {
                feed(&mut producer, (period + 4) * PERIOD);
                if period == 10 {
                    let mut track = tone(440.0, DEVICE, DEVICE as usize * 2, 1);
                    track.handover = handover;
                    put(&mut handoff, DeckId::A, track);
                    if !handover {
                        // By hand: the player stops and the deck starts from its top.
                        shared
                            .state
                            .store(crate::audio::State::Paused as u8, Ordering::Relaxed);
                        shared.decks[0].playing.store(true, Ordering::Relaxed);
                    }
                }
                process(&mut rt, &mut out, CLOCK);
                heard.extend(out.as_chunks::<2>().0.iter().map(|f| f[0]));
            }
            let worst = heard
                .iter()
                .enumerate()
                .skip(FADED_IN)
                .map(|(n, s)| (f64::from(*s) - f64::from(tone_at(n))).abs())
                .fold(0.0f64, f64::max);
            (worst, shared)
        };
        let (by_hand, _) = worst(false);
        assert!(
            by_hand > 0.1,
            "a switch with no handover missed the tone by only {by_hand}"
        );
        let (worst, shared) = worst(true);
        assert!(
            worst < 1e-3,
            "through the handover the output missed the tone by {worst}"
        );
        assert_eq!(
            crate::audio::State::from_u8(shared.state.load(Ordering::Relaxed)),
            crate::audio::State::Paused,
            "the player is still playing"
        );
        assert!(
            shared.decks[0].playing.load(Ordering::Relaxed),
            "the deck is not"
        );
    }

    /// **A deck hands back to the player without a gap** — #456. The player, paused, holds
    /// the tone from its first frame in its ring, as a track loaded and paused there would;
    /// the deck plays the same tone and has got a third of a second in. Handed back, the
    /// output must stay the tone itself — from the formula — through the swap: the player
    /// skipped on to exactly where the deck was. Then the player plays, the deck does not, and
    /// the player is where the deck would have been. The instrument is the same swap with the player
    /// started where it stood, which must miss the tone by far more.
    #[test]
    fn a_deck_hands_back_to_the_player_without_a_gap() {
        let tone_at = |n: usize| {
            (0.5 * (std::f64::consts::TAU * 440.0 * n as f64 / f64::from(DEVICE)).sin()) as f32
        };
        let worst = |skip: bool| -> (f64, Arc<Shared>) {
            let (mut producer, consumer) = crate::audio::ring::new(DEVICE, BUS);
            let shared = Arc::new(Shared::new());
            let (mut handoff, decks) = rings();
            let mut rt = Rt::new(consumer, Arc::clone(&shared), 2, DEVICE).with_decks(decks);
            for n in 0..DEVICE as usize - 1 {
                let s = tone_at(n);
                let _ = producer.push(s);
                let _ = producer.push(s);
            }
            shared
                .state
                .store(crate::audio::State::Paused as u8, Ordering::Relaxed);
            put(
                &mut handoff,
                DeckId::A,
                tone(440.0, DEVICE, DEVICE as usize * 2, 1),
            );
            let mut out = vec![0.0f32; PERIOD * 2];
            process(&mut rt, &mut out, CLOCK);
            shared.decks[0].playing.store(true, Ordering::Relaxed);
            let mut heard: Vec<f32> = Vec::new();
            for period in 0..40 {
                if period == 30 {
                    if skip {
                        shared.handback.store(1, Ordering::Release);
                    } else {
                        shared
                            .state
                            .store(crate::audio::State::Playing as u8, Ordering::Relaxed);
                        shared.decks[0].playing.store(false, Ordering::Relaxed);
                    }
                }
                process(&mut rt, &mut out, CLOCK);
                heard.extend(out.as_chunks::<2>().0.iter().map(|f| f[0]));
            }
            let worst = heard
                .iter()
                .enumerate()
                .skip(FADED_IN)
                .map(|(n, s)| (f64::from(*s) - f64::from(tone_at(n))).abs())
                .fold(0.0f64, f64::max);
            (worst, shared)
        };
        let (by_hand, _) = worst(false);
        assert!(
            by_hand > 0.1,
            "a swap with no skip missed the tone by only {by_hand}"
        );
        let (worst, shared) = worst(true);
        assert!(
            worst < 1e-3,
            "through the hand-back the output missed the tone by {worst}"
        );
        assert_eq!(
            crate::audio::State::from_u8(shared.state.load(Ordering::Relaxed)),
            crate::audio::State::Playing,
            "the player did not take over"
        );
        assert!(
            !shared.decks[0].playing.load(Ordering::Relaxed),
            "the deck still plays"
        );
        assert_eq!(
            shared.handback.load(Ordering::Relaxed),
            0,
            "the hand-back is still asked"
        );
        // Where the deck would be: forty periods of playing, thirty of them its own.
        assert_eq!(
            shared.position_frames.load(Ordering::Relaxed),
            (40 * PERIOD) as u64,
            "the player is not where the deck would have been"
        );
    }

    /// **The detail is a peak each fiftieth of a second** — #468: a second at 48 kHz, loud
    /// for its first half, is fifty bins — the first twenty-five at the level, worked out as
    /// 0.5 × 255, the rest silent.
    #[test]
    fn the_detail_is_a_peak_each_fiftieth_of_a_second() {
        let frames = 48_000;
        let samples: Vec<f32> = (0..frames)
            .flat_map(|f| {
                let s = if f < frames / 2 { 0.5 } else { 0.0 };
                [s, -s]
            })
            .collect();
        let bins = detail(&samples, 48_000);
        assert_eq!(bins.len(), DETAIL_PER_SECOND);
        assert!(bins[..25].iter().all(|b| *b == 128), "{:?}", &bins[..25]);
        assert!(bins[25..].iter().all(|b| *b == 0), "{:?}", &bins[25..]);
    }

    /// The interpolator is the file on a whole frame.
    #[test]
    fn on_a_whole_frame_the_interpolator_is_the_file() {
        let samples = [0.1, -0.1, 0.7, -0.7, -0.3, 0.3, 0.2, -0.2];
        assert_eq!(hermite(&samples, 2.0), [-0.3, 0.3]);
        assert_eq!(hermite(&samples, 9.0), [0.0, 0.0]);
        let between = hermite(&samples, 1.5);
        assert!(between[0] > -0.3 && between[0] < 0.7);
    }

    /// **A deck put before its top plays silence until it reaches it** — #475, the lead-in.
    /// Sought four periods before the first frame and started, the first four periods out
    /// are silent and the fifth is the tone, which is the file from its first frame: checked
    /// sample by sample against the formula. The playhead reads negative on the way, and a
    /// seek further back than the lead-in stops at its start.
    #[test]
    fn a_deck_before_its_top_plays_silence_until_it_reaches_it() {
        let (mut rt, mut handoff, shared) = renderer(2);
        put(
            &mut handoff,
            DeckId::A,
            tone(1000.0, DEVICE, DEVICE as usize, 1),
        );
        run(&mut rt, 2, 1);
        let a = &shared.decks[0];
        let lead = (4 * PERIOD) as f64;
        a.seek(-lead);
        run(&mut rt, 2, 1);
        assert_eq!(a.playhead(), -lead, "the seek did not land before the top");
        assert!(
            a.seconds().is_some_and(|s| s < 0.0),
            "the time is not negative"
        );
        a.playing.store(true, Ordering::Relaxed);
        let out = run(&mut rt, 2, 6);
        let frames = out.as_chunks::<2>().0;
        let loudest = frames[..4 * PERIOD]
            .iter()
            .map(|[l, _]| l.abs())
            .fold(0.0f32, f32::max);
        assert_eq!(loudest, 0.0, "the lead-in is not silent");
        // The tone from its first frame, as it was written — past the fade-in.
        let worst = frames[4 * PERIOD..]
            .iter()
            .enumerate()
            .skip(FADED_IN)
            .map(|(k, [l, _])| {
                let want =
                    0.5 * (std::f64::consts::TAU * 1000.0 * k as f64 / f64::from(DEVICE)).sin();
                (f64::from(*l) - want).abs()
            })
            .fold(0.0f64, f64::max);
        assert!(worst < 2e-3, "after the lead-in the tone is off by {worst}");
        // As far back as the lead-in goes, and no further.
        a.seek(-1e9);
        run(&mut rt, 2, 1);
        let earliest = -LEAD_IN_SECONDS * f64::from(DEVICE);
        assert!(
            a.playhead() >= earliest && a.playhead() < earliest + (2 * PERIOD) as f64,
            "a seek far back is at {}, not the lead-in's start {earliest}",
            a.playhead()
        );
    }

    /// Upward zero crossings of the left channel: a tone's pitch, counted.
    fn rises(frames: &[[f32; 2]]) -> usize {
        frames
            .windows(2)
            .filter(|p| p[0][0] <= 0.0 && p[1][0] > 0.0)
            .count()
    }

    /// **A peak is in the bin of its own time** — the waveform drawn before its beat lines. A
    /// click at 15 s in a 44.1 kHz track is in the fine overview's bin 15,000 and the detail's
    /// 750 — at every rate the clicks are placed at, exactly where the seconds say. Counted first
    /// that the clicks are loud, so "where" is not of silence; at 44.1 kHz the old stepping put the
    /// fine one 35 bins late.
    #[test]
    fn a_peak_is_in_the_bin_of_its_own_time() {
        for rate in [44_100u32, 48_000, 22_050, 11_025, 96_000] {
            let at = 15 * rate as usize;
            let mut samples = vec![0.0f32; 20 * rate as usize * BUS];
            samples[at * BUS] = 0.9;
            samples[at * BUS + 1] = 0.9;
            let loudest = |peaks: &Overview| {
                let (i, peak) = peaks.iter().enumerate().max_by_key(|(_, p)| **p).unwrap();
                assert!(*peak > 200, "the click is not in the peaks at {rate}");
                i
            };
            assert_eq!(
                loudest(&peaks_at(&samples, rate, FINE_PER_SECOND)),
                15_000,
                "fine at {rate}"
            );
            assert_eq!(loudest(&detail(&samples, rate)), 750, "detail at {rate}");
            assert_eq!(
                peaks_at(&samples, rate, FINE_PER_SECOND).len(),
                20_000,
                "fine bins at {rate}"
            );
        }
    }

    /// **A loop comes round on its frame, lap after lap** — #574, `loops.md` L-9. A track at the
    /// device's own rate plays at a frame a frame, so after `n` frames from the top a playhead
    /// looping 1,000 to 1,700 is at `n` until 1,700 and `1,000 + (n − 1,700) mod 700` after —
    /// exactly, each period, with the wraps falling anywhere in a period since 700 is not a
    /// multiple of 512. The laps are counted off the playhead going back, not off the formula,
    /// and a loop set before the track lands is read as it lands.
    #[test]
    fn a_loop_comes_round_on_its_frame_lap_after_lap() {
        let (mut rt, mut handoff, shared) = renderer(2);
        let a = &shared.decks[0];
        a.post_loop(1_000.0, 1_700.0, true);
        put(&mut handoff, DeckId::A, tone(441.0, DEVICE, 48_000, 1));
        run(&mut rt, 2, 1);
        a.playing.store(true, Ordering::Relaxed);
        let (mut laps, mut was) = (0, 0.0);
        for period in 1..=40 {
            run(&mut rt, 2, 1);
            let n = (period * PERIOD) as f64;
            let want = if n < 1_700.0 {
                n
            } else {
                1_000.0 + (n - 1_700.0) % 700.0
            };
            let at = a.playhead();
            assert_eq!(
                at, want,
                "period {period}: the playhead is at {at}, not {want}"
            );
            if at < was {
                laps += 1;
            }
            was = at;
        }
        assert!(laps >= 25, "only {laps} laps were seen");
        a.post_loop(1_000.0, 1_700.0, false);
        let before = a.playhead();
        run(&mut rt, 2, 4);
        assert_eq!(
            a.playhead(),
            before + (4 * PERIOD) as f64,
            "a loop turned off still came round"
        );
    }

    /// **A ghost goes round its own loop** — #578, `loops.md` L-2. The deck paused at its top, its
    /// ghost playing from the top round 1,000 to 1,700: at a frame a frame the ghost is at the
    /// formula's place each period, as a deck would be, lap after lap — and the deck, with no loop
    /// of its own, has not moved. The laps are counted off the ghost going back.
    #[test]
    fn a_ghost_goes_round_its_own_loop() {
        let (mut rt, mut handoff, shared) = renderer(2);
        put(&mut handoff, DeckId::A, tone(441.0, DEVICE, 48_000, 1));
        run(&mut rt, 2, 1);
        let a = &shared.decks[0];
        a.ghost.store(true, Ordering::Relaxed);
        a.ghost_seek(0.0);
        a.ghost_loop.post(1_000.0, 1_700.0, true);
        a.ghost_playing.store(true, Ordering::Relaxed);
        run(&mut rt, 2, 1);
        let start = f64::from_bits(a.ghost_at.load(Ordering::Relaxed));
        let (mut laps, mut was) = (0, start);
        for period in 1..=30 {
            run(&mut rt, 2, 1);
            let n = start + (period * PERIOD) as f64;
            let want = if n < 1_700.0 {
                n
            } else {
                1_000.0 + (n - 1_700.0) % 700.0
            };
            let at = f64::from_bits(a.ghost_at.load(Ordering::Relaxed));
            assert_eq!(
                at, want,
                "period {period}: the ghost is at {at}, not {want}"
            );
            if at < was {
                laps += 1;
            }
            was = at;
        }
        assert!(laps >= 15, "only {laps} laps");
        assert_eq!(a.playhead(), 0.0, "the deck moved with its ghost's loop");
        assert!(a.looped().is_none(), "the ghost's loop is the deck's");
    }

    /// **A loop's seam does not click** — #574. A 441 Hz sine looped 1,000 to 1,733 joins two
    /// places a third of a cycle out of phase, a step of most of its swing if spliced. With the
    /// seam crossfaded, no frame moves further from the last than the sine itself does at its
    /// steepest — twice that, for the crossfade's own curve. The wraps are counted off the
    /// playhead, so the seam was there to hear.
    #[test]
    fn a_loops_seam_does_not_click() {
        let (mut rt, mut handoff, shared) = renderer(2);
        put(&mut handoff, DeckId::A, tone(441.0, DEVICE, 48_000, 1));
        run(&mut rt, 2, 1);
        let a = &shared.decks[0];
        a.post_loop(1_000.0, 1_733.0, true);
        a.playing.store(true, Ordering::Relaxed);
        let (mut out, mut laps, mut was) = (Vec::new(), 0, 0.0);
        for _ in 0..30 {
            out.extend(run(&mut rt, 2, 1));
            if a.playhead() < was {
                laps += 1;
            }
            was = a.playhead();
        }
        assert!(laps >= 15, "only {laps} laps");
        let left: Vec<f32> = out.as_chunks::<2>().0[FADED_IN..]
            .iter()
            .map(|[l, _]| *l)
            .collect();
        let steepest = 0.5 * std::f32::consts::TAU * 441.0 / DEVICE as f32;
        let worst = left
            .windows(2)
            .map(|w| (w[1] - w[0]).abs())
            .fold(0.0, f32::max);
        assert!(
            worst < 2.0 * steepest,
            "a step of {worst} at the seam, where the sine's steepest is {steepest}"
        );
    }

    /// **Under key lock a loop comes round too** — #574: the stretcher reads ahead of the
    /// playhead, so it must read round the loop before the playhead gets there. Clicks every
    /// half second; a loop of three quarters of a second around one, from 1.25 s: the click at
    /// 1.5 s must be heard once a lap, the lap's length apart — four laps of 36,000 frames,
    /// within three milliseconds. Counted first that the clicks were found at all.
    #[test]
    #[cfg(feature = "keylock")]
    fn under_key_lock_a_loop_comes_round_too() {
        let rate = DEVICE as usize;
        let half = rate / 2;
        let samples: Vec<f32> = (0..rate * 4)
            .flat_map(|n| {
                let s = if n % half < 40 { 0.9 } else { 0.0 };
                [s, s]
            })
            .collect();
        let (mut rt, mut handoff, shared) = renderer(2);
        put(
            &mut handoff,
            DeckId::A,
            Box::new(Buffer {
                samples,
                rate: DEVICE,
                id: 1,
                grid: None,
                trim_db: 0.0,
                phrase: 0,
                phrase_starts: Default::default(),
                downbeat: None,
                handover: false,
            }),
        );
        run(&mut rt, 2, 1);
        let a = &shared.decks[0];
        a.keylock.store(true, Ordering::Relaxed);
        a.seek(1.25 * f64::from(DEVICE));
        a.post_loop(1.25 * f64::from(DEVICE), 2.0 * f64::from(DEVICE), true);
        a.playing.store(true, Ordering::Relaxed);
        let out = run(&mut rt, 2, 4 * DEVICE as usize / PERIOD);
        let frames = out.as_chunks::<2>().0;
        let peak = frames.iter().fold(0.0f32, |m, [l, _]| m.max(l.abs()));
        let mut found: Vec<usize> = Vec::new();
        let mut last: Option<usize> = None;
        for (k, [l, _]) in frames.iter().enumerate() {
            if l.abs() > peak * 0.5 {
                if last.is_none_or(|was| k - was > DEVICE as usize / 10) {
                    found.push(k);
                }
                last = Some(k);
            }
        }
        assert!(
            found.len() >= 4,
            "only {} clicks heard: {found:?}",
            found.len()
        );
        let lap = 0.75 * f64::from(DEVICE);
        for pair in found.windows(2) {
            let apart_ms = ((pair[1] - pair[0]) as f64 - lap) / f64::from(DEVICE) * 1000.0;
            assert!(
                apart_ms.abs() < 3.0,
                "clicks {apart_ms:.1} ms off a lap apart: {found:?}"
            );
        }
        let at = a.playhead() / f64::from(DEVICE);
        assert!(
            (1.25..2.0).contains(&at),
            "the playhead left the loop: {at} s"
        );
    }

    /// **Key lock keeps the pitch and takes the speed** — #482. A 1 kHz tone recorded at
    /// 44.1 kHz, on a key-locked deck at +8%, on a 48 kHz device: a second of what comes out
    /// crosses zero a thousand times, as the tone does, not 1,080 as varispeed would — the
    /// count is the formula's, not the deck's. And the playhead moved at the deck's speed,
    /// `1.08 × 44.1/48` a frame, so the speed was taken and not dropped.
    #[test]
    #[cfg(feature = "keylock")]
    fn key_lock_keeps_the_pitch_and_takes_the_speed() {
        let (mut rt, mut handoff, shared) = renderer(2);
        put(&mut handoff, DeckId::A, tone(1000.0, 44_100, 44_100 * 6, 1));
        run(&mut rt, 2, 1);
        let a = &shared.decks[0];
        a.keylock.store(true, Ordering::Relaxed);
        a.rate.store(f64::to_bits(1.08), Ordering::Relaxed);
        a.playing.store(true, Ordering::Relaxed);
        let periods = 3 * DEVICE as usize / PERIOD;
        let out = run(&mut rt, 2, periods);
        let frames = out.as_chunks::<2>().0;
        let second = &frames[DEVICE as usize..2 * DEVICE as usize];
        let heard = rises(second);
        assert!(
            heard.abs_diff(1000) <= 3,
            "{heard} rises a second, not 1000 (1080 is varispeed)"
        );
        let loud = second.iter().fold(0.0f32, |m, [l, _]| m.max(l.abs()));
        assert!(loud > 0.3, "the tone came out at {loud}");
        let want = (periods * PERIOD) as f64 * 1.08 * 44_100.0 / f64::from(DEVICE);
        assert!(
            (a.playhead() - want).abs() < 1.0,
            "the playhead is at {}, not {want}",
            a.playhead()
        );
    }

    /// **A key-locked deck's ghost keeps its pitch too** — #534. The deck's own test, on its
    /// ghost: a 1 kHz tone at 44.1 kHz, the deck key-locked at +8% and paused, its ghost playing
    /// on a 48 kHz device — a second of the cue crosses zero a thousand times, not the 1,080
    /// varispeed would, and the ghost moved at the deck's speed. The deck stays where it was,
    /// so what was heard was the ghost.
    #[test]
    #[cfg(feature = "keylock")]
    fn a_key_locked_decks_ghost_keeps_its_pitch_too() {
        let (mut rt, mut handoff, shared) = renderer(2);
        put(&mut handoff, DeckId::A, tone(1000.0, 44_100, 44_100 * 6, 1));
        run(&mut rt, 2, 1);
        let a = &shared.decks[0];
        a.keylock.store(true, Ordering::Relaxed);
        a.rate.store(f64::to_bits(1.08), Ordering::Relaxed);
        a.ghost.store(true, Ordering::Relaxed);
        a.ghost_seek(0.0);
        a.ghost_playing.store(true, Ordering::Relaxed);
        let periods = 3 * DEVICE as usize / PERIOD;
        let out = run(&mut rt, 2, periods);
        let frames = out.as_chunks::<2>().0;
        let second = &frames[DEVICE as usize..2 * DEVICE as usize];
        let heard = rises(second);
        assert!(
            heard.abs_diff(1000) <= 3,
            "{heard} rises a second, not 1000 (1080 is varispeed)"
        );
        let loud = second.iter().fold(0.0f32, |m, [l, _]| m.max(l.abs()));
        assert!(loud > 0.3, "the ghost came out at {loud}");
        assert_eq!(
            a.playhead(),
            0.0,
            "the deck moved; the fixture wants it paused"
        );
        let want = (periods * PERIOD) as f64 * 1.08 * 44_100.0 / f64::from(DEVICE);
        let ghost = f64::from_bits(a.ghost_at.load(Ordering::Relaxed));
        assert!(
            (ghost - want).abs() < 1.0,
            "the ghost is at {ghost}, not {want}"
        );
    }

    /// **A key-locked deck is heard where its playhead is** — #482. The stretcher holds a
    /// window and more of delay, and sync, the beat ticks and an armed start all read the
    /// playhead, so the deck feeds it that far ahead. Clicks every half second of a 44.1 kHz
    /// track, played key-locked at +6% from a seek to 1 s: each click must come out at the
    /// device frame the playhead reaches it at — `(click − 1 s) / (1.06 × 44.1/48)` frames
    /// after the start, worked out here — within three milliseconds. Counted first that the
    /// clicks were found at all.
    #[test]
    #[cfg(feature = "keylock")]
    fn a_key_locked_deck_is_heard_where_its_playhead_is() {
        let rate_in = 44_100u32;
        let half = rate_in as usize / 2;
        let len = rate_in as usize * 6;
        let samples: Vec<f32> = (0..len)
            .flat_map(|n| {
                let s = if n % half < 40 { 0.9 } else { 0.0 };
                [s, s]
            })
            .collect();
        let (mut rt, mut handoff, shared) = renderer(2);
        put(
            &mut handoff,
            DeckId::A,
            Box::new(Buffer {
                samples,
                rate: rate_in,
                id: 1,
                grid: None,
                trim_db: 0.0,
                phrase: 0,
                phrase_starts: Default::default(),
                downbeat: None,
                handover: false,
            }),
        );
        run(&mut rt, 2, 1);
        let a = &shared.decks[0];
        let rate = 1.06;
        a.keylock.store(true, Ordering::Relaxed);
        a.rate.store(f64::to_bits(rate), Ordering::Relaxed);
        a.seek(f64::from(rate_in));
        a.playing.store(true, Ordering::Relaxed);
        let out = run(&mut rt, 2, 4 * DEVICE as usize / PERIOD);
        let frames = out.as_chunks::<2>().0;
        // **Where each click rises**, in device frames: the first frame over half the loudest
        // after a tenth of a second with none. Against the loudest, because the stretcher
        // spreads a click's energy a little across its window, and its tail is never silence.
        let peak = frames.iter().fold(0.0f32, |m, [l, _]| m.max(l.abs()));
        let mut found: Vec<usize> = Vec::new();
        let mut last: Option<usize> = None;
        for (k, [l, _]) in frames.iter().enumerate() {
            if l.abs() > peak * 0.5 {
                if last.is_none_or(|was| k - was > DEVICE as usize / 10) {
                    found.push(k);
                }
                last = Some(k);
            }
        }
        assert!(
            found.len() >= 5,
            "only {} clicks heard: {found:?}",
            found.len()
        );
        let per_frame = rate * f64::from(rate_in) / f64::from(DEVICE);
        for (i, at) in found.iter().enumerate() {
            // The click after the start, i + 1 half-seconds in: the start, at 1 s, is one
            // itself and is under the fade-in.
            let click =
                (f64::from(rate_in) + ((i + 1) * half) as f64 - f64::from(rate_in)) / per_frame;
            let off_ms = (*at as f64 - click) / f64::from(DEVICE) * 1000.0;
            assert!(
                off_ms.abs() < 3.0,
                "click {} came out {off_ms:.1} ms from where the playhead had it: {found:?}",
                i + 1
            );
        }
    }
}
