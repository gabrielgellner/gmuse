# The library tree

View 1 holds all three levels in one pane — artists, their albums, and the tracks of whichever albums you have open.

    ▾ Burial
      ▾ Untrue
          1  Archangel                3:52
          2  Near Dark                3:56
      ▸ Tunes 2011–2019
    ▾ Sierra Ferrell
      ▸ Long Time Coming

Several artists can be open at once, and several of _their_ albums. So you can put two albums from opposite ends of the
library on screen together and move between them with `j` and `k`, without a pane or a filter.

## What it groups by is yours

Artist then album is the **default**, and any two levels will do:

    :view levels genre,album     by genre
    :view levels year,album      by year
    :view levels year@10,album   by decade
    :view levels bpm@4,album     by tempo, in bands of four: 124–127, 128–131
    :view levels label,album     by imprint
    :view levels                 back to artist,album

On a number, `@` is a band width; on a genre it is a depth (`genre@1` is the broad term). A track with no tempo files
under "Nothing said", after every band.

The rows are the same either way — this is how the set is _drawn_, so regrouping keeps the same tracks in front of you.

**A track can carry two genres, and grouping by one puts it under both.** That is what you want — a techno track belongs
under `techno` and under `electronic` — and it means the numbers are careful about it: a node counts distinct tracks and
enqueueing one queues each track once.

**Artists work the same way.** A record credited to two artists is listed under each of them, and the pair has no row of
its own. Every line is the same track: playing it, rating it or queueing it from either place is one act on one track.
The flat list and a play through the whole library hold it once, with the artist credited first.

A record by a group is also listed under each artist the library records as a member of it, so a two-person project's
record sits in with each member's own. The group keeps its row and stays the record's home.

`gp` goes to the nearest line of the playing track. Pressed again from there it goes to the track's next line, and comes
round to the first.

## Opening and closing

    l        open the row under the cursor
    h        close it
    Enter    same as l
    o        open it if it is closed, close it if it is open

`h` on something **already closed** closes its parent and moves there. So pressing `h` repeatedly walks you up and out —
from a track, to its album, to its artist — without needing a key for "collapse this level".

## Records you have part of

An album row says how much of it is here, when that is less than all of it:

    ▾ Beirut
      ▸ Gulag Orkestar
      ▸ Lon Gisland          4 of 5
    ▾ The Bug
        London Zoo  1 of 12 — 03 Poison Dart

**Only when it is short.** `12 of 12` would be on 5,577 of the 6,485 files here, which is a number that stops meaning
anything. A record nothing counted says nothing either — the tags carry the length of a record, and 440 files here have
tags that do not.

It counts discs. A two-disc set whose second disc you have never seen is short by a whole disc, and the row says so
rather than reading complete against the one disc it can see.

An album that spans two editions — some tracks off the original, some off the reissue — says nothing, because the two
have different lengths and there is no single answer to print.

## A group of one shows as its track

An album holding one track does not get a row. The track sits where the album row would have been:

    ▾ Burial
        Untrue
          Archangel
          Shell of Light
    ▾ The Bug
        London Zoo — 01 Poison Dart

A row you open to reveal exactly one thing costs a keystroke and tells you nothing. In a library of albums this is rare
— 3 of 495 here. In a library of singles it is nearly everything, and it is the difference between two rows and three
for every file you own.

**The album still says its name when the name says something.** One track of _London Zoo_ is not the same as a single,
so the row carries it. A release named after its own track — `Fake I.D` holding `Fake I.D (Original Mix)` — does not,
because it is already written there.

`/` finds either one. What is drawn is what is searched, so a match always shows you where it matched.

## Folds, by the level

These are vim's fold keys, and they do here what they do there.

    z o      open this row
    z c      close it
    z a      toggle it
    z O      open this row and everything under it
    z C      close this row and everything under it
    z R      open every fold
    z M      close every fold
    z r      open one more level
    z m      close one level
    z x      close everything except what holds this row
    z t z z z b    put this row at the top / middle / bottom of the pane
    g p      go to the playing track

`zr` and `zm` are the two worth learning. From everything closed, one `zr` puts every artist's albums on screen; another
puts every track there. `zm` walks back out the same way.

That works because the levels here all mean the same thing — every row at the first level is an artist, every row at the
second is an album. A file explorer cannot offer this, because "three directories deep" is not a category. Here it is.

`zx` is the one to reach for when the tree has got away from you: it closes everything, then reopens just the folds you
were inside, so you keep your place and lose the mess. On an artist row it is simply `zM`.

`zC` matters more than it looks: closing an artist with `h` leaves the albums you had open still open underneath, so
reopening spills them back. `zC` closes the subtree with it. `zA` is the toggle of the two, the way `za` is the toggle
of `zo` and `zc`.

## Getting about without counting rows

With a few artists expanded the tree gets long, and `j` has to walk every track of every open album. `}` and `{` step to
the next row at the level you are on — artist to artist, or album to album — and `]]` and `[[` always mean artist,
whatever depth you are at.

    }  {         next / previous at this level
    ]]  [[       next / previous artist
    ][  []       the *end* of an artist rather than its start
    -            up to the album, or to the artist
    ]z           the last track of this album
    zj  zk       next fold's start / previous fold's end

`-` walks out one level at a time and pairs with `l` walking in. `]z` is how you get to the end of a long album without
`G` taking you out of it.

## Enter versus play

`Enter` **confirms**. On an artist or album that means open or close; on a track there is nothing left to open, so it
plays.

`l` opens and never plays. On a closed artist or album it opens it, on an open one it does nothing, and on a track it
does nothing, so walking into the tree with `l` cannot start a track.

`<leader>x` with nothing loaded plays whatever is under the cursor, including a closed album, where it starts at the
top; once something is playing it is play/pause, and `:play` plays the cursor's row from anywhere.

So `Enter` acts on structure until structure runs out, and `:play` always means sound. The leader is there because in
this view your hands are looking for something, and the transport is one key further away on purpose.

## What the cursor covers

    a    add to the open playlist
    e    add to the queue
    E    add to the *front* of the queue — play this next

All three act on the row and everything _under_ it:

    on a track     that track
    on an album    its tracks, in order
    on an artist   everything by them

So gathering an album is one keypress on the album row — you do not have to open it first. `:play` reaches the same way,
and so does `<leader>x` with nothing loaded.

`e` appends and `E` goes to the front, the way `y` and `Y` differ. Appending is the ordinary case, and it is what cmus
does: a queue is a list you are working through. But the queue is saved and restored, so it accumulates — append to a
hundred entries and you have queued something for next week. `E` is for "after this one, play that".

Playing _consumes_ the queue, so the front really is next: there is no way to insert ahead of what is sounding.

    A    add to the library

`A` is cmus's, and here it only tells you what to type instead: the library is the thing you are already looking at, so
there is nothing to add a track _to_. Growing it means scanning somewhere new — `:add <path>`.
