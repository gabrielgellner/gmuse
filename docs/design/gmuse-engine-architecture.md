# GMUSE Engine / IPC Architecture

**Status:** Draft v0.2 (2026-09-11) **Audience:** implementing agent and project author **Scope:** process model, engine
threading, control-plane protocol, the library plane's interface, performance input, sample-accurate scheduling,
automation, and the view clients. **Out of scope (separate documents):** the library's _domain model_, query-language
semantics, sync architecture, and two-deck DJ mode.

v0.2 adds §8, the library plane. v0.1 scoped the library out entirely, which read as though the librarian did not exist
— and a document that fixes process boundaries cannot leave out half of what the process holds. What is out of scope is
the **model**; what belongs here is the **interface**: who reads, who writes, what crosses the socket, and what the
engine publishes when the library changes.

Normative keywords (MUST, MUST NOT, SHOULD, MAY) follow RFC 2119. Rust type sketches are illustrative: field names and
serde layout may change, but the boundaries and invariants may not change without revising this document.

Items marked **[verify]** are claims about third-party library behaviour that were not confirmed against current docs.
Check them before depending on them.

---

## 1. Summary

GMUSE is split into one long-running **engine** process and any number of **views**. The engine owns all domain and
audio state. The views are the TUI, the Neovim plugin, the CLI, and later an agent/MCP adapter and a macOS media-key
adapter. Views talk to the engine over a local Unix domain socket. Playback continues when views attach and detach, as
with tmux or mpd.

The engine has four planes and one feedback path.

- **The control plane** connects views and the engine through JSON-RPC 2.0 messages framed as NDJSON on a Unix socket.
  It is flexible, introspectable, and not time-critical. It carries commands, queries, subscriptions, and events.
- **The performance plane** carries MIDI (and later OSC) input through an engine input thread to the real-time audio
  callback. It never touches the socket or the control thread.
- **The audio plane** is the real-time callback: decks, mixer, scheduler, DSP, and the cue and master buses.
- **The library plane** is the librarian: the fact log, the projection folded from it, and the named operations that
  write. It lives in the engine process but is otherwise as separate from the audio plane as the two are from each
  other, and it is the one plane with a **second, non-socket access path** for bulk reads (§8).
- **The feedback path** runs from the RT callback to the control thread and then to views. It carries throttled,
  coalesced state for display.

**Guiding rule:** views send _intents_ and render _extrapolated state_. Anything timed to the sample or to a human
gesture lives inside the engine, next to the audio clock. The socket carries no audio-rate data and no timing.

**Precedents:** tmux (client/server in one binary, auto-starting server), mpd with ncmpcpp/mpc (including mpd's `idle`
subscription), Mopidy (a core with swappable frontends), `cmus-remote`, LSP and MCP (JSON-RPC between an engine and many
clients), and the router control-plane/data-plane split.

"Engine" here means the process, not the audio path: it holds the librarian as well. The two are separate subsystems
that happen to share an address space, for the reason §8 gives — the player consults the library continuously, and a
process boundary there would buy nothing.

This document revises the earlier three-thread invariant (UI, decoder, RT callback). The UI thread moves out of the
process, and its role inside the engine becomes the **control thread**. The decoder and RT callback invariants are
retained and made stricter. **That revision is not authorised by this document**: `music-player-tui.md` marks the
three-thread architecture INVARIANT, and its 2026-08-31 entry names it as one of three boundaries that may move only
when "argued and recorded here". This document is the argument; the Decision Log entry in that brief is what makes it
so, and it must be written before any of this is built.

---

## 2. Goals and non-goals

### Goals

- Several simultaneous views of one engine, all using the same public protocol.
- Every user-visible action is a named, typed, scriptable command, reachable from keys, the socket, the CLI, and the
  agent.
- DJ mode with sample-accurate quantized actions, low-latency MIDI performance input, a two-bus mixer (master and
  headphone cue), automation lanes, and mix recording.
- An engine that runs headless with a null audio backend, for tests and CI.
- No async runtime.

### Non-goals

- Network transparency. The socket is local only; there is no TCP listener.
- Multi-user access control beyond filesystem permissions on the socket.
- Streaming audio over IPC.
- Windows support.
- Real-time performance control _from views_. Views may edit automation and send control-plane parameter changes, but
  live gestures come from the performance plane.

---

## 3. Invariants

These are normative. A change that violates one requires revising this document first.

**I1. The engine never blocks on a view.** No engine thread may wait on a client socket write, a slow client, or
client-side state. Per-client output is bounded and non-blocking (see §7.10).

**I2. The RT callback is real-time safe.** It does not allocate or free memory, take locks, perform syscalls or file
I/O, log through a blocking logger, run unbounded loops, or **panic** — a panic across the cpal FFI boundary is
undefined behaviour, which is why the older statement of this rule listed it and why restating the rule may not quietly
drop it. It communicates only through lock-free SPSC rings (rtrb) and atomics or lock-free snapshots. Heap objects that
the RT side retires, such as old deck buffers or replaced lanes, are sent back over a ring and dropped on another
thread.

**I3. Each ring has one producer.** rtrb is single-producer, single-consumer. Each thread that sends to the RT callback
has its own ring (§5.2). Never share a producer handle between threads.

**I4. Each ingress has a single parse boundary.** Every ingress (socket JSON, `cmd.exec_line` text, CLI arguments, MIDI
bytes, and the keymap inside each view) parses into typed domain values exactly once, at its edge. Nothing downstream
handles untyped data. This extends the existing "typed `Command` enum as single parse boundary" decision.

**I5. There is no async runtime.** Use std threads, blocking Unix-socket I/O, and channels.

**I6. The control thread does only cheap state transitions.** Library queries, analysis, decoding, and file I/O run on
worker threads against snapshots. A cue press must never wait behind a query (head-of-line blocking).

**I7. Performance input never goes through the control thread or the socket.** MIDI and OSC go from the input thread to
the performance ring to the RT callback.

**I8. Timing never depends on message arrival.** A command that must happen at a musical moment carries a `When` (§10),
which the engine resolves against the audio clock. Arrival latency is therefore irrelevant for quantized actions.

**I9. Wire commands are context-free.** Commands carry explicit identifiers, never view state such as the cursor,
selection, or current pane. A view resolves "the thing under the cursor" into IDs before sending.

**I10. Only stable identities go on the wire.** Internal arena indices (`TrackId(u32)`) are never exposed bare. See
§7.6.

**I11. Every view is a protocol client, including the TUI.** No frontend gets privileged in-process access to the
engine's control or performance state, and no view holds authoritative state. A frontend that bypasses the protocol lets
the protocol decay. **Library reads are the one exemption, and are governed by I15 rather than by this rule.**

**I12. No audio-rate data crosses the socket.** Samples, per-sample positions, and meters at audio rate never go over
IPC. Waveform overviews and beat grids are analysis artifacts, sent once per track load.

**I13. The reported position is the sounding position.** Playback positions published to views are compensated for
output latency (§11.5).

**I14. The audio side owns performance state.** Fader, EQ, rate, crossfader, gain, and jog state live on the RT side.
The control thread and views hold read-only copies that come through the feedback path.

**I15. Library reads may bypass the socket; library writes may not.** A `shelf` read subcommand, `gmuse_core`, or a
Python tool may open the library directly and read it, with no engine running. Every **write** is one of the named
operations (§8.4) and goes through the librarian, which is the process's single appender. A direct read may be stale,
and that is safe by construction: nothing it produces is believed without being re-checked against current state when it
is applied (§8.3).

**I16. The control thread never folds and never scans.** It holds an `Arc<Catalogue>` and reads it. Folding is librarian
work, published by atomic swap (§8.5); a scan is a librarian job (§8.9). A full fold is hundreds of milliseconds, which
I6 does not permit.

**I17. Only user-facing grains cross the wire.** A recording is what a person chooses and may be referenced by a view; a
holding is which bytes on which device and may not. The librarian resolves one to the other (§8.6).

---

## 4. Components and process model

### 4.1 Process diagram

Diagrams in this document are Mermaid and are illustrative. Where a diagram and a table disagree, the table is
normative: the channel table in §5.2 governs the channels, and the ownership table in §6 governs state.

Thick edges are lock-free SPSC rings. Dotted edges are spawning, atomic publication, or snapshot reads.

```mermaid
flowchart LR
    subgraph views["Views (separate processes)"]
        tui["TUI (ratatui)"]
        nvim["nvim plugin (Lua)"]
        cli["CLI: gmuse ctl / query / events"]
        mcp["MCP adapter (later)"]
    end

    hw["MIDI controller"]

    subgraph engine["gmuse engine process"]
        acceptor["IPC acceptor"]
        readers["client reader threads<br/>(parse boundary)"]
        writers["client writer threads"]
        control["CONTROL THREAD<br/>owns control state"]
        qworker["query worker(s)"]
        loader["loader / analysis worker"]
        midi["MIDI input thread<br/>(midir callback)"]
        rt["RT AUDIO CALLBACK<br/>decks · mixer · scheduler<br/>owns performance state"]
        snap[("param / meter snapshot<br/>(triple buffer)")]
        collector["collector thread"]
        recorder["recorder thread"]
    end

    audioOut["audio outputs<br/>master bus · cue bus"]

    views -->|"NDJSON JSON-RPC requests<br/>(Unix socket)"| readers
    writers -->|"responses + events"| views
    acceptor -.->|"spawns per client"| readers
    acceptor -.->|"spawns per client"| writers
    readers -->|"mpsc: typed Request"| control
    control -->|"bounded per-client queue<br/>(coalescing)"| writers
    control <-->|"jobs / results"| qworker
    control <-->|"jobs / buffers, analysis"| loader

    hw --> midi
    control -.->|"mapping table<br/>(atomic swap)"| midi
    control ==>|"ctl_ring"| rt
    midi ==>|"perf_ring"| rt
    rt ==>|"rt_events"| control
    rt ==>|"retire_ring"| collector
    rt ==>|"rec_ring"| recorder
    rt -.->|"publishes"| snap
    snap -.->|"reads"| control
    snap -.->|"reads (soft takeover)"| midi
    rt --> audioOut
```

### 4.2 Binary and subcommands

There is a single `gmuse` binary, following the tmux model:

| Invocation                                   | Behaviour                                                                                                                                                         |
| -------------------------------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `gmuse engine [--foreground] [--null-audio]` | Runs the engine daemon; takes the same `--device`, `--rate`, `-q` and `-v` a local player does (#241). `--null-audio` uses a virtual output clock (§14).          |
| `gmuse`                                      | Starts the TUI as a view: no device, no player lock. Spawns `gmuse engine` if none answers, then attaches (#233).                                                 |
| `gmuse --no-attach`                          | Starts the TUI with playback in this process: one device, one lock, playback that ends with the program.                                                          |
| `gmuse ctl <command…>`                       | Sends one command, either typed arguments or passed through as `cmd.exec_line`, prints the result, and exits.                                                     |
| `gmuse query <expr> [--json]`                | Runs a query and prints the results (NDJSON with `--json`).                                                                                                       |
| `gmuse events [--topics …]`                  | Subscribes and prints events as NDJSON. Useful for debugging and for the agent.                                                                                   |
| `gmuse mcp` (later)                          | Runs an MCP stdio server that maps tools onto protocol methods.                                                                                                   |
| `gmuse shelf <op>`                           | The library operations. Read-only ones work with no engine (I15). A writing one does its work here and hands the facts to the engine if one holds the log (#218). |

This superseded `--remote <CMD>`, a second ad-hoc IPC mechanism over the same socket-shaped problem, which was removed
in #243.

**Attaching is the default** (#233; it was opt-in under #219). Attached, playback is entirely the engine's: a view loads
by recording, learns what is playing from the `playback` topic, and going away does not stop it.

**What the second process costs, measured** (#255, 2026-09-19, `just at-rest`). The fear was that attaching bought a
daemon by doubling memory — two processes, two folds. It does not: an attached view reads the projection snapshot rather
than folding the log (#261), and holds **14–22 MB** beside an engine at **161–215 MB**, against **207 MB** for
`--no-attach` doing both jobs in one process. Idle CPU is 0.25% of a core apiece either way, and playing an MP3 through
the FFT resampler the pair costs **1.2%** (engine 0.95, view 0.25) where the single process costs **1.45–1.5%**. So the
split is ~20 MB and no CPU, and the single-process path is the one that runs warmer. Where the 0.25% idle floor goes — a
50 ms control loop, an `Announcer` polling `desk.current()`, the view's tick — has not been attributed; it clears the
§13 target with room, so it has not needed to be.

An attached view cannot _append_, and that is a capability rather than a check. It holds a `Desk::read_only`, which
reads the projection snapshot the engine leaves behind on every commit — and folds the log only when no snapshot exists
yet (#261). I15 permits either, and it is what keeps browsing off the socket. It has no `Appender`. The reason is
sharper than two writers racing: `durable::log_path` is one file per **device**, the device comes from `machine_id`, and
`Stamp.device` exists so that "two devices cannot produce an equal stamp". Two processes on one machine would be two
appenders claiming to be one device.

**And it cannot decide** (#261). A view does not hold the `Desk` itself but an `Enquiries` — the public side of the
counter, carrying `current`, `reread`, `settled`, `history` and `appender`, and not `programme` or `compact`. Those two
are what §7 gives a single owner, and a view holding a whole `Desk` was a second decider one call site away. Nothing in
`src/ui/` ever called either, which is exactly the problem: a rule that holds because nobody has broken it yet is a
habit. `Appender` gets the same shape right for writing, with one difference worth naming — `Desk::appender()` returns
`None`, a branch a caller can forget to take, where a method that is not on the type is a compile error.

**It still writes, through the engine** (#236). `ui::record` asks `Desk::appender()` first and the socket second: the
facts a `record` closure would have appended are harvested by running the closure against a throwaway `Instance`, and
sent as `library.edit { facts: [...] }` in the log's own encoding. `Fact::is_an_edit` is the gate — a client may propose
what a view observes, and not a measurement, an import's reading of a file, or one machine's holdings — and a batch
containing one refused fact appends none of it. No stamp crosses; the engine stamps with its own clock, because a stamp
says which device said something.

**And it follows what the engine wrote.** A `library` event means there is more log to read, so the view calls
`Desk::reread`, which merges the file's records and publishes the difference — a rating stays one `Touched` rather than
a rebuild. On the live library that is ~0.17s to parse 280,000 records and ~0.15s to fold them, on the librarian thread.
The launch scan and `:rescan` still have nothing to scan with and go to the engine.

Two connections and not one: a `Client` has a single `Receiver<Event>`, so the transport's subscription and the
library's get a socket each.

**And it can reach a copy** (#237). The librarian's rows always came from the log; which of them this device can _open_
came from the **store**, asserted over whatever the log said — so an attached view, which never scans, erased the answer
by asserting an empty one. Two changes meet: a launch's scan now writes what it found into the log, the way `shelf scan`
already did, and the fold treats the log's assertion as the answer rather than a starting point. The scan's map is a
bootstrap for a log that has none.

Both writers assert the same thing by "holds" — only encodings the library knows — because holdings supersede whole, and
two writers that disagreed would take turns adding and removing the difference on every pass. Only when it changed, for
the same reason: one assertion on the live library is **957 KB** for 7,267 entries, and `shelf compact` exists to drop
the superseded ones.

**And the queue is the engine's** (#233). `ui.queue` is a mirror: read with `queue.get`, replaced when the `queue` event
says the version moved, and edited by sending `queue.set` with the version it was read at — so two views reordering at
once is a refusal rather than a lost update (§8.8). The modes ride on the same event, because a list plus `shuffle` plus
`repeat` is the answer to "what plays next", and a view drawing the list while owning the modes would draw a queue that
does not describe what will happen. `next` and `prev` go to the engine too, through `Transport::skip`.

So attaching is the **default**: `gmuse` starts an engine if none answers and attaches, which is the tmux model §4.2
describes. `--no-attach` keeps playback in the process, which is what measuring the audio path wants.

**`--remote` was removed in #243, and the gate this paragraph wrote down was the wrong one** (#214, #217, #243). It said
"removed when `gmuse ctl` exists, not before", and the reasoning was right: `--remote` was the only way to drive a
running player from a key binding that is not focused on it, which is why §1 asked for a socket at all.

What the condition missed is that **`ctl` existing is not `ctl` answering the question `--remote` was asked for.** `ctl`
landed in #217 and the two doors then stood open for longer than "no longer" suggests, because the protocol had 22
methods and none of them reported playback state — so a status bar had nothing to poll, and `--remote status` was still
the only way to ask. The real gate was `playback.get`.

**The symptom that found it was not the status bar.** `--remote`'s server lived in the _TUI_, published from its render
loop, so the bar went blank whenever the player ran without a view — the case the engine exists for. The same absent
snapshot made a view that attached mid-album draw "stopped" over audible music (#248). One missing method, two unrelated
-looking bugs, and neither visible from the fact that `ctl` existed.

Generalised: when retiring a mechanism, the condition to write down is **which of its jobs the replacement can do**, not
whether the replacement is present.

### 4.3 Crate layout

| Crate                               | Contents                                                                                                                                                                                                                                                                                                                                                                                                        | Depends on                                                           |
| ----------------------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | -------------------------------------------------------------------- |
| `gmuse-ids`                         | `Id<T>`, the UUIDv5 derivation, and the entity kinds — plus the spine and encoding types, because eight kinds are structs rather than tags and `Id<Recording>` names one of them. Dependency-free in the sense that matters: nothing here reads a file or opens a socket, so wire IDs can be real domain IDs without `gmuse-proto` depending on the librarian. **Not tiny** — ~2,900 lines; see the note below. | uuid, serde, thiserror                                               |
| `gmuse-library`                     | The librarian: facts, projection, query, and the named operations — and the nine more modules their closure required: `audio_id`, `bridge`, `cache`, `events`, `fixture`, `history`, `librarian`, `shelf`, `text`. ~44,000 lines.                                                                                                                                                                               | gmuse-ids, serde, lofty, symphonia, walkdir, arc-swap, …             |
| `gmuse-proto`                       | Wire types (requests, responses, events, errors, IDs, `When`, query AST), serde derives, protocol version constants, and optionally a JSON Schema export. It MUST NOT depend on engine internals.                                                                                                                                                                                                               | gmuse-ids, serde, serde_json                                         |
| `gmuse-engine`                      | The audio path and the engine on it: RT callback, decoder, resampler, cpal and null backends, the control thread, the socket, and the `Instruction` set the control thread acts on. **Not** the command language — see the note below.                                                                                                                                                                          | gmuse-ids, gmuse-library, gmuse-proto, cpal, symphonia, rubato, rtrb |
| `gmuse-core` (PyO3) — **not built** | The Python extension the `tools/` passes read through. Depends on `gmuse-library` **directly**, not on the protocol — this is I15's read path, and it must keep working with no engine running. **It exists as `src/python.rs` in the root crate instead**, behind a `python` feature; see the note below.                                                                                                      | gmuse-library, pyo3                                                  |
| `gmuse-client`                      | Blocking socket client: connect, handshake, request/response correlation, event stream. Used by the TUI, CLI, and MCP adapter.                                                                                                                                                                                                                                                                                  | gmuse-proto                                                          |
| `gmuse-tui` — **not built**         | The ratatui view. Still `src/ui/` in the root crate — deliberately, see below.                                                                                                                                                                                                                                                                                                                                  | gmuse-client, ratatui, crossterm, nucleo                             |
| `gmuse` (bin)                       | Subcommand dispatch.                                                                                                                                                                                                                                                                                                                                                                                            | all of the above                                                     |
| `nvim/` (Lua, not a crate)          | The Neovim plugin.                                                                                                                                                                                                                                                                                                                                                                                              | —                                                                    |

**On the two rows marked not built** (#250). Five crates exist — `gmuse-ids` 3,541 lines, `gmuse-proto` 1,731,
`gmuse-client` 291, `gmuse-library` 47,717, `gmuse-engine` 7,914 — plus the root binary at 33,601, which still holds the
TUI, the command language, the CLI and the Python adapter. The table listed `gmuse-core` and `gmuse-tui` unmarked for
some weeks, which is how a plan comes to read as a description.

`gmuse-tui` is the honest remainder: `src/ui/` is ~13,000 lines and the split buys less than the others did, because the
boundary it would draw is already drawn — I11 makes the TUI a protocol client and `Transport` is the seam, so the view
already cannot reach past it whether or not a `Cargo.toml` says so.

**The Python adapter is the one that matters, because its crate row was load-bearing.** `src/python.rs` lives in the
root crate, which depends on everything — so the structural reason for giving it its own crate is unmet: it _could_
reach the protocol. Verified on 2026-09-13 that it does not — no reference to `gmuse_proto`, `gmuse_client`, the engine
or a socket anywhere in the file, and it reads through `librarian::reading` exactly as I15 intends. **So I15 holds there
by discipline rather than by construction**, which is the distinction this project otherwise refuses to accept, and the
argument for eventually extracting the crate is that sentence rather than tidiness.

**On the split not being a rename** (#213). The issue said "mostly mechanical", and four of the five crates were. The
engine was not: `control::apply` matched on `cmd::Command`, a sixty-three-variant vocabulary with `Up`, `Fold` and
`PaneNext` in it, of which it acted on ten and silently ignored the rest. A crate cannot depend on the crate that
depends on it, so the boundary forced that question rather than letting it stand.

What came out is `gmuse_engine::instruction::Instruction` — ten variants, every one something the engine can do — and
one total translation at the ingress — `cmd::instruction::instruction_of`, which either produces one or says why it
cannot (it was `remote::instruction_of` until #243 retired that module). That **dissolves** the bug #233 had to guard
against with a pair of source-scraping tests: the gate and the doing were two lists that drifted in both directions, and
now they are one function and an exhaustive match. The scrapes are deleted; what replaced them asserts what each command
_becomes_, which a scrape could never do.

Two smaller things the boundary flushed out. `resample::Quality` derived `clap::ValueEnum`, so describing a sound made
the audio crate depend on a command-line parser; `cli::Resample` carries the derive now and converts, which is §12's
rule about parsing at the edge. And `lock::default_path` was about to become a second copy of
`config::default_state_dir`'s XDG rule — it takes the directory instead, because two copies of one rule is what most of
this milestone was spent removing.

**On `gmuse-ids` not being tiny** are bare tags and would have fitted that; eight are not — `Recording` carries a title,
a work, a tempo and a length, and `Id<Recording>` names _that_ type. Declaring marker types here and leaving the structs
in `gmuse-library` would mean two `Recording`s, which is precisely the drift this crate exists to prevent, so `spine.rs`
and `encoding.rs` came too.

Two things fell out of the move rather than being designed:

- **The minting constructors are inherent `impl`s on `Id<T>`**, so the orphan rule requires them to live in this crate.
  They were spread across `mint.rs`, `basis.rs`, `facet.rs` and `reference.rs`; the strays are collected in `minted.rs`,
  which says why in its own header. This is aligned rather than a workaround — each one _is_ the UUIDv5 derivation.
- **`normalise` moved with them.** A derived id's _value_ depends on how a name is folded, which makes it part of the
  identity contract and not a tidying helper, by the same argument `Entity::KIND` already makes about itself.
- **`AudioId` split.** The type names a row and crosses a wire, so it is here; computing one probes a file with
  symphonia and stayed in `gmuse::audio_id`. Without that split, `gmuse-proto` would transitively depend on a decoder.

The boundary is now enforced by the build rather than by a test that scans for `use` lines: this crate cannot reach the
player because cpal and ratatui are not among its dependencies, and adding them would be the visible act.

**On what `gmuse-library` turned out to contain** (#213). The table named five modules; the closure of those five is
fourteen. Computed from real code references rather than `use` lines, because `crate::text::needle(…)` written inline is
as much a dependency as an import — and the first graph, which counted every `crate::x` occurrence including those
inside the boundary tests' own forbidden-lists, was wrong in the other direction.

Two members read oddly and are right:

- **`bridge`**, which sounds like the seam to the player and is the reverse: `bridge::librarian` takes holdings and
  records and returns a `Librarian`. Library types in, a library type out. The player calls it; that does not make it
  the player's.
- **`shelf`**, which is a subcommand's name. `gmuse shelf copies` is dispatch and stays with the binary; this module is
  the arrangement those subcommands report on, and contains no clap and nothing that knows a terminal exists.

Only two things had to move to make the set closed, and both were a type in the wrong module — which is what a split is
for finding. The view bench went the other way, to `gmuse::shelf_perf`: it measures `view::Stack`, so following `shelf`
into the library would have dragged the whole command language across the boundary to run one test.

**`#[cfg(test)]` does not cross a crate boundary**, which the split turned into a `testing` feature on `gmuse-library`.
`fixture`, `bridge::imported`, `rows::row_of_test` and three `Holdings` helpers were test-only and used by the binary's
tests; they are now gated on `any(test, feature = "testing")`, and the root crate asks for the feature in its
dev-dependencies.

**One boundary test had stopped checking anything.** `read()` skipped an unreadable directory and carried on, so
`read("src/ui")` — a path that left this crate — turned a ratchet asserting `reaches == 0` into `assert!(0 <= 0)`, and
it passed. It now asserts the directory exists before walking it, and prints the working directory when it does not. The
same lesson as §13's degenerate fixture, arriving through a different door.

### 4.4 Responsibilities

| Component                | Owns                                                        | Talks to                        | Must never                                                          |
| ------------------------ | ----------------------------------------------------------- | ------------------------------- | ------------------------------------------------------------------- |
| Control thread           | Control state (§6) and versions                             | Client channels, rings, workers | Run queries, do file I/O, block on clients                          |
| RT callback              | Performance state, deck playheads, the scheduled-event list | Rings, snapshot                 | Allocate, free, lock, do I/O (I2)                                   |
| MIDI input thread        | Nothing; stateless apart from soft-takeover pickup state    | `perf_ring`, mapping table      | Go through the control thread or socket                             |
| Query worker             | Nothing; reads immutable snapshots                          | Control thread                  | Mutate state                                                        |
| Loader / analysis worker | Nothing                                                     | Control thread                  | Hand buffers to RT except through the control thread and `ctl_ring` |
| Librarian                | The fact log and the projection                             | Control thread, disk            | Run on the control thread; be bypassed for a write (I15)            |
| Views                    | View state (§6)                                             | The socket only                 | Hold authoritative domain or performance state                      |

---

## 5. Engine threading model

### 5.1 Threads

| Thread                             | Role                                                                                                     | Notes                                                                                                                                                                                                                                                         |
| ---------------------------------- | -------------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| **RT audio callback**              | Renders audio: drains rings, runs the scheduler, decks, mixer, and DSP, publishes snapshots              | Owned by cpal. Hard real-time.                                                                                                                                                                                                                                |
| **Control thread**                 | Single owner of control state. Applies commands, assigns versions, emits events, dispatches jobs         | Previously the UI thread. Soft real-time: keep every step short. **Selects over requests, `rt_events` and a tick** — it must wake on its own to read `param_snapshot` and emit coalesced `params` and `meters` events (§7.8), so it is not a blocking `recv`. |
| **Decoder / loader**               | Decodes and prepares deck and playback buffers; loads analysis artifacts                                 | See the open question on decode strategy in §11.2.                                                                                                                                                                                                            |
| **IPC acceptor**                   | Accepts connections and spawns reader and writer threads per client                                      | Blocking `UnixListener::accept`.                                                                                                                                                                                                                              |
| **Client reader** (one per client) | Reads NDJSON lines, parses them into `Request` (the parse boundary), forwards them to the control thread | A malformed line gets an error response; the connection stays open.                                                                                                                                                                                           |
| **Client writer** (one per client) | Drains a bounded per-client queue to the socket                                                          | The only place a slow client is felt (§7.10).                                                                                                                                                                                                                 |
| **MIDI input**                     | midir callback thread. Maps messages to `PerfEvent`s and pushes to `perf_ring`                           | Latency-sensitive but not RT. May read the mapping table through an atomic pointer load.                                                                                                                                                                      |
| **Query worker(s)**                | Evaluate queries against an immutable library snapshot                                                   | Results carry `library_version`.                                                                                                                                                                                                                              |
| **Analysis worker**                | BPM/key detection, beat grids, waveform overviews                                                        | Results are persisted as analysis artifacts keyed on the audio hash.                                                                                                                                                                                          |
| **Librarian**                      | Owns the log and the projection. Appends facts, folds, publishes `Arc<Catalogue>` by atomic swap         | The process's single appender (I15). Never on the control thread (I16).                                                                                                                                                                                       |
| **Scanner** (job)                  | Reconciles holdings with the disk and appends what it finds                                              | 30–70s. Runs at engine start and on `library.scan` (§8.9).                                                                                                                                                                                                    |
| **Collector**                      | Drops heap objects retired by the RT side                                                                | Enforces I2.                                                                                                                                                                                                                                                  |
| **Recorder**                       | Writes captured master-bus audio and the performance log to disk                                         | Fed by `rec_ring`; the RT side never does file I/O.                                                                                                                                                                                                           |

A per-client writer thread is simple and adequate for a handful of clients. A single writer multiplexing non-blocking
sockets is an acceptable alternative if thread count ever matters.

### 5.2 Channels

| Channel            | Type                              | Producer → Consumer                                   | Carries                                                                                                                                                                                           |
| ------------------ | --------------------------------- | ----------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `requests`         | std `mpsc` (or crossbeam-channel) | client readers → control                              | `(ClientId, RequestId, Request)`                                                                                                                                                                  |
| `client_out[c]`    | bounded, per client               | control → writer _c_                                  | Responses and events (coalescing policy in §7.10)                                                                                                                                                 |
| `ctl_ring`         | rtrb SPSC                         | control → RT                                          | `RtCommand`: load deck (owned buffer pointer), transport, `When`-scheduled actions, lane installs, routing changes                                                                                |
| `perf_ring`        | rtrb SPSC                         | MIDI input → RT                                       | `PerfEvent` (§9.3)                                                                                                                                                                                |
| `rt_events`        | rtrb SPSC                         | RT → control                                          | Transport transitions, scheduled event fired or missed, xruns                                                                                                                                     |
| `retire_ring`      | rtrb SPSC                         | RT → collector                                        | Retired heap objects (old deck buffers, replaced lanes, …) to be dropped off the RT thread. This is kept separate from `rt_events` so a large deallocation never runs on the control thread (I6). |
| `rec_ring`         | rtrb SPSC                         | RT → recorder                                         | Master-bus frames while recording                                                                                                                                                                 |
| `param_snapshot`   | triple buffer or seqlock          | RT → control (and the input thread for soft takeover) | Current value of every `ParamId`, deck playheads, meter peaks                                                                                                                                     |
| `mapping_table`    | atomic `Arc` swap (e.g. arc-swap) | control → MIDI input                                  | `MappingTable`                                                                                                                                                                                    |
| `catalogue`        | atomic `Arc` swap (e.g. arc-swap) | librarian → control, query workers                    | The folded projection. Readers hold a pointer; nobody but the librarian folds (I16).                                                                                                              |
| `library_jobs`     | std `mpsc`                        | control → librarian                                   | Named operations (§8.4), facts to append, `advance()` requests                                                                                                                                    |
| `jobs` / `results` | std `mpsc`                        | control ↔ workers                                     | Query, analysis, and load jobs                                                                                                                                                                    |

**Every ring needs a stated policy for being full**, because the RT side has no third option: it may not block and it
may not free.

| Ring          | When full                                                                                                                                                                                                                                           |
| ------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `retire_ring` | **Leak the object deliberately** and bump a counter published alongside the xrun count. Freeing on the RT thread violates I2, so a bounded leak is the correct trade. Size the ring so this cannot happen in practice; a non-zero counter is a bug. |
| `rec_ring`    | **Stop the recording and report it.** Dropping frames silently corrupts the take — the worst outcome, and the one a naive implementation produces by default. A recording that stopped and said so is recoverable.                                  |
| `ctl_ring`    | The control thread sees it full and returns `ScheduleFull` (§7.13) rather than queueing.                                                                                                                                                            |
| `perf_ring`   | Drop the oldest event and bump a counter. A dropped gesture is better than a late one.                                                                                                                                                              |

The RT callback drains `ctl_ring` and `perf_ring` once per callback, in a fixed order (§10.3).

---

## 6. State ownership

| Kind                  | Owner          | Changed by                                                         | Examples                                                                                                                                                                                                                                                                |
| --------------------- | -------------- | ------------------------------------------------------------------ | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| **Control state**     | Control thread | Protocol commands                                                  | Library snapshot pointer, the queue, playlists, the playback `Scope` (#234, formerly `aaa_mode`), which recording is loaded on each deck, **which deck is focused** (#224), cue points, loops (as data), automation lanes, MIDI mapping table, settings, output routing |
| **Performance state** | RT callback    | Performance plane, automation lanes, and control-plane `param.set` | Fader and crossfader positions, EQ bands, deck rate, pitch bend and jog, gain, cue-bus selection                                                                                                                                                                        |
| **Library state**     | Librarian      | Named operations (§8.4), and facts the player emits                | The fact log, the projection folded from it, holdings, the read cache. The control thread holds an `Arc` to the projection and nothing more.                                                                                                                            |
| **View state**        | Each view      | That view's own input                                              | Cursor, selection, scroll, which view is shown, fuzzy-filter text and nucleo matcher state, keymap, pending modal state                                                                                                                                                 |

Consequences:

- Library state is listed separately from control state because it has a second access path (§8.1) and a different
  concurrency model (§8.8) — it is not merely a large field on the control thread.
- The playback **`Scope`** is control state because it determines what plays next. It was `aaa_mode`, whose three values
  turned out to be the three depths of the grouping tree rather than music concepts — #234, and the Decision Log entry
  of 2026-09-12. The views (the library tree, playlists, the queue and the rest) are client-side layouts over queries.
- Fuzzy filtering with nucleo is per-keystroke interaction, so it runs in the TUI over a result set fetched from the
  engine. The nvim plugin uses its own picker.
- A view may _request_ a performance-state change through `param.set`, for example a volume change from a menu. The RT
  side still owns the value, and the change reaches the view only through the feedback path.

---

## 7. Control-plane protocol

### 7.1 Transport

- **Socket path:** `$GMUSE_SOCKET` if set. Otherwise `$XDG_RUNTIME_DIR/gmuse/engine.sock`, falling back to
  `$TMPDIR/gmuse/engine.sock` (on macOS, `$TMPDIR` is per-user).
- The directory MUST be mode `0700` and the socket `0600`.
- **Single instance:** the engine takes an exclusive `flock` on `engine.lock` in the same directory. If the socket file
  exists but connecting to it fails and the lock is free, the engine removes the stale socket and binds again.
- **Framing:** NDJSON. Each message is one UTF-8 JSON object terminated by `\n`. The maximum line length is 1 MiB;
  longer lines are rejected with an error and the line is discarded.
- **No batches.** JSON-RPC 2.0 permits a top-level array of requests; this protocol does not. One object per line, and a
  line beginning with `[` is a `-32600`. Said explicitly because claiming JSON-RPC 2.0 otherwise implies batch support.
- **Serialization:** JSON only on the socket. postcard remains available for internal use and sync bundles; it is not a
  wire format for views.

### 7.2 Envelope

The envelope is JSON-RPC 2.0.

- **Requests** from a view carry `id`, `method`, and `params`. The engine answers each with exactly one `result` or
  `error` carrying the same `id`.
- **Notifications** from a view carry no `id` and get no reply. Clients SHOULD use requests; notifications are allowed
  for fire-and-forget control.
- **Events** from the engine are notifications with `method: "event"`.
- **Responses have no ordering guarantee.** A client MUST correlate by `id`, and events may be interleaved with
  responses. This is not a licence the implementation may decline to use: queries run on workers and long library
  operations run on the librarian, so a response queue that preserved request order would make a cue press wait behind a
  scan — exactly the head-of-line blocking I6 exists to forbid.

### 7.3 Handshake

The first message on a connection MUST be `hello`, and a client **must bound its wait for the reply** — #263.
`gmuse-client` gives it five seconds. Accepting a connection is not answering one: an engine spinning at 100% of a core
accepts and then says nothing, and every caller that treated the handshake as unbounded hung there before it had asked
for anything. A `shelf import` sat in it for thirty minutes at 0% CPU with its files already moved.

The first message on a connection MUST be `hello`:

```json
{
  "jsonrpc": "2.0",
  "id": 1,
  "method": "hello",
  "params": {
    "protocol": "gmuse/0",
    "client": "nvim",
    "client_version": "0.1.0",
    "session": "4812"
  }
}
```

**`session` says which client this socket belongs to, and a client is usually a process.** A view opens _three_
connections and is one client — the transport, the library reader and the event subscription — because a `Client` has
one `Receiver<Event>` and two readers of one socket would steal each other's events. So `engine.status` reports both
`clients` and `connections`, and they differ: one TUI on its own is `clients: 1, connections: 3`.

The distinction is what `:qa` asks about before stopping the engine, since that ends playback for everyone rather than
for the view that typed it. Counting sockets answered "two strangers are here" to a view sitting alone.

Nothing derives anything from the value and it is **not authentication**: two connections carrying the same one are the
same client, and that is all it says. Omitted or empty, each connection counts for itself — the behaviour before the
field existed, which over-counts an older client rather than merging it with a stranger.

```json
{
  "jsonrpc": "2.0",
  "id": 1,
  "result": {
    "protocol": "gmuse/0",
    "engine_generation": "8f3a…",
    "stream_generation": 3,
    "engine_now_ns": 123456789012345,
    "sample_rate": 48000,
    "capabilities": ["dj", "automation", "midi"]
  }
}
```

- If the major version differs (`gmuse/N`), the engine returns an error and closes the connection. Minor features are
  advertised through `capabilities`.
- `engine_generation` is a random value chosen at engine start. It scopes any non-stable references (§7.6).
- `stream_generation` counts audio streams opened by this engine. **`FrameTime` is only meaningful within one
  generation** (§10.1): a device disappearing — unplugging the headphone interface mid-set is the likeliest hardware
  event in this design — kills the cpal stream, and the replacement starts counting frames from zero again. Every
  `playback` event carries the generation it was measured in, and a client MUST discard its extrapolation and re-query
  when the value changes. Without it a client silently extrapolates against a clock that has restarted.
- `engine_now_ns` lets the client estimate the clock offset (§7.9).

### 7.4 Method families

| Family        | Methods (illustrative)                                                                                                                                                                                                                                                                                     | Semantics                                                                                   |
| ------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------- |
| Session       | `hello`, `engine.status`, `engine.shutdown`, `time.now`                                                                                                                                                                                                                                                    | Lifecycle and clock                                                                         |
| Commands      | `player.play`, `player.pause`, `player.seek`, `queue.enqueue`, `queue.move`, `queue.remove`, `queue.clear`, `settings.set_scope`, `deck.load`, `deck.play`, `deck.cue`, `deck.loop`, `deck.sync`, `param.set`, `lane.put`, `lane.delete`, `mapping.learn`, `mapping.put`, `record.start`, `record.stop`, … | Mutations. Each is one variant of the typed `Command` enum.                                 |
| Text commands | `cmd.exec_line`                                                                                                                                                                                                                                                                                            | The `:` command line, parsed by the engine into `Command` (§7.12)                           |
| Library       | `library.apply`, `library.import`, `library.scan`, `library.restore`, `library.remove`, `library.compact`, `library.unfiled`, `library.edit`                                                                                                                                                               | The named write operations (§8.4). Long-running ones acknowledge and report through events. |
| Queries       | `query.parse`, `query.run`, `playback.get`, `queue.get`, `deck.get`, `lane.get`, `mapping.get`, `analysis.get`                                                                                                                                                                                             | Reads                                                                                       |
| Subscriptions | `sub.subscribe`, `sub.unsubscribe`                                                                                                                                                                                                                                                                         | Topic-based event delivery (§7.8)                                                           |

Method names are part of the public API. Rename them only with a protocol version bump.

**Acknowledgement semantics.** A command's `result` means the command was _accepted_: it was validated, applied to
control state, and, if it is scheduled, placed on the RT schedule. It does not mean the command has _executed_ in the
audio. Execution is reported through events: a `playback` transition when the action fires, or an `engine` event
carrying `ScheduleMissed`. Views MUST NOT treat a `result` for a `When`-scheduled command as confirmation that it has
sounded (see the sequence in §10.4).

### 7.5 Typed mapping (single parse boundary)

Each client reader deserializes a line into one typed value. Everything after that point is typed.

```rust
// gmuse-proto (illustrative)
pub struct Envelope {
    pub id: Option<RequestId>,
    pub request: Request, // decoded from {"method", "params"}
}

pub enum Request {
    Hello(Hello),
    Command(Command),
    ExecLine { line: String },
    Query(QueryRequest),
    Subscribe { topics: Vec<Topic> },
    Unsubscribe { topics: Vec<Topic> },
    TimeNow,
    EngineStatus,
    EngineShutdown,
}

pub enum Command {
    Play,
    Pause,
    Seek { to: SeekTarget },
    Enqueue { ids: Vec<RecordingRef>, at: InsertAt, base_version: Option<Version> },
    QueueMove { from: usize, to: usize, base_version: Version },
    QueueRemove { indices: Vec<usize>, base_version: Version },
    SetAaaMode(AaaMode),
    DeckLoad { deck: DeckId, id: RecordingRef },
    DeckPlay { deck: DeckId, at: When },
    DeckCue { deck: DeckId, at: When },
    DeckLoop { deck: DeckId, start: When, beats: u16 },
    DeckSync { deck: DeckId, master: DeckId },
    ParamSet { param: ParamId, value: f32, at: When },
    LanePut { lane: Lane, base_version: Option<Version> },
    MappingLearn { target: BindingTarget },
    // …
}
```

The exact serde attributes (for example adjacent tagging on `method`/`params`) are left to the implementer. The
constraints are that method names are stable strings and parsing happens in exactly one place.

**A deck is named by a `DeckSel` on the wire and by a `DeckId` below it** — #224, and `transport-keymap-spec.md` D-3 to
D-5. The sketch above writes `deck: DeckId` in every deck method, which is right about everything downstream and wrong
about the wire: a view cannot resolve "the focused deck" without holding focus itself, and two attached views holding
their own make the same command mean different things depending on which one sent it.

So the wire accepts `Focused | Other | Id(DeckId) | All`, and the engine resolves it against control-state focus at the
parse boundary (I4). Everything after that point — control state, the RT schedule, the performance log — carries a
concrete `DeckId`, which is what keeps §15 phase 8's "replay to identical audio" true: a persisted `Focused` would
replay against whatever focus happened to be current. `All` resolves to a set and is applied as one act, not a loop,
because `All` + `Pause` must be idempotent.

Focus is therefore control state (§6), and a `decks` event carries it so views can render what they no longer own.

### 7.6 Identity on the wire

- Views, scripts, nvim buffers, and the agent may hold IDs across reconnects and engine restarts, so wire IDs MUST be
  stable.
- The target is stable domain identities (`RecordingRef` and friends), derived from the library's content-addressed
  identity. **This depends on resolving the open `AudioId` vs `Id<T>` contradiction in the domain model.**
- **Only user-facing grains cross the wire** (I17). `RecordingRef` names a performance; a holding names which bytes on
  which device and stays inside the librarian, which resolves one to the other (§8.6). A holding is device-scoped, so
  putting one on the wire would publish a reference that means nothing on the next machine.
- **An `AudioId` crosses as `v1:8d2b…`, and that is not cosmetic** (#240). It holds a `u128`, and a `serde_json::Number`
  is an `i64`, a `u64` or an `f64` — so the derived `{scheme, hash}` form was valid JSON that could not be a `Value`,
  and this protocol parses a line into one before typing it (I4). Every fact carrying an audio id was uncrossable, and
  the first attempt to send one panicked. `is_human_readable` keeps postcard's binary form unchanged, so no cache moved;
  the integer spelling in 280,000 existing log records still reads, for ever rather than for a migration. The general
  lesson is the narrow one: **a wire type must survive `to_value`, not merely `to_string`**, and
  `every_fact_in_the_log_survives_the_protocols_encoding` is what checks it.
- **Interim:** until that is settled, references MAY be `EngineRef { generation, index }`. The engine rejects any
  reference whose `generation` does not match the running engine with `StaleReference`. A bare `u32` MUST NOT appear on
  the wire.

### 7.7 Versioned collections and concurrent edits

- Any collection that more than one view can edit carries a monotonically increasing `Version`. This covers the queue,
  playlists, lanes, cue lists, and the mapping table.
- A mutation carries `base_version`. If it doesn't match the current version, the engine rejects the edit with
  `StaleVersion { current }`. The client then refetches and retries or reports the conflict.
- Every successful mutation returns the new version in its result.
- `base_version` is optional for append-like commands whose meaning doesn't depend on current contents, such as
  `Enqueue` at the end of the queue.
- **None of this applies to `library.*`.** The log is append-only and convergently minted, so two writes union rather
  than conflict and there is no lost update to detect. See §8.8 for what is checked instead.

### 7.8 Events

Topics:

| Topic      | Payload                                                             | Rate                           |
| ---------- | ------------------------------------------------------------------- | ------------------------------ |
| `playback` | Transport state for the main player and each deck (see below)       | On change only                 |
| `queue`    | `{version}`, optionally with a small diff                           | On change                      |
| `library`  | `{version, scope, ids?}` — shaped by the fact's blast radius (§8.7) | On change                      |
| `decks`    | Load state, analysis readiness, sync master                         | On change                      |
| `params`   | Changed `ParamId` values                                            | Coalesced, at most about 30 Hz |
| `meters`   | Peak and RMS per bus                                                | Optional, at most about 30 Hz  |
| `engine`   | Status, errors, xruns, `resync_required`                            | On occurrence                  |

Events describe _state_, not a sequence of edits that must be replayed. A client that misses events can always recover
by re-querying. This is what allows the coalescing in §7.10.

The playback payload is:

```json
{
  "topic": "playback",
  "deck": "A",
  "state": "playing",
  "recording": "…",
  "pos_frames": 1234567,
  "stream_generation": 3,
  "sample_rate": 48000,
  "at_ns": 123456789999000,
  "rate": 1.02
}
```

Clients extrapolate position locally and redraw on their own timer:

```
pos(t) = pos_frames + (t_engine_ns − at_ns) · 1e-9 · rate · sample_rate    (while playing)
```

The engine emits a new `playback` event only when the state, rate, or position changes discontinuously: play, pause,
seek, rate change (varispeed is just a rate change), track change, or loop wrap. It never emits a steady position
stream.

**And it can be asked for** — `playback.get` (#243, #248). The events above are discontinuities and there is
deliberately no position stream, which means a client that connects _between_ two of them knows nothing until the next
one. Mid-album that is the length of a track.

`playback.get` answers the same fields the event carries, from the same three sources — one function builds both,
because a snapshot that could disagree with the stream is worse than no snapshot: a client cannot tell which of the two
is stale. It omits `at_ns`, which a client did not use; §7.8 already has it extrapolating from its own clock.

**It adds `fader`, which the event does not carry** (#366). The fader is a parameter, so it changes on `params` — the
control thread reads it each tick and publishes `{"fader": 0.95}`, keyed so a held key coalesces — and that topic only
says when it _changes_. The snapshot is where a view that attaches learns where it starts. Until this, an attached
view's fader was the constant 1.0: the label said 100% throughout, and a `vol -5%` added to it sent `vol 95` every time.

**And `mixer`, every other knob** (#419): speed, the tempo target, the three bands, the filter, pre-listen, the cue mix,
the routing and how many outputs it has, whether the program is recording, and per deck whether it plays, where, how
long, at what rate, its fader and its pre-listen. The same shape both ways — `{"mixer": {…}}` on `params`, keyed apart
from the fader, and `"mixer"` on the snapshot — built by one function, `PlayerHandle::mixing`, under the rule below. **A
deck's playhead is not a stream**: it goes out as a moment, and the control thread publishes again only when a knob
moves or a deck lands more than a quarter-second from where a reader extrapolating at its rate would put it — a seek, a
cue, a load, the end of the track.

An optional `format` renders the current track engine-side, through the same template language the config and the `:`
line use. That is not a convenience: this library's `now_playing` puts the title **last**, so a bar that truncated a
pre-rendered line would throw away the field it was looking at. A caller that wants fields ignores `format`.

**Two rules follow for anything else added to a topic.** A client must be able to ask for the current value, not only be
told when it changes — `queue.get` returns the modes for exactly this reason and playback went without for as long as it
did because nobody noticed the asymmetry. And the asking and the telling must be built by one piece of code.

**`pos_frames` is into the current track, and `recording` names the track that is sounding.** Both needed saying,
because the engine got both wrong in the same place and the bug was one symptom (#246).

A gapless transition deliberately does not flush, so the engine's own frame counter runs straight across the join —
`Shared::track_base` is what makes it a position rather than an offset, and `PlayerHandle::position` has always
subtracted it. The wire did not, so an attached view's elapsed time never reset at a join and climbed past the duration
of the track it was showing. The subtraction happens engine-side: a stream offset is not a user-facing grain (I17), and
nothing has asked for one. **This is why "track change" appears in the discontinuity list above** — with a raw stream
offset it would not be a position discontinuity at all.

And the name is promoted when the boundary reaches the output, not when the chain ends. The decoder holds a `Loaded`
back until the playhead is actually at the join and stores `track_base` first, so that event is the moment both facts
become true together. A splice emits no `Finished` — the audio path asserts it — so hanging the promotion there named
the finished track for the whole of the next one.

**A lost device is retried, and the queue outlives it** (#241). The stream was built once and never again, so unplugging
an interface left the engine running with no output for the rest of its life — the daemon outlived the terminal and not
the headphones. Now the control loop gives the stream up, the thread rebuilds, and `Held` carries the queue, the modes
and the pool across. The policy, because it is a policy and not a mechanism:

- **Honour the intent that opened the first stream.** `preferred_config` matches `--device` by substring, so a named
  interface is waited for and nothing else is taken; with no flag it takes whatever is default now. `gmuse engine`
  accepts those flags as of #241 — before it, the engine hardcoded the defaults and there was no intent to honour.
- **Poll, because there is no event.** After a `DeviceLost` no callback runs, so cpal has no `DeviceChanged` to give.
  Enumeration is the only signal; the wait is a second, and it says so once rather than once a second.
- **Reload, seek, stay paused.** Nothing starts audio nobody asked for: a cable knocked out at 3am must not start the
  music again when the device reappears. The same three commands `restore_session` uses, for the same reason.
- **No device at startup stays fatal**, and the asymmetry is deliberate: `start` blocks until a player opens and the
  socket is not bound until it returns, so an engine waiting there would never answer a handshake and a view's
  auto-start would time out against silence.

**A device that leaves pauses what was playing** (#318). That is a different case from the lost device above. A stream
built from the default device is never lost when the headphones go: the OS reroutes it to the speakers, and cpal reports
`DeviceChanged` with no word on where it came from or where it went. The decoder answers the question the event does
not, which is **whether the output we were on is still listed** (`audio::route`). If it is, something arrived or the
default was switched by hand, and the stream follows it as before. If it is gone, the decoder pauses, publishes
`playback` as for any pause, and puts `{device_gone, paused}` on `engine`, which an attached view subscribes to so it
can say which device left (#319). `set on_device_gone=continue` turns the pause off, and the setting survives a rebuild.
Nothing resumes when the headphones come back, for the 3am reason above.

**The generation is the engine's own count, not the handle's.** A rebuilt `PlayerHandle` starts a fresh `Shared` whose
generation is zero, so passing that through would make the number go _backwards_ — and a generation that can repeat is
one a `When::Frame` cannot be checked against, which is the whole point of #212.

**`rate` is 0 when nothing is sounding** (#212). A lost device stops the render step, so the engine's position freezes —
`PlayerHandle::position` reads the frames the render step handed over and is honest by construction. A remote view has
no synchronous read and extrapolates, so without being told it took that frozen position, reset its own clock, and
advanced for ever while nothing played. The formula above already multiplies by `rate`; what was missing was an engine
that ever published anything but `1.0`, and a client that read the field. **An absent `rate` reads as 1**, because an
engine that predates it is running a stream and freezing a moving playhead is the worse error.

**Measured, because I13 is a claim about milliseconds.** Playing to the end on a real device, against `ffprobe`: mp3
−2.9 ms, flac −2.9 ms, ogg −22.9 ms, underruns zero throughout. Every one _under_-reports, which is the point — the
sounding position lags what has been handed to the device by a buffer (10.7 ms at 512 frames), or two for ogg's coarser
packets. A position that matched the handed-over count exactly would be the bug I13 exists to prevent.

### 7.9 Clock

- `at_ns` and `engine_now_ns` are nanoseconds on the engine's monotonic clock.
- A client estimates `offset = engine_now_ns − client_monotonic_at_receive` from `hello`, and MAY refine it with
  `time.now`. The error is bounded by one-way socket latency, which is microseconds.
- Clients MUST NOT assume the engine clock and the client clock share an epoch.

### 7.10 Backpressure and robustness

- Each client's outbound queue is bounded.
- When the queue is under pressure, events are **coalesced latest-wins per topic, and per deck or param where
  relevant**. Responses are never dropped.
- If the queue still overflows, pending events are discarded, one `engine` event with `resync_required` is queued, and
  the client must re-query. A client that stays over the limit MAY be disconnected.
- A malformed line produces a `-32700` or `-32600` error response. The connection remains open.
- Client disconnect is a non-event for the engine: its subscriptions are dropped and nothing else changes.
- **The other direction is not symmetric, and a client must be able to tell it apart from silence** — #264. An engine
  that goes away leaves an attached client with a receiver that is _disconnected_ rather than empty, and the two look
  the same to anything that reports only "no event". They must not: "nothing yet" invites asking again, and a
  disconnected channel answers instantly, so asking again is a spin. `gmuse-client` reports `Closed` for the second, and
  a reader that sees it stops rather than retrying. Measured before the fix: 100% of one core, 20 minutes of user time
  in a 37-minute session, spent entirely computing a timeout deadline that was never waited on.
- **A value that is already typed at both ends does not become a sentence in the middle** — #265. Seek crossed as the
  text `seek 12`, built from a `Duration` with `as_secs()`, so an attached view lost the fraction and a session restore
  resumed up to a second early. `player.seek` carries `{absolute|relative: seconds}` as a number. The text line stays a
  door — `cmd.exec_line` parses `seek 12.5` perfectly well — but it is the door for _text_, not the way a typed value
  travels.
- **A socket that accepts and does not answer is named once, and not waited on** (2026-09-19). #264 bounded the
  handshake at five seconds; `attach` then retried the same silence every 50 ms for twenty seconds, three times over at
  start-up — an engine wedged with its socket bound holds the lock too, so the spawned replacement exits and nothing
  ever takes the socket over. Measured: 30.7 s with nothing on screen, reported as "gmuse is slow to start".
  `Client::connect` now answers a silent handshake with `Unresponsive` rather than `TimedOut`, because the two want
  opposite responses — a timeout on a call is worth asking again, this is worth stopping — and `attach` returns it at
  once, naming the holder's pid from `engine.lock`. The repair is to stop that engine, which only a message can say;
  "start one" is the wrong advice, and `ctl` no longer gives it in this case.
- **And a view must then say so.** Every consequence of a lost engine is silent and separate: rows the view had not
  cached draw `<missing>`, `gp` finds no target, and a rating lands on whatever was playing when the connection dropped.
  That is three bugs to the person looking at them and one to the person who knows, so the status line names the cause.

### 7.11 Queries

- The engine owns the query-language parser. `query.parse { text }` returns either the core AST or
  `QueryParse { message, span }`. Clients MUST NOT reimplement the parser.
- `query.run { query: Text(String) | Ast(QueryAst), page: { limit, cursor? } }` returns
  `{ rows, next_cursor?, library_version }`. It runs on a query worker against the snapshot at `library_version`.
- Query-language semantics are defined elsewhere. Open issues from the query-language critique (surface/core
  round-tripping and others) block only `query.*`, not the rest of this protocol.

### 7.12 Text commands

- `cmd.exec_line { line }` accepts the `:` command language (for example `seek +10`, `set scope=album`) and parses it
  engine-side into `Command`.
- The TUI's `:` line, nvim's `:Gmuse …`, and `gmuse ctl` pass-through all use it, so there is exactly one textual
  command parser.
- Typed JSON commands remain canonical; the text form is a convenience that is parsed once at its own boundary.

### 7.13 Errors

| Code   | Name             | Data                                                                    |
| ------ | ---------------- | ----------------------------------------------------------------------- |
| −32700 | Parse error      | —                                                                       |
| −32600 | Invalid request  | —                                                                       |
| −32601 | Method not found | —                                                                       |
| −32602 | Invalid params   | `{field, message}`                                                      |
| 1001   | `StaleVersion`   | `{current}`                                                             |
| 1002   | `StaleReference` | `{expected_generation}`                                                 |
| 1003   | `NotFound`       | `{ref}`                                                                 |
| 1004   | `QueryParse`     | `{message, span}`                                                       |
| 1005   | `CommandParse`   | `{message, span}` (for `cmd.exec_line`)                                 |
| 1006   | `ScheduleFull`   | — (RT scheduled-event capacity reached)                                 |
| 1007   | `NotReady`       | `{reason}` (for example, analysis missing for a beat-quantized command) |
| 1008   | `Unsupported`    | `{capability}`                                                          |

### 7.14 Example transcript

```
→ {"jsonrpc":"2.0","id":1,"method":"hello","params":{"protocol":"gmuse/0","client":"cli"}}
← {"jsonrpc":"2.0","id":1,"result":{"protocol":"gmuse/0","engine_generation":"8f3a…","engine_now_ns":…}}
→ {"jsonrpc":"2.0","id":2,"method":"sub.subscribe","params":{"topics":["playback","queue"]}}
← {"jsonrpc":"2.0","id":2,"result":{}}
→ {"jsonrpc":"2.0","id":3,"method":"queue.enqueue","params":{"ids":["rec:…"],"at":"end"}}
← {"jsonrpc":"2.0","id":3,"result":{"version":42}}
← {"jsonrpc":"2.0","method":"event","params":{"topic":"queue","version":42}}
→ {"jsonrpc":"2.0","id":4,"method":"deck.play","params":{"deck":"B","at":{"next_bar":{"deck":"A"}}}}
← {"jsonrpc":"2.0","id":4,"result":{}}
← {"jsonrpc":"2.0","method":"event","params":{"topic":"playback","deck":"B","state":"playing",…}}
```

---

## 8. Library plane

The librarian owns the fact log and the projection folded from it. It runs **inside the engine process**, on its own
thread, and it is not the control thread.

In-process because the player needs the library continuously — what plays next, how the queue resolves, what the `Scope`
means for an album. A process boundary in that path would buy nothing. The RT callback is insulated regardless: I2 means
it never allocates and never locks, so a scan or a fold on a librarian thread cannot reach it.

The domain model itself is out of scope here (`domain-model.md`, `library-api.md`, `access-layers.md`). What this
section fixes is the **interface**: who may read, who may write, what crosses the socket, and what the engine publishes
when the library changes.

### 8.1 Two access paths

The control and performance planes exist because time-critical input must not queue behind flexible input. The library
needs the same split for a different reason: **bulk work must not queue behind interactive work.**

| Path                          | Used by                                                  | Carries                                               |
| ----------------------------- | -------------------------------------------------------- | ----------------------------------------------------- |
| **The socket** (§7)           | Views, and anything interactive                          | Queries with paging, named operations, library events |
| **Direct, in-process** (read) | `shelf` read subcommands, `gmuse_core`, the Python tools | Bulk reads of the whole library                       |

A measuring pass opens 7,267 files. A single identification run takes an hour against a rate limit. Neither belongs on a
JSON socket, and neither needs the engine to be running.

### 8.2 Reads may bypass. Writes may not.

- **Reads** may open the library directly. No engine required.
- **Writes** are the named operations of §8.4 and go through the librarian, which is the process's single appender.

Single-appender is what buys the append-only log its simplicity here: no append lock, no interleaved records, no torn
writes, and the engine always knows the log changed rather than having to poll for it.

### 8.3 Why a stale direct read is safe

This looks like a shortcut and is not. A tool reads a snapshot, spends an hour, and proposes against ids the library may
have changed underneath it.

That path is already designed for. **Nothing a read produces is believed without being re-checked against current state
at the moment it is applied**: `apply` tests each proposal's subject against the library as it stands and reports a
stale one as `unknown` rather than writing it. The same shape as identifying a release from a tag — the outside world
nominates, the library confirms, and the confirmation happens at write time rather than read time.

So the staleness window is real and harmless. What would _not_ be safe is a write path that skipped the check, which is
why writes are the half that does not get to bypass.

### 8.4 Named operations

`library-api.md` requires that nothing be implicit: import, relink and forget are named operations, a scan reconciles
holdings and reads no tags. Those names are the write surface, and there is no other one.

| Method            | Today's equivalent | Notes                                                         |
| ----------------- | ------------------ | ------------------------------------------------------------- |
| `library.apply`   | `shelf apply`      | A file of proposed facts, each checked before it is appended  |
| `library.import`  | `shelf import`     | Catalogue this audio                                          |
| `library.scan`    | `shelf scan`       | Reconcile holdings with what is on disk. Long-running (§8.7)  |
| `library.restore` | `shelf restore`    | Retire or bring back copies                                   |
| `library.remove`  | `shelf remove`     | —                                                             |
| `library.compact` | `shelf compact`    | Drop holdings assertions nothing reads. Long-running          |
| `library.unfiled` | `shelf unfiled`    | File whatever is in no collection                             |
| `library.edit`    | —                  | The facts a view emits directly: collections, ratings, merges |

Read-only `shelf` subcommands — `query`, `render`, `duplicates`, `copies`, `slots`, `verify`, `artists`, `names`, `tree`
— have no method here. They read directly, and several of them are explicitly **reported, never decided**: their output
is a decision brief for a person, which is not a thing to put behind an RPC that returns a result.

### 8.5 The fold, and who does it

Folding is **position-driven, not event-driven** — `access-layers.md` settles this, and the reasons survive intact here:
facts do not only arrive by local append (another device's log merges in), appends come in batches of thousands, and a
failed projection write must not fail an append.

```
advance():  fold from projection.position() to facts.head()
            equal  -> a no-op, one integer comparison
            behind -> fold exactly the gap
```

- Any operation that appended calls `advance()` once when its batch is done.
- A read may call it too. It is cheap and touches only the log.
- **A read may never scan.** A scan is upstream of the log, so nothing downstream can trigger one.

The librarian publishes the result as an `Arc<Catalogue>` by atomic swap — the same mechanism `mapping_table` already
uses for the input thread (§5.2). The control thread and the query workers hold a pointer and never fold: a full fold is
hundreds of milliseconds on this library, which I6 does not permit on the control thread (I16).

### 8.6 What crosses the wire, and at what grain

The library has four grains — recording, appearance, encoding, holding. **Only the user-facing ones go on the wire.**

- A **recording** is what a person chooses: a performance, whatever it is held as. `RecordingRef` is what
  `queue.enqueue` and `deck.load` carry.
- A **holding** is which bytes on which device. It is not user-facing and does not appear in the protocol.

`deck.load { deck, id: RecordingRef }` therefore under-specifies nothing: the **librarian resolves the recording to a
holding** and hands the deck the bytes. One recording may be held as a FLAC and an MP3 (#159) — picking between them is
librarian work against this device's holdings, not a choice to push into a view or onto the wire.

This keeps I10 honest for free. A holding is device-scoped, so putting one on the wire would be publishing a reference
that means nothing to the next machine.

### 8.7 Events: the blast radius is the payload

A `library` event that said only "something changed" would force every view to re-query everything on every fact. The
fact log already classifies this: `Fact::blast()` returns **Narrow** (the fact names its subject), **Wide** (the
affected set is not derivable from the fact), or **Rebuild**.

That maps directly onto what a view needs to be told:

```json
{ "topic": "library", "version": 918273, "scope": "ids", "ids": ["rec:8f3a…", "rel:12b4…"] }
```

| `scope`     | From      | The view should                         |
| ----------- | --------- | --------------------------------------- |
| `"ids"`     | `Narrow`  | Refresh exactly these rows              |
| `"wide"`    | `Wide`    | Re-query whatever it currently displays |
| `"rebuild"` | `Rebuild` | Drop caches and re-query from scratch   |

These coalesce as a lattice, which is what makes §7.10's latest-wins policy well-defined for this topic: two `ids`
events union their lists, `ids` plus `wide` is `wide`, and anything plus `rebuild` is `rebuild`.

`version` is the engine's log position. It is a scalar because the engine is the single appender; facts arriving from
another device come in through an import the engine also performs. It is **not** a global version across devices — sync
identity is a vector clock and lives in the sync design, not on this wire.

### 8.8 No optimistic concurrency on library writes

§7.7's `base_version` / `StaleVersion` applies to mutable collections that two views can edit: the queue, playlists,
lanes, cue lists, the mapping table.

It does **not** apply to library writes, and this is not an oversight. The log is append-only and convergently minted:
two appends union rather than conflict, and two devices that never spoke derive the same id for the same thing. There is
no lost update to detect, so a version check here would be a guard that can never fire — and a guard that never fires is
one a reader will eventually assume is doing something.

What replaces it is the check that does fire: a proposal whose subject the library no longer holds is refused at apply
time (§8.3).

### 8.9 The scan

A scan is filesystem I/O that produces facts, and it takes 30–70 seconds on this library.

- It runs **at engine start**, per the 2026-09-10 decision that a stale cache is the worse failure. Because the engine
  outlives any view, attaching and detaching a TUI does not re-scan — the cost is paid once per engine lifetime rather
  than once per launch.
- It runs on a librarian job thread, never on the control thread.
- It is long-running, so `library.scan` returns once **accepted** and reports progress and completion through `library`
  events — the same acknowledgement semantics §7.4 gives scheduled commands. This is strictly better than today, where a
  scan is a blocking CLI invocation with nowhere to show progress.

### 8.10 Playback writes facts

Playing a track appends `Fact::RecordingPlayed`. The RT callback cannot write it (I2) and the control thread must not do
file I/O (I6), so the control thread observes the transition through `rt_events` and hands the librarian a fact to
append. Ratings and other in-session edits take the same route.

## 9. Performance plane

### 9.1 Ingress

- The engine opens MIDI devices directly through midir (CoreMIDI on macOS). midir's callback thread _is_ the input
  thread.
- OSC over UDP (for example from a tablet surface) MAY be added later. It MUST feed the same mapping step and
  `perf_ring`, but because rtrb is SPSC it needs its own ring (I3).
- Performance input never uses the Unix socket.

### 9.2 Mapping table

```rust
pub struct MappingTable {
    pub bindings: HashMap<MidiKey, Binding>,
}

pub struct MidiKey {
    pub port: PortId,
    pub status: u8,
    pub channel: u8,
    pub number: u8,
}

pub enum Binding {
    Param { param: ParamId, transform: Transform, takeover: Takeover },
    Relative { param: ParamId, step: f32 },  // endless encoders, jog wheels
    Trigger { action: PerfAction },          // cue, play, loop-in, hot cue n, …
}
```

- The table is control state, edited through `mapping.put` and `mapping.learn`, and published to the input thread by
  atomic pointer swap.
- **MIDI learn flow:** `mapping.learn { target }` arms learn mode. The input thread reports the next message it sees,
  and the control thread installs the binding, bumps the table version, and emits an event. The mapping is edited
  through the protocol; the messages it routes never touch the protocol.
- Mappings persist as control state.

### 9.3 Events into the RT side

```rust
pub struct PerfEvent {
    pub at: FrameTime, // engine output-frame clock (§10.1)
    pub kind: PerfKind,
}

pub enum PerfKind {
    SetParam(ParamId, f32),
    NudgeRate { deck: DeckId, delta: f32 },
    Jog { deck: DeckId, ticks: i32 },
    Trigger(PerfAction),
    Touch { param: ParamId, touching: bool }, // for automation touch mode (§12)
}
```

### 9.4 Timestamps

- Incoming MIDI messages carry timestamps. The input thread maps each one into the engine's output-frame clock, using
  the mapping between frame time and host time that the RT side publishes from cpal callback timestamps.
- The RT side applies events at their frame offset _within_ the buffer (§10.2), not at buffer boundaries. Otherwise
  every unquantized press gets up to one buffer of jitter.
- An event whose target frame is earlier than the current buffer start is applied at offset 0.
- **[verify]** Check midir's timestamp base on CoreMIDI, and how it relates to the host time behind cpal's
  `StreamInstant`. This is the clock-alignment open question in §16.

### 9.5 Absolute vs relative controls, and soft takeover

- Absolute controls (faders, pots) send positions; relative controls (encoders, jog wheels) send deltas.
- After the parameter has been moved by something other than the physical control (automation, `param.set` from a view,
  a preset), the next movement of an absolute control would make the value jump. Absolute bindings therefore use **soft
  takeover**: incoming values are ignored until the physical control crosses the current parameter value (read from
  `param_snapshot`), after which it tracks normally. This is the same approach Mixxx uses.
- Relative controls need no takeover.

### 9.6 Smoothing

- Continuous parameters are smoothed on the RT side, with a 10–20 ms ramp per `ParamId`, consistent with the mixer EQ
  design. Smoothing also absorbs residual arrival jitter.
- Triggers (cue, play, hot-cue jumps) are not smoothed, but discontinuous playhead jumps MUST be declicked with a short
  crossfade of a few milliseconds.

### 9.7 Sequence: a live gesture

```mermaid
sequenceDiagram
    participant HW as MIDI controller
    participant M as MIDI input thread
    participant RT as RT callback
    participant C as Control thread
    participant V as Views
    HW->>M: CC or note, with timestamp
    M->>M: mapping lookup, soft takeover,<br/>timestamp mapped to FrameTime
    M->>RT: perf_ring: PerfEvent at frame
    Note over RT: applied at its offset within the buffer,<br/>then smoothed
    RT-->>C: param_snapshot (latest values)
    C-->>V: params event (coalesced, at most about 30 Hz)
    Note over C,V: display only, never part of the input path
```

---

## 10. Audio plane: scheduling

### 10.1 `When`

```rust
pub enum When {
    Now,                                     // offset 0 of the next processed buffer
    Frame(FrameTime),                        // engine output-frame clock
    TrackFrame { deck: DeckId, frame: u64 }, // fires when that deck's playhead crosses `frame`
    NextBeat { deck: DeckId },
    NextBar { deck: DeckId },
    Beat { deck: DeckId, index: BeatIndex },
}
```

- `FrameTime` (u64) counts frames rendered since the current stream started. It is the engine's authoritative clock, and
  it is **scoped to a `stream_generation`** (§7.3). When a stream dies and is replaced, the engine bumps the generation,
  drops every pending scheduled event with `ScheduleMissed`, and emits `playback` events carrying the new generation. A
  `When::Frame` from a previous generation is refused, not reinterpreted.
- **Beat-relative variants are resolved by the RT callback**, not the control thread. The deck's beat grid is immutable
  per load and is delivered to the RT side together with the deck buffer (reading an immutable array is RT-safe).
  Resolving at processing time removes the race where a "next beat" computed on the control thread has already passed by
  the time the command arrives.
- Beat-relative targets resolve to track positions, so they automatically follow varispeed.
- If a beat-relative command targets a deck whose grid isn't available yet, the control thread rejects it with
  `NotReady`.

### 10.2 Sub-block processing

- The RT callback keeps a fixed-capacity, preallocated list of pending scheduled events. The control thread tracks how
  full it is and rejects commands that would overflow it with `ScheduleFull`.
- Each callback splits the buffer into segments at event offsets and renders each segment with the state in force for
  it. Timing resolution is one frame, independent of buffer size. This is the "buffer-size-independent DSP" requirement.

### 10.3 Ordering and missed targets

- Rings are drained in a fixed order each callback: `perf_ring`, then `ctl_ring`. Events at the same frame apply in
  (ring order, then enqueue order). This is deterministic and documented, not musically meaningful.
- An explicit `Beat { index }` or `TrackFrame` target that has already passed when first processed is dropped, and
  `ScheduleMissed` is reported through `rt_events`. It is never fired late silently.
- `NextBeat` and `NextBar` cannot miss.

### 10.4 Sequence: a quantized command

```mermaid
sequenceDiagram
    autonumber
    participant V as View (e.g. nvim)
    participant R as Client reader
    participant C as Control thread
    participant RT as RT callback
    participant W as Client writer
    V->>R: deck.play (deck B, at next_bar of deck A)
    R->>C: typed Request::Command(DeckPlay), parsed once
    C->>C: validate (deck B loaded, deck A grid ready)
    C->>RT: ctl_ring: schedule DeckPlay at NextBar(A)
    C->>W: result (accepted)
    W->>V: response to the request id
    Note over RT: each callback resolves NextBar(A)<br/>against deck A's immutable beat grid
    RT->>RT: fire at the exact frame offset within the buffer
    RT->>C: rt_events: fired, transport change
    C->>W: playback event (deck B playing, pos, at_ns, rate)
    W->>V: event notification
    Note over V: extrapolates the playhead locally
```

The response (step 6) arrives before the action sounds. Arrival latency anywhere in steps 1–5 is irrelevant as long as
the command is accepted before the target bar.

---

## 11. Decks, mixer, buffers

### 11.1 Buses

- The **master bus** feeds the main output. The **cue bus** feeds the headphone output (a separate device, or a channel
  pair on the same interface).
- Per-deck cue enable and cue/master mix are performance parameters.
- **Mix recording** taps the master bus into `rec_ring`, and the recorder thread writes it to disk. During recording the
  performance log (§12.3) is written alongside.

### 11.2 Decode strategy (settled in direction, deferred in detail)

DJ operations (loops, cue jumps, reverse playback, scratching) need random access to decoded audio around the playhead,
which a forward-streaming decoder doesn't provide. **So there are two audio paths, and the existing one is kept.**

- **Ordinary library playback streams**, exactly as it does today: symphonia demuxes and decodes, rubato resamples,
  frames go to the ring, the callback drains it. This is the player. It is not a stopgap on the way to decks, it is not
  deprecated by them, and **nothing in the DJ work may be allowed to replace it** — one song at a time, streamed, is
  what the program is for and what §1-§5 of `music-player-tui.md` settled. Long tracks and whole albums make full
  decoding wasteful, and none of the random-access operations apply to them.
- **Decks fully decode into RAM at load**, on the loader thread. A 6-minute stereo track at 48 kHz is about 138 MB as
  f32, or about 69 MB as i16. This is not a leaning: continuous varispeed, jog and reverse over a streaming decoder is
  not a thing that can be made to work, so the memory is the price of the feature — and it is a price only DJ mode pays.
- So the deck path is **additive**: a second way to get frames into a ring, alongside the first, chosen per source. The
  decoder thread's design must not harden around streaming only, and equally must not be rebuilt around full decode.
- **Everything else about two-deck DJ mode — buffer lifecycle, scratch modelling, what a deck _is_ — is its own design
  phase and is deliberately not settled here.** What this document fixes is that the engine has room for it: deck
  buffers are allocated off the RT thread, handed over through `ctl_ring` as owned pointers, and returned through
  `retire_ring` to the collector (I2).

### 11.3 Rate, varispeed, scratch

- Varispeed and beatmatching use rubato with a smoothed ratio.
- **[verify]** rubato's sinc resamplers are believed to allow only a bounded relative range of ratio change around the
  configured ratio, and they do not handle reverse playback.
- Scratch mode therefore uses a separate, simpler interpolator (cubic or Hermite) that reads the deck buffer at platter
  velocity, including near zero and in reverse. Crossfade between the resampler and the scratch path when switching
  modes.

### 11.4 Analysis artifacts

- Beat grids, BPM, key, and waveform overviews (peak and RMS at a few resolutions) are computed by the analysis worker
  and stored keyed on the audio-stream hash, like cue points.
- They are delivered once per load: the grid to the RT side, and waveform overviews to views through `analysis.get`.
  They never stream.

### 11.5 Sounding position

- cpal's output callback info provides both a callback instant and a playback instant
  (`OutputCallbackInfo::timestamp()`). **Verified** against the pinned cpal 0.18.2: `OutputStreamTimestamp` carries
  `callback` and `playback` as public `StreamInstant` fields, `playback` documented as "the predicted instant that data
  written will be delivered to the device for playback", and `StreamInstant::as_nanos()` is public so the mapping can be
  published as an absolute number in the stream's timebase. `OutputCallbackInfo::new` is public too, which is what lets
  the null backend supply the same pair from a virtual clock instead of a second code path.
- The RT side publishes the frame-to-host-time mapping using the _playback_ instant, so `at_ns` in `playback` events and
  the MIDI timestamp mapping both refer to when audio reaches the output, not when it was computed.
- Without this, waveform playheads sit visibly ahead of the audio.

---

## 12. Automation

### 12.1 Lanes

```rust
pub struct Lane {
    pub param: ParamId,
    pub points: Vec<(When, f32, Curve)>,
}

pub enum Curve {
    Step,
    Linear,
    Exponential,
    SCurve,
}
```

- A lane is control state, versioned, and edited through `lane.put`. One message carries the whole lane; editing is
  ordinary control-plane work and never real-time.
- The control thread builds an RT-ready representation off the RT thread and installs it through `ctl_ring`. The old
  lane is sent through `retire_ring` to the collector.
- The RT side interpolates lanes sample-accurately within the sub-block processing of §10.2.

### 12.2 Modes and precedence

Each parameter has a mode that decides who wins when a lane and live input target the same `ParamId`:

| Mode    | Behaviour                                                                                                                                                                                                   |
| ------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `Off`   | The lane is ignored; live input and `param.set` apply.                                                                                                                                                      |
| `Read`  | The lane wins; live input is ignored.                                                                                                                                                                       |
| `Touch` | Live input overrides while the control is being touched (`PerfKind::Touch`, or an inactivity timeout for controls without touch sensing), then the parameter hands back to the lane with a smoothed return. |
| `Latch` | Live input wins from the first touch until playback stops or the mode changes.                                                                                                                              |
| `Write` | Live input applies and is recorded into the lane (§12.3).                                                                                                                                                   |

A control-plane `param.set` counts as a touch for precedence purposes.

### 12.3 Performance log

- Live gestures and automation are the same kind of data: timestamped parameter values from different sources.
- The engine MAY log every applied `PerfEvent` with its `FrameTime` as an append-only performance log. This parallels
  the append-only Listen log.
- The log feeds `Write` mode (turning a gesture into a lane), replayable and editable mixes, and mix recording metadata.
- The log is written by the recorder thread from a ring, never by the RT side directly.

---

## 13. Views

### 13.1 TUI (`gmuse-tui`)

- Built on ratatui and crossterm, and connects through `gmuse-client` like every other view (I11).
- Auto-starts the engine if it isn't running.
- Its keymap maps crossterm key events to `Command` locally. The interaction model started from cmus's views,
  keybindings and playback scope, and is no longer fitted to them: where the two disagree, cmus loses (CLAUDE.md).
- The vim-style modal input layer (modes, counts, operator-pending state, a configurable keymap) SHOULD be a small
  reusable module so other Rust TUIs can share it.
- The views are client-side layouts over queries; the `:` line uses `cmd.exec_line`; fuzzy filtering uses nucleo
  locally.
- **Keyboard DJ control is not a design dependency.** Hold-to-preview needs key-release events. Those require the kitty
  keyboard protocol, requested with crossterm's keyboard enhancement flags (`REPORT_EVENT_TYPES`). **[verify]** tmux is
  believed not to forward release events, so a keyboard DJ view would have to run directly in kitty. MIDI is the
  intended performance ingress.

### 13.2 Neovim plugin (`nvim/`)

- **Transport:** a `vim.uv` pipe connected to the socket, line buffering, and `vim.json` for encoding and decoding.
  Every buffer or UI mutation from an event MUST go through `vim.schedule`.
- **Queue as buffer, oil-style:** one line per entry, with the stable ID kept in an extmark or a concealed prefix.
  - `:w` diffs the buffer against the snapshot taken at the last `queue.get` and emits `queue.move` and `queue.remove`
    commands against `base_version`.
  - On `StaleVersion`, the plugin refetches and reports the conflict rather than overwriting.
- **Library browsing:** buffers populated by `query.run`, with paging.
- **Search:** snacks.picker or fzf-lua, fed by `query.run`.
- **Status line:** now-playing shown in the status line and driven by `playback` events, with position drawn by a local
  timer using the extrapolation formula in §7.8.
- **Commands:** `:Gmuse <line>` sends the line through `cmd.exec_line`.

### 13.3 CLI

- `gmuse ctl`, `gmuse query`, and `gmuse events` (§4.2).
- `--json` output is stable NDJSON, suitable for jq, fzf pipelines, and the agent.

### 13.4 Later adapters

- **MCP adapter** (`gmuse mcp`): a stdio MCP server exposing tools that map one-to-one onto protocol methods. Tool
  schemas MAY be generated from `gmuse-proto`, for example with schemars.
  - **One-to-one is the wrong default for the whole surface.** `engine.shutdown`, `cmd.exec_line` (an open-ended command
    language) and the `library.*` writes are not things to hand an agent by default. The adapter exposes an explicit
    allow-list, and destructive library operations stay off it — consistent with `shelf copies`, `shelf slots` and
    friends being **reported, never decided**: those exist to brief a person, and an agent acting on one unasked is the
    exact failure they were designed against.
- **macOS Now Playing and media keys:** an adapter process that subscribes to `playback` and sends `player.*` commands.
  **Built** as `gmuse-mediakeys` and `gmuse media-keys`, which the engine starts beside itself once its socket is bound.
  It asks `playback.get` on every `playback` event rather than reading the event, because that reply is the one with the
  names in it, and it sends `next` and `prev` through `cmd.exec_line` until the programme has a typed method for them.
  MPRIS on Linux would be a second platform file in the same crate. It shows the album's `cover.jpg` (or `folder`,
  `front`) from the folder of the file the engine would play — `music-player-tui.md` §13, 2026-11-13.

---

## 14. Testing strategy

- **Protocol types:** serde round-trip tests for every `Request`, response, and event type. Golden NDJSON transcripts
  are checked into the repo, and changing a golden file is a deliberate API change.
- **Parse boundaries:** property tests or fuzzing of each boundary: socket JSON, `cmd.exec_line`, `query.parse`, and
  MIDI byte parsing. Malformed input must produce errors, never panics.
- **Null audio backend:** an `AudioBackend` trait with cpal and null implementations. The null backend drives the RT
  processing function from a virtual clock, faster than real time if needed. The engine must run fully headless under
  `--null-audio` for tests and CI.
- **RT processing as a plain function:** the core render step (`process(&mut RtState, out: &mut [f32], frames, clock)`)
  is callable without cpal.
  - Test sample-accurate scheduling by scheduling an impulse or step at frame _N_ and asserting the discontinuity lands
    exactly at _N_ across buffer sizes of 64, 256, and 1024.
  - Also test beat-relative resolution under varispeed, soft takeover, and each automation mode.
- **RT safety:** wrap the callback in an allocation guard in debug builds (for example the `assert_no_alloc` crate) so
  an accidental allocation fails loudly.
- **Integration:** spawn `gmuse engine --null-audio`, drive it with `gmuse ctl` or `gmuse-client`, and assert on the
  `gmuse events` transcript. Include a concurrent-edit test (two clients, `StaleVersion`) and a slow-client test
  (coalescing and `resync_required`).

---

## 15. Phased implementation plan

**Built as milestone "The engine" (#206-#219)**, which is this plan at finer grain and in a different order. Two
departures worth knowing about, because the issues are the authority on sequencing and this list is the authority on
content:

- **The boundaries come before the crates.** Phase 1 here opens with the crate split; the milestone puts it seventh
  (#213). A split proves nothing about the design and makes every later diff harder to read while the lines are still
  moving. Doing the librarian thread, the single appender and the fold rule in-process first (#206-#209) means the code
  being moved already does not reach across the lines being drawn, so the split becomes a rename. That is how the lib
  split landed at the end of the access-layers milestone, and it was uneventful for the same reason.
- **The null backend comes before the socket.** Everything from #214 on needs an engine a test can start and assert
  against, so #210 is a prerequisite rather than part of the testing phase.

Three natural points to stop and judge the chain of control, rather than one at the end: after **#209** the
library/control split can be judged in-process; after **#217** the protocol can be operated from a shell with no TUI,
which is where an awkward command is cheapest to find; after **#219** the whole thing.

Each phase ends with its tests passing. Earlier phases MUST NOT take shortcuts that violate the invariants, even
temporarily; in particular, the TUI never gets in-process access.

0. **Record the Decision Log entry** in `music-player-tui.md` that authorises revising the three-thread INVARIANT.
   Nothing below may be built first. _Exit:_ the entry exists and names what moved and why.
1. **Extract the engine.** Split `gmuse-ids`, `gmuse-library`, `gmuse-proto` and `gmuse-engine`; move the decoder and RT
   callback into the engine library; move the librarian onto its own thread behind an `Arc<Catalogue>` swap. Rename the
   UI thread's role to the control thread and add the null backend. `gmuse_core` keeps reading `gmuse-library` directly
   — if that breaks, I15 has been violated. _Exit:_ the headless engine plays a queue under `--null-audio`, and the
   Python tools still run with no engine present.
2. **Control plane.** Add the Unix socket server, NDJSON JSON-RPC envelope, handshake, commands, `queue.*`,
   subscriptions and `playback` events, versioning, backpressure, and `gmuse-client`, plus `gmuse ctl`, `gmuse events`,
   and golden transcripts. _Exit:_ the engine can be controlled entirely from the CLI.
3. **Library plane.** The `library.*` named operations, the scan at engine start, blast-radius-shaped `library` events,
   and the writing `shelf` subcommands routed through the engine. _Exit:_ a fact appended by one client reaches another
   as a `scope: "ids"` event naming exactly what changed, and no process but the engine appends.
4. **TUI as a client.** Port the existing TUI onto `gmuse-client` with auto-start and move the keymap client-side.
   _Exit:_ day-to-day playback works through the socket.
5. **nvim plugin v0.** Connection, status line, the queue as a buffer with diff-to-commands, and `:Gmuse`. _Exit:_ the
   queue can be edited from nvim while the TUI stays in sync through events.
6. **Scheduling.** Add `When`, sub-block processing, the preallocated event list, analysis artifacts (beat grid), and
   RT-side beat resolution. _Exit:_ sample-accurate scheduling tests pass across buffer sizes.
7. **Decks and performance plane.** Two decks, the two-bus mixer and cue output, full-decode deck buffers with the
   collector, the MIDI input thread, the mapping table and learn flow, soft takeover, smoothing, declicking, and
   sounding-position compensation. _Exit:_ manual beatmatching on a controller, with headphone cueing.
8. **Automation and recording.** Lanes, modes and precedence, the performance log, `Write` mode, and mix recording.
   _Exit:_ record a mix, then replay its performance log to identical audio under the null backend.
9. **Adapters.** The MCP adapter, then the macOS Now Playing adapter.

`query.*` can land in any phase after 3, once the query-language issues are resolved. Until then, views can use
`queue.get` and a minimal listing query.

**Phases 0-3 are the whole of the restructuring.** Everything from 4 on is new capability built on a boundary that is
already correct, which is the property worth protecting: if phase 3 ships with the library plane half-done, every later
phase inherits the ambiguity this revision was written to remove.

---

## 16. Open questions

1. **Stable wire IDs:** blocked on resolving `AudioId` vs `Id<T>`. `EngineRef { generation, index }` is the interim
   (§7.6). The **grain** half of this is settled — recordings cross the wire, holdings do not (I17, §8.6) — so what
   remains is only how the id is derived.
2. **Clock alignment:** how midir or CoreMIDI timestamps map to cpal `StreamInstant` and host time, and how to publish
   the frame-to-host-time mapping to the input thread without locks (§9.4).
3. **Engine lifecycle:** whether the engine exits when paused with no clients attached, or runs until `engine.shutdown`.
   Now also a library question: an engine that exits re-scans on the next start (§8.9), so a short-lived engine pays
   30–70s repeatedly.
4. **Engine lifetime versus the tools.** The scan runs at engine start, so a long-lived engine and a tool that imports
   files behind it disagree until the next scan. Whether the engine watches the music tree, or the ingestion passes end
   by calling `library.scan`, is undecided — the second is simpler and fits `ingestion-flow.md`'s ordering.
5. **Output routing:** handling the cue bus on a separate device versus a channel pair, and clock drift between two
   devices. **Answered for one device** in [`decks.md`](decks.md) §2: combined, split or separate routing over one
   interface, with the recorder tapping the program bus only. A cue bus on a second device stays open.
6. **Takeover without touch sensing:** the inactivity timeout used for `Touch` mode.
7. **OSC:** whether to add it at all, and its ring and authentication story if exposed beyond localhost (which is
   currently a non-goal).
8. **Two-deck DJ mode** as a whole — buffer lifecycle, scratch modelling, what a deck is. Its own design phase (§11.2).

**Closed by this revision.** _Decode strategy_ (§11.2: decks decode fully, library playback streams). _Query paging
across library versions_ (§8.5: a cursor pins a projection snapshot, which is affordable because a snapshot loads in
milliseconds and is stat-guarded). _Which grain the wire carries_ (I17).

---

## 17. Glossary

- **Control plane:** the flexible, not time-critical path between views and the engine (socket, JSON-RPC, control
  thread).
- **Performance plane:** the low-latency path from hardware input to the RT callback, bypassing the control plane.
- **Audio plane:** the RT callback and everything it renders.
- **Feedback path:** RT state published back to the control thread and views, throttled and coalesced.
- **Control state / performance state / view state:** see §6.
- **`When`:** a musical or sample-time target for an action, resolved by the engine against the audio clock.
- **Sounding position:** the playhead position of the audio currently leaving the output device.
- **Library plane:** the librarian — the fact log, the projection folded from it, and the named operations that write.
  In the engine process, on its own thread, with a second non-socket path for bulk reads (§8).
- **Librarian:** the owner of library state, and the process's only appender.
- **Fold:** deriving the projection from the log. Cheap, deterministic, and something a read may do. Distinct from a
  **scan**, which discovers facts from the disk and is something a read may never do.
- **Blast radius:** how much of the projection folding one fact can reach — narrow, wide, or a rebuild. It is what a
  `library` event carries (§8.7).
- **Soft takeover:** ignoring an absolute control until it crosses the current parameter value, so the value doesn't
  jump.
- **Coalescing:** replacing queued state events with the latest value per topic, which is safe because events are state,
  not deltas.
