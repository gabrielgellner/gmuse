//! **The channel strip: a three-band isolator with full kills, and a one-knob filter** —
//! `decks.md` §5, step 3 of its §8.
//!
//! Built for the render step: everything here works on state allocated when the strip is
//! made, in bounded loops, with no locks, no allocation and no syscalls. Where it runs and
//! what reaches it from outside is the render step's business; this module is the sound.
//!
//! ## An isolator, not an equaliser
//!
//! A shelf-and-peak EQ cannot remove a band: it bottoms out around −26 dB and colours what
//! is left. A DJ's EQ is used to **take the bass out** of the incoming track, so this splits
//! the signal into three bands with Linkwitz–Riley crossovers, scales each, and sums them.
//! At unity the bands sum back flat — that is the property Linkwitz–Riley is chosen for —
//! and a band at zero is gone, down to what the neighbouring bands' slopes leak.
//!
//! The low band also passes through the high crossover's allpass, so all three carry the
//! same phase and the sum stays flat; without it the low and mid bands interfere around
//! the upper crossover.
//!
//! ## Provenance
//!
//! [`Biquad`] is copied from `vimtracker` (`crates/vt-engine/src/dsp/blocks/biquad.rs`,
//! same author, GPL-3.0-or-later), trimmed to the low- and high-pass this needs. Copied
//! rather than shared, so the two projects stay uncoupled (Decision Log, 2026-11-30).

use std::f32::consts::{FRAC_1_SQRT_2, TAU};

/// The isolator's crossovers, in hertz: bass below the first, treble above the second.
pub const LOW_CROSSOVER: f32 = 250.0;
pub const HIGH_CROSSOVER: f32 = 2_500.0;

/// How loud a band may go: +6 dB. A kill is zero; nothing is below it.
pub const BAND_MAX: f32 = 2.0;

/// **The isolator's knob, as a DJ mixer's** — #458. Its position runs −100 to +100 with the
/// centre flat. The right half is up to [`BOOST_DB`](taper::BOOST_DB), even in dB; the left
/// half cuts to [`CUT_DB`](taper::CUT_DB) along a square, so most of its travel is the first
/// few dB and the last of it falls away fast, as a hardware isolator's does; fully left is the
/// kill. Lopsided in dB, as every DJ isolator is (Pioneer −26/+6, Xone kill/+6), and even in
/// travel, which is what a hand on it feels. Here in the engine because a link (#677) carries a
/// band's move in this travel.
pub mod taper {
    pub const BOOST_DB: f64 = 6.0;
    pub const CUT_DB: f64 = 26.0;

    /// **What a position does**, in dB; `None` is the kill.
    pub fn db(position: f64) -> Option<f64> {
        let p = position.clamp(-100.0, 100.0) / 100.0;
        if p <= -1.0 {
            None
        } else if p >= 0.0 {
            Some(BOOST_DB * p)
        } else {
            Some(-CUT_DB * p * p)
        }
    }

    /// **The linear gain a position sets**: zero at the kill.
    pub fn gain(position: f64) -> f32 {
        db(position).map_or(0.0, |db| 10f64.powf(db / 20.0) as f32)
    }

    /// **Where the knob is for a gain** — the inverse, to a tenth: silence is the kill, and
    /// a cut deeper than the knob's last step short of it reads as that step.
    pub fn position(gain: f32) -> f64 {
        if gain <= 0.0 {
            return -100.0;
        }
        let db = 20.0 * f64::from(gain).log10();
        let at = if db >= 0.0 {
            (db / BOOST_DB * 100.0).min(100.0)
        } else {
            -((-db / CUT_DB).sqrt() * 100.0).min(99.9)
        };
        (at * 10.0).round() / 10.0
    }
}

/// Frames between filter coefficient updates while the knob moves. Short enough that a
/// sweep sounds continuous, long enough that the trigonometry is a rounding error.
const BLOCK: usize = 32;

/// The filter's knob within this of the centre is no filter at all, to the bit.
const DEAD_ZONE: f32 = 0.02;

