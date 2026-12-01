"""A recording's tempo, measured to the hundredth — the beat analyser (#401).

Most tag tempos are rounded (`125`, `128.00`), and two decks set to one target drift
apart in seconds when a track's tempo is wrong by half a beat (`decks.md` §3). This
measures it, and proposes it at the `inferred` rung, which outranks a tag and is
outranked by a person.

## How, and what was tried first

`beat_this` (CPJKU) finds the beat **positions**; this module turns them into a tempo.
Both halves were chosen by measuring, on tagged dance tracks:

- **librosa's beat tracker is quantized** to its tempogram bins (123.05, 124.53, 129.20)
  at any hop, and its dynamic programming holds the beats to that period, so a line
  fitted through them reproduces the error.
- **Folding the onset envelope** is precise when it locks, but finds spurious folds, and
  a period that is a whole number of envelope frames aliases into a falsely sharp one.
- **`beat_this` reports beats on a 20 ms grid**, so a median gap is quantized too, and
  numbering beats across a whole track drifts wherever the tracker doubles or halves
  density through a breakdown. So nothing here numbers beats across the track:

First the **runs**: the span of the regular runs divided by their beat count, which is
exact over a long run whatever grid its ends sit on. That period is then good enough to
number **every** on-grid beat exactly, and a line through all of them gives the tempo and
the first beat; its residual is the confidence. The second stage is what holds the
hundredth when missed beats keep the runs short.

On 26 tagged dance tracks it proposes 25: twenty within 0.004 BPM of the tag, a
half-time reading put back in the tag's octave, and two tagged `130` measured confidently
at 129.81 and 129.85, which is what a rounded tag looks like.

**Proposed only when it is sure** (`ON_GRID`, `SPREAD_MS`). Music without a steady grid
(a cello suite, bluegrass, Enya) tops out near 40% on the grid and 27 ms of spread, and
is skipped: a missing tempo is honest, a wrong one would outrank the tag.

    uv run --extra beats gmuse-tools beats propose          # tracks with a tempo already
    uv run --extra beats gmuse-tools beats propose --all    # every track
    uv run --extra beats gmuse-tools beats propose --all --view 'in="Dance"'   # one collection
    gmuse shelf apply tools/out/beats-proposals.jsonl --write
"""

from __future__ import annotations

import json
import subprocess
from collections.abc import Callable
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any, Final

import numpy as np
import typer

from gmuse_tools.genre.common import out_path, write_tsv
from gmuse_tools.library import open_library

#: The rate `beat_this` analyses at; decoding to it saves a resample.
RATE: Final = 22050
#: A gap is "regular" within this fraction of the beat period.
TOLERANCE: Final = 0.10
#: Runs shorter than this many gaps say little about the period and are left out.
RUN_MIN: Final = 8
#: How much of the track must sit on one grid, and how tightly, to be proposed.
ON_GRID: Final = 0.80
SPREAD_MS: Final = 20.0
#: Where a tempo is folded when nothing says which octave it is in: the usual DJ range.
FOLD_LOW: Final = 88.0
FOLD_HIGH: Final = 176.0
#: Within this of a known tempo, a half or a double is taken to be that tempo's octave.
OCTAVE_SLACK: Final = 0.08
#: Fewer beats than this is not enough music to fit a grid to.
MIN_BEATS: Final = 32
#: Which analyser wrote a grid (#442), so a better one can re-measure what this one did.
GRID_ANALYSER: Final = 1
#: The review file's columns, written even when empty so a stale file cannot stand.
DISAGREE_COLUMNS: Final = ["known_bpm", "measured_bpm", "ratio", "artist", "title", "recording"]


