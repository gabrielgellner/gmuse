# What a deck is: decks, mixer, routing and tempo

**Status: built through §8's step 6** — the analyser, varispeed, the channel strip, the mixer and routing with the
recorder, two decks, and sync — and key lock and the ghost (§10) besides. Step 7, the performance log, is
[`performance-log.md`](performance-log.md) and not built (#597–#599). Designed in #399.
[`gmuse-engine-architecture.md`](gmuse-engine-architecture.md) §11.2 settles that decks decode fully into RAM beside the
streaming player, and then defers the rest: _"buffer lifecycle, scratch modelling, what a deck is — is its own design
phase."_ This is that phase. It also answers §16's open question 5, output routing.

§10, the ghost, is a proposal of its own (#514), and step 1 of it is built.

Settled with the author, and not to be reargued here: **§2's routing** (one bus graph, three ways to send it to
hardware, and a recorder that hears only the program) and **§3's tempo model** (precise track tempo, whole-number
targets, sync by grid). Everything else is proposal, and §9 records the four decisions made on it since.

## 1. A deck is a channel with a whole track in memory

A **channel** is one input to the mixer: a source of frames, plus the per-channel controls of §5. There are two kinds of
source, and the difference is the whole of what a deck is:

| source            | frames come from                          | can do                                             |
| ----------------- | ----------------------------------------- | -------------------------------------------------- |
| **the player**    | the decoder thread, streamed through rtrb | play, pause, seek, gapless next, the queue         |
| **a deck** (A, B) | a buffer holding the whole track, decoded | all of that, plus varispeed, loops, jumps, scratch |

**The player is a channel too.** #224 settled that the player is a deck plus a queue; in the mixer that means the
player's stream enters the same summing stage as a deck, with the same fader. So "DJ mode" is not a second engine you
switch to: it is the mixer showing two more channels. Nothing pauses the player implicitly when a deck loads.

### Revised 2026-12-01: two modes, and a handover (#453)

The paragraph above made the player a third channel that plays beside the decks, and it read well on paper. In use it
did not: DJ software has no player, so a third strip with no grid, no sync and no beatjump had no job a deck did not do
better, and the mixer showed three strips whether you were listening or mixing. Decided with the author: **two modes**.

- **Listen mode** is the player and nothing else: the queue, gapless, streamed, the media keys. No decks on screen, and
  the mixer is the player's strip.
- **DJ mode** is two decks and a two-deck mixer. The player is silent and not shown; the queue stands still.
- **The mode is the engine's**, said on `params` with the mixing, so every view, `gmuse ctl` and the media keys agree on
  what play addresses. `:dj` and `:listen` switch it; loading a deck from listen mode switches too, since that is the
  gesture that means "I am mixing now". The status line's badge says `DJ` while it is; listen mode looks as it always
  has, and nothing about decks appears until one is loaded.
- **The media keys follow the mode**: in listen mode they are the player's; in DJ mode play/pause pauses and resumes
  whatever is sounding, so the key on the keyboard silences what you hear.

**Mostly this program is a player**, and DJ mode is something to practise in. So the way in is one gesture from
listening, and it starts from the music already playing: select a track to mix into and load it onto a deck. **In listen
mode the playing track goes to the other deck** — `<leader>b l` puts the selection on b and what was playing on a;
`<leader>a l` the reverse — so the named deck always gets the selection and nothing collides. Because the handover is
gapless, a load that switches modes by accident costs nothing audible.

**The handover is what makes the modes one program.** Entering DJ mode while the player plays loads what it is playing
onto deck a and, when the buffer lands, starts the deck **at the player's position, in the render step that stops the
player** — the position is already there (`Shared::track_frames`), in track time, at whatever speed. The two paths are
the same audio a resampler's delay apart, so the switch is a short equal-power crossfade (~10 ms) rather than a splice;
the speed carries over as the deck's rate. Until the buffer lands the player keeps playing, so a long FLAC costs a
second of waiting, not a gap.

