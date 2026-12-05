//! **The Midi Fighter Twister, in native mode** — `docs/design/midi.md`, #605.
//!
//! Native mode is DJ TechTools' open-source firmware's (`doc/NativeMode.md`, release
//! 20260824): the host turns it on over SysEx and then sets every knob's ring, ring style,
//! detent and colour itself, as exact RGB, for as long as the device stays connected. Nothing
//! is written to its saved preset. Measured on the unit on 2026-12-05 after flashing that
//! release: a knob sends a relative step, a push and a side button a CC, all as documented.
//! Channels here are MIDI's 1–16.
//!
//! Older firmware has no native mode. [`identity_request`] asks which firmware a device runs,
//! and [`firmware_of`] reads the answer, so the host can say so instead of guessing.

/// What the device calls itself, which is how it is found.
pub const NAME: &str = "Midi Fighter Twister";

/// Sixteen encoders, numbered 0–15 left to right and top to bottom.
pub const KNOBS: u8 = 16;

/// The highest value a ring or a colour component takes.
pub const TOP: u8 = 127;

/// The first firmware with native mode: merged 2026-08-07, released as 20260824.
pub const NATIVE_SINCE: u32 = 20260807;

/// DJ TechTools' manufacturer id, and native mode's SysEx command.
const DJTT: [u8; 3] = [0x00, 0x01, 0x79];
const NATIVE: u8 = 0x06;

/// Something the Twister said.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Input {
    /// A knob turned this many clicks: CC `knob` on channel 1 at 64 plus the clicks — 65
    /// and 63 for one, further for a fast turn.
    Turn { knob: u8, by: i8 },
    /// A knob's switch pressed or let go: CC `knob` on channel 2, 127 or 0.
    Push { knob: u8, down: bool },
    /// A side button pressed or let go: CC 0–2 (left, top down) and 3–5 (right) on channel 3.
    Side { button: u8, down: bool },
    /// The device's answer to [`identity_request`]: its firmware's date, as `yyyymmdd`.
    Firmware(u32),
}

/// **How far one message may move a knob.** The most measured from a fast turn was three;
/// one message of 34 (thirty back) arrived once in 1,383, and a glitch must not throw a fader
/// across its range.
pub const MOST_CLICKS: i8 = 8;

/// Read one message, or `None` for anything this does not use.
pub fn read(bytes: &[u8]) -> Option<Input> {
    match *bytes {
        [0xB0, knob, value] if knob < KNOBS => Some(Input::Turn {
            knob,
            by: (i16::from(value) - 64).clamp(-i16::from(MOST_CLICKS), i16::from(MOST_CLICKS))
                as i8,
        }),
        [0xB1, knob, value] if knob < KNOBS => Some(Input::Push {
            knob,
            down: value > 0,
        }),
        [0xB2, button, value] if button < 6 => Some(Input::Side {
            button,
            down: value > 0,
        }),
        _ => firmware_of(bytes).map(Input::Firmware),
    }
}

/// The MIDI identity request, which every device answers with who it is.
pub fn identity_request() -> Vec<u8> {
    vec![0xF0, 0x7E, 0x7F, 0x06, 0x01, 0xF7]
}

/// A Twister's identity reply, read as its firmware's date `yyyymmdd`.
///
/// The reply is `F0 7E 7F 06 02 00 01 79` (DJ TechTools), family 5, model 1, then the date as
/// four bytes whose hex digits are the decimal ones: `20 26 08 24` is 2026-08-24.
pub fn firmware_of(bytes: &[u8]) -> Option<u32> {
    let digits = |b: u8| u32::from(b >> 4) * 10 + u32::from(b & 0x0F);
    match *bytes {
        [
            0xF0,
            0x7E,
            _,
            0x06,
            0x02,
            0x00,
            0x01,
            0x79,
            0x05,
            _,
            0x01,
            _,
            yh,
            yl,
            m,
            d,
            ..,
        ] => Some(((digits(yh) * 100 + digits(yl)) * 100 + digits(m)) * 100 + digits(d)),
        _ => None,
    }
}

fn native(body: &[u8]) -> Vec<u8> {
    let mut out = vec![0xF0];
    out.extend_from_slice(&DJTT);
    out.push(NATIVE);
    out.extend_from_slice(body);
    out.push(0xF7);
    out
}

/// Turn native mode on or off. Off, the device is its saved preset again.
pub fn native_mode(on: bool) -> Vec<u8> {
    native(&[0x00, u8::from(on)])
}

/// How a knob's ring draws its value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ring {
    /// A bar from the left: a level that starts at nothing — a fader, a place in a track.
    Bar,
    /// A bar out from 12 o'clock either way, with the detent LED lit at the centre: a value
    /// whose middle is its rest — a trim, a band, a filter, a tempo. **A bar with its detent
    /// on**, as the firmware draws it (`display_driver.c`, `build_indicator_pattern`): native
    /// mode's "spread bar" is something else, a width growing both ways from 12 o'clock with
    /// the value, and read on the unit as a range rather than a centre (2026-12-05).
    Centred,
}

/// Set how knob `knob`'s ring draws.
pub fn ring_style(knob: u8, ring: Ring) -> Vec<u8> {
    let (kind, detent) = match ring {
        Ring::Bar => (1, 0),
        Ring::Centred => (1, 1),
    };
    // The detent LED's colour is a crossfade red (0) to blue (127); the middle reads as white.
    native(&[0x01, 0x00, knob.min(KNOBS - 1), kind, detent, 64])
}

