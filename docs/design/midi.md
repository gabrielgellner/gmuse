# A MIDI controller: the Twister, by default

**Status: proposal, not built.** The engine architecture's performance plane (§9) decided the shape — midir in the
engine, a mapping table, relative bindings for endless encoders — and nothing of it exists yet. This is the first
controller, the DJ Tech Tools **Midi Fighter Twister**, set up by default for DJ mode, and the rules a second controller
would follow.

## 1. What the Twister is, measured on the unit

Sixteen endless encoders in a 4×4 grid, each with a push switch, an 11-LED ring and an RGB segment at six o'clock; three
side buttons each side; four virtual banks. Measured on this unit on 2026-12-05. The manual v1.01 and this unit
disagree; v1.03 explains why, and agrees with the measurements (channels here are MIDI's 1–16; the manuals count from
0):

| What                       | Message                                                 | Measured                                                                      |
| -------------------------- | ------------------------------------------------------- | ----------------------------------------------------------------------------- |
| A knob turned (bank 1)     | CC 0–15, channel 1, absolute 0–127                      | One or two values per detent; banks 2–4 are CC 16–63 per the manual           |
| Set a knob's ring          | CC 0–15, channel 1, value 0–127                         | Works, and **sets the knob's own value** — its next turn counts from there    |
| Set a knob's colour        | **Note on**, channel 2, note 0–15, velocity 1–126 = hue | v1.01's CC does nothing here; v1.03: colour follows the switch's own message  |
| A knob pushed              | Note on/off, channel 2, note 0–15                       | This unit's preset; the factory's is CC 127/0 on channel 2, and both are read |
| Animate its colour segment | CC 0–15, channel 3                                      | Value 50 flashes; the manual: 1–8 strobe, 9–16 pulse, 127 rainbow             |
| Animate its ring           | CC 0–15, channel 6                                      | Value 50 flashes                                                              |
| Change bank                | Note on, channel 4, notes 0–3                           | v1.03: the device announces its bank this way, and a host can force one       |

