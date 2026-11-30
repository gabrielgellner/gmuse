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
    gmuse shelf apply tools/out/beats-proposals.jsonl --write
"""

from __future__ import annotations

import json
import subprocess
from dataclasses import dataclass
from pathlib import Path
from typing import Final

import numpy as np
import typer

from gmuse_tools.genre.common import out_path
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
    if beats.size < 32:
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
        if near.sum() < 32:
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


def octave(bpm: float, known: float | None) -> float:
    """The measured tempo in the octave the library already believes, or a DJ's range.

    A beat tracker locks onto half or double time as readily as onto the beat, and a
    tag that says 140 knows the octave even when it does not know the hundredth.
    """
    if known:
        for k in (1.0, 2.0, 0.5):
            if abs(bpm * k / known - 1) <= OCTAVE_SLACK:
                return bpm * k
        return bpm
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


def tracker(device: str):  # noqa: ANN201 — the type lives in an optional dependency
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


def propose(out: Path, *, everything: bool, device: str | None) -> None:
    """Measure each recording once, and propose the tempos it is sure of.

    **One copy per recording**, because a tempo is of the performance (#138): two files of
    one recording are at one tempo. **The bytes are checked before they are named**, as the
    `quality` pass does (#199), so a file that changed under the query is not measured on
    somebody else's behalf.
    """
    lib = open_library()
    a2b = tracker(device or best_device())
    lines: list[str] = []
    seen: set[str] = set()
    untempo: set[str] = set()
    unlocatable = unreadable = unsure = moved = 0
    rows = [r for r in lib.query(every_copy=True) if r.get("recording")]
    for n, row in enumerate(rows, 1):
        recording, encoding, locator = row["recording"], row.get("encoding"), row.get("locator")
        if recording in seen:
            continue
        if not encoding or not locator:
            unlocatable += 1
            continue
        known = row.get("bpm")
        if known is None and not everything:
            untempo.add(recording)
            continue
        if lib.encoding_at(locator) != encoding:
            moved += 1
            continue
        seen.add(recording)
        audio = decode(locator)
        if audio is None:
            unreadable += 1
            continue
        beats, _downbeats = a2b(audio, RATE)
        grid = fit(np.asarray(beats))
        if grid is None or not grid.confident():
            unsure += 1
            continue
        bpm = octave(grid.bpm, known)
        lines.append(
            json.dumps({"fact": "tempo", "recording": recording, "bpm": round(bpm, 2), "basis": "inferred"})
        )
        if len(seen) % 50 == 0:
            print(f"  {len(seen)} measured, {len(lines)} sure, row {n}/{len(rows)}", flush=True)

    out.parent.mkdir(parents=True, exist_ok=True)
    lib.propose(lines, out)
    print(f"{len(lines)} tempo(s) -> {out}")
    if unsure:
        print(f"  {unsure} recording(s) measured without a steady grid, not proposed")
    if unreadable:
        print(f"  {unreadable} file(s) too short or unreadable, not proposed")
    if untempo:
        print(f"  {len(untempo)} recording(s) with no tempo yet, skipped (--all to include them)")
    if unlocatable:
        print(f"  {unlocatable} row(s) name no copy this device holds")
    if moved:
        print(f"  {moved} file(s) are not the bytes the library says live there. Run `gmuse shelf scan --write`.")
    print(f"\nreview it, then: gmuse shelf apply {out}")


def register(app: typer.Typer) -> None:
    """Attach this pass's commands to the tool."""

    @app.command("propose")
    def propose_cmd(
        everything: bool = typer.Option(False, "--all", help="every recording, not only those with a tempo"),  # noqa: FBT001
        device: str | None = typer.Option(None, help="torch device; the Apple GPU when there is one"),
        out: Path = typer.Option(None, help="where to write the proposals"),
    ) -> None:
        """Measure tempos to the hundredth and propose the ones it is sure of."""
        propose(out or out_path("beats-proposals.jsonl"), everything=everything, device=device)