/// How long a change takes to settle, so a kill or a sweep does not click.
const SMOOTHING_SECONDS: f32 = 0.010;

/// A biquad in transposed direct form II. Copied from `vimtracker`; see the module header.
///
/// `(b0 + b1 z⁻¹ + b2 z⁻²) / (1 + a1 z⁻¹ + a2 z⁻²)`; its state is the caller's.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Biquad {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
}

impl Biquad {
    /// No filter at all, to the bit.
    pub const FLAT: Self = Self {
        b0: 1.0,
        b1: 0.0,
        b2: 0.0,
        a1: 0.0,
        a2: 0.0,
    };

    /// A high-pass at `hertz`, `q` sharp.
    pub fn high_pass(hertz: f32, q: f32, rate: f32) -> Self {
        let omega = TAU * hertz / rate;
        let alpha = omega.sin() / (2.0 * q);
        let cos = omega.cos();
        let a0 = 1.0 + alpha;
        Self {
            b0: 0.5 * (1.0 + cos) / a0,
            b1: -(1.0 + cos) / a0,
            b2: 0.5 * (1.0 + cos) / a0,
            a1: -2.0 * cos / a0,
            a2: (1.0 - alpha) / a0,
        }
    }

    /// A low-pass at `hertz`, `q` sharp.
    pub fn low_pass(hertz: f32, q: f32, rate: f32) -> Self {
        let omega = TAU * hertz / rate;
        let alpha = omega.sin() / (2.0 * q);
        let cos = omega.cos();
        let a0 = 1.0 + alpha;
        Self {
            b0: 0.5 * (1.0 - cos) / a0,
            b1: (1.0 - cos) / a0,
            b2: 0.5 * (1.0 - cos) / a0,
            a1: -2.0 * cos / a0,
            a2: (1.0 - alpha) / a0,
        }
    }

    #[inline]
    pub fn process(&self, state: &mut [f32; 2], x: f32) -> f32 {
        let y = self.b0 * x + state[0];
        state[0] = self.b1 * x - self.a1 * y + state[1];
        state[1] = self.b2 * x - self.a2 * y;
        y
    }
}

/// A fourth-order Linkwitz–Riley section: two Butterworth biquads in series.
#[derive(Debug, Clone, Copy)]
struct Lr4 {
    stage: Biquad,
}

impl Lr4 {
    fn low(hertz: f32, rate: f32) -> Self {
        Self {
            stage: Biquad::low_pass(hertz, FRAC_1_SQRT_2, rate),
        }
    }

    fn high(hertz: f32, rate: f32) -> Self {
        Self {
            stage: Biquad::high_pass(hertz, FRAC_1_SQRT_2, rate),
        }
    }

    #[inline]
    fn process(&self, state: &mut [[f32; 2]; 2], x: f32) -> f32 {
        let y = self.stage.process(&mut state[0], x);
        self.stage.process(&mut state[1], y)
    }
}

/// One channel's filter memory, all of it, so a strip holds one of these per channel.
#[derive(Debug, Clone, Copy, Default)]
struct Memory {
    low: [[f32; 2]; 2],
    low_align_low: [[f32; 2]; 2],
    low_align_high: [[f32; 2]; 2],
    upper: [[f32; 2]; 2],
    mid: [[f32; 2]; 2],
    high: [[f32; 2]; 2],
    filter: [f32; 2],
}

/// What the strip is asked to be: the band gains (linear, 0 is a kill) and the filter knob.
///
/// The knob runs −1 (low-pass, closed down to about 60 Hz) through 0 (no filter) to +1
/// (high-pass, opened up to about 8 kHz).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Targets {
    pub low: f32,
    pub mid: f32,
    pub high: f32,
    pub filter: f32,
}

impl Targets {
    /// Nothing touched: every band at unity, the filter open.
    pub const FLAT: Self = Self {
        low: 1.0,
        mid: 1.0,
        high: 1.0,
        filter: 0.0,
    };
}

