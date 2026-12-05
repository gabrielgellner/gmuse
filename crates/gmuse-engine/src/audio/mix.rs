//! **The mixer: a channel onto the program and cue buses, and the buses onto the device** —
//! #412, `docs/design/decks.md` §2.
//!
//! One channel today, the player's. After its strip and its transport fade, a channel splits:
//! **pre-fader** to the cue bus when its pre-fader listen is on, and **through its fader** to
//! the program bus. The program bus is what the recorder will hear, in every routing; the
//! routing only decides how the two buses are laid onto the device's outputs.
//!
//! Every gain here glides, because each is a knob somebody moves while music plays, and a
//! gain that jumps between two buffers clicks. The glide is a fixed rate, not "across this
//! buffer", so a device that calls back with 64 frames gets the same 10 ms as one with 512.
//!
//! Runs inside the render step, so: no allocation, no lock, no syscall, and every loop over
//! a buffer it was handed (`decks.md` §6).

use super::{BUS_CHANNELS as BUS, Routing};

/// How long a gain takes to cross its whole range, 0 to 1.
const GLIDE_MS: f32 = 10.0;

/// **What the mixer is asked for this buffer**: plain numbers, read from atomics by the
/// render step.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Controls {
    /// The channel fader, as a linear gain. 1.0 is unity; the volume law is the caller's.
    pub fader: f32,
    /// Pre-fader listen: the channel also goes to the cue bus.
    pub pfl: bool,
    /// 0.0 all program, 1.0 all cue, both at full level at 0.5.
    pub cue_mix: f32,
    pub routing: Routing,
}

/// One gain gliding toward where it was asked to be, at a fixed rate.
#[derive(Debug, Clone, Copy)]
struct Glide {
    now: f32,
    /// The most it moves in one frame.
    step: f32,
}

impl Glide {
    fn at(now: f32, rate: u32) -> Self {
        Glide {
            now,
            step: 1000.0 / (GLIDE_MS * rate.max(1) as f32),
        }
    }

    /// Settled where it is asked to be, so a buffer can take one gain for every frame.
    fn settled(&self, target: f32) -> bool {
        self.now == target
    }

    /// One frame's gain, a step closer to `target`.
    fn next(&mut self, target: f32) -> f32 {
        if self.now < target {
            self.now = (self.now + self.step).min(target);
        } else if self.now > target {
            self.now = (self.now - self.step).max(target);
        }
        self.now
    }
}

/// **One channel's two gains**: its fader, and how much of it reaches the cue bus.
#[derive(Debug)]
struct Gains {
    fader: Glide,
    /// 0 with listen off, 1 with it on.
    listen: Glide,
}

impl Gains {
    fn at_rest(rate: u32) -> Self {
        Gains {
            fader: Glide::at(1.0, rate),
            listen: Glide::at(0.0, rate),
        }
    }

    /// **Pre-fader to the cue, then the fader.** The cue bus is written, or added to when
    /// `add` says an earlier channel wrote it already; `channel` is left post-fader. Returns
    /// whether this channel reached the cue: with listen off and settled, it does not touch it.
    fn split(
        &mut self,
        channel: &mut [f32],
        cue: &mut [f32],
        fader: f32,
        pfl: bool,
        add: bool,
    ) -> bool {
        let listen = if pfl { 1.0 } else { 0.0 };
        let cued = !(self.listen.settled(0.0) && listen == 0.0);
        if cued {
            // Pre-fader: the cue takes the channel before the fader touches it.
            let to = cue.as_chunks_mut::<BUS>().0;
            for (from, to) in channel.as_chunks::<BUS>().0.iter().zip(to) {
                let g = self.listen.next(listen);
                if add {
                    to[0] += from[0] * g;
                    to[1] += from[1] * g;
                } else {
                    *to = [from[0] * g, from[1] * g];
                }
            }
        }
        if self.fader.settled(fader) {
            if fader != 1.0 {
                channel.iter_mut().for_each(|s| *s *= fader);
            }
        } else {
            for frame in channel.as_chunks_mut::<BUS>().0 {
                let g = self.fader.next(fader);
                frame[0] *= g;
                frame[1] *= g;
            }
        }
        cued
    }
}

/// The mixer's own state between buffers: where each gain has glided to.
#[derive(Debug)]
pub struct Mixer {
    /// The player's channel.
    player: Gains,
    /// Each deck's channel — #416.
    decks: [Gains; super::deck::DECKS],
    /// **Each deck's trim** (#452), gliding as a fader does: a trim moved while the deck
    /// plays must not click.
    trims: [Glide; super::deck::DECKS],
    /// Combined routing's two blend gains.
    program: Glide,
    cue: Glide,
    /// **Each channel's and each bus's level this window** — #426, measured where the
    /// signal already is: a channel after its fader, a bus once it is summed.
    pub meters: [super::meter::Meter; super::meter::METERS],
}