@dataclass(frozen=True)
class Grid:
    """A constant beat grid, and how well the beats agree with it."""

    bpm: float
    #: Circular spread of the on-grid beats about the grid, in milliseconds.
    spread_ms: float
    #: Share of beats within an eighth of a beat of the grid.
    on_grid: float
    #: Where the first beat falls, in seconds from the start.
    first_s: float

    def confident(self) -> bool:
        """Whether this is worth proposing over a tag."""
        return self.on_grid >= ON_GRID and self.spread_ms <= SPREAD_MS


def runs(gaps: np.ndarray, period: float) -> list[tuple[int, int]]:
    """Maximal runs of consecutive gaps within `TOLERANCE` of `period`: (start, gap count)."""
    regular = np.abs(gaps / period - 1) < TOLERANCE
    out: list[tuple[int, int]] = []
    start: int | None = None
    for i, ok in enumerate(regular):
        if ok and start is None:
            start = i
        elif not ok and start is not None:
            out.append((start, i - start))
            start = None
    if start is not None:
        out.append((start, len(regular) - start))
    return out


def fit(beats: np.ndarray) -> Grid | None:
    """The constant grid that beat times agree with, or None where they agree on none."""
    beats = np.asarray(beats, dtype=np.float64)
    if beats.size < MIN_BEATS:
        return None
    gaps = np.diff(beats)
    period = float(np.median(gaps))
    if period <= 0:
        return None
    # The median sits on the tracker's 20 ms grid; one pass over the runs sharpens it,
    # and the second uses the sharper period to decide what counts as regular.
    for _ in range(2):
        long_runs = [r for r in runs(gaps, period) if r[1] >= RUN_MIN]
        if not long_runs:
            return None
        span = sum(beats[s + n] - beats[s] for s, n in long_runs)
        count = sum(n for _, n in long_runs)
        period = span / count

    # **Then every on-grid beat, numbered against that period.** The runs alone are limited
    # by the 20 ms grid at each run's ends, which matters when missed beats keep the runs
    # short; but their period is close enough to number every beat exactly, and a line
    # through all of them is then limited by nothing but the beats themselves.
    angle = 2 * np.pi * ((beats / period) % 1.0)
    centre = np.angle(np.mean(np.exp(1j * angle)))
    near = np.abs(np.angle(np.exp(1j * (angle - centre)))) < np.pi / 4
    centre = np.angle(np.mean(np.exp(1j * angle[near])))
    origin = (centre / (2 * np.pi)) % 1.0 * period
    for _ in range(2):
        index = np.round((beats - origin) / period)
        residual = beats - (origin + index * period)
        near = np.abs(residual) < period / 8
        if near.sum() < MIN_BEATS:
            return None
        period, origin = np.polyfit(index[near], beats[near], 1)
    residual = beats - (origin + np.round((beats - origin) / period) * period)
    near = np.abs(residual) < period / 8
    return Grid(
        bpm=60.0 / period,
        spread_ms=float(np.std(residual[near]) * 1000),
        on_grid=float(near.mean()),
        first_s=float(origin % period),
    )


def placed(first_s: float, measured: float, bpm: float, downbeats: np.ndarray) -> tuple[float, int]:
    """The grid at `bpm`, anchored where the bars are, and which beat opens a bar (#442).

    `first_s` is the fitted grid's first beat at the `measured` tempo. At the same tempo or
    an octave up it is still a beat; **an octave down, two first beats fit it** — every
    other beat — and the tracker's downbeats choose the one the bars fall on. The bar's
    phase is then where the downbeats land most often, counting the grid's beats from 0,
    four to a bar. With no downbeats it is the first beat, and beat 0.
    """
    period, step = 60.0 / bpm, 60.0 / measured
    downbeats = np.asarray(downbeats, dtype=np.float64)
    candidates = [(first_s + m * step) % period for m in range(max(1, round(period / step)))]

    def landing(first: float) -> int:
        offset = (downbeats - first) / period
        return int(np.sum(np.abs(offset - np.round(offset)) < 1 / 8))

    first = max(candidates, key=landing) if downbeats.size else first_s % period
    offset = (downbeats - first) / period
    index = np.round(offset).astype(int)
    near = np.abs(offset - index) < 1 / 8
    if not near.any():
        return float(first), 0
    return float(first), int(np.bincount(index[near] % 4, minlength=4).argmax())


