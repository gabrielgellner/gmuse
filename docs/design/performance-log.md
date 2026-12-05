# The performance log: a mix as data

**Status: proposal, not built.** `decks.md` §8 step 7 and the engine architecture's phase 8 (§12.3, §15): "record a mix,
then replay its performance log to identical audio under the null backend." #535 — a rehearsal's moves played back when
the moment comes — waits on it.

A recording of a mix is a WAV: what the room heard, and nothing about how. The performance log is the how — every move
made on the decks and the mixer, in order, stamped with when — so a mix can be **replayed** (to the same audio, given
the same files), **looked at** (where did the bass swap start, how long was that fade), **edited** (move one fade later
and render again), and **rehearsed** (practise a transition on the ghost, keep the take, and have it play itself when
the real moment comes).

## 1. What a log is

**P-1. A log is the moves as the engine made them, not as they were asked.** A key that says `toggle`, `fader +5`,
`move bar +1` or `deck focused …` is resolved by the engine against what is there — play or pause, a fader to 0.85, a
jump of eight beats on deck b — and **the resolved move is what is logged**: concrete decks (engine architecture I4: a
logged `Focused` would replay against whatever focus happened to be current), absolute values, toggles as what they did.
So a log replays the mix and not the keys, and a log made from one keymap replays under another.

**P-2. Moves the render step resolves are logged as asked.** A jump waiting for its beat (#522), a synced start (#445),
sync's own nudges, a loop's wrap: the render step resolves these against the grid sample-accurately, and does so the
same way given the same state at the same frame. They are logged as the ask — `jump 8 beats on the beat` — so a replay
asks the same at the same frame and the render step answers the same. Logging their result instead would record what the
render step _did_ to a precision the control thread cannot know.

**P-3. A log starts with the state it starts from.** A move means nothing without the deck it moves: the first line of a
log is the whole mixing state — each deck's recording and copy, place, rate, fader, strip, sync, key lock, loop, trim —
and every line after is a change to it. Replaying puts that state in place first.

**P-4. Each move is stamped twice: the device frame, and each deck's beat.** The frame (the render step's own count) is
what makes a replay sample-exact. The beat — where each loaded deck is in its grid at that moment — is what lets a move
be replayed **against the music rather than the clock**: a take rehearsed against a ghost plays back when the _deck_
reaches the same beat, whenever that is (§5). A deck with no grid has its seconds instead.

## 2. What is in it

- **Every move on a deck**: load (recording and the copy that was opened — a replay refuses a copy it cannot find,
  rather than playing another), play, pause, cue, seek and jumps, rate, fader, pfl, trim, the three bands and the
  filter, sync, key lock, loops, hot cues set.
- **Every move on the mixer**: the crossfader and master gain when they exist, routing, cue mix.
- **The ghost's moves, marked as the ghost's** — heard in the cue, so a replay of a mix ignores them and a replay of a
  rehearsal (§5) is made of them.
- **Not**: what only a view holds (zoom, page, visual mode, which view), focus (which deck the keys move is not audible;
  P-1 has already resolved it), and the playhead's steady progress (it follows from the moves).

## 3. Where it lives

**P-5. A log is a file beside the recording, not library data.** `:record` writes `2026-12-05T21-14-03Z.wav`; the log is
`2026-12-05T21-14-03Z.perf.jsonl` beside it — NDJSON, a header line (P-3: the version, the device rate, the start, the
state) and a line a move. Written by the recorder's writer thread from a ring the control thread fills (engine
architecture §12.3); the render step never touches it, since P-2's asks are logged where they are made.

The library may hold mixes later — "a mix made of these recordings" is a fact worth asking of it — and that is a
separate step with a Decision Log entry; a mix's moves are not facts about the recordings in it.

The repository refuses `*.jsonl` (CLAUDE.md); a log names recordings by id and copies by id, never by path, so one
written by a test is safe to keep in a temporary folder and nothing of the library leaks through a log moved elsewhere.

## 4. Replaying

**P-6. A replay is scheduled in the render step, by frame.** The control thread reads the log and posts each move ahead
of its frame into a schedule the render step drains at each stretch's start, applying what falls in it at its frame —
the `When::At(frame)` the engine architecture reserves (§10). Posting a move as it comes due from the control thread
would land it a stretch late or early by the thread's timing, and "identical audio" would be luck.

**P-7. A hand on a control takes it from the replay** — §12.2's `Touch`: replaying, the decks move as logged until you
move something yourself; that control is then yours for the rest of the replay, and everything else carries on. Stopping
the replay leaves the decks where they are.

**The exit test is phase 8's**: under the null backend, record a mix of two gridded fixture tracks (#592) with moves of
every kind, replay its log from its header, record that, and compare the two recordings — sample for sample.

## 5. Rehearsals as takes (#535)

A rehearsal (decks.md §10) is the ghost and the other deck practised against each other in the cue. **A take is a
rehearsal's log, kept**: from `gr` until it ends, the ghost's moves and the held deck's moves, stamped with the ghost's
beat (P-4).

**Playing a take** is a replay keyed to the deck rather than the frame: armed, it waits until the rehearsed deck's
playhead reaches the beat the take began on, and plays the held deck's moves at the deck's beats as they were made at
the ghost's — the transition you practised, made for you, in time. P-7 holds: touch a control and it is yours.

## 6. Order of work

1. **Capture**: the log beside a `:record`ing — the header state and every resolved move (P-1 to P-5), stamped with the
   frame and the beats, through the recorder's ring. Measured, against the 1% target, while a mix is recorded.
2. **The render step's schedule**: moves applied at a frame, drained at each stretch's start (P-6) — which quantized hot
   cues and a synced start by bar want too.
3. **Replay**: `:replay <file>`, the header state put in place, the moves scheduled; P-7's touch. Exit: the null-backend
   test of §4.
4. **Takes** (#535): a rehearsal's log kept, and played against the deck's beats.
5. **Later**: editing a log (moving a move, deleting one) and rendering it to a recording without playing it in real
   time; lanes and `Write` mode (engine architecture §12.1–12.2); mixes in the library.

## 7. Open

- **Always on, or only while recording?** A log written whenever the decks are mixing — a black box, the last hour kept
  — catches the mix that was good and not recorded. It costs a file growing in the background and a decision about how
  long to keep it. Proposed: only while recording or rehearsing for step 1, the black box as a setting later.
- **The crossfader and master gain** do not exist yet; their moves join §2 when they do.