**Leaving DJ mode hands back.** The deck that is playing with its fader up becomes the player's track at its position
and rate, and the queue continues after it. **With both up — mid-transition — the one started most recently goes**: that
is the track the mix was heading to. With neither sounding, the player is left paused on its last track. The player has
to decode and seek first, so this one waits for the player to be ready and then crossfades the same way; nothing stops
until something else is sounding.

**Later**: in DJ mode, a key that loads the queue's next track onto the free deck, so practice can follow the queue.

The engine keeps three channels inside: the mixer, routing and recorder are unchanged, and a mode decides which channels
are live. What this revises is what the player _is_ to someone using it.

**Ordinary playback never becomes full decode.** §11.2 is explicit and this keeps it: one song at a time, streamed, is
what the program is for. A deck is a second way to get frames to the mixer, chosen per channel.

A deck holds:

- **the buffer**: the recording decoded once, at the source rate, interleaved `f32`. A six-minute stereo track at 44.1
  kHz is about 127 MB. Decoded on a loader thread, handed to the RT side as an owned pointer through `ctl_ring`, and
  returned through `retire_ring` to be freed off the RT thread (I2).
- **the playhead**: a fractional source-frame position (`f64`), advanced by `rate × source/device` per output frame.
  Fractional because varispeed reads between samples; §6 says how.
- **the rate**: 1.0 is the track's own speed. Varispeed and sync move this and nothing else.
- **run state**: `RunState { Paused, Armed { at }, Running }`, the deck-side type #224 deferred until something could
  produce `Armed` (quantized start, phase 6).
- **cue point and loops**: as data, per D-14 and `deck.loop`. A loop here is a deck feature, not a playback mode;
  [`playback-programme.md`](playback-programme.md) keeps `repeat` with the librarian.

## 2. Buses and routing — settled

**What you hear and what is recorded are different mixes**, and that separation is what makes a laptop with stereo out a
working DJ setup.

- **The program bus** is every channel after its fader and the crossfader, then master gain. **The recorder taps this
  and only this.** A deck with its fader down is not in it, so a track being prepared is never in a recording.
- **The cue bus** is every channel with cue (pre-listen) on, taken **before** its fader, so a deck can be heard while it
  is still silent in the program.

How the two reach hardware is a **routing setting**, not an architecture:

| routing      | output 1–2                                  | output 3–4 | for                                                            |
| ------------ | ------------------------------------------- | ---------- | -------------------------------------------------------------- |
| **combined** | program + cue, blended by a cue/master knob | —          | a laptop: mixing a recording on one stereo out                 |
| **split**    | L: program in mono · R: cue in mono         | —          | headphones on one stereo out, cueing unheard                   |
| **separate** | program                                     | cue        | a four-output interface: live, the room hears only the program |

**Combined is the default**, because it is the one that works with nothing plugged in. The trade it makes is stated, not
hidden: anyone listening to the speakers hears what you are cueing. The recording is never affected in any routing,
because the recorder sits before the routing.

**One device, never two.** Separate routing uses one interface's channel pairs. A cue bus on a second device (a USB
headphone dongle) means two clocks drifting apart, which needs resampling between them; that is §16's question 5 and it
stays out until somebody needs it. The 4-out case covers the author's setup.

### What step 4 built (#412)

- **The bus is stereo**, whatever the file or the device. The ring had carried the device's own layout and the decoder
  refused anything else, so a mono file did not play and a four-output interface played nothing.
- **The player's volume is its channel fader.** It was always called the fader (`params.fader`); it now sits after the
  cue split, so `:vol 0` with `:pfl on` is a channel out of the program and in the cue. There is no master gain yet:
  with one channel it is the same number, and decks are where it starts to differ.
- **Pre-fader listen is `:pfl`**, not `cue`, which is the cue point (D-14). `:set routing=` and `:set cue_mix=` are
  settings.
- **A routing the device cannot carry is kept, not refused**, and plays combined until a device with enough outputs is
  there, so `separate` in the config waits for the interface to be plugged in. The view says so when it can count the
  outputs.
