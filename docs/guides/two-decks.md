# Two decks

Beside the player are two **decks**, `a` and `b`. A deck holds one whole track in memory, so it can play it faster or
slower without a jump, and it plays alongside the player rather than instead of it: loading a deck never touches what
the player is doing. Everything is in one mix, and the mix is what you hear and what a recording gets.

## Listening, and mixing

gmuse is mostly a player, and the decks are for when you want to mix. So there are two **modes**: **listen**, the player
and its queue, which is how it starts; and **DJ**, the two decks. The status line says `DJ` while you are mixing, and in
listen mode nothing about decks is on screen.

    :dj          into DJ mode
    :listen      back to listening

**Going into DJ mode takes what is playing with it.** The track moves onto deck a at the same moment — same place, same
speed, same level and EQ — and the player stops underneath it, with no gap you can hear. So a mix starts from whatever
you were listening to.

**Going back to listening takes the mix's last track with it.** `:listen` hands the deck playing with its fader up — of
two, the one started last, which is where the mix was heading — back to the player, at its place and speed, with its
level and EQ; the queue goes on after it, and any other deck stops. The player loads the track first, then takes over in
one buffer, the deck fading out as it fades in. A deck holding a file the library was not asked about cannot start a
queue, and says so: pause it to leave.

**While mixing, `<leader>x` does nothing** but say which keys play the decks: one slip stopping both decks would be a
mix gone. The keyboard's play/pause key is the exception, kept on purpose — it is off to the side, and it is the one way
to silence the room at once: it pauses whatever decks are sounding, and pressed again brings back exactly those. Next,
previous, cue and seek have no player to move and say so, as does playing a track from the library — load it onto a deck
instead.

The mixer (`<leader>4`) follows the mode: the player's strip when listening, the two decks' when mixing.

## Loading a track

Put the cursor on a track in the library, then:

    <leader>a l      load it onto deck a
    <leader>b l      load it onto deck b
    <leader>a L      load it onto deck a even while deck a plays
    <leader>b L      the same, for deck b

**Loading a deck while listening starts a mix**: you go into DJ mode, the track you were listening to moves onto the
_other_ deck without a gap, and the one you picked lands on the deck you named. So `<leader>b l` on a track is "mix from
what is playing into this".

`<leader>a` is deck a and `<leader>b` deck b; press either and wait, and the keys under it are listed. The track arrives
**paused at its start**, and the status line says when it is there — a deck reads its whole track into memory first,
which for a long FLAC is a moment.

**A deck that is playing will not take a load.** A slip of the finger mid-mix cannot cut off what the room is hearing;
the capital `L` is the one that does it anyway. The same from the line is `:deck a load` and `:deck a load force`.

## Finding what mixes next

    <leader>fm       what mixes with the deck that is playing
    enter            load it onto the other deck

A picker over the tracks that would sit beside the playing deck: **within 6% of its tempo**, and **in its key or next to
it on the Camelot wheel** — the same key, its relative major or minor, or a fifth either way. The best come first: the
same key before its neighbours, and the nearest tempo first within each. Each row says the key it would be heard in, its
tempo, and how far the other deck's pitch would move to meet it.

**Keys are taken as they will sound.** A deck sped up without key lock is a deck transposed: 6% is a semitone. So the
playing deck's key is the one it is heard in at its speed, and a track's is the one it would be heard in once brought to
that tempo — unless the deck it is going onto has key lock on, when it stays in its own. Turning key lock on deck b
changes what the picker offers for deck b.

The deck to mix with is the one playing; with neither playing, the one with a track on it. With both playing there is
nowhere to load, and the picker says so rather than opening. Tracks without a key or a tempo in the library are left
out.

**Genre is one filter away**: the input is the same as every picker's, so `genre=house` narrows the list and `burial`
ranks it. A pick onto a deck that is playing is refused like any load.

## Seeing where you are

In the mixer (`<leader>4`) a loaded deck shows its whole track as a **waveform** under its clock — loud passages tall,
breakdowns thin — and a `▲` beneath it marks where the playhead is. In kitty or Ghostty it is drawn in pixels; in a
terminal without their graphics it is drawn in blocks. `GMUSE_GRAPHICS=0` asks for the blocks anywhere.

