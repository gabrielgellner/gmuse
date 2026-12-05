# A MIDI controller: the Twister, by default

**Status: built** (#604–#608, #611, #613; what is left is #616). The engine architecture's performance plane (§9)
decided the shape — midir in the engine, a mapping table, relative bindings for endless encoders. This is the first
controller, the DJ Tech Tools **Midi Fighter Twister**, set up by default for DJ mode, and the rules a second controller
would follow.

## 1. What the Twister is, measured on the unit

Sixteen endless encoders in a 4×4 grid, each with a push switch, an 11-LED ring and an RGB segment at six o'clock; three
side buttons each side. gmuse runs it in **native mode** (#605), the open-source firmware's (DJ-TechTools/
Midi_Fighter_Twister_Open_Source, `doc/NativeMode.md`, release 20260824): the host turns it on over SysEx and then sets
every ring, ring style, detent and colour itself for as long as the device is connected, and nothing is written to its
saved preset. Measured on this unit on 2026-12-05 after flashing that release, as documented (channels are MIDI's 1–16):

| What                  | Message                                                | Measured                                                               |
| --------------------- | ------------------------------------------------------ | ---------------------------------------------------------------------- |
| A knob turned         | CC 0–15, channel 1, **relative**: 64 ± clicks          | 65 and 63 a click, ±3 at the fastest; one 34 in 1,383, clamped         |
| A knob pushed         | CC 0–15, channel 2, 127 and 0                          | As documented                                                          |
| A side button pressed | CC 0–5, channel 3, 127 and 0                           | As documented; no longer a bank change                                 |
| Set a knob's ring     | CC 0–15, channel 1, 0–127                              | The ring only: the knob has no value of its own in native mode         |
| Native mode on, off   | `F0 00 01 79 06 00 01/00 F7`                           | Off is the saved preset again; lost on unplugging either way           |
| A knob's ring style   | `F0 00 01 79 06 01 00 ii tt dd cc F7`                  | Bar (`tt` 1) or spread from 12 o'clock with a detent (3, `dd` 1)       |
| A knob's colour       | `F0 00 01 79 06 01 01 ii rr gg bb F7`, seven bits each | Exact RGB, so the theme's colours                                      |
| Which firmware        | The MIDI identity request, `F0 7E 7F 06 01 F7`         | The reply carries the date: this unit said 2019-10-02, then 2026-08-24 |

**Why native mode.** Before the flash, in its saved preset, the knobs sent absolute values, colour was a 126-step hue
wheel sent as the switch's own message (a note on this unit, though the v1.01 manual says a CC), and ring style and
detent lived in the preset, where the trim drew from the centre and the filter did not. #604 was built that way and
worked; native mode does the same with nothing left to the preset. A device whose firmware predates native mode is told
about in the engine's log and left alone.

## 2. The rules

**M-1. A knob sends a deck verb, resolved like a key.** The controller is a client of the same instructions the keys
send — `Fader`, `Trim`, `Eq`, `Filter`, `Speed`, `Move` — not a second mixer. A knob names a concrete deck (`a` or `b`),
never "the focused one": the hands learn a place on the grid, and a place that changes meaning with the focus is a place
they cannot learn. It also means the performance log's P-1 (`performance-log.md`) holds without anything new: what a
knob did is logged as what it did.

**M-2. The ring is the parameter, written back; a turn is a step from where it stands.** Every value the engine holds
for a knob's target — a fader at 0.85, a filter at centre — is written to that knob's ring, so the knob always shows the
engine. In native mode a turn arrives as a number of clicks, and the step is what is applied: from the knob's own
running value while it turns, and from the engine's once it has rested 300 ms, so a fader moved from the keyboard is
where the next turn starts. No soft takeover (§9.5) is needed, because a knob is never out of step with what it
controls.

Takeover exists for a control the host **cannot move**: an ordinary pot or fader, which stays where the hand left it
while the value changes under it, and would jump the value back on its next touch. The Twister's encoders are endless
and its rings are the host's, so it never needs one. What M-2 does need:

- **The step, not the number.** The ring has 128 positions, so a fader at 0.853 shows as 108; a click is added to 0.853,
  and nothing is rounded to the ring's resolution.
- **No ring written under a turning knob.** The engine publishes at most thirty times a second, so mid-turn it can still
  say a value a few clicks old; a knob's ring follows the engine only once the knob has rested.
- **Resolution is the step's, not MIDI's.** A turn is clicks and the host decides what a click is worth, so 0–127 limits
  only what the ring shows. A position knob moves a beat a click, or 10 ms held — about 1/8000 of a five-minute track,
  against the ring's 1/128, which its 11 LEDs could not show finer anyway. Endless, a knob has no end of travel: at a
  track's end a further turn is simply held at the end.

**M-3. Push and hold is fine.** Turned, a knob is coarse; turned while held, it is fine. The step sizes are the knob's
(§3), and the Twister's own fine-adjust mode is not used: the host knows what a step means for each target, the Twister
does not.

**Faster is further, and a centred knob sticks at its rest** (#613). Not held, a click is worth more the faster the knob
turns: its speed is the clicks of about the last 100 ms, each fading as it ages (vimtracker's wheel, `input/wheel.rs`),
a click a click up to about 25 a second, rising along an eased curve to four at about 120 — tuned by hand from a
straight line to six, which reached big moves too soon. Held is never accelerated. A centred knob — trim, band, filter,
tempo — that reaches or crosses its rest stops on it, however fast, and the next three clicks of the same turn stay
there; after a pause it leaves freely, so the detent catches arriving, not going.

**M-4. Colour says whose a knob is, and what it is doing.** Deck a's knobs one hue, deck b's another, both from the
theme so the controller and the screen agree. A killed band, a deck in headphones, a position knob on the ghost, a deck
looping — each shows on the knob that does it (§4). The UI's rule holds here too: no colour is named outside the theme.

**M-5. The Twister is found by name and set up by default.** Plugged in, it is the layout below without any
configuration; unplugged and plugged back, it is set up again — rings, colours and all. The layout is data, kept where
key bindings are (`config.toml`, as command strings), so changing a knob is a line of config and not a rebuild.

**gmuse owns the device** — decided 2026-12-05: the Twister's main use is this, so gmuse runs it in native mode and sets
everything itself — ring style, detent, colour, every ring — rather than living with whatever preset it was left in.
Native mode keeps none of it: unplugged, the device is its saved preset again, so nothing gmuse does is left behind.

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

### Deck mode (#608)

**A side button each**: the left side's top button is the mixer above, its middle button deck mode — loops, ghosts,
phrases, hot cues and the runway, for setting up the next mix. Tempo is the mixer's alone: deck mode's bottom row had it
until the runway took its place (#624). A press redraws every knob, its ring style and colour; the other four buttons
are free. Mirrored as the mixer is:

|       | col 1      | col 2    | col 3    | col 4      |
| ----- | ---------- | -------- | -------- | ---------- |
| row 1 | a loop     | a loop ↔ | b loop ↔ | b loop     |
| row 2 | a ghost    | a phrase | b phrase | b ghost    |
| row 3 | a hot cues | a bar    | b bar    | b hot cues |
| row 4 | a position | a runway | b runway | b position |

| Knob     | Turned                                                                    | Pushed                              |
| -------- | ------------------------------------------------------------------------- | ----------------------------------- |
| loop     | halves or doubles it, a click each                                        | the loop on or off, a bar's if none |
| loop ↔   | moves it by its own length                                                |                                     |
| ghost    | the ghost, playing or not: a beat a click, held 10 ms                     | the ghost played or paused          |
| phrase   | a phrase a click: the ghost of a playing deck, a paused deck itself       | rehearse on or off                  |
| bar      | a bar a click, likewise                                                   |                                     |
| hot cues | chooses among the deck's cues, earliest first; the ring shows where it is | goes there: by the ghost if playing |
| runway   | a phrase more or less before the out, on the next phrase (#624)           | lands the deck (#623)               |

A step knob takes three steps a message at most, so a spin is a few halvings rather than the shortest loop at once. **A
hot cue's push on a playing deck moves the ghost**, as a phrase or a bar does, so nothing the room hears jumps; on a
paused deck it moves the deck. In deck mode every knob is its deck's colour dimmed, so the mode is seen at a glance, and
lights up for what is going on: the loop's colour on the loop knobs while the deck loops, the ghost's on the ghost,
phrase and bar knobs while it has one, the deck's own on the runway knob while it waits to land. **The runway's ring is
the phrases left to the out** — hot cue `o`, or the end while there is none — full at eight or more.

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
4. **The layout in config** (built, #607): `[midi.mixer]` and `[midi.deck]` in `config.toml`, a knob by its number to
   its deck and job — `13 = "a position"` — and a bad line a config error; `:midi` and `midi.get` saying what is
   connected and what each knob of both modes does.
5. **Later**: the app choosing the controller's mode as a view enters deck mode (#608 built the buttons); MIDI clock out
   at the playing deck's tempo, so a pulse or strobe is in time; the render step's schedule (§9.3, `performance-log.md`
   P-6) for controls that want sample accuracy; MIDI learn (§9.2).

## 7. Open

- **Hue numbers for the theme's colours.** The Twister's 1–126 is a hue wheel; mapping a theme colour to the nearest
  needs a small table, measured on the unit.
- **Two controllers at once** — a second Twister, or the Twister beside a jog controller. The layout is per device by
  name; two of one kind need telling apart.
