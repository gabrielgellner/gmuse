# Moving through a track

**A track on a deck is a document you move through as vim moves through a buffer.** Its beats are columns, its bars are
lines and its phrases are paragraphs, so the motions your hands already know move a deck: `l` a beat on, `j` a bar on,
`}` a phrase on, `33G` to bar 33, `''` back to where you were. This guide is those motions, and the mode that gives them
to you.

They need a **beat grid** — the track's measured tempo and first downbeat — to know where its beats and bars are. On a
track with no grid a beat is a second and a bar four, and the editor says `no beat grid`.

## Deck mode

    <leader>i        deck mode, while mixing — the focused deck's editor; the badge says DECK a
    escape           back to normal mode
    tab              the focus to the next deck or ghost
    <leader><Tab>    the same, from normal mode
    o                the next key to the other deck, once — o x starts it
    gh               the focused deck's ghost in — focused — or away
    gr               rehearse against it: the other deck out of the room, or back
    gm               keep the ghost's lined-up place as hot cue o, mix out
    gl               land it: start the deck so its cue meets the other deck's next phrase

**Transport mode while mixing is deck mode.** Listening, transport mode's letters are the player's; mixing, the player
is silent, so the same letters move **the focused deck** — bare, without `<leader>a` in front — and view 4 shows that
deck up close, in place of the strips. The badge names it: `DECK a`.

**One deck has the focus.** It shows on the badge and as `◆` on its strip's title — `deck a ◆ ghost` when it is a's
ghost — and `tab` moves it: a, a's ghost, b, b's ghost, skipping a ghost that is not there. The engine holds it, so
every view and `gmuse ctl` agree on which deck a key will move.

**`o` is the other deck, for one key.** Focused on deck a, `o x` starts deck b and the focus stays on a — the next `x`
is a's again. While `o` waits for its key the badge says `DECK b once`. Any other key spends it.

**`gh` brings the focused deck's ghost in**, paused, with the focus on it, or takes it away — a second playhead on the
same track heard only in your headphones ([Rehearsing a mix](rehearsing-a-mix.md)). **Focused on a ghost, the keys are
the ghost's**: `x` plays it, `c` cues it, the motions move it. A fader or an EQ stays the deck's.

    x                the focused deck: pause or play
    space            the same
    c                its cue

**`gl` lands the focused deck** on the other one: it starts it, synced, on the beat that puts its cue on the other
deck's next phrase — waiting as a synced start waits, and the strip says `landing on the other's phrase`. To land a
moment further in, a drop say, mark it and name it: `:deck b land d` starts deck b so its hot cue `d` meets that phrase,
which is what the ghost's `lands on` line shows before you do it. Refused, saying why, when the other deck is not
playing, a deck has no grid, or the mark is before the cue.

**The runway, a phrase at a time.** `:deck a runway +1` plays the phrase deck a is in once more — it goes back a phrase
at the next phrase boundary — so its out is a phrase further off; `:deck a runway -1` skips the next phrase. Both wait
for the boundary, so the phrases stay where the other deck's are, and two before it add up. On the Twister it is the
runway knob in deck mode.

## A track is a buffer

    h / l            a beat back / on
    k / j            a bar back / on — a bar is a line, so later is lower
    { / }            a phrase back / on, eight bars unless told otherwise
    4j, 16h, 2}      a count moves that many

A count goes in front, as in vim — `4j` is four bars on, one move rather than four.

**Paused, a motion lands on the grid.** From between two beats `l` goes to the next beat, `j` to the next 1, `}` to the
next phrase's first bar — counting phrases from the grid's first downbeat. That is how a deck is cued: a few motions and
it is waiting on the 1 you want.

**Playing, it keeps the phase, and waits for the beat** — on a playing deck you have chosen; otherwise the motion goes
to its ghost (below), which moves at once. A bar on is exactly a bar on from wherever the playhead is, so a deck in sync
stays in it — and it is made on the next beat (a beat or a bar) or the next 1 (a phrase), so the jump lands on the music
rather than wherever the key was pressed. Two before the beat add up: `j j` is two bars on one beat.

## Bars by number

    0                its bar's downbeat
    $                its bar's last beat
    gg               bar 1 — the grid's first downbeat
    G                the last bar
    33G, 33gg        bar 33

**The bars have the numbers the beat line counts**: bar 1 is the grid's first downbeat, and before it is the lead-in,
bar 0 and below. `33G` goes to bar 33's 1 — a line number, in vim's terms. Paused it lands on the downbeat; playing it
keeps the phase and waits for the next 1.

## Hot cues and jumps

    m a              a hot cue called a, at the deck's playhead
    ' a              back to its hot cue a
    ` a              to hot cue a on the next bar, so a playing deck lands in time
    ]'               the next hot cue
    ['               the hot cue before
    :delmarks d      take hot cue d away — or a-d for several, or delmarks! for all but o
    ''               back to before the last jump, and '' again to return
    C-o              an older jump

**Hot cues are vim's marks**: `m` and a letter sets one, `'` and the letter goes there, `]'` and `['` go to the next and
previous by time. They show on the waveform and belong to the deck's track — focused on its ghost, `m a` still marks the
deck's own playhead — and loading another track clears them, unless they were kept: `:phrase keep` writes the deck's hot
cues into the library with its phrase, and the track comes back with them on every load after. `:delmarks` takes them
away as vim's does: `:delmarks d`, `:delmarks a-c x`, or `:delmarks!` for every one but `o`, the mix out that `→ out`
and a landing count to.

**A hot cue now, or on the bar.** `'a` goes there at once. `` `a `` waits for the next bar's downbeat and is there on
it, so a cue fired on a playing deck lands in time; paused, or on a track with no grid, it goes at once, since there is
no bar to wait for. Any motion on the `:` line takes the same: `:deck a recall b next bar`,
`:deck a go bar 33 next phrase`, `:deck a jump -8 now`.