/// The strip for one stream, built when the stream is: its channel count and rate are fixed.
#[derive(Debug)]
pub struct Strip {
    rate: f32,
    channels: usize,
    split_low: Lr4,
    split_low_high: Lr4,
    split_high_low: Lr4,
    split_high: Lr4,
    memory: Vec<Memory>,
    /// The values actually in use, moving toward the targets.
    now: Targets,
    /// The fraction of the remaining distance covered per frame.
    glide: f32,
    filter: Biquad,
    /// The knob position `filter` was computed for.
    filter_at: f32,
    /// Frames until the next coefficient update.
    countdown: usize,
    /// **How much of the isolator is heard**, 0 (dry) to 1 — and why an untouched strip costs
    /// nothing. Untouched, the isolator is flat in level but not in phase (its allpass), so
    /// switching it in or out would step the waveform; it crossfades over the same glide as
    /// everything else instead, and once it has faded out it is not computed at all.
    ///
    /// Measured in a running player, the isolator always on cost about 0.5% of a core,
    /// five times its throughput figure and enough to break the ~1% budget for ordinary
    /// listening, which is nearly all of it untouched.
    wet: f32,
    /// For the tests that measure the isolator itself rather than the bypass.
    #[cfg(test)]
    always_engaged: bool,
}

impl Strip {
    /// **Allocates**, so it is built where the stream is, never on the render step.
    pub fn new(rate: u32, channels: usize) -> Self {
        let rate = rate as f32;
        Self {
            rate,
            channels: channels.max(1),
            split_low: Lr4::low(LOW_CROSSOVER, rate),
            split_low_high: Lr4::high(LOW_CROSSOVER, rate),
            split_high_low: Lr4::low(HIGH_CROSSOVER, rate),
            split_high: Lr4::high(HIGH_CROSSOVER, rate),
            memory: vec![Memory::default(); channels.max(1)],
            now: Targets::FLAT,
            glide: 1.0 - (-1.0 / (SMOOTHING_SECONDS * rate)).exp(),
            filter: Biquad::FLAT,
            filter_at: 0.0,
            countdown: 0,
            wet: 0.0,
            #[cfg(test)]
            always_engaged: false,
        }
    }

    /// Whether the isolator is wanted: any band off unity.
    fn engaged(&self, want: Targets) -> bool {
        #[cfg(test)]
        if self.always_engaged {
            return true;
        }
        let at_unity = |g: f32| g.clamp(0.0, BAND_MAX) == 1.0;
        !(at_unity(want.low) && at_unity(want.mid) && at_unity(want.high))
    }

    /// **Nothing to do for this whole buffer**: the isolator faded out and not wanted, the
    /// filter open and its memory empty. The output would be the input to the bit.
    fn idle(&self, want: Targets, memory: &[Memory]) -> bool {
        self.wet == 0.0
            && !self.engaged(want)
            && want.filter.clamp(-1.0, 1.0).abs() < DEAD_ZONE
            && self.filter == Biquad::FLAT
            && self.now.filter.abs() < DEAD_ZONE
            && memory.iter().all(|m| m.filter == [0.0; 2])
    }

    /// Process interleaved frames in place, moving toward `want`.
    ///
    /// Bounded by the buffer, allocation-free, lock-free: fit for the render step.
    pub fn process(&mut self, out: &mut [f32], want: Targets) {
        let channels = self.channels;
        // Out and back again, so the filters can be read while the memory is written. An
        // empty `Vec` does not allocate, so the swap costs the render step nothing.
        let mut memory = std::mem::take(&mut self.memory);
        if self.idle(want, &memory) {
            self.memory = memory;
            return;
        }
        let engaged = self.engaged(want);
        for frame in out.chunks_mut(channels) {
            self.step(want, engaged);
            if self.wet == 0.0 && !engaged {
                // Faded out: settle where untouched is, and start clean if it comes back.
                self.now.low = 1.0;
                self.now.mid = 1.0;
                self.now.high = 1.0;
                for m in memory.iter_mut() {
                    *m = Memory {
                        filter: m.filter,
                        ..Memory::default()
                    };
                }
            }
            for (sample, m) in frame.iter_mut().zip(memory.iter_mut()) {
                *sample = self.one(m, *sample);
            }
        }
        self.memory = memory;
    }