- **The recorder taps the program bus after the faders and before the routing**, into a ring a writer thread drains to a
  32-bit float WAV at the device's rate, which becomes RF64 past 4 GB (about three hours). It is named for its start in
  UTC and goes in a recordings directory beside the library rather than into it: importing a mix is a decision, not a
  side effect of pressing record. A full ring drops frames and counts them, and the count is said when it stops.
- **The cue mix only blends while something is cued.** With nothing on the cue the program plays at full whatever the
  knob says, so a mix left at "all cue" cannot silence a laptop.

## 3. Tempo — settled

**A track's tempo is a fact about the recording, and it is precise.** `Fact::RecordingTempoAsserted` (#138) holds it in
hundredths, sourced: a person over an analyser over a tag. Most tags are rounded (`128`, `125.00`), so a beat analyser
writing at the `inferred` rung is what makes them precise.

**A deck plays at a target tempo the person chooses, and that can be a whole number.** Both decks at 128, the next one
at 126. The deck's rate is computed when the target is set:

```
rate = target ÷ track tempo        (f64, at the moment it is set)
```

A 127.96 track plays at 128.00 with a rate of 1.0003. **What must be precise is the track's tempo, not the target.** At
128 BPM, a tempo wrong by 0.5 (a rounded tag) is a 0.39% speed error, and two decks drift an audible 20 ms apart in
about five seconds. At 0.01 BPM, about four minutes. Hundredths is therefore the floor for the stored tempo, and an
analyser that can do better is a reason to move `Bpm` to thousandths, which is a type change and a cache bump, not a
model change.

**Sync is the grid, not the number.** Even a perfect tempo drifts, through resampling rounding and tracks that are not
quite steady. Sync matches the **rate** from the tempos and then keeps the **phase** aligned to each deck's beat grid,
correcting continuously by tiny rate adjustments. Stored BPM is the first guess and the grid is the answer.

**Varispeed moves the pitch (vinyl mode) first.** Key lock needs time-stretching, which is a separate and harder problem
with a dependency decision attached (§9). Vinyl mode is what every controller defaults to and is enough to beatmatch.

## 4. The beat grid

**A fact about the file** — `Fact::EncodingGridMeasured`, keyed by the encoding — measured by the beat analyser and
delivered once per load, never streamed (I12). This said an analysis artifact in a cache, per the engine's §11.4, and
was changed on 2026-12-01 (#442, Decision Log): a grid is a measurement of the bytes as a cutoff is, so it is kept the
way `EncodingMeasured` is, durable and queryable, rather than in a cache whose loss costs hours of analysis. **Per
encoding**, because two files of one performance can start at different moments. The first version is the constant grid
every DJ program starts from:

- **tempo**, to at least the hundredth, and the reason the analyser writes `RecordingTempoAsserted` too;
- **the first beat**, in microseconds from the start of the file, and **which beat opens a bar** (0–3): the downbeat,
  four beats to a bar.

A beat's position is then `first + n × (60 / tempo) × source rate`, which is all sync, beatjump (`8z` in deck mode,
D-18) and quantize need. **Variable grids** (live drums, tempo changes) come later and do not change that interface: a
grid answers "where is beat _n_", and how it knows is its own business.

## 5. Per-channel controls

Each channel, the player's included, has:

- **trim**: input gain, so a quiet and a loud master meet at the fader. ReplayGain already computes this per track.
- **a three-band EQ with full kills**: low, mid, high, each from kill (−∞) to a modest boost. An isolator rather than a
  hi-fi EQ, because killing the bass of the incoming track is the most-used move in a mix.
- **a filter**: one knob, low-pass below the centre and high-pass above it, flat in the middle.
- **the channel fader**, then the **crossfader** with a selectable curve.

All of it is **performance state, owned by the RT side** (I14), smoothed per §9.6 so a jump in a knob is not a click,
and changed through the performance ring (I7) when it comes from a controller.

**It has to be measured.** Three filters and a fader on three channels, every buffer, is exactly where the ~1% CPU
target would be lost quietly. Each piece lands with a measurement inside the running engine, per the CLAUDE.md lesson
that a throughput loop understates the real cost.