**Jumps are remembered**, as vim's jumplist remembers them. A phrase, a bar by number, a hot cue — each notes where the
deck was before it. `''` goes back there, and `''` again comes back, so you can flick between the outro you are cueing
and where you were; `C-o` walks further back. A beat or a bar's motion is not a jump, nor `0` or `$`. Each deck and each
ghost keeps its own list, and loading a track starts it again.

## Selecting a stretch

    v                a selection from here; the motions extend it
    escape           drop it — a second escape leaves deck mode

**`v` is vim's visual mode**: it marks where the focused deck is, and as the motions move it the stretch between is the
selection — shaded in the editor, its start, end and length in bars in the rows under it, the badge reading `VISUAL a`.
`escape` drops it and stays in deck mode. `L` loops it (below).

## Loops

    L                a loop of the bar you are in — or, looping, off; off, on again
    4L               a loop of four bars, from the bar you are in
    :loop off        the loop off, kept for `L` to bring back
    <                the loop half as long
    >                the loop twice as long
    (                the loop back by its own length, the deck with it
    )                the loop on by its own length

**`L` loops from the bar you are in**, counted in bars as the motions are: `L` a bar, `4L` four, each from the downbeat
of the bar the deck is in. On a playing deck **nothing moves when you make one** — the playhead is already inside it, so
the music goes on to the loop's end and comes round to its start, on the beat, for as long as the loop is on. `L` again
turns it off and the deck plays on through; `L` once more is a reloop. **In visual mode `L` loops the selection.**

**`<` and `>` halve and double it**, keeping its start — a thirty-second of a beat to sixty-four bars; a deck past a
halved loop's new end comes round at once. **`(` and `)` move it** back and on by its own length, the deck with it: the
next four bars looped, at the same place in them. **A beat or a bar's motion inside a loop stays inside it**, wrapping
round; a bigger move — a phrase, a bar by number, a hot cue — leaves the loop, which turns off and is kept for `L`.

A loop turned on from past its end goes back to it on the next beat, keeping the phase; from before its start the deck
plays into it. A paused deck is put at the start. A loop is the deck's until the next load.

**A ghost loops on its own.** Focused on a ghost, `L`, `<`, `>`, `(`, `)` are its loop's, and a playing deck's motions
are its ghost's — so on a playing deck `v`, a few bars, `L` loops that passage **in your headphones** while the room
hears the deck play on ([Rehearsing a mix](rehearsing-a-mix.md)). To loop the playing deck itself, focus it (`tab`).