    /// Move the in-use values one frame toward the targets.
    #[inline]
    fn step(&mut self, want: Targets, engaged: bool) {
        let g = self.glide;
        let to = if engaged { 1.0 } else { 0.0 };
        self.wet += (to - self.wet) * g;
        if !engaged && self.wet < 1e-4 {
            self.wet = 0.0;
        }
        self.now.low += (want.low.clamp(0.0, BAND_MAX) - self.now.low) * g;
        self.now.mid += (want.mid.clamp(0.0, BAND_MAX) - self.now.mid) * g;
        self.now.high += (want.high.clamp(0.0, BAND_MAX) - self.now.high) * g;
        self.now.filter += (want.filter.clamp(-1.0, 1.0) - self.now.filter) * g;
        if self.countdown == 0 {
            self.countdown = BLOCK;
            if self.now.filter != self.filter_at {
                self.filter_at = self.now.filter;
                self.filter = filter_at(self.now.filter, self.rate);
            }
        }
        self.countdown -= 1;
    }

    #[inline]
    fn one(&self, m: &mut Memory, x: f32) -> f32 {
        let mixed = if self.wet == 0.0 {
            x
        } else {
            x * (1.0 - self.wet) + self.isolate(m, x) * self.wet
        };
        // An open filter with nothing in its memory is no filter, to the bit.
        if self.filter == Biquad::FLAT && m.filter == [0.0; 2] {
            return mixed;
        }
        self.filter.process(&mut m.filter, mixed)
    }

    #[inline]
    fn isolate(&self, m: &mut Memory, x: f32) -> f32 {
        let low = self.split_low.process(&mut m.low, x);
        // The high crossover's allpass, so the low band's phase matches the other two.
        let low = self.split_high_low.process(&mut m.low_align_low, low)
            + self.split_high.process(&mut m.low_align_high, low);
        let upper = self.split_low_high.process(&mut m.upper, x);
        let mid = self.split_high_low.process(&mut m.mid, upper);
        let high = self.split_high.process(&mut m.high, upper);
        low * self.now.low + mid * self.now.mid + high * self.now.high
    }
}

