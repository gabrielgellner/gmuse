//! **The player's key lock** — #501: its speed moved without its pitch, as a deck's is (#482).
//!
//! A stage after the resampler, on the decoder thread. With key lock on, the resampler takes the
//! track to the device's rate at its own speed, and this takes the speed: it reads `speed` frames
//! for every one it gives, at the pitch they were recorded at. The player's playhead is already
//! counted in the track's frames at the segment's speed, so nothing that reads a position knows
//! it is here.
//!
//! **What is heard is where the playhead says.** The stretcher reads ahead of what it plays by its
//! seek length, so it is started on that much of the track from where the sound begins, and its
//! first frame out is that place — not a window's worth of silence and then the track a window
//! late. At the end it is fed silence for the same length, which brings the last of the track out.
//!
//! The decoder thread may allocate, so this does; the render step never sees it.

use super::BUS_CHANNELS;

/// **A stereo stretcher fed as the decoder decodes.** Started again by [`Stretch::restart`]
/// after anything that breaks the stream: a load, a seek, a speed or key lock change.
pub(super) struct Stretch {
    #[cfg(feature = "keylock")]
    live: gmuse_stretch::Live,
    /// The track before the stretcher was started: its first seek length of frames, interleaved.
    priming: Vec<f32>,
    /// Whether it has been started on them.
    primed: bool,
    /// The fraction of an output frame owed from the last stretch, so a run of chunks gives
    /// exactly their frames over the speed and does not drift by a rounding a chunk.
    owed: f64,
    #[cfg(feature = "keylock")]
    input: [Vec<f32>; 2],
    #[cfg(feature = "keylock")]
    output: [Vec<f32>; 2],
}

impl std::fmt::Debug for Stretch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Stretch")
            .field("primed", &self.primed)
            .finish_non_exhaustive()
    }
}

impl Stretch {
    /// One for a device at `rate`, or none in a build without key lock or if the library failed.
    #[cfg(feature = "keylock")]
    pub(super) fn new(rate: u32) -> Option<Self> {
        Some(Stretch {
            live: gmuse_stretch::Live::new(rate)?,
            priming: Vec::new(),
            primed: false,
            owed: 0.0,
            input: [Vec::new(), Vec::new()],
            output: [Vec::new(), Vec::new()],
        })
    }

    #[cfg(not(feature = "keylock"))]
    pub(super) fn new(_rate: u32) -> Option<Self> {
        None
    }

    /// **Start again from the next frame fed**: what it held is not what follows.
    pub(super) fn restart(&mut self) {
        self.priming.clear();
        self.primed = false;
        self.owed = 0.0;
    }

    /// **The track's frames at its own speed in, the same at `speed` out** — appended to `out`,
    /// both interleaved stereo. Nothing comes out until a seek length has been fed.
    pub(super) fn feed(&mut self, frames: &[f32], speed: f64, out: &mut Vec<f32>) {
        if self.primed {
            self.stretch(frames, speed, out);
            return;
        }
        self.priming.extend_from_slice(frames);
        let need = self.seek_length(speed);
        if self.priming.len() / BUS_CHANNELS < need {
            return;
        }
        let rest = self.priming.split_off(need * BUS_CHANNELS);
        if !self.start(speed) {
            return;
        }
        self.stretch(&rest, speed, out);
    }

    /// **The last of what was fed**, at `speed`: the seek length it still holds, brought out by
    /// silence — or, for a track shorter than that, the part of it that was real.
    pub(super) fn finish(&mut self, speed: f64, out: &mut Vec<f32>) {
        let need = self.seek_length(speed);
        let real = if self.primed {
            need
        } else {
            let have = self.priming.len() / BUS_CHANNELS;
            self.priming.resize(need * BUS_CHANNELS, 0.0);
            if !self.start(speed) {
                return;
            }
            have
        };
        let mut tail = Vec::new();
        self.stretch(&vec![0.0; need * BUS_CHANNELS], speed, &mut tail);
        let keep = ((real as f64 / speed).round() as usize * BUS_CHANNELS).min(tail.len());
        out.extend_from_slice(&tail[..keep]);
        self.restart();
    }

    /// **How many frames out it still owes for what it has been fed**, played on at `speed`: the
    /// read-ahead it holds, which a join it is carried across puts after the join's last frame
    /// pushed and before the next track's first.
    pub(super) fn owed(&self, speed: f64) -> u64 {
        let held = if self.primed {
            self.seek_length(speed)
        } else {
            self.priming.len() / BUS_CHANNELS
        };
        (held as f64 / speed).round() as u64
    }

    #[cfg(feature = "keylock")]
    fn seek_length(&self, speed: f64) -> usize {
        self.live.seek_length(speed as f32)
    }

    #[cfg(not(feature = "keylock"))]
    fn seek_length(&self, _speed: f64) -> usize {
        0
    }

    /// Started on what is primed: the next frame out is the first of them.
    #[cfg(feature = "keylock")]
    fn start(&mut self, _speed: f64) -> bool {
        let [left, right] = &mut self.input;
        split(&self.priming, left, right);
        self.priming.clear();
        self.primed = self.live.start(left, right);
        self.primed
    }

    #[cfg(not(feature = "keylock"))]
    fn start(&mut self, _speed: f64) -> bool {
        false
    }

    #[cfg(feature = "keylock")]
    fn stretch(&mut self, frames: &[f32], speed: f64, out: &mut Vec<f32>) {
        let n = frames.len() / BUS_CHANNELS;
        if n == 0 {
            return;
        }
        self.owed += n as f64 / speed;
        let m = self.owed.floor() as usize;
        self.owed -= m as f64;
        let [left, right] = &mut self.input;
        split(frames, left, right);
        let [out_left, out_right] = &mut self.output;
        out_left.resize(m, 0.0);
        out_right.resize(m, 0.0);
        if !self.live.process([left, right], [out_left, out_right]) {
            return;
        }
        out.reserve(m * BUS_CHANNELS);
        for k in 0..m {
            out.extend_from_slice(&[out_left[k], out_right[k]]);
        }
    }

    #[cfg(not(feature = "keylock"))]
    fn stretch(&mut self, _frames: &[f32], _speed: f64, _out: &mut Vec<f32>) {}
}

/// Interleaved stereo into its two sides.
#[cfg(feature = "keylock")]
fn split(frames: &[f32], left: &mut Vec<f32>, right: &mut Vec<f32>) {
    left.clear();
    right.clear();
    for frame in frames.as_chunks::<BUS_CHANNELS>().0 {
        left.push(frame[0]);
        right.push(frame[1]);
    }
}