def octave(bpm: float, known: float | None) -> float | None:
    """The measured tempo in the octave the library already believes, or a DJ's range.

    A beat tracker locks onto half or double time as readily as onto the beat, and a
    tag that says 140 knows the octave even when it does not know the hundredth.

    **None where no octave of it is near what the library says** — #403. That is a
    disagreement, not a refinement: a tracker locking onto a triplet feel (4:3, 2:3) and a
    tag that was simply wrong look the same from here, and which one it is is a person's
    call. The first library run had 16 of 907.
    """
    if known:
        for k in (1.0, 2.0, 0.5):
            if abs(bpm * k / known - 1) <= OCTAVE_SLACK:
                return bpm * k
        return None
    while bpm < FOLD_LOW:
        bpm *= 2
    while bpm >= FOLD_HIGH:
        bpm /= 2
    return bpm


def decode(path: str) -> np.ndarray | None:
    """The whole file as mono float32 at `RATE`, or None when ffmpeg cannot read it."""
    try:
        raw = subprocess.run(
            ["ffmpeg", "-v", "quiet", "-i", path, "-ac", "1", "-ar", str(RATE), "-f", "f32le", "-"],
            capture_output=True,
            timeout=300,
            check=False,
        ).stdout
    except (subprocess.SubprocessError, OSError):
        return None
    audio = np.frombuffer(raw, dtype=np.float32)
    return audio if audio.size >= RATE * 30 else None


#: What a tracker is: audio and its rate in, beat and downbeat times (seconds) out.
Tracker = Callable[[np.ndarray, int], tuple[np.ndarray, np.ndarray]]


def tracker(device: str) -> Tracker:
    """`beat_this`, loaded only when asked for: it brings PyTorch, so it is an extra."""
    try:
        from beat_this.inference import Audio2Beats  # noqa: PLC0415
    except ImportError as e:
        typer.echo("the beat analyser needs its extra: uv run --extra beats gmuse-tools beats propose", err=True)
        raise typer.Exit(1) from e
    return Audio2Beats(checkpoint_path="final0", device=device, dbn=False)


def best_device() -> str:
    """The Apple GPU where there is one; about five times faster than the CPU here."""
    import torch  # noqa: PLC0415

    return "mps" if torch.backends.mps.is_available() else "cpu"


@dataclass
class Tally:
    """What a run found, each kind counted apart because each means something different."""

    proposed: list[str] = field(default_factory=list)
    #: How many of `proposed` are grids, said apart from the tempos in the report.
    grids: int = 0
    disagree: list[dict[str, object]] = field(default_factory=list)
    untempo: set[str] = field(default_factory=set)
    unsure: int = 0
    unreadable: int = 0
    unlocatable: int = 0
    moved: int = 0


def measure(a2b: Tracker, row: dict[str, Any], known: float | None, tally: Tally) -> None:
    """Measure one copy and file the answer under what it is: a tempo, or a reason not."""
    audio = decode(row["locator"])
    if audio is None:
        tally.unreadable += 1
        return
    beats, downbeats = a2b(audio, RATE)
    grid = fit(np.asarray(beats))
    if grid is None or not grid.confident():
        tally.unsure += 1
        return
    bpm = octave(grid.bpm, known)
    if bpm is None and known is not None:
        # **Reported, never decided** (#403): a correction goes in as `manual`, by a person.
        tally.disagree.append(
            {
                "known_bpm": known,
                "measured_bpm": round(grid.bpm, 2),
                "ratio": round(grid.bpm / known, 3),
                "artist": row.get("artist", ""),
                "title": row.get("title", ""),
                "recording": row["recording"],
            }
        )
        return
    if bpm is not None:
        tally.proposed.append(
            json.dumps({"fact": "tempo", "recording": row["recording"], "bpm": round(bpm, 2), "basis": "inferred"})
        )
        # **And where this file's beats fall** (#442): of the copy measured, because a grid
        # is of the bytes and another copy can start at another moment.
        if row.get("encoding"):
            first, phase = placed(grid.first_s, grid.bpm, bpm, np.asarray(downbeats))
            tally.proposed.append(
                json.dumps(
                    {
                        "fact": "grid",
                        "encoding": row["encoding"],
                        "bpm": round(bpm, 4),
                        "first_beat_s": round(first, 6),
                        "bar_phase": phase,
                        "analyser": GRID_ANALYSER,
                    }
                )
            )
            tally.grids += 1