impl Mixer {
    /// At rest: every fader at unity, nothing cued, the program at full.
    pub fn new(rate: u32) -> Self {
        Mixer {
            player: Gains::at_rest(rate),
            decks: [Gains::at_rest(rate), Gains::at_rest(rate)],
            trims: [Glide::at(1.0, rate), Glide::at(1.0, rate)],
            program: Glide::at(1.0, rate),
            cue: Glide::at(0.0, rate),
            meters: [super::meter::Meter::default(); super::meter::METERS],
        }
    }

    /// **The player's channel onto the buses.** `channel` comes in as the channel and leaves
    /// as the program bus; `cue` is written with the cue bus when anything is cued. Returns
    /// whether it was: with listen off and settled, the cue bus is silence and is not written.
    pub fn channel(&mut self, channel: &mut [f32], cue: &mut [f32], want: Controls) -> bool {
        let cued = self.player.split(channel, cue, want.fader, want.pfl, false);
        self.meters[super::meter::PLAYER].take(channel);
        cued
    }

    /// **The buses' levels**, once every channel is in them — #426. The cue is measured only
    /// while something is on it; otherwise it holds last buffer's samples, not silence.
    pub fn meter_buses(&mut self, program: &[f32], cue: Option<&[f32]>) {
        self.meters[super::meter::PROGRAM].take(program);
        if let Some(cue) = cue {
            self.meters[super::meter::CUE].take(cue);
        }
    }

    /// **A silent deck's gains go straight to where they are asked to be** — #416. Nothing
    /// is sounding, so a jump cannot click; and a fader pulled down on a paused deck must be
    /// down from its first frame, or the start of it glides into the program and the recording.
    pub fn deck_at_rest(&mut self, i: usize, fader: f32, pfl: bool, trim: f32) {
        if let Some(gains) = self.decks.get_mut(i) {
            gains.fader.now = fader;
            gains.listen.now = if pfl { 1.0 } else { 0.0 };
        }
        if let Some(glide) = self.trims.get_mut(i) {
            glide.now = trim;
        }
    }

    /// **A deck's trim on its stretch** (#452): first, before the strip and the fader. The
    /// glide's step is sized for 0 to 1, so a trim of several times unity takes longer to
    /// arrive than a fader, and still never jumps.
    pub fn trim(&mut self, i: usize, deck: &mut [f32], trim: f32) {
        let Some(glide) = self.trims.get_mut(i) else {
            return;
        };
        if glide.settled(trim) {
            if trim != 1.0 {
                deck.iter_mut().for_each(|s| *s *= trim);
            }
        } else {
            for frame in deck.as_chunks_mut::<BUS>().0 {
                let g = glide.next(trim);
                frame[0] *= g;
                frame[1] *= g;
            }
        }
    }

    /// **A deck's channel added onto the buses** — #416. `deck` is the deck's stretch and is
    /// left post-fader; it is summed into `program`, and into `cue` when it is cued. `cued`
    /// says whether the cue bus already holds something; the return says whether it does now.
    #[allow(clippy::too_many_arguments)]
    pub fn deck(
        &mut self,
        i: usize,
        deck: &mut [f32],
        program: &mut [f32],
        cue: &mut [f32],
        cued: bool,
        fader: f32,
        pfl: bool,
        held: bool,
    ) -> bool {
        let Some(gains) = self.decks.get_mut(i) else {
            return cued;
        };
        let now = gains.split(deck, cue, fader, pfl, cued);
        if let Some(meter) = self.meters.get_mut(super::meter::DECK_A + i) {
            meter.take(deck);
        }
        // **Held out of the program while it is rehearsed against** (#532): its cue and its
        // meter as ever, so its fader is practised by ear and by eye, and the room hears none.
        if !held {
            for (to, from) in program.iter_mut().zip(deck.iter()) {
                *to += *from;
            }
        }
        cued || now
    }

    /// **A deck's ghost onto the cue bus, and nowhere else** (#514): at the deck's trim, as
    /// the trim has glided to, and before no fader — a ghost is not in the program to be
    /// faded out of it. `cued` says whether the cue bus holds something already; it does now.
    pub fn ghost(&mut self, i: usize, ghost: &[f32], cue: &mut [f32], cued: bool) -> bool {
        let trim = self.trims.get(i).map_or(1.0, |glide| glide.now);
        for (to, from) in cue.iter_mut().zip(ghost) {
            if cued {
                *to += from * trim;
            } else {
                *to = from * trim;
            }
        }
        true
    }