## 6. What the RT callback does

Today it drains one ring. With decks it does, per buffer:

1. drain the player's ring into the player channel;
2. for each running deck, read the buffer at the playhead with interpolation and advance it by the rate;
3. apply each channel's trim, EQ, filter and fader;
4. sum into the program and cue buses; apply the crossfader and master gain;
5. hand the program bus to the recorder's ring, and route program and cue to the output per §2.

**Reading at a fractional playhead** is the resampler question §11.3 raises. The streaming path's rubato is built for
one ratio per track, and §11.3 marks how far its ratio can move at runtime as unverified and says it does not run in
reverse. It already calls for a cubic or Hermite interpolator for scratching, and the proposal is that the same one
serves varispeed. Whether its quality is good enough at small rate changes is a listening test, and rubato with a
smoothed ratio is the fallback if it is not.

Every step is bounded, allocation-free and lock-free (I2). The buffers are read, never resized; a load swaps a pointer.

### What step 5a built (#416)

- **A deck is `audio/deck.rs`**: the whole file decoded at its own rate, stereo like the bus, read with a four-point
  cubic Hermite at the playhead and advanced by `rate × source/device` per output frame. On a whole frame it is the
  file, so a deck at rate 1 on a device at the file's rate is bit-exact. It does not band-limit; whether its treble is
  good enough is still the listening test above.
- **The rate moves within the pitch fader's ±16%**, and moving it moves only the step: no seek, no flush, no click.
- **The loader thread decodes and frees; the callback only swaps.** A deck says it is loaded when the callback holds the
  buffer, not when it was asked; a new track arrives paused at its start with its cue point cleared.
- **Each deck is a mixer channel** with a fader and pre-fader listen, summed into the program and cue buses after the
  player. A paused deck's gains go straight to where they are asked, so a fader pulled down before play is down from the
  first frame and nothing of the start reaches a recording.
- **Cue is D-14's**, as the player's: running returns to the cue point and pauses, stopped marks it.
- A deck plays to its end and stops there. A second load into a playing deck is refused unless forced (§7).
- **Not yet**: the strip on a deck, a crossfader, a master gain, the grid, and anything on screen.

### What step 5b built (#416)

- **`deck.load {deck, recording, force}`** names a recording, as `player.load` does. The socket handler, which holds the
  library, resolves the copy this device has and hands the control thread a path; a refusal is the call's answer and is
  also said on `engine`, so a view that sent it without waiting hears it.
- **Everything else is a line**, `deck a play` and the rest, so `gmuse ctl` and an attached view send the same text. An
  `Instruction::Deck` carries a `DeckOp`, and toggles and relative moves are resolved by the engine against the deck as
  it is. `deck a load` on the line takes the selection, so the engine refuses it and names `deck.load`.
- **The arguments are the player's own verbs'**: `seek` as `:seek`, `speed` as `:speed`, `fader` as `:vol`, `pfl` as
  `:pfl`, parsed by the same functions so the two cannot drift.

### What step 6b built (#444)

- **Sync is in the render step**, not the control thread: both playheads are exact there and read at the same moment,
  where a thread reading them between two buffers sees one a buffer ahead of the other. Before either deck moves, each
  synced deck's speed is worked out from the other's tempo and speed and the two grids (`audio/sync.rs`), at half, as is
  or double — whichever the pitch fader reaches; two cannot both be in a ±16% range.
- **Phase is nudged, or jumped.** While both play, the slip between the two beats is pulled in by a speed factor of
  `1 + 0.2 × slip`, at most 1%; past a twentieth of a beat it is a jump of the playhead under the seek's declick,
  forward to the next beat when there is no room behind. So a synced deck started at its cue lands on the beat.
- **The deck that plays alone keeps its speed**, rather than following a stopped deck's tempo: a stopped deck is where
  the next track is being loaded, and the room is hearing the other.
- **One follows.** A hand on a synced deck's speed takes it off; a track with no grid on either deck ends it, said by
  the deck's `sync` going false. (Syncing a deck used to free the other; #491 keeps both on, below.)
