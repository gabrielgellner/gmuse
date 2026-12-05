# Loops: a stretch of a track, played again

**Status: built** (#574–#578, milestone _Loops_); §7 is what is left for later.

A loop is the DJ's most used tool after the fader: hold four bars of an intro while the other deck finds its way in,
stretch a breakdown, keep a groove going while you look for the next record. `decks.md` §1 reserves it as a deck feature
(`deck.loop`), `playback-programme.md` says why it is not a playback mode — **a loop is a time range inside a sounding
track, and repeat is an item in a list** — and visual mode (#537) was built waiting for it: deck navigation's N-11 says
acting on a selection is a loop over it first, and a ghost looping it second.

This is how a loop is made, what it does to the playhead, how it looks, and the order to build it in.

## 1. What a loop is

**L-1. A loop is a stretch of the track — an in and an out — and whether it is on.** While it is on, a playhead that
reaches the out goes on from the in, sample-accurate and in phase, for as long as the loop stays on. Off, the stretch is
remembered and the playhead passes through it; on again is a reloop.

**L-2. A loop belongs to a target** (deck-navigation N-3): a deck has one, and its ghost has one of its own. A loop made
while the ghost is focused is the ghost's, and **the ghost looping a passage in the headphones while the room hears the
deck is what rehearsing a mix asked for** — a passage played again until you have it — with no machinery of its own.
Since a motion on a playing deck goes to its ghost (E-1), a selection made on a playing deck is the ghost's, and so is
the loop made from it; to loop the playing deck itself, focus it first (`tab`), as you would to move it.

**L-3. In and out are on the grid, and a loop is a whole number of beats** — or, halved, a power-of-two fraction of one.
A loop whose length is whole beats wraps back onto the same phase it left, so a deck in sync stays in sync through every
lap, and a deck the other is synced to does not move under it. With no grid, a beat is a second and a bar four, as the
motions take them.

**L-4. A loop is the deck's until the next load**, as its hot cues are. Keeping loops with a track — saved loops, as a
hot cue is kept — is a later step (§7), and when it comes it is a fact written only when asked, as a phrase is
(`:phrase keep`, #538).

## 2. Making one

**L-5. `L` loops, counted in bars: `L` a bar, `4L` four.** The loop is the bar the target is in and the ones after it,
from that bar's downbeat. **Making a loop on a playing deck never moves the playhead**: the playhead is already inside
the stretch, so the music goes on until the out and comes round from the in. That is the CDJ's auto-loop and the
quantized one at once, and it is why the count is in bars from the bar you are in rather than beats from now — a loop
made "from now" starts off the grid.

**L-6. In visual mode, `L` loops the selection** and leaves visual mode. The selection is already on the grid (#537);
its ends are the loop's.

**L-7. `L` on a target that has a loop turns it off, or on again** — exit and reloop, one key, as the CDJ's one button.
A count always makes a new loop: `4L` while looping a bar is four bars from the bar you are in.

**L-8. Turned on away from its stretch**, a playing target goes there on the beat, as a motion does (N-1's playing
rule): from before the in, it plays into it and the loop takes it from there; from past the out, it goes to the in on
the next beat, keeping the phase. A paused one is put at the in.

## 3. Changing one

- **`<` and `>` halve and double the loop**, keeping its in: a bar, then two beats, a beat, half a beat, down to a
  thirty-second of a beat; up to sixty-four bars. A playhead past a halved loop's new out comes round at once, on the
  beat it is on — it wraps by the loop's new length, so it keeps the phase.
- **`(` and `)` move the loop back and on by its own length**, playhead and all: the next four bars looped, at the same
  place in them. vim's sentence motions, the stretch after this one.
- **A motion inside an active loop stays inside it**: `j` a bar on in a four-bar loop is a bar on, wrapped. A motion
  that leaves the stretch — a phrase on, `33G`, a hot cue — leaves the loop: it turns off, and the stretch is kept for a
  reloop. Leaving is the intent of a jump out; a loop that dragged the playhead back to it would fight the hand.

## 4. In the render step

**L-9. The wrap is a jump, made where the playhead reaches the out.** The render step already splits a stretch where a
motion waiting for its beat is made (#522) and renders the jump under its declick. A loop is the same split, with the
jump `in − out` and the frame computed from where the playhead will reach the out this stretch, so **no new mechanism
crosses into the callback** — two more frame positions to read, and one more place to split.

- **Read as one**: the in, the out and the on flag are posted as a jump is — values first, then a sequence bumped — so
  the render step never sees one loop's in with another's out.
- **Sample-accurate and in phase**: the playhead that would have been `out + d` is `in + d`. The declick is the jump's,
  a few milliseconds, which a loop on a transient needs and a loop on the grid usually lands on.
- **One wrap a stretch at most, except for a short loop**: a loop shorter than a stretch (a thirty-second of a beat is
  under 20 ms at 128) wraps more than once in one; the split repeats while the playhead is still past the out.
- **With a jump waiting for its beat** in the same stretch, the two are made in the order they fall.
- **Cost**: the playhead's position against two numbers per stretch. Measured as each step lands, against the §13 rule;
  nothing in it allocates, locks or loops without bound.

### What step 1 built (#574)

- **The loop is a seqlock on the deck** — in, out and on, the handle its one writer — read by the render step when it
  moves. A load clears it from the handle's side, and the render step reads it again as the track lands.
- **The wrap is not the jump's declick after all.** A jump drops to silence and fades in over 8 ms, which is right for a
  seek and wrong every lap: it would soften the downbeat a loop's in is usually on. The wrap is made in the per-frame
  loop instead — sample-accurate, as often as a stretch needs — and **the 3 ms after it are crossfaded** with what would
  have followed the out, read from the same buffer. Measured: a sine looped a third of a cycle out of phase moves no
  more from frame to frame than the sine does.
- **Key lock reads round the loop.** The stretcher reads ahead of the playhead, so its input is read _through_ the loop
  — past the out is from the in — and its feed comes round with the playhead: a click in a looped stretch is heard once
  a lap, a lap apart, within the 3 ms the key-lock tests allow.
- **Cost**: 0.60% of a core for the engine with one deck playing, 0.65% looping a second — within what a run varies by.
- **The ghost's loop is refused** while the ghost is focused, rather than given to the deck (#578, since built).

### What step 2 built (#575)

- **`L` is `deck focused loop`**, which is `toggle`: off and on again, and **a bar from here when there is no loop** —
  so a bare `L` always does something, and the engine, which knows whether there is one, decides which. **A count makes
  bars** (`4L` is `loop 4`), resolved in the engine from the downbeat of the bar the deck is in. **In visual mode `L`
  sends the selection's ends** and leaves visual mode. `:loop 4`, `:loop`, `:loop off` on the line.
- **Turned on away from its stretch** (L-8): a playing deck past the out goes back whole laps on its next beat, so it
  lands in the loop at the phase it had; before the in it plays into it; a paused deck is put at the in.
- On a playing deck `v` and the motions are the ghost's (E-1), so a loop made from a selection there is the ghost's —
  which #578 built.

### What step 3 built (#576)

- **A theme role, `loop`** — teal in the shipped Frappé theme, apart from every other line on a waveform (the waveform's
  blue, the ghost's pink, the cue's mauve, the hot cues' green).
- **The editor**: a loop that is on has its stretch's ground behind everything, at a quarter of the loop's colour, and
  its in and out as lines over the waveform; a loop kept off has only its lines, dim. The rows say
  `loop 0:40 – 0:48 · 4.00 bars`, or `loop off 0:40 – 0:48`, in the loop's colour while it is on.
- **The whole-track map** marks the loop's stretch in its colour over the lit page — at least a pixel, so a short loop
  on a long track still shows.
- **The in-time panel** draws a band along a looping deck's tick row, under its ticks, across the loop's stretch.
- **The badge** says `DJ a ⟳` while the focused deck's loop is on.
- **Not the text panels**: the in-time panel and the map in text draw no loop, and the mixer's strips do not.

### What step 4 built (#577)

- **`<` and `>`** are `loop half` and `loop double`, keeping the in: down to a thirty-second of a beat, up to sixty-four
  bars and the track's end. A playhead past a halved loop's new out is put back by whole new lengths at once, keeping
  its phase. **`(` and `)`** are `loop move -1` and `+1`, the playhead with the loop when it was inside it; `2)` is two.
- **A motion that leaves an active loop turns it off**, kept for a reloop — checked around every way a deck moves (a
  motion, an address, a hot cue, a jump back, a jog, a beatjump, a seek), by where the deck was before and where it is
  going after, so a new way to move a deck gets the rule without being told. **A beat or a bar wraps inside instead**,
  by whole laps.

### What step 5 built (#578)

- **A ghost has a loop of its own**: a second seqlock on the deck, read by the ghost's render as the deck's is by its
  own, through one shared wrap-and-seam (`looped`), so a ghost's seam is crossfaded as a deck's is.
  `mixing.decks[]. ghost_loop` says it.
- **Every loop operation has a target**, the deck or its ghost — making, turning on and off, halving, doubling, moving,
  going to it — so the ghost's is the same code against its own playhead, transport and loop; a ghost goes into its loop
  at once rather than on a beat, since it is in the headphones.
- **Its motions stay in it or leave it** as a deck's do. Taken away, the ghost takes its loop; a load clears both.
- **The editor, its rows, the map and the badge show the focused target's loop** — the ghost's while it is focused.

## 5. On the wire

`deck.loop` was sketched as `DeckLoop { deck, start: When, beats: u16 }`. Resolved against what has been built since:

```text
deck focused loop bars 4          L-5: four bars from the bar it is in
deck focused loop from 64.5 to 72.25   a selection's ends, in seconds (L-6)
deck focused loop toggle          L-7: off, or on again
deck focused loop on | off
deck focused loop half | double   §3
deck focused loop move +1 | -1    §3, by its own length
```

**Addressed as every deck verb is** (`focused`, `other`, `a`, `b`, D-4), and **resolved in the engine**, not the view:
"the bar it is in" is the engine's to say, because only it knows where the playhead is now (D-12). Seconds on the wire
for a selection, because the view holds the selection; the engine snaps them to its grid. `mixing.decks[].loop` says
`{ from, to, on }` and `ghost_loop` the ghost's, so every view draws the same loop.

## 6. What it looks like

- **The editor**: the loop's stretch shaded in its own colour behind the waveform — a different ground from visual
  mode's selection, so the two can be told apart when both are up — with its in and out as lines, brighter while it is
  on.
- **The rows**: `loop 33–36 · 4 bars`, or `loop off 33–36` when it is kept for a reloop; a fraction of a bar in beats,
  `loop 33.1 · ½ beat`.
- **The in-time panel and the overview**: the stretch marked, so a looping deck reads as one at a glance.
- **The badge**: `DJ a ⟳` while the focused target loops — taste, and the one place a glyph says it.

## 7. Later, and not this milestone

- **Saved loops**: a loop kept with its track, as a hot cue with a length — a fact written when asked, as `:phrase keep`
  is (#538).
- **Loop roll** (D-11's `SnapBack`): a loop that, let go, returns the playhead to where it would have been had it never
  looped. It wants a key held and released — kitty's keyboard protocol reports releases, and the view does not ask for
  them yet — so it is a step of its own.
- **A loop in the performance log**: `decks.md` §8 step 7. A loop is a pair of frames and a flag, which is what makes it
  replayable.

## 8. Order of work

1. **A deck's loop in the render step** (#574) — L-1, L-3, L-9: in, out and on, the wrap, `deck … loop from … to …`,
   `on`, `off`, `toggle`, and `mixing.decks[].loop`. Measured.
2. **Making one** (#575) — L-5 to L-8: `L` and `4L` from the bar the target is in, `L` in visual mode, reloop, and
   `loop bars` resolved in the engine.
3. **Drawing one** (#576) — §6: the editor, the rows, the in-time panel, the overview, the badge.
4. **Changing one** (#577) — §3: `<` `>` halve and double, `(` `)` move, and motions inside and out of an active loop.
5. **The ghost's loop** (#578) — L-2: a ghost loops on its own, in the cue, while the deck plays on.