    /// **The buses onto the device's outputs**, per the routing. A routing the device has too
    /// few outputs for plays combined until one with enough is there, so the cue is never
    /// routed to outputs that do not exist.
    pub fn route(
        &mut self,
        program: &[f32],
        cue: Option<&[f32]>,
        out: &mut [f32],
        device: usize,
        want: Controls,
    ) {
        let routing = if device < want.routing.outputs() {
            Routing::Combined
        } else {
            want.routing
        };
        let frames = program.as_chunks::<BUS>().0.iter();
        match (routing, cue) {
            // Nothing cued: the program as it is, whatever the cue mix says. A mix knob left
            // at "all cue" must not silence a laptop once listen is off.
            (Routing::Combined, None) if self.program.settled(1.0) => {
                for (from, to) in frames.zip(out.chunks_exact_mut(device)) {
                    put(to, from[0], from[1]);
                }
            }
            (Routing::Combined, cue) => {
                let (p, c) = if cue.is_some() {
                    blend(want.cue_mix)
                } else {
                    (1.0, 0.0)
                };
                let cue = cue.unwrap_or(&[]).as_chunks::<BUS>().0;
                for (i, (from, to)) in frames.zip(out.chunks_exact_mut(device)).enumerate() {
                    let gp = self.program.next(p);
                    let gc = self.cue.next(c);
                    let [cl, cr] = cue.get(i).copied().unwrap_or([0.0, 0.0]);
                    put(to, from[0] * gp + cl * gc, from[1] * gp + cr * gc);
                }
            }
            (Routing::Split, cue) => {
                let cue = cue.unwrap_or(&[]).as_chunks::<BUS>().0;
                for (i, (from, to)) in frames.zip(out.chunks_exact_mut(device)).enumerate() {
                    let [cl, cr] = cue.get(i).copied().unwrap_or([0.0, 0.0]);
                    put(to, 0.5 * (from[0] + from[1]), 0.5 * (cl + cr));
                }
            }
            (Routing::Separate, cue) => {
                let cue = cue.unwrap_or(&[]).as_chunks::<BUS>().0;
                for (i, (from, to)) in frames.zip(out.chunks_exact_mut(device)).enumerate() {
                    let [cl, cr] = cue.get(i).copied().unwrap_or([0.0, 0.0]);
                    // `device >= 4` here, by the routing check above.
                    to[0] = from[0];
                    to[1] = from[1];
                    to[2] = cl;
                    to[3] = cr;
                    to[4..].fill(0.0);
                }
            }
        }
    }
}

/// **Combined routing's two gains for a cue mix**: both at full in the middle, each fading
/// out toward the other end — the shape of a DJ mixer's headphone mix knob.
pub fn blend(mix: f32) -> (f32, f32) {
    let mix = mix.clamp(0.0, 1.0);
    ((2.0 * (1.0 - mix)).min(1.0), (2.0 * mix).min(1.0))
}

