# The deck editor: a track up close

**Status: built** (#544–#548, and the smooth scroll under a fixed centre of #529); §6 lists the steps.

Deck mode (#517) gives the focused deck the keyboard, and the motions (#518) move it by beats, bars and phrases. What it
does not give is a place to **see** the track closely enough to cue on the 1 of a phrase, set a hot cue on a snare, or
line a ghost up against an outro. The strips' overview is the whole track in a hundred columns; the in-time panel is six
seconds either side of now. Neither is the track up close, wherever you choose to look.

The model is vimtracker's sample editor (`crates/vt-tui/guides/sample-editor.md`): the sample as a big waveform, zoomed
by `zi` and `zo`, moved through by motions in the sample's own units, its points drawn as lines with their names, and
rows under it that say where you are. This is that, for a deck.

Decided with the author, 2026-12-03: the three choices in §2, §3 and §4.

## 1. What it shows

One deck — the focused target's (deck-navigation N-3) — across the full width below the in-time panel:

- **A ruler**: bar numbers over their downbeats, as the beat line counts them (#450), and the time at the edges.
- **The waveform, large**: as many rows as the space allows, in pixels at the cell's own size (#511), mirrored about its
  middle as the overview is. **Bars as lines across it, beats as faint ticks, phrases stronger** — the grid you are
  cueing against, drawn where it falls.
- **The lines that matter**: the playhead (white), the ghost (pink, #514), the cue point, and each hot cue with its
  letter, all at the cell's pixel and moved by redrawing one cell, as the playhead is now (#511).
- **The whole track, small, under it**: the overview with the window the editor shows marked on it, so where you are in
  the track is always one glance.
- **Rows that say where you are**: the target, its time and bar.beat, the tempo heard, the phrase length, the ghost's
  place and play state, the cue, the hot cues by letter, and the zoom.

## 2. What the keys move — decided

**No separate cursor: the motions move the focused target**, as they do in deck mode everywhere (deck-navigation §3). On
a paused deck that is cueing.

**E-1. A motion on a playing deck goes to its ghost.** Moving the playhead of a deck the room is hearing is more often a
mistake than not, so a motion meant for a playing deck **moves the focus to its ghost** — bringing one in, paused, at
the playhead if it has none — and moves the ghost. The ghost is the cursor you can hear. Moving a playing deck's own
playhead is still there, and deliberate: `tab` back to the deck, which keeps the focus while it is on it. `x` and `c`
are not motions and stay the deck's: pausing or cueing what plays is not the mistake this guards against.

_This is deck mode's rule, not only the editor's_: the strips and the editor are two views of one mode.

**Built** (#546): the engine remembers whether the focus was **chosen** — put on a deck by `tab` or `:focus` — and a
motion on a playing deck goes to its ghost only when it was not. A deck's focus at the start, and a focus that falls
back from a ghost that went, are not chosen; a deck tabbed back to is, and keeps its motions while it plays. That is
what "`tab` back to the deck" needed to mean: without it, the next motion would go straight back to the ghost.

## 3. How it follows a playing deck — decided

**E-2. Page by page.** The view holds still and the playhead's line walks across it; at the right edge the view turns a
page, the line starting again near the left. Only a page turn sends the waveform again; between turns a moving line is
one cell redrawn (#511). That is cheap, and it is steadier to read while cueing than a waveform sliding under you.

**A view that scrolls under a fixed centre**, as the in-time panel does, is the other way: built behind `zz` and
measured in #548 (§6's notes below).

## 4. Where it lives — decided

**E-3. In view 4, in place of the strips.** Deck mode while mixing swaps the two deck strips below the in-time panel for
the editor on the focused deck; `escape`, leaving deck mode, brings the strips back. Entering deck mode from another
view goes to view 4. `tab` changes which deck or ghost the editor shows, as it changes the focus.

### What step 1 built (#544)

- **`src/ui/editor.rs`**, drawn by view 4 in the strips' place while `ui.context()` is deck mode; `:mode transport`
  while mixing goes to view 4, and `escape` brings the strips back.
- **A page is a phrase** of the target's grid from a phrase's first downbeat (sixteen seconds with no grid), and turns
  as the target — the ghost when focused, the deck otherwise — crosses its end.
- **The page is one picture** at the cell's pixels: bars down its height and beats as ticks top and bottom, behind the
  waveform from the detail overview; phrase lines, the cue and the hot cues over it. It is sent when what it shows
  changes — a page turn, a mark set — and cached in the view, so the playhead's and the ghost's cells, cut from it as
  they move, never paint the page again.
- **A ruler** of bar numbers (times with no grid), and **three rows**: the deck's time, bar.beat, tempo and phrase; the
  ghost, the cue and the hot cues; the page and the keys. The cue point is on the wire for it (`mixing.decks[].cue`).
- **In text** where there are no images: eighth blocks for the window, `┃` the playhead and `│` the ghost.

## 5. Zoom

`zi` and `zo` zoom in and out by two about the target, `zO` shows the whole track, and `zv` a phrase across the view —
vimtracker's keys. **The finest zoom is the buffer's own**: a view a few seconds wide wants more than the detail
overview's fifty peaks a second (#468), so the engine answers a request for **the peaks of a window at a given width**
from the buffer it holds, on the control thread and never the render step. A view asks for the window it shows, at its
pixel width, when it opens or zooms or turns a page.

### What step 2 built (#545)

- **A fine overview** at a thousand peaks a second, made by the loader beside the others and kept by the buffer's id
  (2.3 ms and 360 KB for six minutes). `deck_peaks` reads a window of it at a width — the loudest bin under each pixel,
  the bin it falls in where a pixel is finer — and `deck.overview` takes `from`, `to` and `width` for an attached view.
  A request costs 0.2 ms for a whole six-minute track at 2300 pixels and microseconds for a page; the editor asks only
  when its window changes, and keeps the answer.
- **Zoom is a view's** (`:zoom in|out|whole|phrase`, `zi zo zO zv` in deck mode): a phrase's page halved or doubled,
  pages still counted from the grid's first phrase, in as far as a page a second long, out to the whole track.
- **Lines closer than four pixels are left out**, beats first, so a zoomed-out page is not a grey wash.
- **`z` is vim's view prefix in deck mode**; `k` is the bar back it was.

### What step 4 built (#547)

- **A row of the whole track under the page**: the overview at the cell's pixels, dim, with the page's stretch lit in
  the waveform's colour and the playhead as a cell cut from it, as the page's are. The picture is sent when the page
  turns; the playhead's cell as it moves. In text, the page's columns lit and `┃` the playhead.

### What step 5 found (#548)

- **Scrolling under a fixed centre is built, behind `zz`** (`:follow scroll`; `zz` again or `:follow page` turns pages).
  It needs nothing #525 had to prove first: the pages already are images sent once and placed by text, so a scrolling
  screen is each screen column naming a column of one of two neighbouring pages — the screen moves a column at a time,
  the pages are sent once each, one ahead, and keep their ids by their place in the track so crossing from one to the
  next sends only the new one.
- **Measured**, 64 s of playback at 30 frames a second in the test terminal: paging 26.5 MB, scrolling 31.2 MB — the
  difference a page sent ahead. A first version sent 64 MB, nearly all of it the whole-track map re-sent as its lit
  stretch moved a pixel; its edges are now whole cells of the map.
- **Both were dominated by the moving line**: the playhead's cell is the waveform's full height, re-sent nearly every
  frame — 21.1 MB of paging's 26.5. #554 made every picture go zlib-compressed: at a real cell size the editor went from
  1.8 MB/s to 72 KB/s, at no more time spent sending (Decision Log, 2026-12-04).
- **Paging stays the default**, as decided (E-2); which one should be is the author's to say having seen both.
- **Smooth since #529**: a column at a time was nine steps a second at a phrase a page, and read as a chug. Playing, the
  two pages are now placed directly — kitty moves a direct placement's crop by the pixel, where a placeholder moves a
  cell — the playhead and ghost are their lines alone over it, and the ruler's numbers are drawn in pixels and placed
  the same way. Anything floating over the view (a picker, help, the `:` line, a chord's hint) puts it back to stepping
  columns, since a direct placement is below the text and would show through a menu's blank cells. Measured on the
  running view: 17% of a core against 13% stepping. Decision Log, 2026-12-06.

## 6. Order of work

1. **The editor in view 4** (#544) (E-3): deck mode's surface — the large waveform of the focused target at a fixed
   zoom, its ruler and grid lines, the playhead, ghost, cue and hot cues as lines, page by page (E-2), and the rows.
   From the detail overview, so no new engine call yet.
2. **Zoom** (#545) (§5): `zi zo zO zv`, and the engine's peaks for a window at a width.
3. **A motion on a playing deck goes to its ghost** (#546) (E-1).
4. **The whole track under it** (#547), with the window marked.
5. **Scrolling under a fixed centre** (#548), once #525 says whether tiles are affordable (§3).