The side buttons change bank (v1.03's default). Until a second mode exists (#608), a bank change is put back to bank 1.

## 2. The rules

**M-1. A knob sends a deck verb, resolved like a key.** The controller is a client of the same instructions the keys
send — `Fader`, `Trim`, `Eq`, `Filter`, `Speed`, `Move` — not a second mixer. A knob names a concrete deck (`a` or `b`),
never "the focused one": the hands learn a place on the grid, and a place that changes meaning with the focus is a place
they cannot learn. It also means the performance log's P-1 (`performance-log.md`) holds without anything new: what a
knob did is logged as what it did.

**M-2. The ring is the parameter, written back; a turn is read as its distance from it.** Every value the engine holds
for a knob's target — a fader at 0.85, a filter at centre — is written to that knob's ring, and writing a ring sets the
knob's own value. So the knob always agrees with the engine, and the next turn arrives as that value plus or minus a
step: the step is what is applied. No soft takeover (§9.5) is needed, because a knob is never out of step with what it
controls — a fader moved from the keyboard moves its ring, and the next turn continues from there.

Takeover exists for a control the host **cannot move**: an ordinary pot or fader, which stays where the hand left it
while the value changes under it, and would jump the value back on its next touch. The Twister's encoders can be moved,
so it never needs one. What M-2 does need:

- **The step, not the number.** The ring has 128 positions, so a fader at 0.853 shows as 108; the turn's distance from
  108 is added to 0.853, and nothing is rounded to the ring's resolution.
- **From what was written last.** A ring written as the knob turns can cross the turn in flight; measuring each turn
  from the value last written to that knob bounds the error to one step.
- **Every bank's rings.** Each bank keeps its own values, so a bank change is answered by writing that bank's rings.
- **Resolution is the step's, not MIDI's.** A turn is a step and the host decides what a step is worth, so 0–127 limits
  only what the ring shows. A position knob moves a beat a step, or 10 ms held — about 1/8000 of a five-minute track,
  against the ring's 1/128, which its 11 LEDs could not show finer anyway. The knob's own value stops at 0 and 127, so
  at the very end of a track a further turn sends nothing; there is nowhere further to go. For more steps per turn the
  Twister's own "High Resolution" sensitivity is there, and changes nothing here.

**M-3. Push and hold is fine.** Turned, a knob is coarse; turned while held, it is fine. The step sizes are the knob's
(§3), and the Twister's own fine-adjust mode is not used: the host knows what a step means for each target, the Twister
does not.

**M-4. Colour says whose a knob is, and what it is doing.** Deck a's knobs one hue, deck b's another, both from the
theme so the controller and the screen agree. A killed band, a deck in headphones, a position knob on the ghost, a deck
looping — each shows on the knob that does it (§4). The UI's rule holds here too: no colour is named outside the theme.

**M-5. The Twister is found by name and set up by default.** Plugged in, it is the layout below without any
configuration; unplugged and plugged back, it is set up again — rings, colours and all. The layout is data, kept where
key bindings are (`config.toml`, as command strings), so changing a knob is a line of config and not a rebuild.

**gmuse owns the device** — decided 2026-12-05: the Twister's main use is this, so gmuse may write its saved
configuration over SysEx on connecting (detent, indicator style, switch type; #605) rather than living with whatever
preset it was left in. Until then it reads both forms a push can take, so a factory reset or a firmware update changes
nothing.

## 3. The layout

Deck a on the left half, deck b on the right, mirrored, so a hand finds the same control for either deck by symmetry:

|       | col 1      | col 2    | col 3    | col 4      |
| ----- | ---------- | -------- | -------- | ---------- |
| row 1 | a fader    | a high   | b high   | b fader    |
| row 2 | a trim     | a mid    | b mid    | b trim     |
| row 3 | a tempo    | a low    | b low    | b tempo    |
| row 4 | a position | a filter | b filter | b position |

| Knob         | Turned                                                                              | Pushed                          |
| ------------ | ----------------------------------------------------------------------------------- | ------------------------------- |
| fader        | the deck's fader                                                                    | headphones (pfl) on or off      |
| trim         | the deck's trim                                                                     | back to 0 dB                    |
| high/mid/low | that band                                                                           | kill the band, or bring it back |
| filter       | the deck's filter, centre off                                                       | back to centre                  |
| tempo        | coarse 0.5% a step; held, 0.02%                                                     | (held: fine)                    |
| position     | coarse a beat a step; held, 10 ms — on a playing deck, the ghost (`deck-editor.md`) | (held: fine)                    |

The step sizes are first guesses, to be tuned with the knob in hand. A position knob on a playing deck moves its ghost,
for the reason the editor gives: moving what the room hears is more often a slip than not. To move a playing deck
itself, focus it, as for a key.

## 4. What the knobs show

| Knob     | Ring                          | Colour segment                                                             |
| -------- | ----------------------------- | -------------------------------------------------------------------------- |
| fader    | the fader                     | the deck's hue; brighter while in headphones                               |
| trim     | the trim, 0 dB at the top     | the deck's hue                                                             |
| a band   | the band, unity at the top    | the deck's hue; off while killed                                           |
| filter   | the filter, centre at the top | the deck's hue                                                             |
| tempo    | the rate within its range     | the deck's hue; pulses while synced                                        |
| position | the place in the track        | the deck's hue; the ghost's pink while on the ghost; strobes while looping |

## 5. Where it runs

In the engine, on midir's input thread, as §9.1 decided — performance input never uses the socket. **Step one stops
short of §9.3:** a knob becomes an instruction to the control thread, the path a key takes, not a `PerfEvent` on a ring
into the render step. Knobs that set levels do not need sample accuracy, and the ring, `ParamId` and timestamp mapping
are a larger piece of work that a jog wheel or a cue button will want, not this.

The feedback runs the other way on the same thread's output port: the engine's mixing state, which already reaches views
as `params`, is written to the rings and colours when it changes, at most at the 30 Hz the views get it.

## 6. Order of work

1. **Input**: midir in the engine (a Decision Log entry; §9.1 already chose it), the Twister found by name, the layout
   of §3 as data, turns read as distances (M-2), pushes measured and bound.
2. **Feedback**: rings and colours from the engine's state (M-2, M-4), and the whole setup written again on reconnect.
3. **Fine and position**: held-for-fine (M-3), the tempo and position knobs, the ghost rule.
4. **The layout in config**: knobs rebindable as command strings; `:midi` saying what is connected and what each knob
   does.
5. **Later**: bank 2 for loops and hot cues; MIDI clock out at the playing deck's tempo, so a pulse or strobe is in
   time; the render step's schedule (§9.3, `performance-log.md` P-6) for controls that want sample accuracy; MIDI learn
   (§9.2).

## 7. Open

- **Hue numbers for the theme's colours.** The Twister's 1–126 is a hue wheel; mapping a theme colour to the nearest
  needs a small table, measured on the unit.
- **Two controllers at once** — a second Twister, or the Twister beside a jog controller. The layout is per device by
  name; two of one kind need telling apart.
