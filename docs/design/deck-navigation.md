# Moving through a track: a deck's motions

**Status: built** (#516–#524; §8 lists the steps). Since, every motion is one `Jump { to, when }` and any of them can
wait for the next beat, bar or phrase (#226).

A deck can already be moved: the mixer's position field jogs it, `<leader>a z` and `v` jump it a bar, `m` and `'` set
and recall hot cues. Each of those was added for its own reason, and together they are three key sets for one job,
behind a two-key prefix, with no counts. This is the design that replaces them with one vocabulary: **vim's motions,
with bars as lines and beats as columns**, acting on one focused deck.

It is the deck half of [`transport-keymap-spec.md`](transport-keymap-spec.md), which already decided the shape (D-3's
target deck, D-4's `Other`, D-5's focus as engine state, D-15's mode-gated letters, D-18's counts) and was never built
for decks: `<leader>a` and `<leader>b` (#439) were built instead, as a stopgap the spec's model "can sit on top of".
This document is the part that model left open — which motions, in what unit, and what a motion means on a deck that is
playing. [`tree-navigation-design.md`](tree-navigation-design.md) is the same exercise for the library tree, and its
rule holds here: **where an edge case is unclear, do what vim does.**

## 1. A track is a buffer: bars are lines, beats are columns

A track with a beat grid is a document of bars, and vim's motions map onto it with almost nothing left over:

| vim               | the buffer          | a deck                                    |
| ----------------- | ------------------- | ----------------------------------------- |
| `h` `l`           | a column            | **a beat**                                |
| `j` `k`           | a line              | **a bar**, `j` later as a line is lower   |
| `{` `}`           | a paragraph         | **a phrase**, eight bars by default       |
| `0` `$`           | the line's ends     | **the bar's downbeat, and its last beat** |
| `gg` `G`, `{n}G`  | first, last, line n | **bar 1, the last bar, bar n**            |
| `m{a-z}` `'{a-z}` | marks               | **hot cues** — built (#467)               |
| `]'` `['`         | next, previous mark | **the next and previous hot cue**         |
| `''`, `C-o`       | the jumplist        | **back to before a jump**, and older ones |
| a count           | repeats the motion  | `4j` is four bars, `3}` three phrases     |

**Bar 1 is the grid's first downbeat**, not the top of the file: the bar numbers are the ones the beat line already
shows (#450), so `33G` goes to the bar the screen calls 33. Before it is bar 0 and below, which is the lead-in (#475).

**A track with no grid has no bars**, and its motions fall back to time as the jog already does: a beat is a second, a
bar four, a phrase thirty-two. The fallback is honest about being one — the status line says `no grid` where the bar
number would be — rather than pretending a second is a beat.

**N-10. A phrase is eight bars, and each deck's own** (decided with the author, 2026-12-03). Eight is the common case in
the music this is for, and the default — a constant for now; a setting for the default itself is #538's, with the
picker. But a track that phrases in sixteens is heard to, and **`:phrase 16` sets the focused deck's phrase length**
there and then, until the next load brings the default back. The beat line says it when it is not the default. A picker
of the common lengths, and a track's length kept in the library so it comes back next time, are #538.

**`[[` and `]]` are kept for sections**: an intro, a drop, a breakdown, once something can say where they are. That is
structure analysis, which §1 of the brief has decided in and nothing yet measures; the keys wait for it rather than
being spent on something nearer.

## 2. One key, and the deck's state says which meaning

There are two ways to move a deck by a beat, and the codebase has both (#445, #467): a **jog** lands on the grid — from
between two beats, `=` goes to the next beat — and a **beatjump** moves by exactly a beat and keeps the phase it had.
They are different because they are for different moments:

- **A paused deck is being cued.** Cueing wants grid positions: the 1 of a bar, a phrase's start. A beatjump from a
  playhead a hair off the beat stays a hair off it.
- **A playing deck is being heard.** Moving it by anything but whole beats from where it is puts it off the beat, which
  the room hears, and which sync then jumps back.

**N-1. A motion on a paused deck lands on the grid; on a playing deck it keeps the phase.** One key set, and the meaning
the moment wants. Derivation: the two existing key sets each exist for one of these moments, and each is wrong in the
other — so the deck's run state, which the engine holds, decides, and the sender never does (D-8's reason).

**N-2. On a playing deck a motion waits for the beat** (D-11's `When`, resolved RT-side per D-12): a beat or a bar at
the next beat, a phrase or more at the next bar. Until scheduled jumps exist (§8, step 7) it is immediate, and keeps the
phase, which is already musically right; waiting is what makes it land _on_ the beat as well as in phase.

## 3. Focus: which deck the keys move

**N-3. Focus is engine state** (D-5), on the wire with the mixing, so every view and `gmuse ctl` agree on what `j`
moves. It names a **target**: deck a, deck b, or a deck's ghost while it has one ([`decks.md`](decks.md) §10).

**N-4. `Tab` moves focus to the next target**, in the order a, a's ghost, b, b's ghost, skipping a ghost that is not
there. Focus on a ghost that is taken away falls back to its deck.

**N-5. A ghost is a target, so its keys are the deck's.** Focused on a's ghost, `x` plays the ghost, `c` cues it, `j`
moves it a bar — every motion and the transport row, with nothing of its own. **In deck mode `gh` brings the focused
deck's ghost in, focused, or takes it away** (#521): deck mode is a keymap of its own and reaches no `<leader>`, so it
needed its own way to a ghost, and a ghost brought in is one you mean to move. **`<leader>a g` keeps its keys** — `g`,
`x`, `c`, `z`, `v` — as the one-shot form from any view, the way `<leader>a` is a deck's (decided 2026-12-04).

**N-6. `o` is the other deck, once** (D-4's `Other`): `o x` starts the deck that is not focused and leaves focus where
it was. The register-prefix pattern the spec names, on a key vim spends on something this mode has no use for. _Taste:_
`o` is a guess at a mnemonic, and the author's choice for now (2026-12-03); the derivation is only that it must be a
one-shot prefix and not a mode.

**N-11. In deck mode `v` is visual mode, and in listen mode it stays next** (decided with the author, 2026-12-03). D-7's
table gave deck mode's `v` the transport row's "on", a beatjump forward — but deck mode has `j` for a bar on, so that
meaning was spelled twice, and `v` is what a vim hand reaches for to select. So `v` anchors a selection at the playhead,
motions extend it, snapped to the grid, and `escape` drops it (#537). Acting on a selection waits for loops: a loop over
the region first, a ghost looping it second. `z` kept "a bar back" until the deck editor (#545) made it vim's view
prefix in deck mode — `zi`, `zo`, `zO`, `zv` — where `k` is a bar back already.

**N-7. Focus is drawn** (D-16): `◆` on the focused strip's title — `deck a ◆`, `deck a ◆ ghost` — and the DJ badge
naming the target, `DJ a`, so a key never moves a deck you did not mean. _Built in #516, revised from_ "the focused
strip's border lit": the mixer's lit border is already its cursor, and two meanings for one border is the ambiguity this
rule exists to prevent. Deck mode's label (#517) names it too.

**N-12. A motion on a playing deck goes to its ghost** (decided with the author, 2026-12-03;
[`deck-editor.md`](deck-editor.md) E-1, #546). Focused on a deck the room is hearing, a motion moves the focus to its
ghost — one brought in at the playhead if there is none — and moves that. `tab` back to the deck makes a move of the
playing deck deliberate. `x` and `c` stay the deck's.

## 4. Where the keys live

**N-8. Deck mode is transport mode while mixing.** Transport mode's letters are the player's today: `h` and `l` seek ten
seconds, `j` and `k` are the volume. In DJ mode the player is silent (decks.md §1), so those meanings have nothing to
act on, and transport mode's keys become the focused target's: a `Context::Deck`, active in transport mode while the
engine's mode is DJ, falling through to nothing as transport does (D-15). Listen mode's bindings are untouched.

The keymap, in deck mode:

```
Motions                         (a count repeats any of them)
  h / l          a beat back / on
  k / j          a bar back / on
  { / }          a phrase back / on
  0 / $          the bar's downbeat / its last beat
  gg / G         bar 1 / the last bar;  {n}G  bar n
  ]' / ['        next / previous hot cue
  '' , C-o       back to before the last jump; older jumps

Transport row                   (as D-7's table, for the focused target)
  z              a bar back — the row's own spelling of k
  x              pause or play
  c              cue

Visual                          (N-11)
  v              select from the playhead; motions extend it; escape drops it

Phrase                          (N-10)
  :phrase 16     this deck phrases in sixteens, until the next load

Marks
  m{a-z}         set a hot cue at the playhead
  '{a-z}         go to it

Focus
  Tab            the next target
  o              the other deck, for the next key
```

**A picker of phrase lengths** (#538, the first half): the phrase is a field of the deck now, `phrase`, on each strip
with the others, choosing from 4, 8, 16 and 32 bars, and `K` in deck mode opens its picker on the focused deck — `K`
being "choose" on a field. A length the picker does not offer (`:phrase 12`) still reads as the deck's, a number.

**A track's phrase kept in the library** (#538, the second half) — **built, kept only when asked**. `:phrase 16` and the
picker set the deck until the next load, as before; **`:phrase keep` writes the focused deck's phrase as its
recording's**, and `:phrase 16 keep` sets and keeps in one. The fact is
`Fact::RecordingPhraseAsserted { recording, bars, basis }`, named and folded as `RecordingTempoAsserted` is (#138):
every basis kept, the highest answering, the latest within a basis. `:phrase keep` says it at `Source::Manual`, through
the librarian like any write. A load carries it in `Known` beside the grid and the trim — from the engine's `deck.load`
and from the player's handover alike — so the deck starts at the track's phrase rather than eight; an analyser that
measures structure could propose one later at `inferred`. **Decided with the author, 2026-12-04: explicit, not every
pick**, because a length set to try something is not a fact about the track, and a pick that wrote would turn every
experiment into one. No key is bound to it; `:bind` gives it one.

**Visual mode** (#537, N-11): `v` anchors a selection at the focused target's place, and the motions — moving the target
as they always do, so on a playing deck its ghost — extend it; it is shaded behind the editor's waveform, said in its
rows with its length in bars, and the badge reads `VISUAL a`. `escape` drops it before it leaves deck mode, as vim's
does. It is the view's for now: nothing acts on a selection until loops (`deck.loop`, decks.md §1) do, and then the
engine will want it.

**The other deck, once** (#523, N-6): `o` makes the next deck verb `deck other …`, resolved by the engine as the deck
not focused — deck b from a or from a's ghost — and the deck itself, a motion on it playing being its own. The focus
does not move. Any key but `o`, or `m` and `'` waiting for their letter, spends it. **O-1 answered**: the badge says
`DECK b once` while it waits, since a key going somewhere the badge does not name is what D-16 forbids.

**Motions on the beat** (#522, N-2): a playing deck with a grid no longer seeks for a motion. The handle posts the jump
— whole beats, so it keeps the phase — with its boundary, the next beat for a beat or a bar and the next bar for a
phrase or an address, and the render step makes it on that frame, splitting its stretch there as a synced start does,
under the seek's declick. A second motion before the beat adds to the first. A paused deck, a ghost, and a track with no
grid still move at once; a load drops a jump still waiting.

**Hot cues as motions, and the jumplist** (#520): `]'` and `['` go by time to the next and previous hot cue; a jump — a
phrase, `gg`, `G`, `{n}G`, `'a`, `]'`, `['` — is remembered before it is made, on its target's own list in the engine,
kept by the buffer's id so a load starts it again. `''` returns to the last and swaps it for where it was, so `''`
toggles; `C-o` walks back. `m a` straight after a motion now marks where the motion put the deck, a pending seek
counted, as the motions read it.

**Bar addresses** (#519): `0 $ gg G`, and a count on `G` or `gg` is that bar — one `go` operation resolved by the
engine, on the downbeat paused and in phase playing, and to the ghost on a playing deck as a motion is. (`z` became the
editor's view prefix in #545, below.)

**Built so far** (#516, #517, #518): the focus, `tab`, and deck mode's transport row and marks — `x` and `space`, `c`,
`z`, `m`, `'` — on the focused target, the badge reading `DECK a`; the motions `h l k j { }` with counts, one `move`
operation each (a count multiplies the steps rather than repeating the key), and `:phrase n` per deck. `z` is `k`'s
spelling now, a bar back on the grid, where #517 had it as a four-beat jump. **On a ghost the row is the ghost's**: `x`
its own transport, `c` its cue, `z` its place, while the channel's knobs (fader, EQ, pfl) stay the deck's. A focused
verb crosses the wire as `deck focused …` and is resolved by the engine. A ghost moved twice faster than a callback
lands where both moves put it: the handle moves on from where the last move is going, not from where the render step has
got to.

**The mixer's position field keeps its keys** (`=`, `-`, `+`, `_`, #467): it is a field like the others, turned by the
keys every field turns by. Deck mode is the fast path; the field is the one that is always there.

**`<leader>a` and `<leader>b` stay** as the way to reach a deck from any view without entering a mode — the stopgap
becomes the one-shot form, the way `:deck a …` is the line's.

## 5. The jumplist

**N-9. A jump is a motion of a phrase or more, a bar address, or a mark** — `{`, `}`, `gg`, `G`, `{n}G`, `'a`, `]'` — as
vim counts `{` and `G` and marks as jumps and `j` and `w` as not. Before each, the target's position is pushed onto its
jumplist; `''` returns to the last, `C-o` walks back through older ones. Fifty entries, as vim's default.

**`C-i` is not bound, because to a terminal it is `Tab`.** They are one byte unless the kitty keyboard protocol's
_disambiguate_ flag is pushed, and gmuse pushes only `REPORT_EVENT_TYPES` (spec §8) — the other flags change how every
key is encoded. `Tab` is focus (N-4), which is pressed far more often than vim's forward jump; O-5 is whether the
forward walk earns a key of its own.

**It belongs to the target and lives in the engine**, beside its hot cues (#467), for N-3's reason: a jumplist a view
keeps is one another view cannot walk. A load clears it, as it clears the marks.

## 6. On the wire

Two deck operations, resolved by the engine against the grid (D-12) and the run state (N-1):

- **`move`** — a unit (beat, bar, phrase) and a signed count.
- **`go`** — an address: a bar number, the bar's downbeat or last beat, bar 1, the last bar, a mark, the next or
  previous mark, or a step through the jumplist.

Both take a target — `a`, `b`, a ghost, `focused`, `other` (O-8: `DeckSel` goes in) — so a motion typed in deck mode and
one sent by `gmuse ctl 'deck focused move bar +4'` are the same instruction. The count is parsed by the keymap (D-18)
and lands in the operation's count, never as text.

The exact line grammar is the implementation's to settle; what this fixes is that **a motion is data with a unit**, not
a verb per key, so a MIDI encoder's tick, a key and a typed line all reach the same two operations.

## 7. Open questions

- **O-1. Decided: eight bars, a setting, and `:phrase n` per deck** (N-10). A picker and a per-recording length are
  #538.
- **O-2. Does `$` earn its place?** The bar's last beat is where a fill sits, but a one-beat motion from the next
  downbeat (`j` then `h`) reaches it too. Kept for vim's sake until it proves useless.
- **O-3. Decided: `v` is visual mode in deck mode, next in listen mode** (N-11, #537).
- **O-4. `n` and `N`** are left for search — the next drop, the next quiet bar — once there is something to search by.
- **O-5. A key for the jumplist forward.** `C-i` is `Tab` (§5). `g C-o`, or nothing until someone misses it.

## 8. Order of work

Milestone _Deck navigation_. Each step is useful on its own, as decks.md §8's are:

1. **Focus in the engine** (#516; N-3, N-4, N-7): a focused target on the mixing, `Tab`, and the border and label that
   show it.
2. **Deck mode** (#517; N-8): `Context::Deck`, and the transport row and marks addressing the focused target.
3. **Motions with counts** (#518; §1, N-1, N-10): `h l j k { }`, a grid or time, paused on the grid and playing in
   phase; `:phrase n`.
4. **Bar addresses** (#519; §1): `0 $ gg G {n}G`, bar 1 at the grid's first downbeat.
5. **Hot cues as motions, and the jumplist** (#520; §5): `]'` `['`, `''`, `C-o`.
6. **The ghost as a target** (#521; N-5): the ghost's keys become the deck's.
7. **Motions on the beat** (#522; N-2): a playing deck's motion scheduled for the next beat or bar.
8. **The other deck, once** (#523; N-6): `o`.
9. **A guide** (#524), _Moving through a track_, once 1–5 are there to teach.
10. **Visual mode** (#537; N-11): `v` selects by motions, ready for loops.
11. **Phrase lengths remembered** (#538; N-10): a picker of common lengths, and a track's length kept in the library.