/// A stereo frame onto one frame of the device: left and right on the first two outputs and
/// silence on the rest, or both at half on a device with one.
fn put(to: &mut [f32], left: f32, right: f32) {
    match to {
        [mono] => *mono = 0.5 * (left + right),
        [l, r, rest @ ..] => {
            *l = left;
            *r = right;
            rest.fill(0.0);
        }
        [] => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: u32 = 48_000;
    /// More than a glide, so every gain has settled by the end of one buffer.
    const FRAMES: usize = 1024;

    fn want() -> Controls {
        Controls {
            fader: 1.0,
            pfl: false,
            cue_mix: 0.5,
            routing: Routing::Combined,
        }
    }

    /// The channel is a constant frame, left and right different, so a swap shows.
    fn channel() -> Vec<f32> {
        (0..FRAMES).flat_map(|_| [0.5f32, -0.25]).collect()
    }

    /// Run `buffers` buffers through the mixer and the router; the last frame out.
    fn last(mixer: &mut Mixer, want: Controls, device: usize, buffers: usize) -> Vec<f32> {
        let mut out = vec![0.0; FRAMES * device];
        for _ in 0..buffers {
            let mut ch = channel();
            let mut cue = vec![9.0; FRAMES * BUS];
            let cued = mixer.channel(&mut ch, &mut cue, want);
            mixer.route(&ch, cued.then_some(&cue[..]), &mut out, device, want);
        }
        out[out.len() - device..].to_vec()
    }

    #[test]
    fn untouched_the_channel_is_the_output() {
        let mut m = Mixer::new(RATE);
        assert_eq!(last(&mut m, want(), 2, 1), [0.5, -0.25]);
    }

    /// **The fader is post-cue** — the rule the recorder rests on: with the fader down the
    /// program is silent, and with listen on the channel is still heard, on the cue outputs.
    #[test]
    fn fader_down_leaves_the_program_silent_and_the_cue_full() {
        let mut m = Mixer::new(RATE);
        let down = Controls {
            fader: 0.0,
            pfl: true,
            routing: Routing::Separate,
            ..want()
        };
        assert_eq!(last(&mut m, down, 4, 2), [0.0, 0.0, 0.5, -0.25]);
        // The instrument: the fader up, the program carries the channel too.
        let up = Controls { fader: 1.0, ..down };
        assert_eq!(last(&mut m, up, 4, 2), [0.5, -0.25, 0.5, -0.25]);
    }

    #[test]
    fn without_listen_nothing_reaches_the_cue() {
        let mut m = Mixer::new(RATE);
        let off = Controls {
            routing: Routing::Separate,
            ..want()
        };
        assert_eq!(last(&mut m, off, 4, 1), [0.5, -0.25, 0.0, 0.0]);
    }

    /// Combined: the program and the cue summed, both full at the middle of the mix.
    #[test]
    fn combined_routing_blends_the_cue_onto_the_program() {
        let mut m = Mixer::new(RATE);
        let cueing = Controls {
            fader: 0.0,
            pfl: true,
            ..want()
        };
        assert_eq!(
            last(&mut m, cueing, 2, 2),
            [0.5, -0.25],
            "the cue alone, at full"
        );
        let both = Controls {
            fader: 1.0,
            ..cueing
        };
        assert_eq!(
            last(&mut m, both, 2, 2),
            [1.0, -0.5],
            "program and cue, both at full"
        );
        let program_only = Controls {
            cue_mix: 0.0,
            ..both
        };
        assert_eq!(last(&mut m, program_only, 2, 2), [0.5, -0.25]);
    }

    /// **A mix knob left at "all cue" does not silence the program once nothing is cued.**
    #[test]
    fn with_nothing_cued_the_cue_mix_does_not_touch_the_program() {
        let mut m = Mixer::new(RATE);
        // The fader at half, so the program and the cue are different numbers.
        let all_cue = Controls {
            fader: 0.5,
            cue_mix: 1.0,
            pfl: true,
            ..want()
        };
        assert_eq!(
            last(&mut m, all_cue, 2, 2),
            [0.5, -0.25],
            "the instrument: the cue alone"
        );
        let listen_off = Controls {
            pfl: false,
            ..all_cue
        };
        assert_eq!(last(&mut m, listen_off, 2, 2), [0.25, -0.125]);
    }

    #[test]
    fn split_routing_puts_the_program_left_and_the_cue_right_in_mono() {
        let mut m = Mixer::new(RATE);
        let split = Controls {
            fader: 0.5,
            pfl: true,
            routing: Routing::Split,
            ..want()
        };
        assert_eq!(last(&mut m, split, 2, 2), [0.0625, 0.125]);
    }

    /// Separate routing on a stereo out would put the cue nowhere; it plays combined.
    #[test]
    fn a_routing_wider_than_the_device_plays_combined() {
        let mut m = Mixer::new(RATE);
        let separate = Controls {
            fader: 0.0,
            pfl: true,
            routing: Routing::Separate,
            ..want()
        };
        assert_eq!(
            last(&mut m, separate, 2, 2),
            [0.5, -0.25],
            "the cue was lost"
        );
    }

    /// **Every gain glides**: a fader slammed from unity to nothing never moves more than a
    /// glide's step between two frames, and is down within the glide.
    #[test]
    fn a_slammed_fader_glides() {
        let mut m = Mixer::new(RATE);
        let mut ch: Vec<f32> = (0..FRAMES).flat_map(|_| [1.0f32, 1.0]).collect();
        let mut cue = vec![0.0; FRAMES * BUS];
        let down = Controls {
            fader: 0.0,
            ..want()
        };
        m.channel(&mut ch, &mut cue, down);
        let left: Vec<f32> = ch.iter().step_by(2).copied().collect();
        let biggest = left
            .windows(2)
            .map(|w| (w[0] - w[1]).abs())
            .fold(0.0, f32::max);
        let glide = (GLIDE_MS / 1000.0 * RATE as f32) as usize;
        assert!(
            left[0] > 0.99,
            "the first frame already dropped: {}",
            left[0]
        );
        assert!(biggest < 0.01, "a step of {biggest}");
        assert_eq!(left[glide + 1], 0.0, "not down within the glide");
    }

    #[test]
    fn the_blend_is_full_at_the_middle() {
        assert_eq!(blend(0.5), (1.0, 1.0));
        assert_eq!(blend(0.0), (1.0, 0.0));
        assert_eq!(blend(1.0), (0.0, 1.0));
        assert_eq!(blend(0.75), (0.5, 1.0));
    }
}
