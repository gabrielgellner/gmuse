# Adding music

**Music joins the library because you say so.** A file appearing in a library folder is noticed, not catalogued; it
becomes part of the library when `gmuse shelf import` is run on it. Nothing is guessed on your behalf, and every step
that changes the library shows you what it would do before it does it.

## The short way

    gmuse shelf import ~/Downloads/Some\ Album
    gmuse shelf import ~/Downloads/Some\ Album --write

The first is a **dry run**: it reads the files' tags and says what it would catalogue, how many files it would move,
what it would refuse and why, and what the library already holds of it. The second does it — catalogues the files in the
library's log and **moves them into the library**, filed by who made them and what release they are on:
`Artist/Album/01 Title.flac`. Read the dry run first; it is where a mistagged album shows itself, before anything has
moved.

With no paths, `import` takes whatever the library folders hold that it does not know yet.

    --into <name>     say what the music is for as it comes in — a collection, such as Dance
    --unidentified    take files MusicBrainz does not know

**A file needs a name an authority knows.** Without a MusicBrainz id in its tags, a file is refused and the refusal says
what a lookup would need. A white label, a live rip, a friend's record are real music MusicBrainz has never heard of:
`--unidentified` takes them on their own bytes, and it is something you say rather than something that happens.

**Already have it?** Before its summary, import says when the library seems to hold the album already — the same
recordings, or an album of that name by that artist with as many tracks. Holding one record as a FLAC and as an MP3 is a
supported shape, and often wanted; which to keep is yours to decide, and import decides nothing.

## After import

- **ReplayGain**: run `rsgain easy` on the album in its new folder, so the decks and the player start it at a sensible
  level.
- **The beat grid**: a track the beat analyser has measured has a tempo and a grid, which is what sync, the bars and the
  phrases read. The analysis is `gmuse-tools beats`, a `tools/` pass; `two-decks.md` and `moving-through-a-track.md` say
  what the grid does and how to correct its 1 by ear.
- **What is still unnamed**: `gmuse shelf query --unidentified` lists what came in on its bytes alone, for the
  identification passes to look up later.

## The careful way

The `tools/` folder holds the passes that prepare a download before it is imported — reading what only its filename
knows, measuring what the bytes really are, matching the album to MusicBrainz and writing the ids into its tags, putting
its tags into one format, naming its genres — and the ones that come after: identifying recordings by name and by sound,
checking who a credit is, and auditing what is still wrong.

    cd tools && uv run gmuse-tools --help

Each reads, says what it would do, and does it only with `--write`; what it learns about the library comes back as a
file of facts that `gmuse shelf apply` takes, dry run first, as import does. **The order matters, and two of the
orderings were learned by breaking them** — `docs/design/ingestion-flow.md` gives the whole sequence, what each stage is
for, and worked examples.

## Looking after the library

    gmuse shelf scan       reconcile what this device holds with what is on disk
    gmuse shelf verify     does every file still hash to what the library says it is
    gmuse shelf copies     recordings held as more than one file
    gmuse shelf query      the library as rows, for a tool or a script — `--filter` narrows it

`copies`, `duplicates`, `slots`, `artists` and `names` **report and never decide**: they find what might be the same
thing twice, and leave the choice to you, because a split is one merge from repaired and a wrong merge is not.

`gmuse shelf --help` lists every library operation.
