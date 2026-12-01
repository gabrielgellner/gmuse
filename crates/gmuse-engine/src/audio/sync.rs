//! **Sync: one deck kept on the other's beat** — #444, `docs/design/decks.md` §3 and step 6.
//!
//! §3's rule is that sync is the grid and not the number. A deck's speed is matched from the
//! two tempos, which is the first guess; then, while both decks play, the beat the follower
//! is on is compared with the beat the leader is on, and the follower's speed is nudged by a
//! fraction of a percent until they agree. A tempo measured to the thousandth drifts by
//! milliseconds a minute, and a nudge that small is not heard.
//!
//! **A slip too large to nudge is jumped.** Engaging sync mid-track, or starting a synced
//! deck, can find it anywhere up to half a beat out; closing that by speed is seconds of a
//! bent pitch. Past [`JUMP`], the follower's playhead moves to the beat, under the deck's
//! declick — which is what every DJ program does on engaging sync.
//!
//! These are plain functions of numbers, so the render step can call them (I2: no
//! allocation, no loop longer than [`RATIOS`]) and a test can check them by hand.

use super::SPEED_RANGE;
use super::deck::Grid;

/// **Half, as is, or double** the leader's tempo: a 70 BPM track beside a 140 is in time
/// with every other beat, and a mix between them is a normal thing to do.
pub const RATIOS: [f64; 3] = [1.0, 0.5, 2.0];

/// **How hard a slip is pulled in**: speed, as a fraction, per beat of slip. A twentieth of
/// a beat (23 ms at 128) asks for 1%, the most a nudge may be.
pub const GAIN: f64 = 0.2;

/// The most a nudge moves the speed, as a fraction: 1% is about a sixth of a semitone, and
/// only ever for the first second after a jump or a hand on the leader's speed.
pub const MAX_NUDGE: f64 = 0.01;

/// **A slip past this, in beats, is jumped** rather than nudged.
pub const JUMP: f64 = 0.05;

/// **How the follower keeps time with the leader**: the speed it plays at, and how many of
/// its beats fall in one of the leader's.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Follow {
    pub rate: f64,
    pub ratio: f64,
}

/// **The speed that puts `follower` in the leader's tempo** — the leader playing at
/// `leader_rate` — at whichever of [`RATIOS`] the pitch fader reaches, or `None` if it
/// reaches none.
pub fn follow(leader_rate: f64, leader: &Grid, follower: &Grid) -> Option<Follow> {
    let heard = leader.bpm() * leader_rate;
    if follower.bpm_milli == 0 || heard <= 0.0 {
        return None;
    }
    RATIOS
        .iter()
        .map(|&ratio| Follow {
            rate: heard * ratio / follower.bpm(),
            ratio,
        })
        // **At most one is in range**: the pitch fader is ±16%, and two of these are a
        // factor of two apart, so the first that fits is the only one.
        .find(|f| SPEED_RANGE.contains(&f.rate))
}

/// **How far behind the leader the follower is**, in the follower's beats, from `-0.5` to
/// `0.5`: positive is behind, so it wants to go faster. `leader` and `follower` are the beat
/// each is on, as [`Grid::beats_at`] gives it.
pub fn slip(ratio: f64, leader: f64, follower: f64) -> f64 {
    let ahead = leader * ratio - follower;
    ahead - ahead.round()
}

/// **What to do about a slip**: a factor on the follower's speed, or a jump.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Correction {
    Nudge(f64),
    /// Move the playhead by this many of the follower's beats.
    Jump(f64),
}

pub fn correct(slip: f64) -> Correction {
    if slip.abs() > JUMP {
        Correction::Jump(slip)
    } else {
        Correction::Nudge(1.0 + (GAIN * slip).clamp(-MAX_NUDGE, MAX_NUDGE))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn grid(bpm: f64) -> Grid {
        Grid {
            bpm_milli: (bpm * 1000.0).round() as u32,
            first_beat_us: 0,
            bar_phase: 0,
            analyser: 1,
        }
    }

    /// **The follower's speed is the leader's heard tempo over its own**, worked out here by
    /// hand: 128 at +2% is 130.56, and a 125 track plays that at 1.04448.
    #[test]
    fn a_follower_plays_at_the_leaders_heard_tempo() {
        let f = follow(1.02, &grid(128.0), &grid(125.0)).unwrap();
        assert!((f.rate - 1.04448).abs() < 1e-9, "{f:?}");
        assert_eq!(f.ratio, 1.0);
    }

    /// **Half or double, where as-is is out of reach**: 70 beside 140 is double at 1.0, and
    /// 87 beside 170 cannot be as-is (a 95% jump) but is double at 170/174 = 0.977.
    #[test]
    fn half_or_double_where_as_is_is_out_of_reach() {
        let f = follow(1.0, &grid(140.0), &grid(70.0)).unwrap();
        assert_eq!((f.rate, f.ratio), (1.0, 0.5), "{f:?}");
        let f = follow(1.0, &grid(85.0), &grid(174.0)).unwrap();
        assert_eq!(f.ratio, 2.0, "{f:?}");
        assert!((f.rate - 170.0 / 174.0).abs() < 1e-9, "{f:?}");
        // And nothing in reach is nothing: 100 beside 128 is 28% at any of the three.
        assert_eq!(follow(1.0, &grid(128.0), &grid(100.0)), None);
        assert_eq!(follow(1.0, &grid(128.0), &grid(0.0)), None);
    }

    /// **A slip is the nearest way round**, in the follower's beats: a quarter behind, a
    /// quarter ahead, and none at all when it is a whole number of beats out.
    #[test]
    fn a_slip_is_the_nearest_way_round() {
        assert!((slip(1.0, 10.25, 3.0) - 0.25).abs() < 1e-12);
        assert!((slip(1.0, 10.0, 3.25) + 0.25).abs() < 1e-12);
        assert!(slip(1.0, 10.0, 3.0).abs() < 1e-12);
        // At double, the follower's beat is the leader's half-beat.
        assert!(slip(2.0, 10.5, 7.0).abs() < 1e-12);
        assert!((slip(2.0, 10.6, 7.0) - 0.2).abs() < 1e-12);
    }

    /// **Small slips are nudged, by at most a percent; large ones jumped.**
    #[test]
    fn small_slips_are_nudged_and_large_ones_jumped() {
        let nudge = |s: f64| match correct(s) {
            Correction::Nudge(by) => by,
            jump => panic!("{s} was {jump:?}"),
        };
        assert!((nudge(0.01) - 1.002).abs() < 1e-12);
        assert!((nudge(-0.05) - 0.99).abs() < 1e-12, "clamped at a percent");
        assert_eq!(correct(0.3), Correction::Jump(0.3));
        assert_eq!(correct(-0.06), Correction::Jump(-0.06));
    }
}
