# Moving around

**`<leader>` and a number goes straight to a view.** A bare digit is still a count — `3j` is three rows down — which is
why the number waits behind the leader.

    <leader>1          the library
    <leader>2          the library, flat
    <leader>3          playlists
    <leader>4          the mixer
    <leader>5          the settings
    <leader>6          pick a group
    <leader>7          the guide
    <leader>8          info
    <leader><leader>   the views, each with its key beside it

They also step like nvim tabs. `gt` and `gT` step; `3gt` jumps straight to view 3; `g<Tab>` returns to the one you were
on before.

`]b` and `[b` step as well, if brackets are what your hands reach for — the same shape as `]]` and `[z`, on the prefix
those already live on. **The count is the one difference between the two spellings**: `3gt` is view 3, while `3]b` is
three views along from here. Both of those are vim, which is why neither is wrong and why it is worth knowing which you
are typing.

    1 library    3 playlist   4 mixer   5 settings   7 guide   8 info

Two of them hold rows, the mixer and the settings hold fields, the guide holds prose, and `8` is what the library says
about one thing. `2` and `6` still work — by any spelling, `<leader>2`, `2gt` or `:view 2` — and are **not views**:

    2   the library, drawn flat — the same rows, ungrouped
    6   the picker over your saved views and collections

That is the difference the numbers used to hide. `2` was never a different set from `1`, only a different drawing, so it
is `:view levels flat` — see [the library tree](the-library-tree.md). And `6` was a list you scrolled; it is a fuzzy
picker now, the same one `<leader>fg` opens.

The queue used to be `4`. It is a window you open beside what you are doing now — `gq`, below — and `4` is the mixer.

## The queue, without leaving where you are

