//! **Levels: how loud each channel and bus is** — #426, `ui-direction.md` step 8.
//!
//! Five meters: the player's channel and each deck's, after their faders, and the program
//! and cue buses. Each holds the peak and the RMS of everything since it was last read.
//!
//! **The render step only stores; the reader resets.** A peak "since last read" would have the
//! callback take a max against a value another thread zeroes, which is a compare-and-swap
//! loop, and a loop with no bound is one of the five things the callback may never do. So the
//! callback keeps its own window, stores where it has got to each buffer, and starts a fresh
//! window when the reader has bumped [`MeterShared::epoch`] — a load and a compare. A buffer
//! that straddles a read lands in the window before it, which a meter cannot tell apart.

use std::sync::atomic::{AtomicU32, Ordering};

use serde::{Deserialize, Serialize};

/// Which meter: the player's channel, a deck's, or a bus.
pub const PLAYER: usize = 0;
pub const DECK_A: usize = 1;
pub const DECK_B: usize = 2;
pub const PROGRAM: usize = 3;
pub const CUE: usize = 4;
pub const METERS: usize = 5;

/// One meter's window, on the render step. Plain numbers: only the callback touches it.
#[derive(Debug, Clone, Copy, Default)]
pub struct Meter {
    peak: f32,
    squares: f64,
    samples: u64,
}

impl Meter {
    /// Take a stretch of interleaved samples into the window. Bounded by the stretch.
    pub fn take(&mut self, samples: &[f32]) {
        let mut peak = self.peak;
        let mut squares = 0.0f64;
        for s in samples {
            peak = peak.max(s.abs());
            squares += f64::from(*s) * f64::from(*s);
        }
        self.peak = peak;
        self.squares += squares;
        self.samples += samples.len() as u64;
    }

    /// The level so far: the peak, and the root of the mean square.
    pub fn level(&self) -> Level {
        Level {
            peak: self.peak,
            rms: if self.samples == 0 {
                0.0
            } else {
                (self.squares / self.samples as f64).sqrt() as f32
            },
        }
    }
}

/// A level, linear: 1.0 is full scale.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct Level {
    pub peak: f32,
    pub rms: f32,
}

impl Level {
    /// **In dBFS**, with silence as far down as a meter goes rather than minus infinity.
    pub fn peak_db(self) -> f32 {
        db(self.peak)
    }

    pub fn rms_db(self) -> f32 {
        db(self.rms)
    }
}

/// The floor a meter shows: below this is silence.
pub const FLOOR_DB: f32 = -60.0;

fn db(linear: f32) -> f32 {
    if linear <= 0.0 {
        FLOOR_DB
    } else {
        (20.0 * linear.log10()).max(FLOOR_DB)
    }
}

/// Every meter, as a reader has them.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct Meters {
    pub player: Level,
    /// Deck a, then deck b.
    pub decks: [Level; 2],
    pub program: Level,
    pub cue: Level,
}

impl Meters {
    /// Whether everything is silent — a reader with nothing to say need not say it twice.
    pub fn silent(&self) -> bool {
        [
            self.player,
            self.decks[0],
            self.decks[1],
            self.program,
            self.cue,
        ]
        .iter()
        .all(|l| l.peak == 0.0)
    }
}

/// **The meters, between the render step and whoever reads them.**
#[derive(Debug, Default)]
pub struct MeterShared {
    peak: [AtomicU32; METERS],
    rms: [AtomicU32; METERS],
    /// Bumped by a reader; the render step starts a fresh window when it sees it move.
    epoch: AtomicU32,
}

impl MeterShared {
    /// **On the render step, once a buffer**: start afresh if the reader asked, then nothing
    /// else until [`Self::publish`].
    pub fn fresh(&self, seen: &mut u32, meters: &mut [Meter; METERS]) {
        let epoch = self.epoch.load(Ordering::Acquire);
        if epoch != *seen {
            *seen = epoch;
            *meters = [Meter::default(); METERS];
        }
    }

    /// **On the render step, at the end of a buffer**: where each window has got to.
    pub fn publish(&self, meters: &[Meter; METERS]) {
        for (i, m) in meters.iter().enumerate() {
            let level = m.level();
            self.peak[i].store(level.peak.to_bits(), Ordering::Relaxed);
            self.rms[i].store(level.rms.to_bits(), Ordering::Relaxed);
        }
    }

    /// **Read every meter and start a new window** — the reader's side.
    pub fn take(&self) -> Meters {
        let level = |i: usize| Level {
            peak: f32::from_bits(self.peak[i].load(Ordering::Relaxed)),
            rms: f32::from_bits(self.rms[i].load(Ordering::Relaxed)),
        };
        let out = Meters {
            player: level(PLAYER),
            decks: [level(DECK_A), level(DECK_B)],
            program: level(PROGRAM),
            cue: level(CUE),
        };
        // Zeroed here as well as by the render step, so a stream that has stopped calling
        // back — paused with no device, or gone — reads as silence and not as its last peak.
        for i in 0..METERS {
            self.peak[i].store(0, Ordering::Relaxed);
            self.rms[i].store(0, Ordering::Relaxed);
        }
        self.epoch.fetch_add(1, Ordering::Release);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_window_holds_its_peak_and_its_rms() {
        let mut m = Meter::default();
        m.take(&[0.5, -0.5, 0.5, -0.5]);
        m.take(&[0.0, -0.25, 0.0, 0.0]);
        let level = m.level();
        assert_eq!(
            level.peak, 0.5,
            "the peak is of the magnitude, and the largest"
        );
        // Four samples of 0.25 squared and one of 0.0625 over eight.
        let want = ((4.0 * 0.25 + 0.0625) / 8.0f64).sqrt() as f32;
        assert!((level.rms - want).abs() < 1e-6, "{} vs {want}", level.rms);
        assert_eq!(
            Meter::default().level(),
            Level::default(),
            "an empty window is silence"
        );
    }

    #[test]
    fn a_reader_takes_the_window_and_the_render_step_starts_another() {
        let shared = MeterShared::default();
        let mut seen = 0;
        let mut meters = [Meter::default(); METERS];

        shared.fresh(&mut seen, &mut meters);
        meters[DECK_B].take(&[0.8, -0.9]);
        shared.publish(&meters);
        let read = shared.take();
        assert_eq!(read.decks[1].peak, 0.9, "deck b is its own meter");
        assert_eq!(read.decks[0].peak, 0.0);

        // The next buffer starts a new window: the old peak does not come back.
        shared.fresh(&mut seen, &mut meters);
        meters[DECK_B].take(&[0.1]);
        shared.publish(&meters);
        assert_eq!(shared.take().decks[1].peak, 0.1);

        // And a render step that has stopped reads as silence, not as its last buffer.
        assert!(shared.take().silent());
    }

    #[test]
    fn a_level_in_db_bottoms_out_at_the_floor() {
        let full = Level {
            peak: 1.0,
            rms: 0.5,
        };
        assert_eq!(full.peak_db(), 0.0);
        assert!((full.rms_db() - -6.0206).abs() < 1e-3);
        assert_eq!(Level::default().peak_db(), FLOOR_DB);
    }
}