## On a playing deck, the ghost moves

**A motion on a playing deck goes to its ghost.** Moving what the room hears is more often a slip than not, so `j` on a
playing deck brings in its ghost — paused, at the playhead — moves that a bar, and puts the focus on it: you are working
ahead in your headphones while the room carries on.

**To move a playing deck itself, choose it**: `tab` round to it, or `:focus a`, and its motions are its own until the
focus moves. `o` then a motion moves the other deck itself, too — naming it is the choice. `x` and `c` are always the
deck's.

## Phrases

    :phrase 16       this deck phrases in sixteens, until the next load
    K                pick it: 4, 8, 16 or 32 bars
    gs               a phrase starts at this bar — or, on a bar that has one, no longer does
    g1               this beat is the 1: the beat pips and bars count from it
    :phrase keep     keep this deck's phrase, its 1 and its hot cues as its track's, for every load after

A phrase is eight bars. When a track is heard phrasing in sixteens, `:phrase 16` says so for the focused deck, the beat
line shows `phrase 16`, and `{` and `}` move by it until another track is loaded. `:phrase` alone puts eight back.

**A phrase is the deck's until you keep it.** `:phrase keep` writes the focused deck's phrase into the library as its
track's, and every later load of that track starts there; `:phrase 16 keep` sets it and keeps it at once. Picking a
length to try something writes nothing, so trying never changes what the library says.

**Phrases count from the first downbeat, unless you say where one starts.** A track with a three-bar lead-in, or a
four-bar break before its drop, puts every phrase after it in the wrong place. `:phrase start` on the bar where the
music starts a phrase — `gs`, or `:phrase start` — restarts the count there: the phrase before it is as short as it is —
three bars, three pips — and the count goes on in eights from the start. The bar under the ghost if the deck has one,
else under the playhead; on a bar that has a start, it takes it away. The first bar always starts a phrase. The meter,
the bands, `{ }`, `land` and `runway` all count through them, and `:phrase keep` keeps them with the length.

**When the 1 is in the wrong place.** The beat analyser finds the beats well and the bar's 1 less well: a track whose
pips light the 1 you hear on the fourth circle has its bars a beat late. `g1` — or `:downbeat` — on the beat you hear as
the 1 makes it one: the bars, their numbers, the phrases and a synced start's 1 on 1 all move with it, and the tempo and
the beats stay as they were. `:phrase keep` keeps it with the phrase. `gs` puts a start on the nearest bar line, so
pressed on a 1 while listening it lands on that 1.

## The editor

    zi               the editor zoomed in by two
    zo               zoomed out by two
    zO               the whole track
    zv               a phrase across
    zz               scroll under a fixed centre, or turn pages again

**In deck mode view 4 is the focused deck up close**: its waveform large, the grid drawn into it — bars as lines, beats
as ticks, phrases stronger — the playhead white, the ghost pink, the cue and the hot cues as lines, bar numbers above,
the whole track under it with the page lit, and rows that say where the deck is.

**It turns a page at a time**: the view holds still and the line walks across it, turning at the edge. `zz` makes it
scroll under a fixed centre line instead, and `zz` again turns pages. **A page is a phrase**; `zi` and `zo` halve and
double it, as far in as a second, out to the whole track with `zO`. `zv` is a phrase again.

## From the line

Every key here is a command, so `gmuse ctl` and a script can do the same:

    :deck focused move bar +4      the motions: beat, bar or phrase, and steps
    :deck focused go bar 33        and go start, end, first, last, next-mark, prev-mark
    :deck focused back             '' — and older for C-o
    :deck other toggle             any deck verb, for the other deck
    :deck a move phrase -1         or a deck by name
    :focus b                       or :focus a ghost, or :focus for the next
    :zoom in                       and out, whole, phrase; :follow scroll or page

## In normal mode

Without deck mode, a deck still moves: the mixer's **position** field turns with `=` `-` `+` `_` as every field does,
landing on the grid, and `m` and `'` set and recall hot cues on the deck the cursor is on; `<leader>a z` and `v` jump a
bar, `[` and `]` a beat. [Two decks](two-decks.md) has those. Deck mode is the fast path; the field is the one that is
always there.
