//! **Key lock: a deck's speed moved without its pitch** — #482.
//!
//! Signalsmith Stretch (MIT, by Geraint Luff and Signalsmith Audio), live: a stretcher that runs
//! in the render step as a deck plays, taking the track at its own speed and giving it out at the
//! deck's. Its C++ headers, Stretch 1.4.0 and Linear 0.6.4, are in `cpp/` as they were released,
//! with their licences, and built through `cpp/wrapper.cpp`. Taken from vimtracker's `vt-stretch`,
//! whose listening rounds and costs are where the window sizes come from.
//!
//! **This crate is where the foreign calls are, and the only place**: every `unsafe` is a call
//! into the wrapper, on a stretcher this value made and alone owns. The Decision Log entry of
//! 2026-12-02 is the third exception to §12's rule.
//!
//! [`Live::new`] allocates everything the stretcher will ever need, so it is made beside the
//! stream; after that [`Live::start`] and [`Live::process`] allocate nothing and take no lock —
//! which the wrapper's C++ cannot show Rust's allocator guard, so it rests on the library's
//! design and vimtracker's reading of it rather than on a test here.

use std::ffi::c_int;

#[repr(C)]
struct Raw {
    _private: [u8; 0],
}

unsafe extern "C" {
    fn gmuse_live_new(channels: c_int, block: c_int, interval: c_int) -> *mut Raw;
    fn gmuse_live_free(live: *mut Raw);
    fn gmuse_live_seek_length(live: *const Raw, playback_rate: f32) -> c_int;
    fn gmuse_live_start(
        live: *mut Raw,
        seed: u64,
        inputs: *const *const f32,
        length: c_int,
    ) -> c_int;
    fn gmuse_live_process(
        live: *mut Raw,
        inputs: *const *const f32,
        input_length: c_int,
        outputs: *const *mut f32,
        output_length: c_int,
    ) -> c_int;
}

/// **A stereo stretcher that runs as the audio plays.** Freed when dropped.
pub struct Live {
    raw: *mut Raw,
}

// SAFETY: the stretcher is owned by this one value and touched only through `&mut self`, or
// `&self` for its seek length, which reads fields set as it was made.
unsafe impl Send for Live {}

impl Drop for Live {
    fn drop(&mut self) {
        // SAFETY: made by `gmuse_live_new`, freed once, here.
        unsafe { gmuse_live_free(self.raw) }
    }
}

impl std::fmt::Debug for Live {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Live").finish_non_exhaustive()
    }
}

/// A length as the C interface takes it.
fn int(length: usize) -> Option<c_int> {
    c_int::try_from(length).ok()
}

impl Live {
    /// **A stereo stretcher for a device at `rate`**, or none if the library failed. Windows of
    /// 120 ms, 30 ms apart: vimtracker's `Normal`, about 1.6% of a core a stream as it measured
    /// it. It allocates.
    pub fn new(rate: u32) -> Option<Self> {
        let block = (rate as usize * 120 / 1000).max(64);
        let interval = (rate as usize * 30 / 1000).max(16);
        // SAFETY: a new stretcher, checked for null.
        let raw = unsafe { gmuse_live_new(2, int(block)?, int(interval)?) };
        (!raw.is_null()).then_some(Self { raw })
    }

    /// **How far ahead of what it plays its input is**, in input frames, as it plays at `rate`
    /// input frames an output frame: what [`Live::start`] takes, and how far ahead of the
    /// playhead it must be fed.
    pub fn seek_length(&self, rate: f32) -> usize {
        // SAFETY: the library's own call on a stretcher it made.
        unsafe { gmuse_live_seek_length(self.raw, rate) }.max(0) as usize
    }

