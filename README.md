# gmuse

[![verify](https://github.com/gabrielgellner/gmuse/actions/workflows/verify.yml/badge.svg?branch=main)](https://github.com/gabrielgellner/gmuse/actions/workflows/verify.yml)
[![book](https://img.shields.io/badge/book-gmuse-blue)](https://gabrielgellner.github.io/gmuse/)
[![release](https://img.shields.io/github/v/release/gabrielgellner/gmuse)](https://github.com/gabrielgellner/gmuse/releases)
[![rust](https://img.shields.io/badge/dynamic/toml?url=https%3A%2F%2Fraw.githubusercontent.com%2Fgabrielgellner%2Fgmuse%2Fmain%2Frust-toolchain.toml&query=%24.toolchain.channel&label=rust)](rust-toolchain.toml)
[![license](https://img.shields.io/badge/license-GPL--3.0--or--later-blue)](LICENSE)

**_G_**abriel's **_MUS_**ical **_E_**xperience.

A terminal music player, library manager and two-deck DJ mixer for a local music library, written in Rust. The audio
path is Rust apart from two C/C++ libraries, both optional: libopus for Opus files, and Signalsmith Stretch for a deck's
key lock.

The interaction model started from [cmus](https://cmus.github.io/) — its views, its next-track semantics, its command
and keybinding layer — and cmus remains the reference for what a terminal player should feel like. It is no longer the
shape the design is fitted to: the library is an append-only fact log rather than a tag reader, the player is one view
onto an engine other clients can drive, and the transport vocabulary is derived from DJ software rather than from cmus's
bottom row. Where the two disagree now, cmus loses. The look and the mixer take after
[vimtracker](https://github.com/gabrielgellner/vimtracker), a tracker by the same author.

## Documentation

The documentation is published as two books at **<https://gabrielgellner.github.io/gmuse/>**:

- **[The interaction model](https://gabrielgellner.github.io/gmuse/interaction/)** — the guides, which the program also
  shows as view 7, and the design behind the interface: the tree, the query language, the keymap, the decks, phrasing
  and MIDI.
- **[The information model and the layers](https://gabrielgellner.github.io/gmuse/model/)** — the library: the domain
  model, the library API, the layers and who may call whom, storage, and renderings.

Both are built from `docs/design/` and `docs/guides/` and published from `main` by hand (`gh workflow run pages.yml`),
so a change merged since the last run reaches the source before it reaches the book. The full brief, its invariants and
the decision log are [`docs/design/music-player-tui.md`](docs/design/music-player-tui.md).

## Status

| Part                                             | State                                                                     |
| ------------------------------------------------ | ------------------------------------------------------------------------- |
| Audio path — decode, resample, gapless, Opus     | ✅ works                                                                  |
| The TUI — browse, search, queue, rate, play      | ✅ works                                                                  |
| The library — an append-only fact log            | ✅ works; import, scan, relink and forget are named operations            |
| `gmuse-tools` — the Python passes over the log   | ✅ works, through a PyO3 binding that needs no engine                     |
| The engine — one process, many views             | ✅ works; the TUI, `ctl`, `events` and the media keys are all its clients |
| Two decks, a DJ mixer, sync, key lock, recording | ✅ works; see [Two decks](#two-decks)                                     |
| Beat grids and tempo                             | ✅ measured by `gmuse-tools beats`, kept as facts                         |
| Plex and other renderings of the library         | ✅ `just plex`; ratings, plays and playlists go both ways                 |
| Harmonic suggestions for the next track, MIDI    | designed, not built                                                       |

`gmuse` runs the TUI, which attaches to an engine and starts one if none is listening — so quitting the view does not
stop the music. `gmuse engine` runs that daemon in the foreground, `gmuse ctl` sends it one command, and `gmuse events`
prints its event stream as NDJSON. `gmuse ctl engine.shutdown` stops it. A restarted engine comes back on the track it
was playing, where it was, paused.

On macOS the engine starts `gmuse media-keys` beside itself, so the keyboard's play, next and previous keys drive it and
Now Playing shows the track and its cover.

The TUI needs a terminal that speaks the kitty keyboard and graphics protocols —
[kitty](https://sw.kovidgoyal.net/kitty/) itself, or one that implements them — for Cmd keys and for waveforms drawn in
pixels; elsewhere it falls back to text.

## Two decks

gmuse has two modes. **Listening** is a music player: a queue, gapless, one track after another. **DJ mode** (`:dj`) is
two decks and a mixer, and the track that was playing moves onto deck a at the same place without a gap; `:listen` hands
the deck you are hearing back to the player and the queue.

- **The mixer** (view 4) is a DJ mixer: per deck, a trim set from ReplayGain, a three-band isolator EQ with kills, a
  one-knob filter, and a fader by a stereo meter, the two decks mirrored so their meters meet in the middle. Every knob
  is a field — `=` `-` `+` `_` (or Cmd-l h k j) step it, `i` types a value, `dd` takes it to its least.
- **Sync** keeps a deck on the other's beat by the two tracks' beat grids, nudging and jumping as needed; a synced deck
  started while the other plays waits for its next beat. **Key lock** moves a deck's speed without its pitch.
- **Seeing and moving**: each deck's waveform, its title, key and tempo, which beat of the bar it is on; an _in time_
  view of both decks scrolling past one playhead with their beats ticked, to line them up by eye. The waveform is a
  field to jog by beats and bars, a deck can be put before its first beat to lead in, and hot cues are vim marks (`m a`,
  `' a`).
- **Recording** (`:record`) writes the program bus — what the room hears, never the headphones — so a laptop with one
  stereo output can cue on its speakers and still record clean.

[`docs/guides/two-decks.md`](docs/guides/two-decks.md) is the whole of it, and it is also view 7 inside the program.
Beat grids come from `gmuse-tools beats`; a track without one plays and mixes but cannot be synced.

## Building

Requires a Rust toolchain (the version is pinned in `rust-toolchain.toml`), **`cmake`**, which builds the bundled
libopus, and a **C++17 compiler**, which builds Signalsmith Stretch:

```sh
brew install cmake        # or your platform's package manager; Xcode's tools or g++ for C++
just ui ~/MusicLibrary    # open the TUI on a library root (or set `library` in the config)
just ui                   # later runs remember it
```

```sh
just listen               # play with session logging on
just log                  # what the last session recorded
just ci                   # the full gate: format, lint, test, build
```

`just --list` shows the rest. Always build in release mode; a debug build is too slow to play without dropouts.

To build without Opus or key lock, and so without a C or C++ compiler:

```sh
cargo build --release --no-default-features
```

## Formats

MP3, FLAC, Ogg Vorbis, WAV, AAC/M4A, ALAC via [Symphonia], and Opus via [`symphonia-adapter-libopus`] (bundled libopus,
statically linked).

## The book

Two books at <https://gabrielgellner.github.io/gmuse>:

- **[The information model and the layers](https://gabrielgellner.github.io/gmuse/model/)** — what a library entry is,
  as against a file, and which part of the program may talk to which.
- **[The interaction model](https://gabrielgellner.github.io/gmuse/interaction/)** — how the player is driven, and the
  guides the program itself ships.

Build them with `just docs`.

They are rendered from `docs/design/` and `docs/guides/` rather than retold, so they cannot drift from the documents
they publish.

## Design notes

The engine is three threads, and the split is not negotiable — it is what determines whether playback is glitch-free:

```
control thread       decoder & loader threads    audio callback (cpal, RT)
──────────────       ────────────────────────    ─────────────────────────
the socket,    cmd   demux, decode, resample     drain the ring, render the
the queue,     ───▶  push frames to rtrb;   ───▶ decks, run the strips and
the librarian  ◀───  a deck's whole track        the mixer, meter, write
               evt   decoded into memory         to the device; atomics only
```

The real-time callback allocates nothing, takes no locks, makes no syscalls and never panics. It does run the mixer: the
decks are rendered there, from tracks decoded whole beforehand, because two decks kept in time must be read at the same
moment. Everything else expensive — decoding, sample-rate conversion for the player — happens on the decoder thread.
Views — the TUI, `ctl`, the media keys — are other processes, on a Unix socket.

### Sample-rate conversion

The device is opened at its preferred rate and stays open, and audio at another rate is resampled. Output devices
advertise disjoint rate sets: a Bluetooth sink may offer only 16k and 44.1k while every Opus file is 48k.

Quality is selectable (`GMUSE_RESAMPLE=fast|balanced|high`, default `balanced`). `balanced` uses rubato's FFT resampler,
which is both cheaper and cleaner than a long sinc for the fixed ratios a music player deals in. A speed off 1.0 uses
the varispeed sinc.

### Cost

Steady-state playback, measured on an M5 MacBook Air:

|                            | % of one core |
| -------------------------- | ------------- |
| gmuse, Opus + FFT resample | 0.55%         |
| gmuse, MP3, no resample    | 0.65%         |
| `afplay` (macOS native)    | 0.75%         |
| `ffplay -nodisp`           | 1.00%         |

The target is to stay at or below `afplay` — this is meant to run in the background while you work. Mixing costs more,
and only while you mix: two decks playing are about 1% of a core, each deck's engaged EQ about 0.3% more, and each
key-locked deck about 1%.

## Using it

```
gmuse [OPTIONS] [COMMAND]
```

With no command it opens the TUI, attached to the engine (starting one if none is running). The commands are `shelf` —
the library's own operations: `import`, `scan`, `apply`, `query`, `verify` and more — `engine`, `ctl`, `events` and
`media-keys`. `gmuse --help` and `gmuse <command> --help` are the authority on every flag; the options that also read an
environment variable are listed in [CLAUDE.md](CLAUDE.md#cli).

**The TUI is vim-shaped.** Views are numbered tabs: **1** the library tree (**2** draws it flat), **3** playlists, **4**
the mixer, **5** every setting as a field, **6** saved views and collections, **7** the guide, **8** what the library
says about the thing under the cursor and who said it. `gq` opens what will play next along the bottom. `j`/`k`, counts,
`gg`/`G`, the `z` fold family, `/` search as you type, registers, `u` undo and `:` with completion all work as they do
in vim.

**`space` is the leader**, and pressing it — or `g`, or `z` — lists every key that can follow and what it does, read off
the binding table. `<leader>f f` finds anything in the library, `<leader><leader>` picks a view. Transport lives behind
the leader: `<leader>z` previous, `<leader>x` play/pause, `<leader>c` cue, `<leader>v` next; `Enter` plays the track
under the cursor. `<leader>a` and `<leader>b` are the two decks.

**Finding music is one language.** `:view in="Dance"` shows what a collection holds, `:view genre*="techno" & bpm>=124`
is a question, and the two compose; `:view save <name>` keeps one. The same expressions filter, sort, group the tree
(`:view levels genre@1,artist,album`), and fill smart playlists. Ratings (`:rate 1`–`5`), plays and everything else you
decide are facts in the library, not tags in the files, so they survive a move, a re-encode and a second machine.

The guides are the full reference, and the same text is view 7 inside the program:

| Guide                                                         | What it covers                                     |
| ------------------------------------------------------------- | -------------------------------------------------- |
| [Moving around](docs/guides/moving-around.md)                 | the views, motions, the leader, settings as fields |
| [The library tree](docs/guides/the-library-tree.md)           | levels, folds, and what a row is                   |
| [Finding things](docs/guides/finding-things.md)               | the picker, search, `:view` and the filter fields  |
| [Saved rules](docs/guides/saved-rules.md)                     | smart playlists and saved views                    |
| [Building playlists](docs/guides/building-playlists.md)       | playlists, the queue, registers                    |
| [What the library says](docs/guides/what-the-library-says.md) | the info view, and who said what                   |
| [Format strings](docs/guides/format-strings.md)               | how a row and the status line are written          |
| [Two decks](docs/guides/two-decks.md)                         | DJ mode, the mixer, sync, key lock, recording      |

## Configuration

`$XDG_CONFIG_HOME/gmuse/config.toml`. Settings and theming are TOML tables; key bindings hold **commands**, the same
language the `:` line takes — so anything you can type at the prompt, you can bind.

```toml
library = ["~/Music"]              # where your music is
view = 'in="Dance"'                # the view at startup

[settings]
shuffle = true
scope = "album"                    # all | artist | album (or outer | inner)
which_key_delay = 300              # ms before a prefix shows what can follow it

[keys.common]
"^n" = "next"
"M-f" = "seek +30"

[format]
now_playing = "{artist}[ — {album}] — {title:.40}"

[theme.palette]
accent = "magenta"

[theme.styles]
border_focused = { fg = "accent", mods = ["bold"] }
```

The UI never names a colour: every style is a role in the theme, and
[`examples/catppuccin-frappe.toml`](examples/catppuccin-frappe.toml) is a complete one. Unknown tables, settings and
styles are **errors**, reported with where they are, and the rest of the file still loads. See
[`examples/config.toml`](examples/config.toml) for every option, and view 5 for every setting in force — each one a
field you can change in place.

## The library

The library is an **append-only log of facts** — what was imported, what MusicBrainz identified, which genres and
collections a recording is in, every rating and play — and what the program shows is folded from it. Nothing is
rewritten; a correction is a newer fact. A file's tags are evidence an import weighs, not the truth, and a scan reads
none.

- **Music comes in by `gmuse shelf import --write`.** A scan reconciles what this device holds with what is on disk and
  reads no tags; at startup gmuse says how many files are on disk and not yet in the library.
- **A track is its audio, not its path.** Move or rename files and `gmuse shelf scan --write` records where the bytes
  now sit; the history follows the recording, so nothing is lost and nothing needs pairing up.
- **Several machines share one library.** Each device appends to its own `log-<device>.jsonl`, so syncing the directory
  has nothing to merge; the logs are read together, ordered by a hybrid logical clock, so a machine whose clock runs
  fast does not win every disagreement.
- **Reports are briefs, not work lists.** `shelf copies`, `duplicates`, `slots`, `artists` and `names` find things and
  decide nothing; [`docs/design/library-api.md`](docs/design/library-api.md) is the contract.

Three directories, divided by **worth** rather than by kind:

|                         | holds                                                           | recoverable?                    |
| ----------------------- | --------------------------------------------------------------- | ------------------------------- |
| `data_dir`              | the library's log — every fact, rating and play — and playlists | **no** — it is what you decided |
| `$XDG_STATE_HOME/gmuse` | the session, the engine's resume point, this machine's id       | yes — it is where you were      |
| `$XDG_CACHE_HOME/gmuse` | snapshots of the folded library, and measurements               | yes — refolded from the log     |

`data_dir` defaults to `$XDG_DATA_HOME/gmuse` and is the one you want in a backup. It is a setting because where your
decisions live is a personal answer (`data_dir = "~/MusicLibrary/.gmuse"`), and changing it moves nothing by itself:
gmuse says what is left behind, and `gmuse --migrate-data` moves it.

## Playlists

View 3 has two panes: the playlists on the left, the open one's tracks on the right. A playlist is an **M3U8 file** in
`<data_dir>/playlists`, with paths relative to it, so other players read it and one dropped in from another program
appears. Edits — `a` adds, `dd` cuts, `yy` copies, `p` puts — are written immediately, and `u` undoes per playlist.

A **smart playlist** is a saved rule — a filter and a sort — that fills view 3 and leaves the library as it was. It is a
live query, re-answered when a rating or a play changes what it would hold:

```toml
[playlists.neglected]
where = "play_count=0"
sort = "random"

[playlists.best]
where = 'rating>=4&genre*="jazz"'
sort = "-rating, artist, album, track"
```

`:playlist open <name>` opens either kind, and `:freeze <name>` keeps what a rule holds now as a collection. See
[Saved rules](docs/guides/saved-rules.md) and [Building playlists](docs/guides/building-playlists.md).

## Licence

GPL-3.0-or-later. See [LICENSE](LICENSE). Signalsmith Stretch and Signalsmith Linear, in
[`crates/gmuse-stretch/cpp`](crates/gmuse-stretch/cpp), are MIT, with their licences beside them.

[Symphonia]: https://github.com/pdeljanov/Symphonia
[`symphonia-adapter-libopus`]: https://crates.io/crates/symphonia-adapter-libopus
