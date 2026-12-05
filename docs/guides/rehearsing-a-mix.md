# Rehearsing a mix

**The mix out of a track happens once, near its end, and by then it is too late to practise it.** A ghost lets you
practise it early: while the room hears deck a carry on, your headphones hear deck a somewhere else — at the outro,
where you will mix out — and you can bring the next track in against it as many times as it takes, before the moment
arrives.

Nothing of a ghost reaches the room or a recording. It is a second playhead on the deck's own track, sent to the cue and
nowhere else.

## Before you start

**You need to hear the cue apart from the room.** A ghost is on the cue, so where the cue goes decides who hears it —
`:set routing`, from [Two decks](two-decks.md):

- **split** — the mix in your left ear and the cue in your right, on one pair of headphones. The setup for practising on
  a laptop.
- **separate** — the mix on outputs 1–2 and the cue on 3–4 of a four-output interface, for speakers and headphones.
- **combined**, the default — the cue blended into the same output as the mix. Fine at home on your own; anyone else
  listening hears the rehearsal too.

**Deck a is playing to the room, and the next track is loaded on deck b**, fader down and pfl on (`<leader>b h`), so b
is in your headphones and not the room. That is the ordinary way of cueing a track, and nothing about it changes.

## The keys

    <leader>a g g    deck a's ghost, in or out
    <leader>a g x    deck a's ghost, pause or play
    <leader>a g c    deck a's ghost back to its cue, or set it
    <leader>a g z    deck a's ghost a bar back
    <leader>a g v    deck a's ghost a bar on
    <leader>b g g    the same, for deck b
    <leader>b g x
    <leader>b g c
    <leader>b g z
    <leader>b g v

**They are the deck's own transport letters, behind `g`**: `x` plays, `c` cues, `z` and `v` move a bar. Wait after
`<leader>a g` and the panel lists them.

## A rehearsal, step by step

**In deck mode it is shorter**: `gh` brings the focused deck's ghost in with the focus on it, and then the deck's own
keys are the ghost's — `x` plays it, `c` cues it, `j` `k` `{` `}` move it, `tab` goes back to the deck. The steps below
use the `<leader>a g` keys, which work from any view.

1. **`<leader>a g g` brings the ghost in.** It arrives **paused**, 32 bars before the end of the track's beat grid —
   where an outro usually starts — or a minute before the end if the track has no grid. A pink line on deck a's waveform
   shows where it is, and the deck's clock reads `▶ 2:14 / 6:30  ghost ⏸ 5:12`: the room at 2:14, the ghost at 5:12.
2. **Line it up.** `<leader>a g z` and `v` move it a bar at a time, onto the grid's downbeats. The place you leave it is
   its **cue point**: a paused ghost takes its cue with it as it moves.
3. **Cue deck b** where you want it to come in — on its first downbeat, usually — with b's own `<leader>b c`.
4. **`<leader>a g x` plays the ghost**, and you hear deck a's outro in your headphones while the room still hears deck a
   at 2:14. Start deck b against it (`<leader>b x`) — with b synced it waits for the ghost's 1 and keeps its beat — and
   listen for where the phrases meet. b's EQ is yours to practise with: b is on pfl with its fader down, so only you
   hear it. Its fader is not — see below.
5. **`<leader>a g c` takes the ghost back to its cue and pauses it.** Put b back on its cue too (`<leader>b c`, which
   returns a playing deck to its cue and pauses it), and go again.
6. **When you have it, `<leader>a g g` takes the ghost away**, and the real moment comes round with the practice behind
   it.

**`c` on a paused ghost marks where it is**, which is the other way to move the cue point: play the ghost to the place
you want, pause it with `x`, press `c`. From then on `c` comes back there.

## Rehearsing, with the other deck out of the room

    gr               rehearse against the focused deck's ghost — and gr again to stop

**`gr` (or `:rehearse`) makes it a rehearsal.** Deck b is **held out of the room**: its fader, its EQ and its filter
move as ever and you hear them on the cue, but the room — and a recording, which takes only what the room hears — hears
none of it. So the whole transition can be practised, fader and all. The badge says `REHEARSE · b out`.

- **The ghost comes in if it is not there**, focused, and **its EQ and filter start as deck a's** — it sounds as the
  room does — and then are its own: focused on the ghost, the EQ keys turn the ghost's, so a bass swap is practised on
  both sides while deck a's stays as the room has it.
- **It is refused while b is in the room** — playing with its fader up — since holding it out would cut it out of a mix.
  Pause b or bring its fader down first.
- **`gr` again ends it: b goes back to the room at its cue, paused**, ready for the real moment, its fader where you
  practised it.

## Keeping it

    gm               the ghost's place, kept as deck a's hot cue o — mix out here

**`gm` keeps what you rehearsed.** The ghost's cue point — where you lined it up — becomes deck a's hot cue `o`, and
from then on **deck a's beat line counts down to it**: `out in 12.3`, twelve bars and three beats until the real
playhead gets there (a time, on a track with no grid). `'o` goes there; `gm` again moves it. Deck b's entry is its own
cue, already set.

## Going round one passage

**The ghost loops on its own.** With it focused, `L` loops the bar it is in and `4L` four; in visual mode, `v` and a few
bars then `L` loop what you selected. It goes round in your headphones, its loop teal in the editor with `⟳` on the
badge, while deck a plays on in the room — so a transition can be tried again and again until it is right. `<` and `>`
halve and double the loop, `(` and `)` move it on through the track, and `L` again lets the ghost play on. A ghost taken
away takes its loop with it.

## What it does and does not do

- **It plays at deck a's speed**, whether deck a is playing or paused — the room and your headphones are separate. It
  stops by itself at the end of the track.
- **It has deck a's trim, and EQ and filter of its own.** Deck a's are what the room hears; turning a's low down to
  practise a bass swap would take the bass out of the room. The ghost's start flat, or as deck a's when you rehearse.
- **Deck b's channel is the real one until you rehearse.** Without `gr` its fader puts it in the room — keep it down and
  hear b on pfl; with `gr` it is out of the room, fader and all.
- **The in-time panel shows the ghost while it plays**, in deck a's row with a pink centre line, so b's ticks are seen
  against the ghost's as they are heard.
- **Sync follows the ghost while it plays.** A synced deck b keeps the ghost's beat, not deck a's, and an armed b starts
  on the ghost's 1 — so b comes in 1 on 1 against what you hear. Pause the ghost and b follows deck a again.
- **On a key-locked deck the ghost keeps its pitch too**, through a stretcher of its own — which costs what the deck's
  does, about 3% of a core while the ghost plays.
- **Loading a track onto the deck takes its ghost away**, as it takes the hot cues.

## From the line

    :deck a ghost              in or out
    :deck a ghost on           in, if it is not
    :deck a ghost off          away
    :deck a ghost 5:20         there, in if it was not
    :deck a ghost +8           on eight beats (seconds on a track with no grid)
    :deck a ghost play         and pause, toggle, cue — its transport

`gmuse ctl 'deck a ghost toggle'` does the same from a shell.