/// Set knob `knob`'s colour, as 8-bit RGB; the device takes seven bits a component.
pub fn colour(knob: u8, [r, g, b]: [u8; 3]) -> Vec<u8> {
    native(&[0x01, 0x01, knob.min(KNOBS - 1), r >> 1, g >> 1, b >> 1])
}

/// Set knob `knob`'s ring to `value`, 0–127.
pub fn ring(knob: u8, value: u8) -> [u8; 3] {
    [0xB0, knob, value.min(TOP)]
}

/// Where a value lies within `lo..=hi`, as a ring position 0–127.
pub fn ring_of(value: f64, lo: f64, hi: f64) -> u8 {
    if hi <= lo {
        return 0;
    }
    (((value - lo) / (hi - lo)).clamp(0.0, 1.0) * f64::from(TOP)).round() as u8
}

#[cfg(test)]
mod tests {
    use super::*;

    /// **What the unit sent in native mode, read back** — the capture of 2026-12-05.
    ///
    /// The instrument is the last rows: a CC on another channel, and a note, are not inputs,
    /// so the reader is not simply accepting everything.
    #[test]
    fn what_the_unit_sent_in_native_mode_reads_as_what_it_was() {
        assert_eq!(read(&[0xB0, 0, 65]), Some(Input::Turn { knob: 0, by: 1 }));
        assert_eq!(read(&[0xB0, 3, 63]), Some(Input::Turn { knob: 3, by: -1 }));
        assert_eq!(read(&[0xB0, 3, 67]), Some(Input::Turn { knob: 3, by: 3 }));
        assert_eq!(
            read(&[0xB1, 5, 127]),
            Some(Input::Push {
                knob: 5,
                down: true
            })
        );
        assert_eq!(
            read(&[0xB1, 5, 0]),
            Some(Input::Push {
                knob: 5,
                down: false
            })
        );
        assert_eq!(
            read(&[0xB2, 3, 127]),
            Some(Input::Side {
                button: 3,
                down: true
            })
        );
        assert_eq!(read(&[0xB3, 0, 64]), None);
        assert_eq!(read(&[0x91, 0, 127]), None);
    }

    /// **The one 34 in 1,383** is thirty clicks back in one message; it moves eight at most.
    #[test]
    fn a_glitch_moves_a_knob_no_more_than_a_fast_turn_could() {
        assert_eq!(
            read(&[0xB0, 0, 34]),
            Some(Input::Turn {
                knob: 0,
                by: -MOST_CLICKS
            })
        );
        assert_eq!(
            read(&[0xB0, 0, 127]),
            Some(Input::Turn {
                knob: 0,
                by: MOST_CLICKS
            })
        );
    }

    /// The unit's identity replies, before and after the flash, byte for byte.
    #[test]
    fn the_firmware_date_is_read_from_the_identity_reply() {
        let reply = |y: u8, m: u8, d: u8| {
            vec![
                0xF0, 0x7E, 0x7F, 0x06, 0x02, 0x00, 0x01, 0x79, 0x05, 0x00, 0x01, 0x00, 0x20, y, m,
                d, 0xF7,
            ]
        };
        assert_eq!(firmware_of(&reply(0x19, 0x10, 0x02)), Some(20191002));
        assert_eq!(firmware_of(&reply(0x26, 0x08, 0x24)), Some(20260824));
        assert_eq!(
            read(&reply(0x26, 0x08, 0x24)),
            Some(Input::Firmware(20260824))
        );
        assert_eq!(
            firmware_of(&[0xF0, 0x7E, 0x7F, 0x06, 0x02, 0x00, 0x00, 0x20]),
            None
        );
    }

    /// `doc/NativeMode.md`'s examples, byte for byte.
    #[test]
    fn the_native_messages_are_the_documented_bytes() {
        assert_eq!(
            native_mode(true),
            vec![0xF0, 0x00, 0x01, 0x79, 0x06, 0x00, 0x01, 0xF7]
        );
        assert_eq!(
            native_mode(false),
            vec![0xF0, 0x00, 0x01, 0x79, 0x06, 0x00, 0x00, 0xF7]
        );
        // "Set top left knob RGB LED color to red": 7F 00 00, from 8-bit full red.
        assert_eq!(
            colour(0, [0xFF, 0, 0]),
            vec![
                0xF0, 0x00, 0x01, 0x79, 0x06, 0x01, 0x01, 0x00, 0x7F, 0x00, 0x00, 0xF7
            ]
        );
        // "Setup top left knob indicator as bar without detent": 01 00 then the detent colour.
        assert_eq!(
            ring_style(0, Ring::Bar),
            vec![
                0xF0, 0x00, 0x01, 0x79, 0x06, 0x01, 0x00, 0x00, 0x01, 0x00, 64, 0xF7
            ]
        );
        assert_eq!(
            ring(4, 200),
            [0xB0, 4, 127],
            "a value past the top is the top"
        );
        // A centred knob is a bar with its detent — type 1, detent 1 — not type 3's spread.
        assert_eq!(
            ring_style(0, Ring::Centred),
            vec![
                0xF0, 0x00, 0x01, 0x79, 0x06, 0x01, 0x00, 0x00, 0x01, 0x01, 64, 0xF7
            ]
        );
    }

    #[test]
    fn a_ring_shows_where_a_value_lies_in_its_range() {
        assert_eq!(
            ring_of(0.0, -1.0, 1.0),
            64,
            "a centre is the top of the ring"
        );
        assert_eq!(ring_of(-1.0, -1.0, 1.0), 0);
        assert_eq!(ring_of(1.0, -1.0, 1.0), 127);
        assert_eq!(ring_of(5.0, 0.0, 1.0), 127, "past the end is the end");
    }
}
