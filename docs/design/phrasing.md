# Mixing in phrases

**Status: built** (#621–#625), but for §7's sections, which have their own design in `sections.md` (#626). Seeing how
much room a mix has, and fitting a transition into it without counting: where each deck is in its phrases, how far it is
to the things that matter, where a moment on one deck lands on the other, and moves that keep two phrase grids lined up.
Built on the beat grid (`decks.md` §3), phrases as paragraphs (`deck-navigation.md` N-10), the ghost and rehearsal
(`decks.md` §10), loops (`loops.md`) and the synced start (#445, #509).

## 1. What a mix of this kind is

Dance music is built in phrases — eight bars by default, a deck's own length when told otherwise (N-10) — and its
changes land on a phrase's 1. A mix that keeps the two tracks' phrase starts together sounds deliberate; one that does
not, by even a bar, sounds like an accident. The common ways of doing it are all ways of **lining up two phrase grids**:

- **Outro over intro.** The incoming track's intro plays under the outgoing's outro, the incoming started so its first
  beat lands on a phrase start of the outgoing, the bass swapped on a later one. What decides it is how many phrases the
  outgoing has left against how long the incoming's intro is.
- **The drop on a boundary.** Work back from a target: the incoming's drop should hit as the outgoing reaches its next
  phrase, so the incoming starts that many bars before.
- **Into a breakdown.** The incoming comes in under the outgoing's breakdown; the outgoing goes at the breakdown's end,
  which is a phrase boundary.
- **A mismatch fixed on the fly.** Too little runway: loop the outgoing's last phrase to buy time. Too much: jump a
  phrase. Either has to be whole phrases, or the grids part.

The work in all of them is counting — how far each deck is from its next boundary, its out, its drop — and turning the
difference into _start it now_, _loop one more_, _jump one_. **This document is that counting, done by gmuse and shown,
and those moves made in whole phrases.**

## 2. The rules

**PH-1. A distance is phrases and bars, counted on the grid.** `2 ph 3 bars`, never seconds, because the mix is made in
phrases; a bar is the grid's four beats from its first downbeat, a phrase the deck's own length (N-10). A deck with no
grid shows seconds and says so, as the beat line does now: a count that pretends is worse than none.

**PH-2. Two decks are compared on the music, not the clock.** A moment on one deck lands on the other where the other
will be when it is reached — through each deck's rate, so a synced pair and a pair a percent apart are both answered
right, and the ghost while it plays stands in for its deck, as sync's leader already does (`decks.md`, #531).

**PH-3. Landing is scheduled, not timed by hand.** "Start this deck so its drop lands on the other's next phrase" is the
synced start (#445) with a different target: the render step waits, sample-accurate, for the moment that puts the chosen
place on the chosen boundary. Never a key pressed at the right moment.

**PH-4. A fix is whole phrases, on a boundary.** Lengthening the runway loops whole phrases and shortening it jumps
whole phrases, each made on the next phrase boundary of the deck it is made on, so the two grids stay together. Anything
else is a loop or a jump as `loops.md` and `deck-navigation.md` already have them.

**PH-5. A section is a hint, never a decision** (later, §7). Where a breakdown is can be measured from a track's level,
and is kept as an analysis fact with its analyser, as a grid is — shown as a suggestion, never acted on by itself.

## 3. Where a deck is

On each deck — the beat line saying where it is, the time line beside it saying how far — and in the editor's rows,
which have the width for both on one line:

    120.0 bpm  ○ ○ ○ ●  bar 88/96  sync
               ▮▮▮▯▯▯▯▯  phrase 11  → out 1 ph 2 bars
    ghost ⏸ 3:12  +2 ph · → end 3 ph

**The phrase under the beat**, its eight pips under the beat's four (the author's, 2026-12-05): one meter at two scales,
wanted at once. A strip has more height than width, so each says its piece on a row of its own rather than one line cut
at its end.

- **`bar 88/96`** — the bar the beat line already counts, over the track's last: bars left without subtracting.
- **The phrase as pips** — its number, and a pip a bar filling as it goes, so _two bars left in this phrase_ is a
  glance. The length is the deck's (N-10); past eight bars it is a count, `11/16`, because sixteen pips do not fit a
  strip's beat line at an ordinary width.
- **`→ out`** — the distance (PH-1) to the deck's mix-out mark `o` (`gm`, #535), or to the track's end while it has
  none, as `→ end`. It replaces `out in 12.2`, saying the same in the unit the mix is made in.

## 4. Where a moment lands

**While a ghost is moved, it says where it is against the playhead, and how much room it has:**

    ghost ⏸ +2 ph · → end 3 ph

And on the other deck — the incoming one, being cued against the outgoing — **where its ghost would land** if the deck
were started now with sync (PH-2):

    lands at a bar 96 · its phrase 12 · on the 1 ✓
    lands at a bar 94 · 2 bars before its phrase

Scrubbing the incoming's ghost to its drop, this says at once whether the drop would hit the outgoing's boundary, and by
how much it would miss. **Runway against runway** is the same arithmetic put as a plan:

    out 3 ph · intro 2 ph   → start 1 ph later, or loop 1 ph

## 5. Moves that keep the grids together

- **Land it** (PH-3). `:deck b land [mark]` — and a key, and a push on the Twister — starts deck b so that its cue, or
  the named hot cue, lands on the other deck's next phrase boundary. Mark the drop `m d`, cue the deck anywhere before
  it, and `land d`: the counting back is the engine's. Refused, with a reason, when the other deck is not playing or
  either has no grid; armed and visible while it waits, as a synced start is.
- **A phrase more, a phrase less** (PH-4). `:deck a runway +1` loops the deck's current phrase for one pass round and
  lets it go — the runway one phrase longer; `runway -1` jumps a phrase on the next boundary. On the Twister's deck
  mode, a **runway knob**: a click a phrase, its ring the runway left.
- **Rehearse the landing.** In a rehearsal (`decks.md` §10) the ghost plays against the held deck; `land` on the ghost
  lands it on the held deck's boundary, so a drop-on-boundary is heard in the headphones before it is made.

## 6. Seeing it

- **Phrase bands.** The strip's and the editor's waveforms shade every other phrase, so a track reads as blocks to be
  counted, at the deck's phrase length.
- **Both grids on one timeline.** The in-time panel (#571) draws the other deck's phrase boundaries over this deck's
  waveform, through the two rates, so a boundary a bar off is seen.
- **The runway.** From the playhead to the out, tinted, its length written in phrases; the ghost's room the same.

## 7. Later: sections found, not marked

A breakdown shows in a track's level as whole phrases where the low end falls away, and the overview the engine keeps
already holds that level a second at a time. A pass could find them and keep each as an analysis fact — a section, its
bars, the analyser that said so — to be shown as a hint ("breakdown, bars 65–80") wherever a mark is. Never a cue point
by itself (PH-5): a wrong one presented as fact is worse than none. Its own design is `sections.md`.

## 8. Order of work

1. **Where a deck is** (§3): `bar n/last`, the phrase as pips, `→ out` and `→ end`, and the ghost's distance and room
   (§4's first line). Text on lines that exist.
2. **Where a moment lands** (§4): the landing readout for a ghost against the other deck, and runway against runway.
3. **Land it** (§5; built, #623): `gl` and `:deck b land [mark]` — the target worked out from the published mixing and
   handed to the render step with the deck armed, which starts it on that beat, or a phrase on if it has passed; the
   deck synced to do it. The Twister's push is the runway knob's (#624).
4. **A phrase more, a phrase less** (§5; built, #624): `:deck a runway +1` a phrase back and `-1` a phrase on, each
   posted as a motion (#522) to wait for the deck's next phrase boundary rather than its bar — so `+1` is the phrase it
   is in heard once more, which is the loop for one pass the proposal named, without a loop to let go of. The Twister's
   runway knob in deck mode's bottom row, where tempo was.
5. **Seeing it** (§6; built, #625): every other phrase shaded behind the strip's waveform, the editor's map, and the
   editor's page once it is zoomed past a phrase — a page of one phrase would be all band or none, flipping at every
   turn. The runway washed in the marks' colour from the playhead's cell to `o`, on the strip and the map; from the cell
   rather than the pixel, so the picture is sent once a column, not every frame. **Both grids on the in-time panel was
   already true**: since #571 the two decks' tiles put a beat heard together in one column, and each deck's phrase tick
   runs the height of its tick row where the two rows meet, so phrases together read as one line and a bar apart as two.
   Drawing the other's lines into a deck's tiles would tie each deck's cached tiles to the other's drift, for nothing
   new. The ghost's room is the `ghost_line`'s text (#621), not a wash: two washes on one strip would not say which is
   which. Text terminals have none of it.
6. **Later** (§7): sections found as hints — designed in `sections.md`, not built.

## 9. Phrase starts: where the count restarts (#635)

**Measured on a track before it was designed.** &ME's _After Dark_ has a grid whose downbeat is right — the low end
drops out on a bar's 1 every time — and whose phrases were heard a bar and four bars off. Its two breakdowns end with
the drop on grid bars 196 and 212: bars 4 + 8k. The music's phrases start on bars 4, 12, 20…; the count from the first
downbeat put them on 1, 9, 17…, five bars late. `:phrase` said how long a phrase is and nothing could say where one
starts.

**PH-6. A phrase start restarts the count; nothing else moves.** As a warp marker anchors a beat, a phrase start anchors
a phrase's 1 — but the grid, the tempo and the audio are untouched. The first is implicit, at the grid's first downbeat,
and never stored. Each start restarts the count from its bar, so the phrase before it is whatever is left: the short
phrase between normal ones — a three-bar lead-in, a four-bar break before a drop. A single offset would fix the first of
those and nothing after it.

- **On a bar's 1, always**: a start is put on the downbeat nearest it. Phrases are whole bars; `bar_phase` places the
  downbeat.
- **Bar numbers never reset; phrase numbers climb.** The short phrase has its own number and as many pips as it has
  bars.
- **Counted in one place** (`gmuse_ids::phrasing`), for the engine and the views, so the meter, the strip's lines and
  bands, the editor's pages, the in-time panel's ticks, a landing's text, `land`'s target, `runway`'s jump and a paused
  `{ }` cannot disagree. A distance (`→ out 2 ph 3 bars`) is still a length, phrases of the deck's length and bars, not
  a count of boundaries crossed.
- **The engine is handed the beat.** A runway's jump waits for a beat the control side works out through the starts
  (`jump_at`), rather than for a multiple of the phrase from the first downbeat, which only the render step could know.
- **`:phrase start`** puts one on the bar under the ghost while the deck has one, else under the playhead; on a bar that
  has one, it takes it away. **`:phrase keep`** keeps them with the length, as `RecordingPhraseStartsAsserted` — the
  whole list, the latest replacing it, a person's outranking an analyser's.
- **Of the recording, not the encoding**, though a place is a file's: a start goes on the nearest downbeat of whichever
  file's grid it is read against, so two files of one recording that start up to half a bar apart count the same
  phrases, and a deck knows its recording where it would need asking which file.
- **Later, proposed by the sections pass** (`sections.md`) from where the low end changes — the measurement that found
  _After Dark_'s — as an analyser's claim beneath a person's.

**Where the 1 is** (#638). Phrase starts are counted in bars, and a bar is only as right as the grid's 1. _After Dark_'s
was a beat late — the low end comes back one beat before the grid's bar line, on the drop — so its pips lit the 1 on the
fourth circle and `gs` on the heard 1 went into the bar before. `g1` (`:downbeat`) makes the beat nearest the ghost or
the playhead a 1: only `bar_phase` moves, never the tempo or the beats, and everything counted in bars moves with it. It
is the person's whenever pressed — on the analyser's own 1 too — and `:phrase keep` keeps it as
`RecordingDownbeatAsserted`, per recording, outranking the analyser. `gs` takes the nearest bar line rather than the bar
it is in, so a start pressed on a 1 while listening lands on it.

**Measured across the library** (2026-12-05), by where the low end comes back after four beats away — a drop, which
lands on a 1 — against each gridded file's bar: of 1,150, 468 put the drops on the grid's 1, 127 a beat or two off it
(60 on the grid's 4, a beat late as _After Dark_ is; 47 on its 3; 20 on its 2), and the rest had too few drops or no
majority. The misses lean on the analyser's choice of phase: files it gave phase 2 land half a bar off as often as not,
pointing back at phase 0. A report, not a fix — the downbeat placement in `beats.py` is where a better pass would look.

## 10. Open

- **Which boundary does `land` aim for** — the other deck's next phrase, or the one after its out? The next is simpler
  and what a hand does; the out is what an outro-over-intro wants. Proposed: next, with `land d o` for "on its out".
- **A count from the out or to it.** `→ out 1 ph 2 bars` counts down; some read better as "phrase 11 of 12". Proposed:
  down, since the question is how long is left.
