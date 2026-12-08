# The library API

**Status: built, with two exceptions** (checked against the code, 2026-12-08). `shelf import`, `apply`, `query`, `scan`
and `verify` exist as described, with the import gate and `--unidentified` (#160), held files (`EncodingClaimed`), and a
second copy catalogued and reported (#62). §4's query is that shape only in part: `shelf query --filter`/`--view` share
the browser's filter language, but levels are `shelf tree`'s and there is no sort or `--format`. §6's export writes tags
only into renderings (#165, #335), and the log keeps no record of what it wrote. And §5's "tools speak in paths" was
reversed — see there. `layers.md` says which systems exist and what may talk to what; this says what they actually say
to each other.

---

## 1. The premise, stated once

The library is a **library-science object describing a collection, past and future**. Not a view of a disk, not an index
of files, not what the tags happen to say this morning.

A recording is in it because you decided something about it. Whether you own a copy, ever owned one, or intend to is a
separate fact, and all three are ordinary rows. That is why an unbound recording is never swept: "nothing holds this"
and "I want this" are the same shape, and always were.

Files serialize the library. They do not constitute it.

### An archivist, not a completionist — #162

**A reference to something the library does not hold is a fact about the world, not a gap to fill.** A remix was made
out of an original; that is true whether or not the original is ever acquired, and recording it is the archival act.
Treating it as a work list would turn every relationship into a shopping list and make the library's own completeness a
thing it nags about.

The distinction is not the same as #155's greyed row, and the difference is what makes both coherent:

- A **track on a record you own part of** is missing. You hold the album; the row is a gap in something you have.
- A **recording something of yours refers to** is not missing. You hold a remix, and the original is a fact about where
  it came from.

So an unresolved reference is drawn as context where it is relevant, offered nowhere as a task, and never counted
against you. It resolves on its own if the thing ever arrives — `Id::of_basis` is convergent, so the id a reference was
minted with is the id the acquisition mints.

**Built, as of #155.** `Proposal::Tracklisted` catalogues the whole tracklist of a medium, so the library holds a row
for a track it has no file of — drawn under its album, at its number, dimmed. Playability is asked at the moment of
playing and answered `no copy of "…" is held`; a pool steps past such rows rather than stopping at one. The sentence
above stopped being a premise and became a thing on screen.

---

## 2. Nothing is implicit

The one rule the rest follows from.

| what happened                    | what gmuse does          | what it does **not** do         |
| -------------------------------- | ------------------------ | ------------------------------- |
| a file appears in a watched root | notices it is not known  | catalogue it                    |
| a file's bytes change            | notices the audio is new | re-bind it to its old recording |
| a file's **tags** change         | **nothing**              | re-read them, ever              |
| a file moves                     | notices the old is gone  | pair departure with arrival     |
| a file is deleted                | drops that holding       | drop the recording              |

Each of the "does not" columns is an inference, and every one of them was wrong at least once on 2026-09-01. An
inference can be wrong silently; a declaration cannot.

So the operations that change what the library _is_ are named and invoked:

```
gmuse shelf import <paths…>          this audio is new, catalogue it
gmuse shelf apply <file.jsonl>       assert these facts
gmuse shelf query <spec>             ask
```

`import` is built (#62). A dry run unless given `--write`, like `apply`, and for the same reason — it reads tags, and
what it reads becomes claims. With no paths it takes whatever the scan reported as unknown, which is the answer to the
offer the scan made.

All three run **before the lock**: a library operation opens no device and writes only the log, so refusing one because
a player is running would make `import` unusable exactly when you are listening to the library you are editing.

### 2.1 `relink` and `forget`, after working the cases

Both were listed here as commands to build. Working #88's cases showed that one of them exists already and the other is
not the operation it looked like.

**`relink` is `apply`.** "This file is that recording" is what an identification asserts, and it folds to
`EncodingBound { encoding, from, to }`, carrying what it replaced. 377 of them have been applied to this library. There
is no second operation to design and no second way to say it — which is the outcome this model prefers everywhere else.

**`forget` is not about the holding.** Holdings are published **whole** and supersede per device, so a file that goes
away stops being held at the next scan with nothing said. A command that removed one holding could not work anyway: the
next scan would republish the set and overwrite it. Case 4 in #88 asks what distinguishes a deleted file from an
unmounted drive, and the answer is that neither is a holdings question — it is the device's reachability, which is #38.

That leaves the meaning `forget` still wants: **this is not part of my library**, said about a recording rather than
about a file. The recording stays a row, because "decided about, not owned" is ordinary and always was; what changes is
whether it appears. That is an exclusion — #28's missing cell and #87's quarantine — and it is not a third mechanism.

The cases that looked like they needed an operation:

| case                          | what actually happens                                                                            |
| ----------------------------- | ------------------------------------------------------------------------------------------------ |
| a re-buy, performance named   | one recording, two encodings; the canonical rule picks which represents it                       |
| a re-buy, performance unnamed | **splits**, and the repair is a merge — a split is one merge from repaired                       |
| a re-rip in place             | the old encoding stops being held; the song is unchanged                                         |
| a file vanishes               | the holding goes at the next scan; rating and plays survive, because they hang off the recording |
| two files, one recording      | `RecordingMerged`, which carries the history across                                              |

Each is a test in `src/bridge.rs`. The one that surprised: a re-buy of an **unnamed** recording splits, because the
bytes are the only evidence and they say two things. That is not a bug to route around with `forget` — it is the error
this model prefers, and `RecordingMerged` repairs it without destroying anything.

---

## 3. What a scan is now

Not a rebuild. A **reconciliation of holdings**, which is a much smaller question:

```
for each file under a root:
    unchanged path, mtime and size?   →  nothing to do
    audio already known?              →  it is a holding of that encoding
    audio not known?                  →  report it; do not catalogue it
```

**No tags are read.** Not for a known file, not for an unknown one — the unknown one is _reported_, and reading its tags
is what `import` does when you ask for it.

Two consequences worth naming, because they are the point:

**An external retag is invisible**, which is what "tags are serialization" has to mean if it means anything. A tool that
rewrites `TCON` across the library changes nothing about the library, and should not.

**A rescan costs a `stat` per file.** Local metadata — mtime, size, existence — is a device fact and always fair game;
it is what tells us a hash is unnecessary. Opening 6500 files to ask what they claim about themselves is the thing being
retired.

---

## 4. Query: one language

Every question is a [`ViewSpec`](tree-view-design.md) — a filter, a grouping path, an ordering. There is not a query API
and also a browse API; the browser _is_ the query surface, and a tool asking "which albums have no genre?" is asking the
same kind of question as a person pressing `2`.

```
gmuse library query 'filter: confidence == Provisional; levels: [artist]; sort: -recordings'
gmuse library query 'filter: agg_max(cutoff_khz) < 17' --format jsonl
```

Output is rows. Human-readable by default because a terminal is where this gets read; `--format jsonl` when something is
going to parse it.

---

## 5. Apply: a file of facts

Not a call per fact. A tool proposes in bulk, a person reviews, gmuse applies:

```jsonl
{"fact":"genre_assigned","recording":"7f3e2a…","genre":"Techno","basis":"discogs","confidence":"matched"}
{"fact":"measured","encoding":"c51fb5…","cutoff_hz":19800,"analyser":1}
{"fact":"tracklisted","release":"996d1c…","position":1,"format":"CD","tracks":[{"position":1,"recording":"298472…","title":"Elephant Gun","artist":"Beirut"}]}
```

**A proposal may be about something you do not have.** `tracklisted` is the first one that is: it says what is on a
record, and most of what it says the library will already know. Its subject is the **medium**, which must already exist
— a tracklist for a pressing nothing here has seen is refused as stale rather than applied, because the ids only line up
where the files carried the album's MusicBrainz id, and a mismatch would catalogue a phantom disc beside the real one.
`ingest tracklist` writes these.

**JSONL because facts are heterogeneous.** A TSV would need a column union across every fact type, and this project has
already been bitten by a TSV whose quoting fought its own content. One object per line keeps it greppable and `jq`-able,
which is what the TSVs were chosen for in the first place.

Three properties this shape has and a per-fact API would not:

- **Bulk.** Nine hundred genre assignments in one process.
- **Offline.** No player need be running. A socket cannot offer that, which is why `gmuse ctl` is not this.
- **Reviewable.** The file exists before it is applied, so `genre-uncertain.tsv` stops being a thing thrown away at the
  end of a pass and becomes the artefact that _is_ the pass.

### Tools speak in ids, which they are handed

**This section first proposed paths, and the code reversed it.** It had a tool name a **path** for gmuse to resolve,
because `audio_id` — XXH3 over Symphonia's packet boundaries — cannot be computed in Python. A tool receives the id
instead: `shelf query` hands over rows carrying each id and a locator, the tool opens the locator, measures, and
proposes against the id, and `shelf apply` takes the proposal. The path appears only in query output, as a file to open;
the proposal carries the id, which stays true when the file moves. `shelf apply` refuses a proposal that names a path
(`a_proposal_naming_a_path_is_refused`, `model/proposal.rs`).

An id that names nothing here is reported for a person to resolve.

### What a row carries, and why each field is on it — #152

A work-list row is an **id to propose against and a locator to open**, and everything else on it is there because a pass
would otherwise re-derive it worse:

| field         | why it is not left to the tool                                                                                                                                                                                                                                                                                                                                                                            |
| ------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `length_ms`   | Every pass that wanted a duration was asking a tagging library, which computes one from the Xing header or from `size / bitrate`. That is wrong by up to 26 minutes on this library, and wrong the _same_ way in every tool. `audio_id` counts frames at import, which is exact.                                                                                                                          |
| `musicbrainz` | Without it a pass wanting to ask MusicBrainz about a row has to **search** for it by title and artist — a weaker question than the one it means to ask. `joined.py` asks whether an artist exists under a credit string, and `The Game`, `La Fleur` and `Sonya Elise` all answer yes for somebody. Handed the id, the same pass asks who is credited on that recording and gets one artist id per artist. |

Only MusicBrainz is published as a rung, and that is deliberate: an `External` key is opaque by design (§89 §5) and an
`AudioId` names bytes, so publishing either as a lookup handle would invite a tool to ask a question with no answer.
Both fields are **omitted rather than null** when absent, so a tool tests for presence the way it tests for a locator.

---

## 6. The UI edits the library, not the files

**There is no tag editor.** This closes the question `music-player-tui.md` §1 deferred to #41.

What the UI edits is **library metadata**: a credit, a genre, a rating, a pin, a merge. Those are facts about the
collection and they live in the library whether or not any file exists to carry them — which is precisely why a
recording you do not own can still be credited, rated and filed.

Writing tags is a **separate flow, in the other direction**:

```
library  ──serialize──▶  tags on files
```

Invoked deliberately, over a selection, when you want other programs to see what you know. It is an **export**, and it
has the properties an export has: it can be redone, it can be skipped, and the library does not depend on it having
happened.

That is the whole difference from where this started. "Edit the tag and let the scan pick it up" makes the file the
authority and the library a cache of it. "Edit the library and serialize when you want to" makes the library the thing
and the file a copy — and only one of those survives a second machine.

**When a value is ready to be written back, the rung already says so** (#165). A claim at `TagVariant` came _from_ the
tag, so exporting it is churn; a claim at `MusicBrainz`, `Discogs` or `Manual` is something the library knows and the
file does not, and that is the set worth serializing. No new notion of "settled" is needed for this.

**And the export must be recorded, not merely performed.** A value written into a file and read back by a later scan
becomes evidence for itself. Precedence mostly handles that on its own — a tag enters at `TagVariant` and loses to the
`Manual` claim that produced it, which is why `RecordingRetitled` outranks a scan rather than racing it. What precedence
does not handle is **corroboration**: `identification-lessons.md` §19 is the lesson that names are circular evidence on
a name search and independent evidence on a fingerprint, and an export makes that trap available everywhere. Once the
library has written its own conclusions into the files, a pass that checks the file against an authority the library
already consulted is checking its own homework. Knowing which tags the library wrote is what keeps that answerable.

---

## 7. Import is strict, and the tools are what make a file ready

**A file that cannot be identified is not imported.** It is an error, and the import fails rather than cataloguing
something the library cannot describe.

That is not the library being difficult. Getting an input compliant is the _tool's_ job, and the alternative — a library
that accepts anything and marks it provisional — is a library that fills with entries nobody will ever fix, because
nothing ever forced the question.

So the shape is a **pipeline of passes, ending in one import**:

```
bought download
  → read the path for facts             paths.py     #143, and it must be first
  → normalise the tag formats           tags.py
  → resolve against MusicBrainz         a lookup pass
  → fingerprint what that missed        AcoustID (#57)
  → fill the gaps by hand or by model   whatever the case needs
  → gmuse library import <dir>          strict, and the last step
```

**`paths.py` runs first, and the order is load-bearing** (#143). A path holds facts nothing else records — a mastering
marker on 144 files, a series in one filename — and its strongest signal for a _truncated_ tag is a value of exactly 30
characters **beside a 128-byte ID3v1 block**. `tags.py` exists to strip those blocks. Run it first and the evidence is
gone: on the local library, where it has already run, every truncation suspect is unconfirmable for exactly that reason.

A Bandcamp purchase is the ordinary case: the core tags are there, and a MusicBrainz or Discogs pass and possibly a
fingerprint are what turn "some files with plausible tags" into "something the library can hold". Each of those is a
small tool, and they are expected to multiply — which is fine, because they are all outside the library and none of them
can corrupt it.

**What the minimum actually is has to be learned.** The honest starting point is what the ladder can already answer
with: a recording identity from a MusicBrainz id or a fingerprint, a title, and an artist. Whether an album and a track
number join that list is a question the first few real imports will settle better than this paragraph can.

### What the gate does, and the one door out of it — #160

Stated here since the beginning, and implemented in the opposite direction until #160: `shelf import` catalogued
whatever it could read and rested on `Basis::Audio` whatever no authority named. It then _reported_ the count, which is
how **522 of 6,927 recordings came to rest on their bytes with 479 of them arriving in a single import**. Nobody chose
that. Nothing asked.

`populate` now refuses a file no authority names, and the refusal prints `artist`, `title` and the path — because a
refusal has to be answerable. Every external route in the flow is album-shaped and this material's album fields are its
_least_ reliable: a chart name, a warez stamp, a DJ-pool folder. `artist` and `title` are its most. `Till Dawn` was
refused by every album-shaped route and comes back at score 100 from one MusicBrainz **recording** search on exactly
those two fields.

**The gate is in `populate`, not in the command.** Seven of its eight callers pass the library roots to bring their view
up to date, and `render --write` persists what it walked — so a refusal made in `shelf import` would be undone by the
next render walking the same file straight back in. Reading is exempt on purpose: `query` and `apply` build a scratch
catalogue that is discarded, and a work list has to show the rows that _do_ rest on their bytes, or the pass that exists
to identify them cannot see them.

**`--unidentified` is the door out, and it is not a formality.** A white label, a live rip, a friend's record:
MusicBrainz has never heard of any of them and they belong here. `Basis::Audio` stays. What changed is that landing on
it is something a person says.

### Held, not forgotten — the state a refusal leaves

A refusal that leaves no trace is a dead end. The library would have no record that the bytes exist, every import would
re-refuse them, and there would be nowhere to say which ones somebody is working on — so the only way forward would be
to take them unidentified after all, which is the outcome the gate exists to avoid.

So a held-back file is **described, claimed and held, and bound to nothing**. `EncodingDescribed` says how the bytes are
encoded; `EncodingClaimed` records what its tags said; the holdings say where it is. What is not written is a
`Recording`, because nothing has named the performance — and an encoding bound to a recording minted from its own bytes
is precisely the answer-by-default this section forbids.

**A claim is not a value**, which is `info-panel.md`'s rule. `RecordingCatalogued` asserts that a performance _is_
called something; `EncodingClaimed` says only that a tag said so. On this material those are very different: the album
fields alone yielded a warez stamp as an artist, a chart as a release, and ten 30-byte ID3v1 stumps.

The claim is then **promoted, not consumed**. `shelf query` lists a held-back file as a row with an `encoding`, a
`locator` and no `recording`; a pass proposes an ordinary `identified` against that encoding; and applying it mints the
recording from the basis _and catalogues it from the claim_. The tags were right about the title even when they carried
no id, and re-opening the file to learn again what the log already recorded would be a second door onto one piece of
evidence — `apply` does not read audio.

**Reading is gated too, and exempting it was wrong.** `query` and `apply` build a scratch catalogue that is discarded,
so letting them admit anything looked free. It is not: `populate` under `Anything` does not merely show what exists, it
mints a recording out of the file's own bytes. Doing that in the scratch recreated exactly the row the gate had refused,
and an identification written against it would have carried a merge redirecting an id that existed nowhere but there.

**Rung zero comes before the gate.** `ingest` asks whether these exact bytes have been bound before, and the gate has to
ask it too — otherwise a file the library named long ago is refused on every pass for carrying no id in its tags, and a
relink somebody made by hand is refused by the scan meant to honour it.

**Worked end to end, on the case that opened #160.** `Till Dawn` arrives tagged `artist=Roberto Capuano`,
`title=Till Dawn`, `album=Beatport Techno Top 100 December 2015`, `albumartist=[MARAPCANA.COM]`, no MusicBrainz id — two
of five fields junk, and every album-shaped route in the flow fails on it:

```
shelf import                 1 refused for want of an identity; bytes and claim held
shelf query --unidentified   {"encoding": …, "locator": …, "title": "Till Dawn", "artist": "Roberto Capuano"}
identify propose             identified -> 714d679a…, name score 100
shelf apply --write          4 facts; catalogued as Till Dawn by Roberto Capuano
shelf query --unidentified   0
```

The evidence was in the file the whole time. What was missing was a route that asked about a _recording_ before
cataloguing, and somewhere to keep the file while that question was open.

**The fingerprint rung is in** — #57, `gmuse-tools identify fingerprint`. Over the 203 unidentified files with a copy
here: **32 identified**, 24 where one AcoustID links several MusicBrainz recordings the length cannot separate, 23 where
the link names a different record, 6 for a person, and **118 whose fingerprint AcoustID knows with nothing linked to
it** — DJ-pool material nobody has submitted, which is the honest ceiling of this rung on this library.

A fingerprint is **not** self-corroborating: the score measures the audio against a stored fingerprint, and the
MusicBrainz id on it was submitted by whoever ran a tagger. `identification-lessons.md` §19 has the measurement — built
without a name check the pass confirmed fifteen wrong matches at scores up to 1.00.

### Verifying that the account is still true — `shelf verify`

Identity here is the audio, so the library's whole account of itself rests on **one claim per copy**: these bytes
produce this `AudioId`. Everything else hangs off it — which recording a file holds, which slot it fills, what has been
said about it. Nothing checked that claim until `shelf verify` existed.

It reads every file this device holds, hashes it again, and compares. A file replaced in place, a re-encode written over
its original, a copy restored wrong from a backup: each leaves the log describing audio that is not there, and every id
derived from it silently names the wrong thing. Twenty-two seconds for seven thousand files, which is cheap for the
question.

**Four answers, and they are different questions.** `agrees`; `changed`, which prints both ids because the difference is
the finding; `unreadable`, which is a file that is there and will not decode; and `gone`, which is a holding whose path
no longer exists and says nothing about any bytes. Reporting a moved file as a replacement would send somebody looking
for a corruption that is not there.

A file on disk that no holding names is not reported — that is `import`'s offer, and a different question.

Measured on this library the first time it ran: **7,059 of 7,059 agree**, nothing changed, nothing unreadable, nothing
missing.

### A second copy is reported, not refused — #62

Strictness is about files the library **cannot describe**. A file it describes perfectly well, and has already described
once, is a different question: a re-encode has different bytes by design, so it mints a new encoding and reaches the
same recording through the MusicBrainz id.

That is one recording with two encodings, which is exactly the shape §2.1 settled on for `replace`, and history hangs
off the recording — so it crosses to whichever copy is eventually kept. Nothing is damaged and nothing needs refusing.

What cannot be inferred is **intent**, and there are three of them:

- an **upgrade**, and the old encoding should be retired
- a **duplicate**, and this one should not have come in
- a deliberate **second format**, and both belong

So `import` says so and moves on: `joins a recording already held as N other encoding(s)`. This is the `Uncertain`
answer #62 asks for, and it is the same discipline as the contradiction check (#148) — a rule for picking a winner is a
guess that is wrong sometimes and invisibly so. #35 already cost a 4-star rating to exactly that guess.

**A re-import is not a second copy.** An encoding already in the log says nothing, or the line would print on every
no-op run and stop being read.

### Where a proposal file lives

**Wherever you say.** It is an argument, defaulting to the working directory, and there is no magic location — because
it is a work product rather than application state, in the same family as a `terraform plan -out` file or the output of
`git format-patch`.

Three reasons not to hide it:

- `$XDG_STATE_HOME` is, in this project's own words, "exactly what a backup tool skips" — which is why history was moved
  out of it. A proposal somebody has hand-reviewed is work, not cache.
- the library's `data_dir` syncs between machines, and a half-reviewed proposal should not.
- a tool that writes where it is told is scriptable; one that writes to a fixed directory is not.

`out/` in the repository stops being the default. That is the repo, not a workspace.

---

## 8. Open

_Nothing here at present. `forget` and `relink` moved to §2.1 once the cases were worked (#88)._

---

## 9. Related

`layers.md` — who may talk to whom · `domain-model.md` — what the facts are · `library-sync-design.md` — how the log
merges · `tree-view-design.md` — the query language · #62 (mutation API) · #86 (delete the store) · #87 (a bad copy is a
row)
