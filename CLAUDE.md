# CLAUDE.md

Guidance for Claude Code when working in this repository.

## What this is

`gmuse` (Gabriel's MUSical Experience) is a terminal music player and library manager in Rust with a pure-Rust audio
path — except for a bundled, statically linked libopus, and Signalsmith Stretch for key lock (#482, #501).

**The interaction model started in cmus, and the design has since grown past it** in three directions that matter when
deciding something: the library is an append-only fact log, the player is one view onto an engine that other clients
drive, and the transport vocabulary is derived from DJ software (`docs/design/transport-keymap-spec.md`). "cmus does it
this way" is one piece of evidence in a decision.

**Read [`docs/design/music-player-tui.md`](docs/design/music-player-tui.md) before making design decisions.** It is the
project brief and it is authoritative. Sections marked **INVARIANT** are not to be revised without recording an explicit
decision in its Decision Log (§13).

§1's "decided out" list is a set of decisions, and reopening one takes a Decision Log entry. **Argue about whether a
design is right, and leave scope-creep out of it**: this is a library manager as much as a player, and its scope is
meant to grow. §1 names the directions already decided in — musical key, harmonic recommendation, embeddings and
fingerprinting held by the library model.

[`docs/design/library-api.md`](docs/design/library-api.md) is the contract: **nothing is implicit.** Import, relink and
forget are named operations; a scan reconciles holdings and reads no tags; the UI edits library metadata and writing
tags is a separate export. There is no tag editor.

[`docs/design/ingestion-flow.md`](docs/design/ingestion-flow.md) is **how it works today**: which tool touches a file
and in what order, from a download to a placed row. Read it before importing anything by hand — two orderings are
load-bearing, `ingest` and `identify` are both MusicBrainz and are not the same stage, and §4 lists what the stages do
not cover.

[`docs/design/identification-lessons.md`](docs/design/identification-lessons.md) is a **working document**: what twenty
years of retagging did to this library's metadata, and the rules that came out of being wrong about it. Read it before
writing any rule that reads a tag, a filename or a credit — every entry is a plausible rule that failed on real data,
with the measurement that killed it. §16 is the rules in one place.

[`docs/design/layers.md`](docs/design/layers.md) says which system may talk to which — the librarian, the player, the
scanner and the `tools/` scripts. Read it before adding a caller in either direction.

[`docs/design/playback-programme.md`](docs/design/playback-programme.md) is **built**: who decides what plays next. Read
it before touching the queue, shuffle, repeat or "up next" — the rule it turns on is that **a playback mode is a rule
the librarian answers.** The librarian owns the ordered programme; the engine holds a window of two or three
`(token, path)` pairs and no ordering policy, so there is no `repeat` message and nothing for a UI to read from the
engine. `deck.loop` is a separate feature, which repeats a stretch inside one track.

[`docs/design/decks.md`](docs/design/decks.md) is **built, but for the performance log**: what a deck is, and how DJ
mode fits beside the player. Read it before touching the mixer, routing, rate or anything with a deck in it. Its two
settled rules: **the recorder taps the program bus and nothing else**, so a laptop with one stereo out can cue over its
speakers and still record clean; and **a track's tempo is precise while a deck's target can be a whole number**, with
sync done by the beat grid rather than by stored BPM.

[`docs/design/deck-navigation.md`](docs/design/deck-navigation.md) is **built** (#516–#524, #226): moving through a
deck's track. Read it before binding a key to a deck or adding a way to move a playhead — the rule it turns on is that
**bars are lines and beats are columns**, one focused deck takes the motions, and a motion on a paused deck lands on the
grid while on a playing one it keeps the phase.

[`docs/design/deck-editor.md`](docs/design/deck-editor.md) is **built** (#544–#548, #529): deck mode's surface in view
4, the focused deck's track up close. Read it before drawing a deck's waveform anywhere — the rule it turns on is that
**a motion on a playing deck goes to its ghost**, because moving what the room hears is more often a mistake than not.

[`docs/design/access-layers.md`](docs/design/access-layers.md) is **built in most of its parts**: which layer inside the
librarian may talk to which — the log, the projection, the query, the adapters. Read it before adding anything to a read
path. The rule it turns on is that **a read never touches the filesystem and never folds the log**.

`shelf query` used to do both, and an `artist=` filter returning four rows re-read 7,267 files' tags. It goes through
`librarian::reading` now — snapshot first, fold only on a cache miss, never a scan — and a one-row filter on the live
library costs **0.22s warm, 0.46s cold** (measured 2026-09-13). So the rule holds on that path in the sense that
matters, and "folds only on a miss" is still not "never folds". **The other read paths have not been measured**, which
is what is actually left of this proposal.

[`docs/design/loops.md`](docs/design/loops.md) is **built** (#574–#578): a stretch of a track played again. Read it
before touching a deck's playhead in the render step — the rule it turns on is that **making a loop on a playing deck
never moves the playhead**: `4L` is four bars from the bar it is in, so the music goes on to the out and comes round. A
loop belongs to a target, so a ghost loops on its own.

[`docs/design/performance-log.md`](docs/design/performance-log.md) is an unbuilt **proposal**: a mix as data — every
move, replayable to the same audio. Read it before logging or replaying anything — the rule it turns on is that **a log
records each move as the engine made it**: concrete decks, absolute values, toggles as what they did, so a log replays
the mix itself, under any keymap.

[`docs/design/phrasing.md`](docs/design/phrasing.md) is **built** (#621–#625): mixing in phrases — how much room a mix
has, where a moment on one deck lands on the other, and starts and fixes that keep two phrase grids together. Read it
before showing a distance or quantizing a move to the other deck — the rule it turns on is that **a distance is phrases
and bars, counted on the grid**, and that a landing is scheduled by the render step, never timed by hand.

[`docs/design/sections.md`](docs/design/sections.md) is an unbuilt **proposal** (#626): breakdowns, intros and outros
measured from a track's low end and kept as an analysis fact beside its grid. Read it before showing or acting on where
a track's sections are — the rule it turns on is that **a hint is shown, never acted on**: nothing lands on a section
until a person makes it a mark.

[`docs/design/midi.md`](docs/design/midi.md) is **built** (#604–#613): the Midi Fighter Twister, set up by default for
DJ mode. Read it before binding a controller to anything — the rule it turns on is that **the ring is the parameter,
written back**: the engine writes every value to its knob, so a turn is read as a distance from it and no soft takeover
is needed. Measured on the unit, colour is a note-on on channel 2, where the manual says a CC.

[`docs/design/info-panel.md`](docs/design/info-panel.md) is **built**: the surface that shows what the library says
about one thing and who said it. Read it before adding anything that displays metadata — the rule it turns on is that a
claim is never a value.

[`docs/design/domain-model.md`](docs/design/domain-model.md) is **built, with gaps**: what a library entry is versus
what a file is. Read it before touching `Store`, `scan.rs` or anything keyed by a path. **§8 also says where a name
comes from** — fact names follow the event-sourcing convention, vocabulary terms are MusicBrainz's verbatim, and a
distinction borrowed from SKOS or MADS/RDF is named MusicBrainz's way. Read it before coining a term; the one that
already exists is cheap to miss.

[`docs/design/storage-layout.md`](docs/design/storage-layout.md) is **built, but for the purge**: where files live. One
rule — **the storage tree may use structural facts only**, who made it and what release it is on, never genre, era,
catalog or tempo, because those are browsing and a tree has one dimension. `{file_under}/{album}/{track} {title}`, and
nothing else. Read it before writing anything that puts a file somewhere.

[`docs/design/renderings.md`](docs/design/renderings.md) is a **proposal, partly built**: what leaves the library — the
Plex tree, a work laptop's subset, a transcode. Read it before writing a file anywhere but the master tree. The rule it
turns on is that **the master holds what was acquired, and a rendering is never read back**, which is why tags go into
renderings first rather than into the masters (#165).

## Reports are decision briefs for a person

Several surfaces exist to **find** something and explicitly refuse to resolve it: `shelf copies`, `shelf slots`,
`shelf duplicates`, `shelf names`, `shelf artists`, `joined survey`, and the review files the `tools/` passes write.
Each says so in its own doc, and it is a design position rather than an unfinished feature — the failure mode is not
symmetric. A split is one merge from repaired; a wrong merge is not. A retired copy needs a restore; a deleted one needs
a re-download.

**Their output is a decision brief for a person to act on.** Summarise, count, name the trade-off, and let the person
choose. A bucket that "looks unambiguous" is exactly where this goes wrong, because what looks redundant depends on what
the library is _for_, which the tool does not know.

**The standing example.** `shelf copies` lists one recording held as several encodings, and names the case in its own
help: _"a FLAC bought over an MP3 already held… That is a supported shape… which to keep, or whether to keep both, is
not decidable from bitrate alone."_ Holding one track in several distributions is **wanted** — a FLAC to listen to and
an MP3 that travels, the same record on an album and on a compilation. 53 files were retired on the reasoning that the
library never plays the lossy copy, which was a guess about purpose dressed as a fact about quality. `replace` (#159)
settled that two encodings of one recording is the supported shape, and history hangs off the recording so it crosses
whichever copy is kept.

The same rule holds for `shelf slots`: a disc really can play one recording twice, and a compilation really can carry
two versions.

### A measurement marks a file for replacing, and the file stays where it is

`quality` has a `quarantine` that moves flagged album folders to `~/LowQualityMusic`, and it was run once on 56 albums.
Every one of them is back. That is the right outcome and the wrong mechanism: **the finding was real and the response
destroyed the thing it was reporting on.**

A quarantined album is out of the library, so nothing can play it, nothing counts it, and the reason it left lives in a
manifest beside the tool rather than in the log. A file whose spectrum says `looks like a 128k source` is still the only
copy you have of that record until a better one arrives — and when one does, `replace` (#159) is the move.

**So the measurement is the record.** `Fact::EncodingMeasured` says what the bytes are, it is keyed by encoding so each
copy speaks for itself, and it is queryable — so "these want replacing" is a filter you can run. `analyser` guards a
re-measure, so the answer improves without anything moving.

The 56-album analysis of 2026-09-01 existed only as a TSV in `tools/out/spent/` for nine days, because nothing turned it
into facts. Read `quality-albums.tsv` before assuming the library has never been measured.

## Writing style

These rules cover all prose written for this repo: comments, docstrings, documentation, the guides, commit messages,
issues and pull requests. They are the Writing style of `../sdmxlib/CLAUDE.md`, taken in on 2026-12-08 because the same
habits had grown here: an audit counted about 600 instances of one banned construction in the docs and 1,100 in code
comments.

Write in plain language. State claims directly, in the order the reader needs them. Use subject-verb-object sentences,
concrete nouns, and the actual number, name or mechanism.

Follow these rules from Strunk & White:

- Put statements in positive form.
- Use definite, specific, concrete language.
- Omit needless words.

Avoid these constructions everywhere, headings and titles included:

- **Contrast by negation**: "not X, but Y", "X, not Y", "— not Y", "X isn't the problem; Y is". State Y. Mention X only
  if someone actually holds that view, such as a design document the code reversed.
- **Hook clauses** that read like half a question: "what X doesn't tell you", "the part nobody mentions", "why this
  matters". State the fact the clause points at.
- **Colon reveals**: "The real issue: …", "The point: …". Drop the setup and write the sentence.
- **Punchline structure**: ending a sentence or a list on a twist, a dramatic final item, or a short fragment for
  emphasis.
- **Rhetorical questions** that the text then answers.
- **Framing by what is missing** when you can name what is present or proposed.

Titles (issues, pull requests, headings, commit subjects) name the deliverable as a plain noun phrase or imperative. A
colon only separates a component from the work item.

```text
Bad:  ## Reported, never decided — do not act on a report
Good: ## Reports are decision briefs for a person

Bad:  **Their output is a decision brief, not a work list.**
Good: **Their output is a decision brief for a person to act on.**

Bad:  fix: a playhead on a beat reads as that beat, not the one before
Good: fix: a playhead on a beat reads as that beat
```

Before finishing, reread the output. Rewrite any sentence that delays its point, contrasts with a claim nobody made, or
alludes to a fact instead of stating it. Old prose is rewritten when it is touched.

## The book

`just docs` builds both books; `just docs-serve` serves one with live reload (`BOOK=interaction just docs-serve` for the
other). The `pages` workflow publishes them to GitHub Pages at <https://gabrielgellner.github.io/gmuse/>, started by
hand from `main` (`gh workflow run pages.yml`).

**They hold no second copy of anything.** `tools/build_book.py` derives the chapters from `docs/design/` and
`docs/guides/`, splitting the long documents on their own `##` headings — so a renamed section renames a chapter rather
than breaking one, and there is no paraphrase to go stale. The generator **fails** when a design document is neither
published nor listed in `NOT_IN_ANY_BOOK` with a reason, so nothing goes unpublished by being forgotten.

`tools/book_guard.py` inspects the built HTML, because **`mdbook build` reports a broken include as a warning and exits
0** — a book with a hole in it would otherwise publish itself.

**Two books**, published at `/model/` and `/interaction/` with a landing page between them. The interaction book also
publishes `docs/guides/` — the files the binary `include_str!`s as view 7, so the guide on the web and the guide at `7`
cannot disagree.

`NOT_IN_ANY_BOOK` lists what is in neither and why; the build fails if a document is neither published nor listed.

## Workflow

```sh
just                 # list all recipes
just hooks-install   # do this once per clone
just ci              # the full gate: fmt + lint + typecheck + test + build
just ui [root]       # launch the TUI
just play <file>     # play one file at the line prompt
just bench           # resampler comparison table
just docs            # build both books; `docs-serve` for live reload
just plex [write]    # render the library for Plex onto the NAS, then push ratings and playlists; a dry run by default
```

`just ci` is the quality gate and it runs **locally**. GitHub Actions' `verify` workflow repeats the Rust half on every
pull request, as a second look on a clean machine. On GitLab it ran only by hand, to save shared-runner minutes; a
public GitHub repository's minutes are free.

**The compiler is pinned in `rust-toolchain.toml`**, and `verify` installs what that file names. It was not, and on
2026-11-12 CI's `stable` was one release ahead of this machine: `just ci` passed and `verify` failed twice on lines no
pull request had touched (#386). Upgrading Rust is a one-line pull request to that file.

### Git hooks

`just hooks-install` points `core.hooksPath` at `.githooks/`:

- **commit-msg** — the subject must be a Conventional Commit, because the changelog is built from it
- **pre-commit** — `just fmt-check` and `just leak-check`, so committing stays fast
- **pre-push** — the full `just ci`

Bypass with `--no-verify` sparingly, and say why in the message.

### The repository is public and the library is private

**No report data is committed, ever.** Three scan logs listing 3,490 of the library's files were committed by accident
in September 2026 and deleted a week later. They were still in the history when the repository went public on
2026-10-24, along with a 66-line album list and a genre sample, and taking them out meant rewriting the history and
recreating the repository. That is why every commit hash from 2026-09-02 on differs from the one GitLab has.

A tool's output goes where its caller says (`library-api.md` §7). So the repository refuses report data rather than
relying on where it is written: `.gitignore` ignores the report formats (`*.tsv`, `*.jsonl`, `*.csv`, `*.sqlite`,
`*.postcard`, playlists) anywhere in the tree, and `just leak-check` refuses a commit that tracks one or that has a file
listing more than five library paths. Write reports to `tools/out/`, or outside the repository.

A document may still name an artist or an album as evidence for a rule. What it may not carry is a listing.

## Conventions

### Commits

**Conventional Commits, enforced at commit time.** `.githooks/commit-msg` rejects a subject that does not parse, which
is the only moment it is still free to fix — see below for what it cost to learn that.

Types in use: `feat`, `fix`, `perf`, `refactor`, `style`, `test`, `docs`, `build`, `ci`, `chore`. Use `!` or a
`BREAKING CHANGE:` footer for breaking changes. Adding a type means adding it to the hook **and** to `cliff.toml`, or
the commit passes the gate and then lands in `Other`.

The initial commit predates this convention and is skipped by name. History is conventional from `chore/dev-workflow`
onward.

**A commit that does not parse is listed under `Other`.** `filter_unconventional` was `true`, so a badly typed subject
did not fail loudly — it vanished from `CHANGELOG.md` without a word. Measured: **44 of 383 commits**, dated 2026-09-03
to 09-07 and interleaved with well-formed ones, were invisible; all of them already merged onto a protected `main`,
where a subject cannot be corrected. The catch-all that surfaces them is a _general_ rule and names no commit, which is
what separates it from the per-subject preprocessor rejected below.

The same pass found `cliff.toml`'s merge-skip rule matching `^\w+(\(.*\))?!?: merge `. This project is fast-forward
only, so it has **no merge commits at all** and that rule could never do its job — its one hit in 383 commits was
`feat(model): merge by redirect` (#68), a real feature it dropped. It now matches what git actually writes,
`^Merge (branch|remote-tracking|pull request)`.

### Pull requests

The project moved from GitLab to GitHub on 2026-10-24. **The issue tracker kept GitLab's numbers**: every issue was
imported in order, the closed ones as stubs linking back, so a `#n` in a commit, a comment or a document still names the
same issue. Merge requests were not moved; a `!n` names a GitLab merge request.

`main` is protected: **nothing pushes to it directly**, so every change lands through a pull request. The only merge
method allowed is **rebase and merge** — no squash, no merge commits — and source branches delete themselves. Branch
names follow the commit type: `feat/…`, `fix/…`, `docs/…`, `chore/…`.

**GitHub cannot fast-forward.** Rebase-and-merge writes each commit again, with GitHub as committer and a new hash, even
when the branch is already level with `main`. The authors, subjects and bodies survive, which is what this section is
for; the hashes on the branch do not. So nothing may point at a branch commit and expect `main` to hold it, which is why
`release` tags after the merge rather than `bump` before it.

**Every commit on the branch lands on `main`, so each must be a well-formed Conventional Commit**, as well as the pull
request title. `filter_unconventional = true` drops a badly typed one from the changelog without a word, and that is now
a per-commit risk rather than a per-pull-request one.

In exchange, **the bodies survive**. This repository puts its reasoning in commit messages — the measurement, the thing
that was tried and did not work, the rule that came out of being wrong — and squash kept only the subject line. Ten
well-typed commits are ten changelog entries and ten explanations, rather than one of each.

**One branch per issue, cut from `main`.** Under squash this was a tidiness preference; now it is not, because a branch
carrying two issues' work lands as two sets of commits with no pull request boundary between them in the history.
Reusing a long-lived branch for successive merge requests is how `b5f9bdb` came to contain `shelf compact` and six
design-doc commits under a title about blast radii — which was unfixable, for the reason below.

**A merged commit cannot be corrected.** Rewriting one is a force-push by definition and `main` is protected precisely
so that cannot happen. It has bitten twice: `18511bf` (the #151 fix, an untyped title) and `b5f9bdb` (a squash that
swallowed a whole branch). That is a cost worth accepting rather than working around — a `cliff.toml` preprocessor
special-casing a subject line would be a permanent wart describing a historical accident.

**That still holds, and it is not what the `Other` group is.** A preprocessor rewrites one named subject so it pretends
to parse; the catch-all names nothing and claims nothing, it just declines to throw away a commit it cannot type. The 44
stay untyped in the changelog, which is accurate — they _were_ untyped. What changed is that the failure is now visible
instead of silent, and `.githooks/commit-msg` means the bucket describes history rather than licensing more of it.

### Configuration and theming

`config.toml` holds **settings** and **theme** as TOML, and **key bindings as command strings** — one command language
for the config, `:bind` and the `:` line, per §6. Adding a setting means adding a `SettingKey`.

The UI must never name a colour. Ask `theme.get(Role::…)` and add a `Role` if none fits; `Color::` literals belong only
in `theme.rs`'s defaults. See `docs/inspiration/` for where this came from. That folder is read for **navigation and
layout, keybindings, and TUI architecture only** — the player and audio path are settled by §1–§5, and nothing there is
adopted for storage, streaming or audio backends.

### Formatting

- **Rust** — `cargo fmt`, edition 2024 (`rustfmt.toml`)
- **Markdown** — `prettier`, `proseWrap: always`, `printWidth: 120` (`.prettierrc`)
- **YAML** — `yamllint`, 120 columns (`.yamllint.yml`), run by `just lint-yaml` and part of `just check`

`CHANGELOG.md` is in `.prettierignore`: git-cliff owns that file.

Run `just fmt` to fix both. Markdown tables get normalised by prettier, so do not hand-align them.

### Releases

git-cliff builds the changelog from commit history:

```sh
just changelog-preview   # what would land
just next-version        # what the version would become
just bump                # cut chore/release-vX.Y.Z, bump every crate, write CHANGELOG.md, commit
git push -u origin HEAD && gh pr create --fill
just release             # on main, once merged: tag the merged release commit, push it, create the GitHub release
```

**A release is a pull request, because nothing can push to `main`.** This is where the flow differs from plv's: `bump`
runs on a branch it cuts itself, and the bump commit lands through a pull request like any other. **The tag is made
after the merge**: rebase-and-merge writes the release commit again, so a tag made on the branch would point at a commit
`main` never holds. `release` finds `chore(release): vX.Y.Z` on `origin/main`, tags it, and refuses until it is there.

`bump` uses `cargo set-version --workspace`: every crate carries its own `version`, and without the flag only the root
moves. The first release needs an explicit version (`just bump v0.1.0`) because there is no tag to bump from; after that
git-cliff derives it from the commit types, and a hand-picked one overrides it when that answer is wrong.

## Code style

From §12 of the design doc, and these are load-bearing:

- Prefer explicit typed layers over abstraction. A trait with one implementor is a struct.
- Parse at the boundary — strings become typed values at the edge, and nothing downstream handles a raw string.
- **No async.** Threads and channels. No `tokio`, no `async-std`.
- **No `unsafe`, with three exceptions that are not the one this rule used to name.** It said "outside `src/audio/`, and
  there only where cpal requires it", and #213 found that doubly wrong: there is **no** `unsafe` in the audio path at
  all — cpal's callback API never needed any — and there are two elsewhere, both forced by a signature rather than
  chosen. `rt_guard.rs` must write `unsafe impl GlobalAlloc` because the trait is unsafe, and `engine/socket.rs`'s tests
  must wrap `std::env::set_var`, which edition 2024 made unsafe. The third is chosen: `crates/gmuse-stretch` calls
  Signalsmith Stretch's C++ for key lock (Decision Log, 2026-12-02), and every foreign call stays in that one crate.
  Adding a fourth needs a Decision Log entry.
- `thiserror` enums per module. `anyhow` only in `main`.
- **Do not add a dependency without recording it in the Decision Log** with a one-line rationale.

## The audio callback is real-time — INVARIANT

Inside the cpal callback, these are forbidden without exception: heap allocation, locking, any syscall (including
logging), panicking, and unbounded loops. It may only read the `rtrb` consumer, write to the output slice, and update
atomics. On underrun it writes silence and bumps a counter.

Violating this produces clicks and dropouts that **will not show up in tests** — only in listening. Anything expensive
(decoding, resampling) belongs on the decoder thread.

## A test is finished once it has been seen to fail

**Revert the fix, run the test, watch it fail, put the fix back.** A minute, and it is the only thing that separates a
test from a comment. Five tests in one day ran, passed, and could not have failed — the Decision Log entry of 2026-09-12
lists them and why this codebase invites it.

The shape is always one of two. A predicate that is **vacuously true**: `assert!(0 <= 0)` because the thing it counted
was empty, or "every X is named" over a list that parsed to nothing. Or a harness that **silently does less than it
claims**: no test matched the filter, no client connected, no lock was taken, no process started.

So write the second assertion, the one that proves the instrument was attached: `assert!(variants.len() > 50)` before
checking which are named, `assert!(found >= 10)` before checking what they call, `assert!(before > 0)` before checking
that a count did not grow. Four of the five would have died to that line.

This bites here rather than everywhere because the interesting claims in this project are **absences** — no path crosses
the wire, no second appender, no command accepted and ignored — and an absence is asserted by showing a set is empty.
`assert!(x.is_empty())` passes identically whether nothing is wrong or nothing was looked at.

**And the second assertion has to be computed some other way than the thing it vouches for** — the 2026-09-24 entry,
which found five more green-against-broken-code tests where **four already had one**. The instrument must be able to
fail while the claim passes, and the claim while the instrument passes; if one can only fail when the other does, it is
the claim written twice. Ask `under_cursor` directly rather than comparing two focuses; assert
`View::ALL[3] != View::Playlist` as pure data rather than comparing two `Ui`s; read the version before the change rather
than hard-coding the one you expect.

**The tell:** sabotage the fix, and if the _instrument_ is what fires — with a message blaming the fixture — the two are
the same assertion. And **make the sabotage targeted**: a test can survive deleting the whole function and still be
vacuous for the line that matters, so break the smallest thing that makes the claim false.

## A claim that nothing checks is the fourth way to be green and wrong

§13's testing rule covers a predicate that is vacuously true and a harness that does less than it claims. **A sentence
in a comment is the one with no instrument at all** — it fails silently, and an audit found ten of them in one afternoon
(#250, #252).

Two checks run in `just ci`, in `tests/the_claims_we_can_check.rs`:

- **An unreachable `pub fn` must say why it is here.** `dead_code` never fires for a `pub` item in a library crate, so
  `clippy -D warnings` cannot see one — which is how §7.10's disconnect policy went unimplemented with only an
  unreferenced `over_limit` to show for it. A `//` comment or a `reason =` both count; the requirement is that a reader
  gets an explanation.
- **A deferral must name an issue.** Not that the issue is open — only that one is cited, because a deferral with no
  owner can never be checked.

`just stale-claims` asks the tracker which of those issues have closed. **A recipe and not a test**, because a test
needing the network gets ignored and an ignored test looks like coverage. Its output is a brief for a person: a comment
may cite the issue that created a rule as well as the one that would finish it.

None of this catches the §4.2 shape — a gate that named a thing that existed rather than a capability that did not. That
one has only advice to guard it: **name the condition a gate waits for.**

## Measurement

Two lessons already paid for, recorded in the design doc's Decision Log:

- **Measure inside the running player.** A benchmark that resamples as fast as possible understated the real cost by
  3–5×, because the decoder thread sleeps between packets and filter tables go cold.
- **Target: steady-state playback under ~1% of one core**, at or below `afplay`. This runs in the background while the
  user works.

Verify playback against `ffprobe` durations and require an underrun count of zero.

## CLI

Options are parsed with clap (derive), and each also reads an env var as a fallback:

| Flag             | Env                | Effect                                                         |
| ---------------- | ------------------ | -------------------------------------------------------------- |
| `-d, --device`   | `GMUSE_DEVICE`     | Output device, matched by substring on the id                  |
| `-r, --rate`     | `GMUSE_RATE`       | Force the device sample rate (to measure SRC cost)             |
| `-q, --resample` | `GMUSE_RESAMPLE`   | `fast`, `balanced`, or `high`                                  |
| `--recordings`   | `GMUSE_RECORDINGS` | Where `:record` writes; `~/Music/gmuse` by default (#412)      |
| `-v, --volume`   | —                  | Initial fader position, 1.0 is unity (see §13)                 |
| `--no-attach`    | `GMUSE_ATTACH=0`   | Keep playback in this process; attaching is the default (#233) |
| `--no-lock`      | —                  | Start even if another gmuse holds the lock                     |

**This table lists the options an env var backs.** The subcommands are `shelf` (18 library operations), `engine`, `ctl`,
`events` and `media-keys`, and `gmuse --help` is the authority on all of them — #247 is where the docs stop lagging it.

**`--remote` is gone** (#243). `gmuse ctl <method-or-line>` replaced it, and the two overlapped for longer than intended
because `ctl` existing was mistaken for `ctl` being able to do `--remote`'s job: a status bar polls, and no method
reported playback state until `playback.get`. `gmuse ctl engine.shutdown` stops a running engine;
`gmuse ctl playback.get '{"format":"{title}"}'` is what a status bar asks. Params are a JSON word after the method,
because everything after the command is taken as part of the command.

**The keyboard's media keys are a client of the engine.** `gmuse media-keys` is a second process the engine starts
beside itself on macOS (`crates/gmuse-mediakeys`): it tells the system what is playing and turns a key into the request
`ctl` would send. `gmuse engine --media-keys=false` or `GMUSE_MEDIA_KEYS=0` leaves the keys alone, and `--null-audio`
never starts it. Anything OS-shaped for transport goes there.

**The engine comes back where it was.** It writes `$XDG_STATE_HOME/gmuse/engine.toml` — one recording and a position —
and a restarted engine loads that track there and leaves it paused, so there is something for a media key to play with
no view open. The queue is still not kept (#321). `gmuse engine --resume=false`, `GMUSE_RESUME=0` or `--no-resume` start
empty, and a `--null-audio` engine neither resumes nor remembers unless given `--resume`.

**Use clap with the derive API for anything CLI-shaped.** Parsing belongs at the boundary (§12): flags become typed
values in `cli.rs` and travel down as `PlayerConfig`, so nothing below reads the environment or handles a raw string.
The same rule applies to the `:` line — a line becomes a typed `Command` before anything acts on it.

## Building

Needs `cmake` for the bundled libopus and a C++17 compiler for key lock's Signalsmith Stretch.
`cargo build --release --no-default-features` drops both, and with them Opus and key lock. Always build and test in
**release** mode — debug builds are too slow to play audio without dropouts.