At the top of a deck's strip is **what is on it** — the title and artist, and its key, spelled and on the Camelot wheel
DJ software uses, `Am 8A`, so two keys that mix are one glance apart: the same number, or one either side.

Above the waveform is the deck's **beat**, when its track has a grid:

    130.6 bpm  ○ ○ ● ○  bar 17  sync

The tempo you are hearing — the grid's times the speed — then which beat of the bar it is on, and the bar. Two decks in
time step their dots together. A track with no grid says `no beat grid` there instead, and a deck waiting to start on
the other's beat shows `◌` and says so.

## Playing and cueing

    <leader>a x      play or pause deck a
    <leader>a c      deck a back to its cue, or set the cue
    <leader>b x      play or pause deck b
    <leader>b c      deck b back to its cue, or set the cue

`x` and `c` are the same letters the player's transport uses. **Cue does one of two things, and the deck decides
which:** playing, it goes back to the cue point and waits; paused, it makes where it is the new cue point. So a track
loads with its cue at the top, `c` while it plays is "back to the start and wait", and moving it to where the first beat
is and pressing `c` there marks that.

`:deck a play`, `:deck a pause`, `:deck a toggle`, `:deck a cue` and `:deck a seek 1:30` are the line's spellings.

## Hearing a deck before the room does

    <leader>a h      deck a in the headphones, or out
    <leader>b h      deck b in the headphones, or out

This is **pre-listen**: the deck is sent to the cue as well as the mix, taken before its fader, so a deck with its fader
all the way down is in your headphones and not in the room. Where the cue goes is the routing, `:set routing` — it
offers three:

- **combined**, the default: the cue over the same output as the mix, blended by `:set cue_mix=…` — 0 is the mix only,
  100 the cue only. This is cueing on a laptop, and the room hears it too.
- **split**: the mix in your left ear and the cue in your right, both in mono — headphones on one stereo output.
- **separate**: the mix on outputs 1–2 and the cue on 3–4 of a four-output interface. On a device with fewer it plays as
  combined until there are four.

The routing and the cue mix are in view 5 with the other settings.

## Deck mode: the keys move the focused deck

**Transport mode while mixing is deck mode**: `:mode transport`, and the bare letters move the focused deck — `x` plays
it, `j` moves it a bar, `33G` to bar 33 — while view 4 shows it up close.
[Moving through a track](moving-through-a-track.md) covers it all: the focus, the motions, bars by number, the jumplist
and the editor.

## Rehearsing a mix: the ghost

**A ghost is the deck the room is hearing, somewhere else, in your headphones only** — a second playhead on the same
track, so the mix out of a track can be practised against the next one before the moment comes. `<leader>a g g` brings
one in, paused near the end; `<leader>a g` holds its own transport. [Rehearsing a mix](rehearsing-a-mix.md) is the whole
of it.

## Matching speed

`<leader>4` is the mixer: while mixing, the two decks side by side, mirrored so their meters and faders meet in the
middle, each with its controls, and the mix's meter down the right. `l` and `h` move between strips and `j` down one; on
a deck's **speed**:

    =        a tenth of a percent faster
    -        a tenth of a percent slower
    +        a percent faster
    _        a percent slower
    x        back to as recorded

Speed is vinyl's, up to sixteen percent either way: pitch goes with it, as a turntable's does, and it changes smoothly
from where it is rather than jumping. `:deck b speed +1.5` sets it outright.

## Key lock

A deck's speed moves its pitch, as a record's does: +6% is a semitone higher, which is far enough to put two tracks in
compatible keys out of key with each other. **Key lock** keeps the pitch where it is while the speed moves:

    :deck a keylock          on, or off again
    :deck b keylock on

It is the `key lock` field on each deck's strip in the mixer too. It belongs to the deck, so it stays as set when the
next track loads. A key-locked deck costs about one percent of a core while it plays; off, it costs nothing. Very large
speed changes are where a stretcher shows itself — the pitch fader's ±16% is well inside what it does cleanly.

**It goes with the track between the player and a deck.** Starting a mix gives the deck the player's key lock
(`:keylock` on the player), and `:listen` gives the player the deck's, so a track handed back at +4% stays at its own
pitch.

## Keeping in time

    <leader>a s      deck a on deck b's beat, or free
    <leader>b s      deck b on deck a's beat, or free