/// The filter for a knob position: low-pass below the centre, high-pass above, none at it.
///
/// The cutoff moves exponentially, so equal turns of the knob are equal musical distances:
/// a quarter turn is the same number of octaves wherever it starts.
pub fn filter_at(knob: f32, rate: f32) -> Biquad {
    const Q: f32 = 0.9;
    if knob.abs() < DEAD_ZONE {
        return Biquad::FLAT;
    }
    let depth = (knob.abs() - DEAD_ZONE) / (1.0 - DEAD_ZONE);
    let nyquist_guard = rate * 0.45;
    if knob < 0.0 {
        // 20 kHz down to about 60 Hz.
        let hertz = (20_000.0 * (60.0f32 / 20_000.0).powf(depth)).min(nyquist_guard);
        Biquad::low_pass(hertz, Q, rate)
    } else {
        // 20 Hz up to about 8 kHz.
        let hertz = (20.0 * (8_000.0f32 / 20.0).powf(depth)).min(nyquist_guard);
        Biquad::high_pass(hertz, Q, rate)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: u32 = 48_000;

    /// The gain at `hertz`, in dB: a sine through the strip, measured after it settles.
    fn gain_db(want: Targets, hertz: f32) -> f32 {
        let mut strip = Strip::new(RATE, 1);
        // The isolator itself, not the bypass in front of it.
        strip.always_engaged = true;
        strip.wet = 1.0;
        // Already where it is going, so the measurement is of the filter, not the glide.
        strip.now = want;
        strip.filter_at = want.filter;
        strip.filter = filter_at(want.filter, RATE as f32);
        let frames = RATE as usize; // one second
        let mut buf: Vec<f32> = (0..frames)
            .map(|n| (TAU * hertz * n as f32 / RATE as f32).sin())
            .collect();
        strip.process(&mut buf, want);
        let tail = &buf[frames / 2..];
        let rms = (tail.iter().map(|s| s * s).sum::<f32>() / tail.len() as f32).sqrt();
        20.0 * (rms * std::f32::consts::SQRT_2).log10()
    }

    fn sweep() -> Vec<f32> {
        (0..=40)
            .map(|i| 30.0 * (16_000.0f32 / 30.0).powf(i as f32 / 40.0))
            .collect()
    }

    /// **Untouched, the strip is flat** — the property Linkwitz–Riley is chosen for. Across
    /// the band within 0.03 dB: measured at 0.014 at worst, where the strip without its
    /// low-band phase alignment is 0.11 off, so the bound has room on both sides.
    #[test]
    fn untouched_the_strip_is_flat() {
        let freqs = sweep();
        assert!(freqs.len() > 30, "the sweep is too thin to say anything");
        for hz in freqs {
            let db = gain_db(Targets::FLAT, hz);
            assert!(db.abs() < 0.03, "{db:+.3} dB at {hz:.0} Hz");
        }
    }

    /// **A kill removes its band** — down by 40 dB in the middle of it — and leaves the others
    /// where they were. The second half is the instrument: a strip that went quiet
    /// everywhere would pass the first.
    #[test]
    fn a_kill_takes_its_band_out_and_leaves_the_rest() {
        let kill_low = Targets {
            low: 0.0,
            ..Targets::FLAT
        };
        assert!(
            gain_db(kill_low, 50.0) < -40.0,
            "{:+.1} dB at 50 Hz",
            gain_db(kill_low, 50.0)
        );
        assert!(
            gain_db(kill_low, 5_000.0).abs() < 0.5,
            "the highs went with the bass"
        );

        let kill_high = Targets {
            high: 0.0,
            ..Targets::FLAT
        };
        assert!(gain_db(kill_high, 12_000.0) < -40.0);
        assert!(
            gain_db(kill_high, 60.0).abs() < 0.5,
            "the bass went with the highs"
        );

        let kill_mid = Targets {
            mid: 0.0,
            ..Targets::FLAT
        };
        assert!(
            gain_db(kill_mid, 790.0) < -20.0,
            "{:+.1} dB mid-band",
            gain_db(kill_mid, 790.0)
        );
        assert!(gain_db(kill_mid, 40.0).abs() < 0.5);
    }

    /// **A boost is a boost**: +6 dB on the band, in the middle of it.
    #[test]
    fn a_band_at_double_is_six_db_up() {
        let boost = Targets {
            low: 2.0,
            ..Targets::FLAT
        };
        let db = gain_db(boost, 40.0);
        assert!((db - 6.02).abs() < 0.3, "{db:+.2} dB");
    }

    /// **The filter's centre is no filter, to the bit**, and each side cuts its own end.
    #[test]
    fn the_filter_is_open_at_the_centre_and_cuts_either_side() {
        assert_eq!(filter_at(0.0, RATE as f32), Biquad::FLAT);
        assert_eq!(filter_at(0.01, RATE as f32), Biquad::FLAT);

        let closed_low = Targets {
            filter: -0.8,
            ..Targets::FLAT
        };
        assert!(
            gain_db(closed_low, 8_000.0) < -30.0,
            "a low-pass let 8 kHz through"
        );
        assert!(
            gain_db(closed_low, 50.0).abs() < 1.0,
            "a low-pass cut the bass"
        );

        let opened_high = Targets {
            filter: 0.8,
            ..Targets::FLAT
        };
        assert!(
            gain_db(opened_high, 50.0) < -30.0,
            "a high-pass let 50 Hz through"
        );
        assert!(
            gain_db(opened_high, 12_000.0).abs() < 1.0,
            "a high-pass cut the treble"
        );
    }

    /// **A kill glides rather than steps**: the sample after the change is nowhere near
    /// silence, and ten milliseconds later the band is most of the way gone.
    #[test]
    fn a_kill_glides_rather_than_clicking() {
        let mut strip = Strip::new(RATE, 1);
        let mut warm: Vec<f32> = (0..4_800)
            .map(|n| (TAU * 50.0 * n as f32 / RATE as f32).sin())
            .collect();
        strip.process(&mut warm, Targets::FLAT);
        let before = strip.now.low;
        let mut one = [0.5f32];
        strip.process(
            &mut one,
            Targets {
                low: 0.0,
                ..Targets::FLAT
            },
        );
        assert!(
            strip.now.low > 0.9 * before,
            "the gain jumped: {}",
            strip.now.low
        );
        let mut later = vec![0.0f32; 4_800]; // 100 ms
        strip.process(
            &mut later,
            Targets {
                low: 0.0,
                ..Targets::FLAT
            },
        );
        assert!(
            strip.now.low < 0.01,
            "still at {} after 100 ms",
            strip.now.low
        );
    }

    /// **Untouched, the strip is not there at all**: the output is the input, to the bit, and
    /// nothing is computed for it. What `wet` buys.
    #[test]
    fn untouched_the_strip_passes_audio_through_to_the_bit() {
        let mut strip = Strip::new(RATE, 2);
        let input: Vec<f32> = (0..9_600).map(|n| (n as f32 * 0.013).sin() * 0.7).collect();
        let mut out = input.clone();
        strip.process(&mut out, Targets::FLAT);
        assert_eq!(out, input, "an untouched strip changed the audio");
        // The instrument: the same strip touched does change it.
        strip.process(
            &mut out,
            Targets {
                low: 0.5,
                ..Targets::FLAT
            },
        );
        assert_ne!(
            out, input,
            "a touched strip changed nothing, so the bypass proves nothing"
        );
    }

    /// **Engaging crossfades in, and back to flat crossfades out to the bit** — #409. The
    /// isolator's phase differs from dry, so stepping between them would click: one frame in,
    /// it is barely heard; once everything has glided back, the output is the input again.
    #[test]
    fn engaging_and_releasing_the_isolator_glide() {
        let mut strip = Strip::new(RATE, 1);
        let mut one = [0.3f32];
        strip.process(
            &mut one,
            Targets {
                low: 0.0,
                ..Targets::FLAT
            },
        );
        assert!(
            strip.wet > 0.0 && strip.wet < 0.01,
            "engaged in a step: {}",
            strip.wet
        );
        let mut held = vec![0.1f32; 4_800];
        strip.process(
            &mut held,
            Targets {
                low: 0.0,
                ..Targets::FLAT
            },
        );
        assert!(strip.wet > 0.99, "not engaged after 100 ms: {}", strip.wet);

        let mut release = vec![0.1f32; 9_600];
        strip.process(&mut release, Targets::FLAT);
        assert_eq!(strip.wet, 0.0, "never faded back out");
        let input: Vec<f32> = (0..480).map(|n| (n as f32 * 0.02).sin()).collect();
        let mut after = input.clone();
        strip.process(&mut after, Targets::FLAT);
        assert_eq!(
            after, input,
            "released, but not back to passing audio through"
        );
    }

    /// **Stereo is two independent channels**: what is in the left does not leak into the
    /// right's filters.
    #[test]
    fn channels_do_not_share_memory() {
        let mut strip = Strip::new(RATE, 2);
        let mut buf = vec![0.0f32; 2 * 4_800];
        for (n, frame) in buf.chunks_mut(2).enumerate() {
            frame[0] = (TAU * 100.0 * n as f32 / RATE as f32).sin();
        }
        strip.process(
            &mut buf,
            Targets {
                low: 0.0,
                ..Targets::FLAT
            },
        );
        assert!(
            buf.chunks(2).all(|f| f[1] == 0.0),
            "the silent channel picked up the other"
        );
        assert!(
            buf.chunks(2).any(|f| f[0] != 0.0),
            "nothing came through the left at all"
        );
    }
}
