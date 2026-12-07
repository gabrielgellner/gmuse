# Sections found, not marked

**Status: proposal, not built** (#626). Where a track's breakdown is, measured from its bytes and kept as an analysis
fact — shown wherever a mark is, as a hint, and never acted on by itself. Step 6 of `phrasing.md` (§7, PH-5), which said
it wanted its own design: this is it.

## 1. What a section is, and why it is found

A dance track is phrases, and a few of them are different in kind: the **breakdown**, where the kick and the bass go
away and something is held over them until the drop brings them back. It is what a mix is planned around — the incoming
track brought in under the outgoing's breakdown, the outgoing let go at its end (`phrasing.md` §1) — and today the only
way to know where one is, is to have listened and put a hot cue there.

A hot cue is a person's. A breakdown is a fact about the bytes, the same kind of fact a grid is: the low end of this
recording falls away from bar 65 to bar 80, and it does so whether anyone has marked it or not. So it is **measured, not
marked**, and kept as a measurement is — durable, queryable, and carrying the analyser that said so (`EncodingMeasured`,
`EncodingGridMeasured`). And because a measurement can be wrong where a person's mark cannot, **it is shown as what it
is**: a claim by an analyser, beside the marks, never one of them (`info-panel.md`: a claim is never a value).

## 2. The rules

**S-1. A section is whole bars, on the grid it was counted on.** A breakdown starts on a bar's 1 and lasts whole bars,
because that is how it was made and how it is mixed. It is kept with the grid it was counted against, so a grid measured
again later makes the section **stale** — shown as such, and re-measured by the next pass — rather than silently a bar
out.

**S-2. Proposed only when sure.** A missing breakdown is honest; a wrong one shown beside the marks is worse than none,
because it looks like the kind of thing a person put there (PH-5). The thresholds are set for precision first, on a set
of tracks whose breakdowns were marked by ear (§3), the way `beats` proposes a tempo only on the grid (`ON_GRID`,
`SPREAD_MS`).

**S-3. A hint is shown, never acted on.** Nothing moves to a section, lands on one or loops one unless a person names
it: no motion stops at it, `land` does not aim at it, the hot-cue knob does not list it. **A hint becomes a mark only by
a person's gesture** (§5), and from then on it is a mark like any other — the person's, not the analyser's.

**S-4. Found from the low end, not the overview.** The engine's overview is a broadband peak a second at a time, and a
breakdown with a pad at full level is as loud as the drop on it. What goes is the low end, so the measurement reads the
low band, from the decoded file — which is why it is a `gmuse-tools` pass beside `beats`, not something the engine works
out from what it already holds.

## 3. Measuring

In the `beats` pass, after the grid it needs and from the same decode (mono, 22 050 Hz, so the file is read once):

1. **The low band a bar at a time.** For each bar of the grid, the energy below about 150 Hz — the kick's and the bass's
   — in dB against the track's median bar. A first guess at the numbers, to be measured: a bar is **low-gone** under −12
   dB.
2. **Runs, not bars.** Low-gone bars in runs of four or more; a run broken by a single bar (a kick on a breakdown's last
   beat, a fill) is one run.
3. **Snapped to the phrase where it is close.** A run starting or ending within a bar of a phrase boundary is moved to
   it; otherwise it is kept on its bars. Breakdowns are usually 8 or 16 bars on a phrase, but not always, and a section
   moved to a phrase it does not start on is the wrong kind of tidy.
4. **Named by where it is.** A run touching the track's first bar is an **intro**, one touching its last an **outro**,
   and anything between a **breakdown** — so an intro with its kick in is simply not a section. Three kinds from one
   measurement, and no kind that needs a second.

**The measurement that decides it, before anything is kept.** Twenty dance tracks with their breakdowns marked by ear,
as hot cues the pass can read — kept by `:phrase keep` (#658) and handed to a tool by `shelf query`'s `cues`: the pass
is run as a report only (`tools/out/`, reported and never applied), and its thresholds are moved until **nine in ten of
what it proposes starts within a bar of the ear's**. What it misses is listed and left; the disagreements are a review
file like `beats`' (`CLAUDE.md`: a report is a decision brief, not a work list). Only then does it write facts.

## 4. The fact

    EncodingSectionsMeasured { encoding, grid, sections: [Section { kind, from_bar, bars }], analyser }

- **Keyed by encoding**, as a grid is: two files of one recording can start at different moments, and a bar number is a
  place in one of them.
- **The grid it counted on, carried in it** (S-1): the section is stale when it differs from the encoding's grid now.
  Copying the grid is cheaper than a reference to a fact that last-wins away under it.
- **An empty list is a measurement.** "Measured, none found" and "never measured" are different answers, and only the
  second wants the pass run again.
- **Last measurement wins**, which is what a re-measure means; `analyser` says which pass, so a better one can
  re-measure what this one did, as for grids (#442).
- **Not from a view**: an analyser's fact, as `EncodingGridMeasured` is. A person's version of the same thing is a hot
  cue.

The name follows `domain-model.md` §8: an encoding's measurement is `Encoding…Measured`. `kind` is `intro`, `breakdown`,
`outro`; MusicBrainz has no word for any of them, so they are the words a DJ uses.

## 5. Showing it

Wherever a mark is, a section is beside it, in the hint's own style — dimmer than a mark, and named by kind rather than
by letter:

- **The editor** (`deck-editor.md`): a section is a band along the ruler over its bars, labelled `breakdown`; on the
  map, a tick at each end.
- **The strip**: its ends as ticks on the ruler beside the hot cues, and on the phrase line the distance to the next one
  as `→ out` is shown — `→ breakdown 2 ph` (PH-1) — while there is one ahead.
- **The info panel**: `breakdown, bars 65–80 — analyser 1`, and `stale` when its grid is not the encoding's.
- **Made a mark** (S-3): `:mark d breakdown` puts hot cue d on the next breakdown's start, `:mark e breakdown end` on
  its end — the drop. The gesture is the person's; the mark is theirs from then on.

## 6. Order of work

1. **The measurement as a report** (§3): the pass, run over the hand-marked set, its thresholds set for precision. No
   fact yet.
2. **The fact** (§4): `EncodingSectionsMeasured`, `shelf apply` taking the pass's proposals, the read path carrying it
   to the engine with the grid.
3. **Shown** (§5): the editor, the strip, the info panel.
4. **Made a mark** (§5): `:mark d breakdown`.

## 7. Open

- **Low end alone.** Some techno keeps a rumble under its breakdown, and some house drops only the kick. The hand-marked
  set says whether a second band (the kick's 50–100 Hz apart from the bass) is needed; until it does, one band.
- **The drop.** The breakdown's end is where the drop lands, so it is not a section of its own here. If a drop without a
  breakdown before it turns out to be wanted, it is another kind, measured from the low band coming back.
- **Per encoding or per recording.** As a grid is, per encoding. Showing a recording's sections when only another file
  of it was measured would need the two grids lined up, which is the same open question grids have.
