"""The beat analyser's fit, on beat times whose true tempo is known (#401).

No model here: `beat_this` finds beats, and these tests are about what is done with them.
The synthetic beats carry the three things that broke the earlier fits on real music —
the tracker's 20 ms grid, a passage at double density, and missed beats — so a fit that
numbered beats across the track, or trusted the median gap, fails here.
"""

from __future__ import annotations

import numpy as np
import pytest

from gmuse_tools.beats import FOLD_HIGH, FOLD_LOW, fit, octave

GRID_S = 0.02  # beat_this reports beats on a 50 fps grid


def track(bpm: float, *, seconds: float = 360.0, jitter_ms: float = 5.0, seed: int = 1) -> np.ndarray:
    """Beat times of a steady track, quantised as the tracker reports them.

    With a breakdown at double density and a scattering of missed beats.
    """
    rng = np.random.default_rng(seed)
    period = 60.0 / bpm
    beats = np.arange(0.31, seconds, period)
    beats = beats + rng.normal(0, jitter_ms / 1000, beats.size)
    # A breakdown where the tracker hears eighth notes: twice the density for 30 s.
    lo, hi = np.searchsorted(beats, [120.0, 150.0])
    halves = beats[lo:hi] + period / 2
    beats = np.sort(np.concatenate([beats, halves]))
    # And it misses one beat in forty.
    beats = np.delete(beats, np.arange(7, beats.size, 40))
    return np.round(beats / GRID_S) * GRID_S


@pytest.mark.parametrize("bpm", [122.0, 124.37, 127.43, 129.99, 174.2])
def test_the_tempo_is_found_to_the_hundredth(bpm: float) -> None:
    """The tempo to the hundredth, through the grid, the breakdown and the misses."""
    beats = track(bpm)
    # **The instrument**: the median gap is on the 20 ms grid and so is wrong for every
    # tempo here but one, which is exactly what the run-based fit has to get past.
    median = 60.0 / float(np.median(np.diff(beats)))
    assert abs(median - bpm) > 0.05 or bpm == 122.0, "the fixture is too easy to tell anything"

    grid = fit(beats)
    assert grid is not None
    assert abs(grid.bpm - bpm) < 0.01, f"{grid.bpm:.4f} for {bpm}"
    assert grid.confident(), grid


def test_the_first_beat_is_where_the_grid_starts() -> None:
    """The grid's first beat is the track's."""
    grid = fit(track(125.0, jitter_ms=2.0))
    assert grid is not None
    assert abs(grid.first_s - 0.31 % (60 / 125)) < 0.02, grid.first_s


def test_music_without_a_steady_grid_is_not_proposed() -> None:
    """Rubato, as a cello suite or a folk singer plays it: gaps that wander, not a grid."""
    rng = np.random.default_rng(3)
    gaps = 0.5 * np.exp(np.cumsum(rng.normal(0, 0.03, 600)))  # the tempo drifts as it goes
    gaps = np.clip(gaps, 0.3, 0.9) * rng.uniform(0.85, 1.15, gaps.size)
    beats = np.round(np.cumsum(gaps) / GRID_S) * GRID_S
    grid = fit(beats)
    assert grid is None or not grid.confident(), grid
    # The instrument: the same tool on a steady track is sure.
    steady = fit(track(126.0))
    assert steady is not None
    assert steady.confident()


def test_too_few_beats_is_no_answer() -> None:
    """Ten beats are not enough music to fit a grid to."""
    assert fit(np.arange(10) * 0.5) is None


def test_the_octave_follows_what_the_library_says() -> None:
    """Half and double time take the library's octave; anything else is a disagreement."""
    assert octave(70.02, 140.0) == pytest.approx(140.04)
    assert octave(255.9, 128.0) == pytest.approx(127.95)
    assert octave(127.98, 128.0) == pytest.approx(127.98)
    # Nothing near any octave of it: a disagreement for a person, not a proposal (#403).
    # 4:3 and 2:3 are what a tracker locked on a triplet feel reads.
    assert octave(100.0, 128.0) is None
    assert octave(169.83, 128.0) is None
    assert octave(74.7, 112.0) is None


def test_with_no_tempo_known_it_folds_into_the_dj_range() -> None:
    """With nothing known, a tempo lands in 88-176."""
    assert octave(70.0, None) == pytest.approx(140.0)
    assert octave(180.0, None) == pytest.approx(90.0)
    for bpm in (40.0, 87.9, 88.0, 130.0, 175.9, 176.0, 400.0):
        folded = octave(bpm, None)
        assert folded is not None, bpm
        assert FOLD_LOW <= folded < FOLD_HIGH, bpm