- **Sync stays on through a mix** (#491). A track loaded beside a synced deck is synced, and both decks may be: the one
  the room hears leads — the one playing; of two, the one started first; of none, the one started last — and the other
  follows. A start is counted as the deck's playing goes on, before the stretch is planned, so a newcomer never leads
  for its first stretch.
- Not yet: quantized start (`Armed`) and beatjump (#445), and beats on screen.

### What step 6c built (#445)

- **`Armed` is a synced start.** There is no quantize setting: a synced deck played while the other plays is armed
  (D-9), and the render step starts it on the first frame at or after the other deck's next beat — worked out before
  either deck moves, from where the other is and the speed it will move at this stretch. With no beat to wait for any
  more (sync gone, the other deck stopped) it starts at once, since a start is what was asked for. Toggle, pause and cue
  cancel it; a load clears it. **And it is 1 on 1** (#509): the beat it waits for is the other deck's at the same place
  in the bar as it is in its own, each by its grid's bar phase, so a deck cued on its 1 comes in on the other's 1. At
  half or double tempo a bar of one is not a bar of the other, and it takes the next beat. The engine's `sync_bars`
  setting, on by default, turns it off, for a track brought in off the one on purpose. Sync itself still keeps beats,
  not bars, so a beat's nudge (`<leader>a [`, `]`) stays where it is put.
- **Beatjump is a seek by whole beats** of the deck's own grid (`deck a jump -8`), so a synced deck keeps its phase, and
  is refused without a grid. `<leader>a z` and `v` jump a bar, the transport row's own back and on (D-18); the count
  prefix D-18 describes is not built.

### The modes, built (#453, #456)

- **In** is a load flagged as a handover: the render step starts the deck at the player's position, read once before
  anything renders in that callback through a segment read that does not spin, and pauses the player in the same buffer.
- **Out** starts the queue at the sounding deck's recording, resumed paused at the deck's place, at its speed and level.
  The control loop waits until the player is paused on that track within ¾ s of the place, then flags the render step,
  which drops the ring's frames between the player and where the deck has got to, starts the player and stops the deck
  in one buffer. With the ring full and still behind it drops the lot and waits; the decoder outruns real time.
- Measured by tests that play one tone on both sides and require the output to stay the tone through each swap.

### A deck's strip (#452)

- **§5 on the decks**: trim, then the player's isolator and filter (`strip.rs`, one per deck, built beside the stream),
  then the pre-fader cue and the fader — a DJ mixer's order. The trim glides as a fader does.
- **The fader tops out at unity.** All the way up is the channel at its trimmed level; gain is the trim's. The player's
  volume keeps its +6 dB, having no trim.
- **The trim starts at the copy's ReplayGain**, by the player's rule (track before album, under the peak's headroom),
  carried on the buffer so it lands with the samples and never on the track before.
- **Measured** in the running player (`examples/what_speed_costs`, 120 s, both decks playing): untouched strips cost
  nothing measurable (1.03–1.04% of a core, as two plain decks); both strips engaged cost 1.58–1.72%, about 0.3% each,
  as the player's isolator did (#409). Over the ~1% target, which is ordinary listening's; a mix with EQ on both decks
  is not that.

### What step 6d built (#450)

- **A beat line on each deck's strip**: the tempo heard (grid × speed), which beat of the bar, the bar, and `sync`. Not
  ticks on the waveform: it is the whole track, a column is twenty beats, and a tick per beat would be a grey bar. Two
  counters stepping together is what sync working looks like.

### Key lock (#482)

- **Signalsmith Stretch, live**, in `crates/gmuse-stretch` (the Decision Log, 2026-12-02): one stereo stretcher a deck,
  made beside the stream at 120 ms windows 30 ms apart. A deck switch, `keylock`, kept across loads; off, the deck is
  varispeed exactly as before, and costs nothing more.
- **The track goes in at its own speed**, resampled to the device's rate by the same interpolator, and comes out at the
  deck's. The stretcher's delay is fed ahead of the playhead, worked out again each buffer at that buffer's speed, so
  the playhead stays where what is heard is and sync, the ticks and `Armed` need no change. A seek, a jump, a load, a
  pause or the switch starts it again from the playhead, under the seek's declick.
- **About 1% of a core a deck** while key-locked and playing, measured in the running player.

### The player's key lock (#501)

- **The same stretcher, on the decoder thread.** With the player's `keylock` on at a speed other than 1.0, the resampler
  takes the track to the device's rate at its own speed and the stretcher takes the speed. It is started on its
  read-ahead from where the sound begins, so what is heard is where the playhead says, and fed silence at the end to
  bring the last of the track out. A seek, a load, a speed change or the switch starts it again.
- **A gapless join carries it**, as it carries the resampler, so the two tracks are stretched as the one signal they
  are; the join is heard the stretcher's read-ahead after the outgoing track's last frame, at the incoming track's
  speed, and the boundary the position turns on is put there.
- **It crosses a mix both ways, as the speed does**: going into DJ mode the deck takes the player's key lock, and
  `:listen` gives the player the deck's. A key-locked deck handed back at +4% is still at its own pitch.

### A lead-in (#475)

- **A playhead may be negative**, down to ten seconds before the first frame. The render step reads silence there — the
  interpolator already did for a frame before zero — and the grid needs nothing, being a line with no start. Seek, jog,
  beatjump and hot cues all reach it; sync's jump wraps forward only past the lead-in's start, not the top.
- **`position` stays a duration**, clamped to the top, for the player's side (hand-back, the remembered place); a deck's
  `seconds` and the mixing's `at` are signed, and the view writes `-0:02`.

### Links between the decks (#677)

**A knob linked between the decks moves both, the other the opposite way.** Any band, the filter and the fader can be
linked, each on its own, with `:link` or `L` in the mixer, and `mixing.links` puts them on the wire. Decided with the
author 2026-12-14:

- **An opposite step from wherever both stand.** A move is measured in the knob's travel — a band's −100 to 100 on its
  taper, the filter's −1 to 1, the fader's 0 to 1 — and the other knob moves by the same amount the other way. Linking
  moves nothing.
- **Both stop at an end.** A move is shortened to what both knobs can take, so a bass swap from kill and flat ends at
  flat and kill, and neither knob goes into a boost.

**The engine applies a link**, in `deck_did`, where the keys, the line, the Twister and every view's moves arrive. One
move becomes two moves, each a concrete deck and an absolute value, which is what the performance log records (P-1).

**The kill switch is an engine op**, `DeckOp::Kill`, and a link never carries it. The engine keeps where each band was
before it reached the kill, the deck's and its ghost's. Until #677 the view and the Twister each kept that level and
sent an ordinary EQ set, so the engine could not tell a kill from a knob turned to −100, and a carried kill would have
thrown the other deck's band into a boost.

**A link never moves the room during a rehearsal.** The deck held out is linked with the ghost it rehearses against, the
rehearsed deck's own strip with nothing, and a fader with nothing, since a ghost has none.

## 7. Loading a deck

`deck.load { deck, recording }` names a **recording** (I17); the librarian resolves which file on this device, as it
does for the player. A loader thread decodes the whole file, the beat grid comes from the analysis cache or is queued
for analysis, and the buffer is handed over. The deck reports `loaded` when the buffer arrives, not when it is asked
for.

Load is explicit and never follows the browser cursor (D-17). Loading into a deck that is playing is refused unless
forced, because a mis-typed load during a mix is unrecoverable live.

## 8. Order of work

Each step is useful on its own, and none needs the next:

1. **The beat analyser**: tempo to the hundredth at the `inferred` rung, and the constant grid as an artifact.
2. **Varispeed on the player**: rate on the streaming channel, vinyl mode, measured.
3. **The channel strip on the player**: trim, EQ with kills, filter, measured against the CPU target.
4. **The mixer and routing**: the summing stage, program and cue buses, the three routings of §2, and the recorder tap.
   From here the player alone can be recorded through the strip.
5. **Two decks**: full-decode buffers, the loader, playhead interpolation, cue, `deck.load`. From here a mix can be
   recorded on a laptop, per §2's combined routing.
6. **Sync and quantize**: grid phase correction, `Armed`, beatjump in beats.
7. **The performance log and automation**: engine-architecture phases 8 and on.

These map onto engine-architecture §15's phase 6 (scheduling, grids) and phase 7 (decks), split finer so each lands with
its measurement.

## 9. Decided (2026-11-30)

Recorded in the brief's Decision Log.

- **DSP is copied from `vimtracker`**, not shared through a crate, so the two projects stay uncoupled. A copied file
  names its origin in its header.
- **Waveforms are in, and the TUI requires kitty graphics.** Visualizers came off §1's "decided out" list: a waveform, a
  meter or an EQ curve is an instrument. The TUI needs the kitty graphics and keyboard protocols; the engine, `ctl`, the
  media keys and `shelf` do not.
- **Varispeed moves the pitch, like a record.** Key lock is a future direction (time-stretching is hard, or a C++
  dependency) and none of steps 1–6 need it. _Built since, as a per-deck switch over Signalsmith Stretch (#482)._
- **The player keeps playing when a deck loads**, as the third channel of §1, shown in the mixer like any other.

## 10. Rehearsing a mix: the ghost

**Status: built** (#514, #531–#534, and the ghost's own loop, #578); keeping a rehearsal's moves as a take is #535. A
deck holds its whole track in memory (§1), so a second playhead on the same buffer costs a read and an interpolation —
no decoder, no file, no loader. That is what makes this possible: **while the room hears deck a carry on, the headphones
can hear deck a somewhere else** — near its end, where the mix out will be — and the next track can be practised against
it, as many times as it takes, before the moment arrives.

It is slip mode turned inside out. Slip keeps the real position running unheard while you hear another; a ghost keeps
the real position heard while you hear another in the cue.

### What it is

- **A ghost is a second playhead on a deck's buffer**, heard on the cue bus and never the program. The recorder taps the
  program (§2), so a rehearsal cannot reach a recording by construction, not by care.
- **It has its own transport, and arrives paused.** Lining it up and getting the next track cued come before playing it,
  so bringing it in does not start it. It plays at the deck's speed, whether or not the deck itself is playing: pausing
  deck a does not stop its ghost, nor playing a start it; the room and the headphones are different questions.
- **Its cue is D-14's**: playing, back to its cue point and paused; paused, its cue point marked where it is. **A ghost
  moved while paused takes its cue with it**, so where it was lined up is where its cue returns to — which is how a
  transition is practised again.
- **It takes the trim and nothing after it.** The strip is performance state the program is hearing (§5): moving deck
  a's EQ to rehearse a bass swap would be heard in the room. A ghost with a strip of its own is step 3.
- **On and off are declicked**, as a seek is, and so is every move of it.

### The workflow it is for

1. Deck a plays to the room; the next track is loaded on b.
2. `<leader>a g g` brings in a's ghost, paused, **32 bars before the end of a's grid** — where an outro is — or a minute
   before the end with no grid. `z` and `v` under `<leader>a g` move it a bar; `deck a ghost 5:20` puts it somewhere
   else.
3. b is cued with pfl. `<leader>a g x` plays the ghost and b is started against it in the headphones, while the room
   hears a. `<leader>a g c` takes the ghost back to where it was lined up, to go again.
4. What was found is kept as marks: the ghost's place as a hot cue on a — "mix out here" — and b's entry as its cue.
5. `deck a ghost off`, and the moment comes round for real.

### Order of work

1. **The ghost** (#514): a playhead, cue only, trim only; `deck a ghost [on|off|<time>|±beats]`; its place on the wire
   (`mixing.decks[].ghost`) and a second line on the waveform. Listening to this decides whether the rest is worth it —
   b can already be started by ear with pfl.
2. **Sync to the ghost** (#531): while a deck has one, the other deck's sync and synced start follow the ghost rather
   than the deck, so b lands 1 on 1 against what the headphones hear. **Built**: the render step keeps time with the
   other deck's ghost **while the ghost plays** — a paused ghost is a place being lined up, not a beat to follow — and
   with the deck otherwise; a synced deck nudges onto the ghost's beat and an armed one starts on its 1.
3. **Rehearsal as a mixer state** (#532): b held out of the program so a fader pushed up in practice is silent in the
   room; the ghost a strip of its own, with a's EQ keys addressing it; leaving puts b back on its cue. **Built**,
   decided with the author 2026-12-05: **explicit** — `gr` or `:rehearse`, the badge `REHEARSE · b out` — and **refused
   while b is in the room** (playing, its fader up), since holding it out would cut it out of a mix. On, a's ghost comes
   in if it is not there, focused, its strip **set to a's** so it sounds as the room does; then the EQ keys turn the
   ghost's while it is focused. b is held at the summing stage — its cue and its meter as ever, the program and so the
   recorder hearing none of it. Off, b is back in the room **paused at its cue**.
4. **Keeping it** (#533): the ghost's place as a hot cue in one key, and a's beat line counting down to it. **Built**,
   decided with the author 2026-12-05: `gm` (`deck a ghost keep`) keeps the ghost's **cue point** — where it was lined
   up, not where it has played on to — as hot cue **`o`**, always, for "out"; every beat line of the deck says
   `out in 12.2` (bars and beats, whole beats counted) while `o` is ahead, or the time with no grid.

- **Key lock for the ghost** (#534): a stretcher of its own, made beside the deck's, used while the deck is key-locked
  and the ghost plays — read through its loop, restarted on a move or a change of key lock. **Measured** in the running
  engine on the silent device: the ghost's costs what the deck's does, **about 3.2% of a core** (0.60–0.65% without,
  3.75–3.80% with; the deck's own, 0.60% to 3.80%), and only while a ghost plays on a key-locked deck.

5. Later, and not promised (#535): the rehearsal's moves recorded into the performance log (§8 step 7) and played back
   live.

### What step 1 built (#514)

- **The render step mixes each deck, then each ghost**, into the scratch the deck has finished with: the buffer read at
  the ghost's own playhead with the deck's interpolator, at the speed the deck's plan has it at, under a declick of its
  own. It is added to the cue bus at the trim as it has glided to (`Mixer::ghost`), and to nothing else.
- **Placed through the handle**: `deck a ghost` in or out, `on`, `off`, a time, or signed steps as a jog takes them —
  beats with a grid, landing on the grid, seconds without. **Its own transport**, `play`, `pause`, `toggle` and `cue`,
  after the author found that a ghost which started as it came in could not be lined up first; it stops itself at the
  end of the track. Home is `ghost_home`: the last downbeat less 32 bars, a minute before the end with no grid, never
  before the top. A load takes it away; an empty deck refuses one.
- **On the wire as `mixing.decks[].ghost` and `ghost_playing`**, a position like `at`: news for landing somewhere or
  coming and going, not for moving on, and extrapolated at the deck's rate while it plays, whether the deck does or not.
- **On screen** as a pink line across the waveform, the playhead's own one-cell picture with a second line, and
  `ghost ⏸ 3:20` beside the clock. `<leader>a g` is its prefix: `g` in or out, and the deck's transport letters `x`,
  `c`, `z` and `v` for the ghost.
- **Measured** in the running player (`examples/what_speed_costs`, `deck-ghost` against `deck`, 30 s each, two runs):
  0.72–0.76% of a core for a deck, 0.96–1.02% with its ghost, so about 0.25% — what a plain deck's read costs.
- **Not yet** (#534): a key-locked deck's ghost is varispeed, so it moves its pitch with the speed; the stretcher is the
  deck's, and a second is a second of everything it costs.

### Not in it

**Listen mode.** The player streams (§1), so a ghost there needs a second decoder. Asking for one from listen mode hands
over to DJ mode first, which is one gesture and gapless.

**Cue preview** (`<leader>P`), which is the nearer name and a different thing: it plays the player from its cue point
while held and snaps back, out loud. A ghost is the deck the room is hearing, somewhere else, heard only by you.