**Sync and key lock are on to start with.** A track loaded onto a deck beside one with a grid comes in synced to it
(`sync_on_load`, in view 5's sound settings, turns that off), and both decks start with key lock on, so a speed change
does not move the key. The first track onto an empty pair is synced too, waiting at its own speed, and the second
follows it — loaded first, it is the one the mix is set to. Starting a mix from the player keeps the deck's key lock
unless the player was playing off its own speed, when the player's goes with it. Either is a field on the deck to turn
off, and Cmd-h or Cmd-l on any on/off or list field steps it — round from the last value to the first — without `K`'s
picker.

**Sync** sets a deck's speed so its tempo is the other deck's — at half or double where that is the one in reach, so a
70 can follow a 140 — and, while both play, keeps its beats on the other's. A small slip is pulled in by a nudge of the
speed too small to hear; a large one, which is what starting a synced deck or syncing mid-track finds, is a jump to the
beat.

**A synced deck started while the other plays waits for the other's beat at the same place in the bar**, and starts on
it to the sample: cued on its 1 it comes in on the other's 1, cued on its 3 on the other's 3. So the way to bring a
track in is: set its cue on its 1, sync it, and press play; it comes in 1 on 1, waiting up to a bar for it. At half or
double the other's tempo a bar of one is not a bar of the other, and it comes in on the next beat. Pressing `x` again
while it waits — or pausing, or cue — cancels the start rather than starting it.

**1 on 1 is a setting, on to start with**: `sync_bars` in the settings view, or `:toggle sync_bars`. Off, a synced start
comes in on the other's next beat, wherever that is in the bar — for a track you mean to bring in off the one.

It needs both tracks' **beat grids**, which `gmuse-tools beats` measures and `gmuse shelf apply` records — a track
without one is refused, and the status line says which. It is also refused where the tempos are too far apart for the
pitch fader at half, as is or double. Some rules it keeps:

- **Sync stays on through a mix.** A track loaded beside a synced deck is synced too, so sync deck b once and the next
  track onto a follows b, the one after that onto b follows a, and so on — no press per track.
- **The deck the room is hearing leads.** With both decks synced, the one playing leads; of two playing, the one that
  started first, so the track coming in is the one that moves; of none, the one that played last.
- **A synced deck playing alone keeps its speed.** It is what the room hears, so a stopped deck's tempo — a new track
  loaded onto it — does not move it.
- **A hand on its speed takes it off sync.** So does a track with no grid, or one too far from the other's tempo — said
  by the deck's `sync` going off, and the next load beside a synced deck turns it on again.

Sync is also a field in each deck's strip in the mixer, and `:deck b sync`, `:deck b sync on` and `:deck b sync off` on
the line.

## Seeing two decks in time

While mixing, the top of the mixer is **in time**: both decks' waveforms close up, scrolling past a fixed line in the
middle — the `╋` — with each one's beats ticked from its grid, `│` for a beat and `┃` for a bar. Deck a is above the
middle and deck b below it, so their two tick rows meet. Both are drawn in the room's time, so a deck playing faster is
drawn tighter, and **two decks in time have their ticks one above the other**: a slip is a gap between them that can be
seen before it is heard. Three seconds either side of now; a track with no grid has no ticks. The waveform moves a whole
column at a time, so its peaks keep their height as they go by; the ticks are placed from the playhead itself, so the
picture can sit up to a column off its own ticks while the two decks' ticks stay exact against each other. **A beat on
the playhead takes the middle line's place**, in its colour: `┃` when a deck is on a 1, `│` on another beat, `╋` between
them — so a deck cued on the 1 says so, and while playing the line flashes with each beat.

**In a terminal that draws images it is drawn in pixels** (#525, #526): each deck's waveform at the cell's own pixels,
deck a's standing on its tick row and deck b's hanging from its own, the two tick rows meeting in the middle — a beat a
short tick, a bar a long one, the phrase's first bar in the playing colour and a line through the waveform. The centre
line is the playhead's, white, and holds still: the picture steps a column at a time under it, so it may be up to half a
column off the line — the same half for both decks. **Both decks scroll on one clock**, so the picture and the ticks are
the same picture and a beat heard together on both decks sits in the same pixel: a slip is a step between the two tick
rows, as fine as a few milliseconds. Text stays where there are no images.

**While a deck's ghost plays, its row is the ghost's** — the ghost's place, its loop — with the centre line pink, the
ghost's colour. It is what the other deck's sync follows in a rehearsal ([Rehearsing a mix](rehearsing-a-mix.md)), so
the panel lines up what is being lined up: the ghost in your headphones against the incoming deck.

## Moving through a track, and hot cues

A deck's first field in the mixer is its **position** — the waveform's own row. On it, the keys that turn a value move
the playhead: `=` and `-` a beat on and back, `+` and `_` a bar, by its grid (a second and ten seconds on a track with
no grid); `i` types a time to go to, `1:30`; `dd` goes back to the top. **The steps land on the grid**: from between two
beats, `=` goes to the next beat rather than a beat further on, and `+` to the next 1 — so jogging is how a deck is cued
on the downbeat. A beatjump (below) is the other kind, and keeps the phase it had, which is what a playing deck in sync
wants. The ruler under the waveform lights while it is the field you are on.

    m a      a hot cue called a, at the playhead, on the deck under the cursor
    ' a      that deck back to its hot cue a

**Hot cues are vim's marks**: `m` and a letter sets one, `'` and the letter goes there — a seek, so a synced deck lands
back on the beat by itself. They show as their letters on the ruler, under where they are, and they belong to the track:
loading another clears them. On the line, `:deck a mark a`, `:deck a recall a` and `:deck b jog -4`.

**A deck can go before its top** — up to ten seconds of silence ahead of the first frame, with the grid carried on back
into it. Jog or jump back past the start and the time reads `-0:02`; started there, the deck plays silence until it
reaches the music. That is the lead-in DJ software gives you: a track whose music opens on its first beat can still be
started a beat or a bar early and come in on the other deck's downbeat, and a hot cue can be set in the lead-in like
anywhere else.

## Jumping by beats

These and the position field are the ways from normal mode; deck mode's motions —
[Moving through a track](moving-through-a-track.md) — do the same with bare keys and counts.

    <leader>a z      deck a a bar back
    <leader>a v      deck a a bar on
    <leader>b z      the same, for deck b
    <leader>b v
    <leader>a [      deck a a beat back
    <leader>a ]      deck a a beat on
    <leader>b [      the same, for deck b
    <leader>b ]

**A track on the beat with its 1 elsewhere moves by a beat**: if the kicks match but its 1 falls on the other's 2,
`<leader>b [` moves it back one and the 1s meet. Sync keeps beats rather than bars, so it holds the deck wherever the
nudge leaves it — and a synced start already comes in 1 on 1, so this is for a track started some other way.

A **beatjump** moves the playhead by whole beats of the track's grid — four is a bar — so a synced deck is still on the
beat after it. `:deck a jump -8` and `:deck a jump +16` take any number, a fraction included. It needs the track's beat
grid, as sync does.

## Each deck's channel

A deck's strip in the mixer is a DJ mixer's channel, top to bottom:

- **trim** — the gain before everything else, ±12 dB with 0 in the middle. **A load sets it from the track's
  ReplayGain**, so a quiet master and a loud one meet at the same level with both faders up; a track with no ReplayGain
  starts at 0 dB. Move it from there by ear and by the meter. `:deck a trim -3.5`.
- **high, mid, low** — the isolator, as the player's, and turned like a DJ mixer's knob: **the middle is flat**, the
  right half boosts up to +6 dB, and the left half cuts — gently at first, then quickly — to −26 dB and, fully left, the
  kill. **The field reads where the knob is, −100 to 100**: −100 the kill, 0 flat, 100 the top. `=` and `-` turn it one,
  `+` and `_` ten, and `i` types where to put it in the same numbers — `i -100`, or `i -` for all the way down. Killing
  the incoming track's bass is the most-used move in a mix. On the line, `:deck b eq low kill`, `:deck b eq low -40%` (a
  knob position) or `:deck b eq low -6` (dB), and `:deck b eq flat`.
- **filter** — one knob, low-pass below zero and high-pass above. `:deck a sweep -40`.
- **fader** — **all the way up is 0 dB**: the channel at its trimmed level, never louder. Push it to the top to have the
  track at its level; trim is what changes the level. `=` and `-` move it five percent, or `:deck a fader 80`.

**Each band has a kill switch**, as a DJ mixer's does: pressed, the band goes out; pressed again, it comes back to where
its knob was. `dd` on a band kills it too, and the kill switch brings it back the same way; `x` is always flat.

    ~                the band under the cursor, out or back
    <leader>a 1      deck a's highs, out or back
    <leader>a 2      deck a's mids
    <leader>a 3      deck a's lows
    <leader>b 1      deck b's highs
    <leader>b 2      deck b's mids
    <leader>b 3      deck b's lows

The numbers go down the strip as the bands do, so `<leader>b 3` is the bass of the track coming in, without moving to
it. On the line it is `:deck b kill low`, and `:kill low` for the player's.

The cue hears the channel after its trim and EQ and before its fader, as a DJ mixer's does.

**A knob linked between the decks moves both**: one deck's turned up takes the other deck's down by the same amount of
the knob's travel. Linking moves nothing, so the two go on from wherever they stand, and a move stops where either knob
reaches the end of its travel.

That makes a bass swap one knob. Kill deck b's lows with deck a's flat, link the lows, and turn b's up: when b's lows
reach flat, a's reach the kill, and turning further moves neither. Linked faders are a crossfader.

    L                link the knob under the cursor between the decks, or unlink it
    <leader> l       the same
    :link low        link the lows; also mid, high, filter and fader
    :link low off    unlink the lows
    :link off        unlink every knob

A linked knob has `⇅` after its name on both strips. The kill switch is one deck's and is never carried to the other;
`dd` and `x` set the knob, and the other deck's moves with it. While a deck rehearses against its ghost, the deck held
out is linked with the ghost's strip, so practising a swap never moves what the room hears.

## Recording the mix

    :record
    :record stop

A recording is the mix and only the mix. The cue is never in it, and neither is a deck with its fader down — so a laptop
can cue over its own speakers and still record clean. It is a 32-bit WAV in `~/Music/gmuse`, named for the moment it
started.

## A MIDI controller

    :midi            what controller is connected, and what each knob does

**A Midi Fighter Twister drives the mixer as soon as it is plugged in**, with nothing to set up — once it runs DJ
TechTools' open-source firmware 20260824, whose native mode lets gmuse draw every knob. Deck a is the left half, deck b
the right, mirrored:

|       | col 1      | col 2    | col 3    | col 4      |
| ----- | ---------- | -------- | -------- | ---------- |
| row 1 | a fader    | a high   | b high   | b fader    |
| row 2 | a trim     | a mid    | b mid    | b trim     |
| row 3 | a tempo    | a low    | b low    | b tempo    |
| row 4 | a position | a filter | b filter | b position |

Pushed, a fader puts its deck in the headphones, a band is killed and brought back, a trim goes to 0 dB and a filter to
centre. Held while turned, a tempo or a position moves finely. A position knob on a playing deck moves its ghost. Turned
fast a knob goes further, and a knob with a centre sticks there for a moment, so 0 dB is easy to land on. The rings show
what the decks hold, so a change from the keyboard moves the knob too.

**The left side's middle button is deck mode** — loops, the ghost, phrases, bars, hot cues and the runway — and its top
button is the mixer again. In deck mode the knobs are dimmed, lighting up for a loop or a ghost. The bottom row's middle
knobs are each deck's runway: a click is a phrase more or less before its out, made on the next phrase, the ring is the
phrases left, and a push lands the deck on the other's next phrase.

**Any knob can be rebound** in `config.toml`, numbered 1 to 16 left to right and top to bottom:

```toml
[midi.mixer]
1 = "a fader"
[midi.deck]
5 = "a ghost"
```

The jobs are `fader`, `trim`, `high`, `mid`, `low`, `filter`, `tempo`, `position`, `loop`, `loop move`, `ghost`,
`phrase`, `bar` and `hot cues`, each after `a` or `b`. The colours are the theme's `deck_a` and `deck_b`.

## From a shell

    gmuse ctl deck.load '{"deck":"a","recording":"…"}'
    gmuse ctl deck a play
    gmuse ctl deck b fader 70

Anything the line can say, `gmuse ctl` can, so a deck can be driven from a script or a controller as well as the keys.
