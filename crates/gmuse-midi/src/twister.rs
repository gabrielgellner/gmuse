//! **The Midi Fighter Twister, as measured on the unit** — `docs/design/midi.md` §1.
//!
//! Measured on the unit, and checked against the manual v1.03, which the older v1.01 is not:
//! v1.01 says a colour is a CC on channel 2, and on this unit that does nothing. v1.03 says
//! the colour controls follow the switch's own number and channel, and this unit's switches
//! send notes on channel 2 — so a colour is a note there. Channels here are MIDI's 1–16.
//!
//! Bank 1 only: the other banks' knobs are CC 16–63, and nothing reads them yet (#608). A
//! bank change is read, so the host can put the device back on bank 1 — manual v1.03,
//! "Advanced Bank Control": the device announces a bank with a note-on on channel 4, and a
//! host forces one by sending the same note.

/// What the device calls itself, which is how it is found.
pub const NAME: &str = "Midi Fighter Twister";

/// Sixteen encoders, numbered 0–15 left to right and top to bottom.
pub const KNOBS: u8 = 16;

/// Four virtual banks, numbered 0–3.
pub const BANKS: u8 = 4;

/// The highest value a knob or ring takes.
pub const TOP: u8 = 127;

/// Something the Twister said.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Input {
    /// A knob turned, to this absolute value. CC `knob` on channel 1.
    Turn { knob: u8, value: u8 },
    /// A knob's switch pressed or let go, on channel 2. This unit's switches send notes —
    /// note-on with a velocity is a press, a note-off or a note-on of velocity 0 a release —
    /// and the factory's send CCs, 127 and 0 (manual v1.03, Appendix 1). Both are read, so a
    /// firmware update or a factory reset, which users report resets the switches, changes
    /// nothing here.
    Push { knob: u8, down: bool },
    /// The device moved to bank 0–3: a note-on on channel 4. Its note-off for the bank it
    /// left is not an input.
    Bank(u8),
}

/// Read one message, or `None` for anything this does not use.
pub fn read(bytes: &[u8]) -> Option<Input> {
    match *bytes {
        [0xB0, knob, value] if knob < KNOBS => Some(Input::Turn { knob, value }),
        [0x91, knob, velocity] if knob < KNOBS => Some(Input::Push {
            knob,
            down: velocity > 0,
        }),
        [0x81, knob, _] if knob < KNOBS => Some(Input::Push { knob, down: false }),
        [0xB1, knob, value] if knob < KNOBS => Some(Input::Push {
            knob,
            down: value > 0,
        }),
        [0x93, bank, velocity] if bank < BANKS && velocity > 0 => Some(Input::Bank(bank)),
        _ => None,
    }
}

/// Set a knob's ring, which also sets the knob's own value: its next turn counts from here.
pub fn ring(knob: u8, value: u8) -> [u8; 3] {
    [0xB0, knob, value.min(TOP)]
}

/// Set a knob's colour segment: 1–126 round the hue wheel, 0 its inactive colour and 127 its
/// active one. A note-on on channel 2, the switch's own message — measured, and manual v1.03.
// Unused until the knobs are coloured by deck and state (#605); here because the measurement
// that found it belongs with the other forms.
pub fn colour(knob: u8, hue: u8) -> [u8; 3] {
    [0x91, knob, hue.min(TOP)]
}

/// Move the device to bank 0–3: a note-on on channel 4.
pub fn bank(bank: u8) -> [u8; 3] {
    [0x93, bank.min(BANKS - 1), TOP]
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

    /// **What the unit sent, read back** — the captures of 2026-12-05.
    ///
    /// The instrument is the last row: a CC on the colour channel is *not* a push, so the
    /// reader is not simply accepting everything it is handed.
    #[test]
    fn the_messages_the_unit_sent_read_as_what_they_were() {
        assert_eq!(read(&[0xB0, 0, 9]), Some(Input::Turn { knob: 0, value: 9 }));
        assert_eq!(
            read(&[0xB0, 15, 127]),
            Some(Input::Turn {
                knob: 15,
                value: 127
            })
        );
        assert_eq!(
            read(&[0x91, 0, 127]),
            Some(Input::Push {
                knob: 0,
                down: true
            })
        );
        assert_eq!(
            read(&[0x91, 3, 0]),
            Some(Input::Push {
                knob: 3,
                down: false
            })
        );
        assert_eq!(
            read(&[0x81, 3, 64]),
            Some(Input::Push {
                knob: 3,
                down: false
            })
        );
        // The factory's switches: a CC on channel 2.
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
        // A bank change is read; the note-off for the bank left behind is not.
        assert_eq!(read(&[0x93, 1, 127]), Some(Input::Bank(1)));
        assert_eq!(read(&[0x83, 0, 0]), None);
        // Bank 2's knobs are not this step's.
        assert_eq!(read(&[0xB0, 16, 9]), None);
        assert_eq!(read(&[0xB2, 0, 50]), None, "an animation is not a push");
    }

    /// The measured forms, byte for byte: a ring is a CC on channel 1, a colour a note-on on
    /// channel 2.
    #[test]
    fn a_ring_is_a_cc_on_channel_1_and_a_colour_a_note_on_channel_2() {
        assert_eq!(ring(4, 64), [0xB0, 4, 64]);
        assert_eq!(colour(4, 50), [0x91, 4, 50]);
        assert_eq!(bank(0), [0x93, 0, 127]);
        assert_eq!(
            ring(4, 200),
            [0xB0, 4, 127],
            "a value past the top is the top"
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