`gq` opens the programme in a window along the bottom, and closes it again. The list you were on stays where it is and
**keeps the keys**, so you can dig through the library and watch what you are collecting at the same time.

    gq       open or close it
    ]q       down a row in the programme
    [q       up a row
    ^w w     put the keys in it, to reorder or remove

`]q` and `[q` reach into it from whatever you are looking at, and they **move a cursor — they do not play anything**.
Next and previous track are `v` and `z`, in the transport row, and they stay that whether it is open or shut. A few
seconds into a track, `z` goes back to its start first, and a second press goes back a track.
`set prev_restarts_after=0` makes it always go back a track.

It is as tall as the programme needs, up to twelve rows and never more than half the body. **It is an ordinary window**,
which is why `^w w` works and why `dd` and `p` do there what they do everywhere else once the keys are in it. There is
no separate queue view: this is the only place the programme is drawn.

## Two panes

`g<Tab>` moves _between_ two lists. A split shows both — for digging in one while collecting into the other.

    ^w v     side by side
    ^w s     one above the other
    ^w w     move the focus
    ^w o     back to one pane

The second window starts on wherever you were before, which is what `g<Tab>` would have taken you to — so `g<Tab>` then
`^wv` puts the two lists you have been going between on screen together.

Keys go to the **focused** window, and only that one is highlighted. `^w w` moves the keys; the windows stay where they
are. Splitting the same view twice is not offered: two windows on one list is what `g<Tab>` already gives you, and the
cursors are shared per list rather than per window, so both halves would move together.

**The panel follows the cursor.** `<leader>K` puts the info panel beside the list and takes it away again — the keys
stay in the list, and moving the cursor changes what the panel is about. You do not press anything to update it. `K`
while it is already open asks about the row you are on rather than taking the window the list is in.

It is view `8`'s panel with the same rows, arranged beside the list. So `^w w` into it and `^o` still walks back the way
you came.

Moving the cursor is a _new_ question, so it replaces where you had navigated to: if you followed links into the panel
and then moved in the list, `^o` has nothing to go back to. Nothing follows anything while the panel is off screen.

**Each window groups the tree its own way.** `:view 1` on one side and `:view 2` on the other gives you the albums to
open on one half and the flat track list on the other, of the same library.

Two windows grouped _differently_ — by artist on one side and genre on the other — is **refused**, and says so. There is
one tree between them, so the second grouping would have been taken and quietly ignored; `^w o` first if that is the one
you want.

Within any of them the motions are vim's. `j` and `k` move, and take a count — `3j` goes down three. `gg` and `G` go to
the top and bottom, and `12G` goes to row 12. The arrow keys — `up`, `down`, `left`, `right` — and `home`, `end`,
`pageup` and `pagedown` do what you would expect, for the times your hands are not on the home row.

    ^d      half a screen down, recentred
    ^u      half a screen up, recentred
    ^f      a screen down
    ^b      a screen up

`^d` and `^u` are the pair to learn. Half a screen is the distance at which you can still see where you came from, and
they recentre afterwards, so the cursor stays pinned mid-screen and the text slides past it rather than the cursor
drifting to an edge and staying there. `^f` and `^b` keep two rows of the old screen as an anchor, exactly as vim does.

All four measure the pane you are actually in, so they move further on a tall terminal and less in a split view. They
work in the guides too, where the whole right-hand pane scrolls.

`/` searches forwards and `?` backwards; `n` and `N` repeat.

`gp` goes to whatever is playing, opening any folds that were hiding it. A track listed under two artists has two lines:
`gp` lands on the nearer, and `gp` again goes to the other.

## Moving by structure

`j` and `k` count rows. These move by what the list is made of, which is usually what you meant.

    }            next row at this level
    {            previous one
    ]]           next artist
    [[           previous artist
    ][           end of this artist, then the next one's
    []           end of the previous artist
    -            up to what this is filed under
    ]z           last row of this group
    zj           next row that can be opened
    zk           end of the previous fold

`}` is the one to learn. With an artist expanded, `j` walks every track; `}` steps to the next artist and ignores the
two hundred rows in between. On an album row it steps album to album, because "this level" is wherever the cursor
already is.

They mean the same thing in a flat list, where the album dividers are the structure: `}` is the next album, `]]` the
next artist, `-` the top of the album you are in and `]z` its last track. One idea rather than a second set of keys for
view 2.

`-` is netrw's "up a directory". `[z` does the same thing, which is what vim calls it.

`]]` and `][` are two halves of one idea, and vim spells them the same way: `]]` lands on where a section _starts_ and
`][` on where it _ends_. Leaving an artist from the bottom is what you want when the next thing you do is `j` into
whatever follows; leaving from the top is what you want when you are scanning. `[[` and `[]` are the same pair going
backwards.

`zj` and `zk` are **not** each other's undo, and that is vim's doing rather than an oversight — `zj` goes to the next
fold's _start_ and `zk` to the previous fold's _end_. Read as a pair they walk you through the gaps between groups
rather than through the groups themselves. A closed fold counts as one fold, so with everything collapsed `zk` simply
steps to the previous row.

## Where you are on screen

    zt      put this row at the top of the pane
    zz      at the middle
    zb      at the bottom

These move the _view_, and the row you are on stays the row you are on. Lists draw `~` past their last row exactly as
vim does, which is what lets `zt` work on the final track instead of being ignored.

## The leader

`space` is the leader. It is not bound to anything on its own, which is what lets it start a chord.

    <leader>?    the keys that work in this view
    <leader>u    rescan the library

`<leader>?` is worth pressing in each view — it lists that view's own bindings as well as the common ones, which is a
different question from the `Index` guide's list of every binding everywhere.

**Start any chord and it tells you the rest.** Press `z`, or `g`, or the leader on its own, and a panel lists every key
that could come next and what each one does. There is no delay to wait through: a key bound on its own fires immediately
here, so there is never anything to wait and see about.

Bind your own in the config, where `<leader>` stands for whatever `leader` says:

    [keys.common]
    "<leader> p" = "playlist list"

A **list** binds several commands to one key, run in order — the one thing the flat rc file could not express:

    [keys.library]
    o = ["add-queue", "down"]

A count goes to the first of them, so `3o` there queues three tracks and then moves down once. `:bind` still takes
exactly one command: there is no separator in the command language, because one would collide with the free-form
arguments that `add`, `view` and the filters carry.

## The `:` line

`:` opens the line in the middle of the screen, where every command can be typed. What it could be shows under it as you
type, with nothing chosen: keep typing, `tab` to complete the word you are on, or `enter` to run what is there.

    pagedown / pageup   read further down the matches, or back, choosing nothing
    ^w                  take back the word before the end
    ^u                  take back everything typed
    escape              close the line

`^n`, `^p` or an arrow steps into the matches, and from then it is a menu, with the list's keys, as the picker's are:

    tab / shift-tab   the next or previous answer
    ^n / ^p           the same, as the arrows are
    ^d / ^u           half the menu on or back, recentred
    ^f / ^b           a page on or back
    ^y                take the answer, and keep typing
    escape            close the menu, keep the line

Letters stay text: the line is being typed, so `j` is a `j`.

**A key that leads to more keys says what they are.** Wait after `<leader>` and the keys that can follow show, each with
what it does; one that leads further shows its name — `a  +deck a`, `f  +find`. `:group common "<leader> x" my things`
names a prefix of your own, as `:bind` binds a key and `:unbind common <keys>` takes a binding away.

## Transport lives behind the leader

    <leader>z    previous
    <leader>x    play/pause — with nothing loaded, play what the cursor is on
    <leader>c    cue — back to the reference, and wait there
    <leader>v    next
    <leader>P    preview from the reference while held
    <leader>+    louder, 3 dB a step
    <leader>-    quieter
    <leader>>    seek a minute on
    <leader><    seek a minute back
    right        seek ten seconds on
    left         ten seconds back

The prefix is deliberate. Navigating is what your hands are doing in these views, and reaching for the transport is
stepping outside that — so it costs a key, and the bare letters go to the folds and motions that browsing wants.

The letters read as four directions rather than four verbs: backward, run, reference, forward. That matters twice over —
there is one alphabet to learn rather than two, because in transport mode the same letters are bare, so `x` and
`<leader>x` are one play/pause reached from two postures; and each letter means the same _kind_ of thing whatever the
mode is, which is what lets the row grow later without moving. `b` is deliberately unbound.

`c` is cue, and it is the one letter that is not Winamp's. Pressed while something is playing it returns to the
reference point and waits there; pressed while paused it _sets_ the reference where the playhead is. On a track you have
never marked, the reference is the top — so cue is "back to the start", which is what stop used to be for. There is no
stop: `v` is next.

`P` previews: it plays from the reference for as long as you hold it, and snaps back when you let go. Cue marks the
spot, `P` listens to it, and nothing moves.

`:speed +4` plays 4% faster, and the pitch rises with it, as a record does on a turntable; `:speed -2.5` slows it, and
`:speed 0` puts it back as cut. It holds across tracks the way a pitch fader does, up to ±16%, and the playhead keeps
counting the track's own time, so a seek or a resume still lands where you mean. No key is bound to it yet.

`:keylock` keeps the pitch where it is while the speed moves, as a deck's key lock does — `:keylock on`, `:keylock off`,
or bare to flip it, and the `key lock` field on the player's strip in the mixer. It stays on across tracks, as the speed
does, and it goes with the track into a mix and back out: a deck takes the player's key lock, and `:listen` gives the
player the deck's.

`:tempo 128` brings every track to 128 BPM, each at its own speed: a track measured at 125.00 plays 2.4% fast and one at
130 a little slow. Half and double time count as the same tempo, so a 64 BPM track plays as cut. A track the target
cannot reach within ±16%, or with no tempo known, plays as cut too rather than at the edge of the range. `:tempo off`
puts them all back, and moving the speed by hand with `:speed` ends the target, because the last thing you said wins.

The channel strip works like a DJ mixer's. `:eq low kill` takes the bass out entirely and `:eq low 0` brings it back;
`:eq mid -6` and `:eq high +3` set a band in dB (−60 to +6), `:eq mid -40%` puts its knob at a position (−100% the kill,
100% the top), and `:eq flat` resets all three. `:sweep -40` closes a low-pass filter, `:sweep +25` opens a high-pass,
and `:sweep 0` takes it away. Every change glides over about ten milliseconds, so a kill does not click, and the strip
costs nothing while nothing on it is touched.

The volume is the player's channel fader, and `:pfl` is the pre-listen button beside it: with it on, the player is also
sent to the cue, taken before the fader, so `:vol 0` and `:pfl on` let you hear a track that is not in the mix. Where
the cue goes is `:set routing=…`. `combined`, the default, plays it over the same output, blended with the mix by
`:set cue_mix=…` (0 is the mix only, 100 the cue only, 50 both at full); this is how to cue on a laptop, and the room
hears it too. `split` puts the mix in your left ear and the cue in your right, both in mono, for headphones on a stereo
out. `separate` sends the mix to outputs 1–2 and the cue to 3–4 of a four-output interface, and plays as `combined` on a
device with fewer.

**A setting named with no value is a question.** `:set routing` opens a picker on `combined`, `split` and `separate`,
with the one in force marked and the cursor on it — `j`, `k` and `enter` choose. `:set shuffle` offers `on` and `off`
the same way, and a number such as `:set cue_mix` opens the line on what it is now, ready to edit.

`:record` records the mix, and `:record stop` ends it. A recording is the mix and only the mix: the cue is never in it,
and neither is anything with its fader down, so you can cue over a laptop's speakers and still record clean. It is a
32-bit float WAV at the device's rate, in `~/Music/gmuse` (or `--recordings`, `GMUSE_RECORDINGS`), named for the moment
it started in UTC, `2026-12-01 03.26.14Z.wav`. Quitting finishes it rather than losing it.

Beside the player are two **decks**, `a` and `b`, for mixing: `<leader>a l` loads the selected track onto deck a without
touching the player, and `<leader>a x` plays it. [Two decks](two-decks.md) has the rest — cueing in the headphones,
matching speed, fading over and recording the mix.

**Whether holding works depends on your terminal.** Reporting a key _release_ needs the kitty keyboard protocol — kitty,
WezTerm, Ghostty and foot have it; macOS Terminal.app does not. Where it is missing the same key latches instead: press
to start the preview, press again to snap back. The status line says which you got, `[preview]` or `[preview latched]`,
so a hold that does not behave like a hold explains itself rather than looking broken.

## Transport mode

`<leader>i` — or `:mode transport` — enters it and `escape` leaves. (`i` used to enter it; it types a value into a field
now.) The badge at the start of the status line says which mode you are in — `NORMAL` or `TRANSPORT` — and while it says
`TRANSPORT` the keyboard means playback rather than navigation. What was just said, and the `:` line, have the row
beneath it, so a message never hides what is playing.

    z            previous
    x            play/pause — with nothing loaded, play what the cursor is on
    c            cue — back to the reference, and wait there
    v            next
    P            preview from the reference while held
    space        play/pause, the key every other player uses
    h            seek ten seconds back
    l            ten seconds on
    H            a minute back
    L            a minute on
    j            quieter
    k            louder
    +            louder
    =            louder, for the key without the shift
    -            quieter
    50%          jump half way through the track
    ?            what works in here
    escape       back to normal

The five toggles below — `s`, `r`, `R`, `C` and `m` — keep their letters in here too, because what plays next is
transport state rather than navigation.

These are the leader's transport letters with the leader taken off, so `x` here and `<leader>x` in normal mode are the
same key reached from two postures.

`50%` is vim's: a count and `%` goes that far into the track, the way `50%` in vim goes that far into a file. Bare `%`
means halfway.

A panel floats over the middle of the view while the mode is on: what is playing in more detail than the status line has
room for, a position bar, and what is next — which is worth a line precisely because shuffle makes it unguessable. It
covers the list on purpose. In transport mode the list is not what your hands are doing, and a panel tucked along the
bottom edge reads as one more helper rather than as a mode you are in.

**Nothing falls through.** A mode is a keymap of its own, with no normal keys beneath it: `j` is volume here, because a
mode that let navigation through would leave nothing for its own keys. That is why the way out is bound inside it, and
why `?` lists only what actually works.

The trade is deliberate: pausing costs `<leader>x` while you are browsing, and one key once you are listening. Normal
mode is home because the common _interaction_ is looking for something to play, even though playing is the common
_state_.

## What plays next

Five toggles, and they show in the status line so you can see what is on without pressing anything.

    s            shuffle
    r            repeat the list when it ends
    R            repeat the current track (`repeat_current`)
    C            continue — carry on into the next album rather than stopping
    m            cycle all / artist / album

Shuffle is a new order every time you open the player, and `:reshuffle` deals a new one whenever you want it, without
stopping what is playing. It has no key by default; `:bind common <key> reshuffle` gives it one.

`m` is what cmus calls `aaa_mode`, and it decides how far "the list" reaches: everything, everything by this artist, or
just this album. It is the setting that makes `r` mean three different things.

The queue always wins. Anything you have queued plays before whatever these would have chosen, which is what makes it a
queue rather than a second playlist — `gq` shows what that is.

The queue is for now: it does not survive the player being restarted. To keep what you queued, `:queue save <name>`
writes the tracks you queued by hand out as a saved playlist, which does. `:clear-queue` drops what you queued by hand
and leaves the rest of what plays next as it was.

Playing another track keeps the queue. `enter` on a track plays it now, and what you queued follows it. `:clear-queue`
is the way to drop a queue.

## Leaving

    :q

There is no confirmation: the view you were on, the open playlist, the current track and its position all come back next
time. The queue does not — `:queue save <name>` first if you want to keep it.

**Quitting is not a keystroke.** cmus binds `q`, and a single unmodified letter sitting beside `n` and `p` is one slip
from ending a session — the one action here with nothing behind it to undo. `:q` is the same cost vim charges.

## The mixer

View 4 shows what is live: the player while listening, the two decks while mixing. The routing and the cue mix are set
once rather than played, so they are in the settings (view 5), and a recording in progress says `[● rec]` in the status
line. Each strip says whether it is playing and where, and lists its controls with a bar for every number: the fader,
the speed, the tempo target, the three bands and the filter on the player, and on a deck its fader, its speed and its
pre-listen. A bar that leans from a mark in the middle is a knob with zero in it — speed, a band, the filter — so `+2%`
and `-2%` lean opposite ways.

Each strip has a **meter** down its inner edge, left and right, with its **fader** beside it on the same scale, as
vimtracker draws one: where the level is set, read against what it is doing, and lit when the fader is the field under
the cursor. The two decks mirror, so their meters meet in the middle. The program has a taller one down the right of the
view, with the cue beside it as `C`. The solid part of a bar is how loud the sound seems — its average over the last
third of a second — and the dimmer part above it is the peak, which falls back slowly; a `▔` marks the highest peak for
a moment after it. A bar is green where it is quiet, yellow toward full scale and red at it, and the number at the top
of the program's is its highest recent peak in dB. The program's meter is what a recording gets.

`j` and `k` move down a strip and on into the next; `h` and `l` move across, keeping the row. The keys that edit a
setting edit these too — `=` on the player's speed nudges it by 0.1%, `x` on a band puts it back to flat — and what a
control is set to is what the engine says, so another view's change shows here as soon as it is made.

## How hard the audio is working

The right end of the tab row says `CPU 3%`: how much of its deadline the audio callback spends, twice a second. It is
vimtracker's figure, and it is what a deck, its EQ and its key lock cost — the callback is where they run. Near 100% the
device is fed late; if that happens, `late 2` and `underruns 1` appear beside it in the colour for something gone wrong,
and stay, counted since the engine started.

## The settings

View 5 lists every setting with its value and what it does. A value left at its default is dim, so what you changed
stands out. The keys edit the setting under the cursor:

    =        nudge up          D-l
    -        nudge down        D-h
    +        jump up           D-k
    _        jump down         D-j
    x        back to the default
    dd       to nothing — its middle, or its lowest
    K        pick from its values — or, for a number, type one
    i        type a value into the field, where it is
    enter    the same

**Cmd with `hjkl` does what `=` `-` `+` `_` do**, as in vimtracker — `D-l` is Cmd-l: `D-l` and `D-h` a small step right
and left, `D-k` and `D-j` a large one up and down, so the hand that moves the cursor can turn a value without leaving
the home row. It needs a terminal that reports Cmd, which kitty and Ghostty do.

**`i` types into the field itself**, as vimtracker's Insert does: the digits appear where the value was, with a `_`
after them, `enter` sets it and `escape` leaves it as it was; `backspace` takes the last digit back, and any other key
is ignored until you finish, so a stray letter is not a binding half-way through a number. A band is typed as it reads,
where its knob is from −100 (the kill) to 100. **A sign alone is all the way**: `i -` then `enter` is the field's bottom
and `i +` its top — the kill or the top of a band, a fader silent or at its top, the most speed either way — so a
field's ends are reached without knowing its numbers. On a switch or a list there is nothing to type, and `i` picks
instead.

**`dd` takes a value to nothing**, and `x` back to its default — the two differ. Nothing is the middle of a value with
zero in it (the trim, the filter, a speed), and the lowest of anything else: a fader down to silence, a switch off, a
list's first choice. **An EQ band's nothing is the kill**: `dd` takes the band out, and `x` puts it back flat.

Each is the `:set` the line would run — `=` on `cue_mix` is `:set cue_mix=55` — so a setting changed here is changed the
same way as anywhere else. A value this view cannot read is a dash, and has nothing to step from; `K` still sets it.

**What the ones not taught elsewhere are for:**

    replaygain         the level a track starts at: off, track, album, or auto — album in order and track
                       when shuffling, so an album keeps its own loud and quiet and a shuffle evens them out
    resample_quality   fast, balanced or high, when the device runs at another rate than the file; balanced
                       is transparent and cheap, and high costs about sixteen times as much for the same sound
    on_device_gone     pause, or continue, when the output you were on goes away — headphones going to sleep
                       move the sound to the speakers, and pause is the default for that reason
    album_headers      the `── artist — album` lines that divide a flat list of tracks
    smart_artist_sort  sort artists ignoring a leading "The", "A" or "An"
    which_key_delay    how long a half-typed key waits, in ms, before saying what can follow (300)
    repeat_current     the current track again when it ends — `R`

`two-decks.md` covers the deck settings — `routing`, `cue_mix`, `sync_bars`, `sync_on_load` — and the sections above the
rest.

## Numbers down the side

    :set relative_numbers=true

Turns on a vim-style gutter: the row you are on shows its absolute number, and everything else shows its distance. The
number beside a row is what to type before `j` or `k` to get there. Track lists count _tracks_, so an album divider
never shifts the number you need.