def propose(out: Path, *, everything: bool, device: str | None, view: str | None = None) -> None:
    """Measure each recording once, and propose the tempos it is sure of.

    **One copy per recording**, because a tempo is of the performance (#138): two files of
    one recording are at one tempo. **The bytes are checked before they are named**, as the
    `quality` pass does (#199), so a file that changed under the query is not measured on
    somebody else's behalf.
    """
    lib = open_library()
    a2b = tracker(device or best_device())
    tally = Tally()
    seen: set[str] = set()
    rows = [r for r in lib.query(every_copy=True, view=view) if r.get("recording")]
    for n, row in enumerate(rows, 1):
        recording, encoding, locator = row["recording"], row.get("encoding"), row.get("locator")
        known = row.get("bpm")
        if recording in seen:
            continue
        if not encoding or not locator:
            tally.unlocatable += 1
        elif known is None and not everything:
            tally.untempo.add(recording)
        elif lib.encoding_at(locator) != encoding:
            tally.moved += 1
        else:
            seen.add(recording)
            measure(a2b, row, known, tally)
            if len(seen) % 50 == 0:
                print(f"  {len(seen)} measured, {len(tally.proposed)} sure, row {n}/{len(rows)}", flush=True)

    out.parent.mkdir(parents=True, exist_ok=True)
    lib.propose(tally.proposed, out)
    review = out.with_name("beats-disagree.tsv")
    write_tsv(review, tally.disagree, DISAGREE_COLUMNS)
    report(tally, out, review)


def report(tally: Tally, out: Path, review: Path) -> None:
    """One sentence per kind of outcome, so "not proposed" never hides why."""
    print(f"{len(tally.proposed) - tally.grids} tempo(s) and {tally.grids} grid(s) -> {out}")
    for count, sentence in (
        (len(tally.disagree), f"measured confidently and disagreeing with the library, not proposed -> {review}"),
        (tally.unsure, "recording(s) measured without a steady grid, not proposed"),
        (tally.unreadable, "file(s) too short or unreadable, not proposed"),
        (len(tally.untempo), "recording(s) with no tempo yet, skipped (--all to include them)"),
        (tally.unlocatable, "row(s) name no copy this device holds"),
        (tally.moved, "file(s) are not the bytes the library says live there. Run `gmuse shelf scan --write`."),
    ):
        if count:
            print(f"  {count} {sentence}")
    print(f"\nreview it, then: gmuse shelf apply {out}")


def register(app: typer.Typer) -> None:
    """Attach this pass's commands to the tool."""

    @app.command("propose")
    def propose_cmd(
        everything: bool = typer.Option(False, "--all", help="every recording, not only those with a tempo"),  # noqa: FBT001, FBT003
        device: str | None = typer.Option(None, help="torch device; the Apple GPU when there is one"),
        out: Path = typer.Option(None, help="where to write the proposals"),
        view: str | None = typer.Option(None, help='only what a `:view` stack holds, e.g. in="Dance" (#447)'),
    ) -> None:
        """Measure tempos to the hundredth and propose the ones it is sure of."""
        propose(out or out_path("beats-proposals.jsonl"), everything=everything, device=device, view=view)