    /// **Start again**: `left` and `right`, the [`Live::seek_length`] frames from where the
    /// sound is to be heard from, so the next frame [`Live::process`] gives is their first.
    /// False if the library failed or the two differ in length.
    pub fn start(&mut self, left: &[f32], right: &[f32]) -> bool {
        let (Some(length), true) = (int(left.len()), left.len() == right.len()) else {
            return false;
        };
        let reading = [left.as_ptr(), right.as_ptr()];
        // SAFETY: reading `length` frames of each channel, both that long. Seeded the same
        // every time, so a deck started at one place sounds the same twice.
        unsafe { gmuse_live_start(self.raw, 0, reading.as_ptr(), length) != 0 }
    }

    /// **Take the input that follows what it took last, and fill the output**, the stretch
    /// running at as many input frames to an output frame as their lengths say. False if the
    /// library failed or a pair differ in length.
    pub fn process(&mut self, input: [&[f32]; 2], output: [&mut [f32]; 2]) -> bool {
        let [left_in, right_in] = input;
        let [left_out, right_out] = output;
        if left_in.len() != right_in.len() || left_out.len() != right_out.len() {
            return false;
        }
        let (Some(input_length), Some(output_length)) = (int(left_in.len()), int(left_out.len()))
        else {
            return false;
        };
        let reading = [left_in.as_ptr(), right_in.as_ptr()];
        let writing = [left_out.as_mut_ptr(), right_out.as_mut_ptr()];
        // SAFETY: reading and writing within the slices' lengths, checked equal in pairs above.
        unsafe {
            gmuse_live_process(
                self.raw,
                reading.as_ptr(),
                input_length,
                writing.as_ptr(),
                output_length,
            ) != 0
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: u32 = 48_000;

    fn sine(frames: usize, hz: f32) -> Vec<f32> {
        (0..frames)
            .map(|at| (at as f32 * hz * std::f32::consts::TAU / RATE as f32).sin() * 0.5)
            .collect()
    }

    /// How many times a signal crosses zero going up: its pitch, near enough, over a stretch.
    fn rises(x: &[f32]) -> usize {
        x.windows(2).filter(|p| p[0] <= 0.0 && p[1] > 0.0).count()
    }

    /// **Faster, at the same pitch** — the stretcher's whole job. A 440 Hz tone fed at 8% over
    /// its own speed for two seconds of output crosses zero as often as 440 Hz does in two
    /// seconds, not as 475 Hz would — counted against the formula, and checked that the speed
    /// really was taken: the input it read is 8% longer than what it gave.
    #[test]
    fn faster_at_the_same_pitch() {
        let mut live = Live::new(RATE).expect("the library makes a stretcher");
        let rate = 1.08f32;
        let tone = sine(RATE as usize * 4, 440.0);
        let seek = live.seek_length(rate);
        assert!(seek > 1000, "a seek of {seek} frames is no window");
        assert!(live.start(&tone[..seek], &tone[..seek]));
        let mut fed = seek;
        let block = 512;
        let mut out = Vec::new();
        let (mut l, mut r) = (vec![0.0f32; block], vec![0.0f32; block]);
        let mut owed = 0.0f64;
        while out.len() < RATE as usize * 2 {
            owed += block as f64 * f64::from(rate);
            let take = owed.floor() as usize;
            owed -= take as f64;
            let input = &tone[fed..fed + take];
            assert!(live.process([input, input], [&mut l, &mut r]));
            fed += take;
            out.extend_from_slice(&l);
        }
        let read = (fed - seek) as f64 / out.len() as f64;
        assert!(
            (read - 1.08).abs() < 0.01,
            "it read {read} input frames a frame"
        );
        // Past the first windows, a second at a time: 440 rises, give or take an edge.
        let steady = &out[RATE as usize / 2..RATE as usize * 3 / 2];
        let heard = rises(steady);
        assert!(
            heard.abs_diff(440) <= 3,
            "{heard} rises a second, not 440 (475 is varispeed)"
        );
        let peak = steady.iter().fold(0.0f32, |m, x| m.max(x.abs()));
        assert!(peak > 0.3, "the tone came out at {peak}");
    }
}