def test_a_confident_disagreement_is_reported_not_proposed(monkeypatch: pytest.MonkeyPatch) -> None:
    """A 4:3 reading of a known 128 goes to review, and a half-time one is proposed (#403)."""
    from gmuse_tools import beats  # noqa: PLC0415

    monkeypatch.setattr(beats, "decode", lambda _path: np.zeros(beats.RATE * 60, dtype=np.float32))
    row = {"recording": "r1", "locator": "/nowhere.flac", "artist": "A", "title": "T"}

    def reading(bpm: float) -> beats.Tracker:
        return lambda _audio, _rate: (track(bpm), np.array([]))

    tally = beats.Tally()
    beats.measure(reading(170.67), row, 128.0, tally)  # a triplet feel: 4:3
    assert tally.proposed == [], "a disagreement outranked the library's tempo unreviewed"
    assert len(tally.disagree) == 1
    assert tally.disagree[0]["ratio"] == pytest.approx(1.333, abs=0.001)

    # The instrument: the same path proposes a reading in the known octave.
    beats.measure(reading(64.01), row, 128.0, tally)
    assert len(tally.proposed) == 1, tally
    assert '"bpm": 128.02' in tally.proposed[0]


def test_a_bar_opens_where_the_downbeats_land() -> None:
    """The grid stays where it was fitted, and the downbeats say which beat opens a bar (#442)."""
    from gmuse_tools.beats import placed  # noqa: PLC0415

    period = 60 / 128
    # Downbeats on beats 1, 5, 9…: a bar opens on the second beat of the grid.
    downbeats = 0.3 + period * np.arange(1, 200, 4)
    first, phase = placed(0.3, 128.0, 128.0, downbeats)
    assert first == pytest.approx(0.3)
    assert phase == 1
    # **With no downbeats there is no bar to say**, and the first beat opens one.
    assert placed(0.3, 128.0, 128.0, np.array([])) == pytest.approx((0.3, 0))


def test_an_octave_down_the_bars_choose_which_beat_is_first() -> None:
    """At half the measured tempo, every other beat is a beat; the downbeats choose which."""
    from gmuse_tools.beats import placed  # noqa: PLC0415

    step = 60 / 128
    # The bars fall on the measured grid's odd beats, so the half-time grid starts on beat 1.
    downbeats = 0.1 + step * np.arange(1, 400, 4)
    first, _ = placed(0.1, 128.0, 64.0, downbeats)
    assert first == pytest.approx(0.1 + step), first
    # The instrument: the same bars a beat later choose the other one.
    later, _ = placed(0.1, 128.0, 64.0, downbeats + step)
    assert later == pytest.approx(0.1), later


def test_a_measured_copy_proposes_its_grid(monkeypatch: pytest.MonkeyPatch) -> None:
    """Beside its tempo, the copy measured proposes where its beats fall, keyed by encoding."""
    import json  # noqa: PLC0415

    from gmuse_tools import beats  # noqa: PLC0415

    monkeypatch.setattr(beats, "decode", lambda _path: np.zeros(beats.RATE * 60, dtype=np.float32))
    played = track(128.0, jitter_ms=1.0)
    bars = played[2::4]
    row = {"recording": "r1", "encoding": "e1", "locator": "/x.flac"}
    tally = beats.Tally()
    beats.measure(lambda _audio, _rate: (played, bars), row, 128.0, tally)
    grids = [json.loads(p) for p in tally.proposed if json.loads(p)["fact"] == "grid"]
    assert len(grids) == 1, tally.proposed
    grid = grids[0]
    assert grid["encoding"] == "e1"
    assert grid["bpm"] == pytest.approx(128.0, abs=0.01)
    assert grid["first_beat_s"] == pytest.approx(0.31 % (60 / 128), abs=0.02)
    assert grid["bar_phase"] in range(4)
    assert tally.grids == 1
    # A row naming no encoding has no file to say a grid of.
    no_copy = beats.Tally()
    beats.measure(lambda _audio, _rate: (played, bars), {"recording": "r2", "locator": "/x"}, 128.0, no_copy)
    assert no_copy.grids == 0
    assert len(no_copy.proposed) == 1
