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
    """Beat times of a steady track, quantised as the tracker reports them, with a
    breakdown at double density and a scattering of missed beats."""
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
    assert fit(np.arange(10) * 0.5) is None


def test_the_octave_follows_what_the_library_says() -> None:
    assert octave(70.02, 140.0) == pytest.approx(140.04)
    assert octave(255.9, 128.0) == pytest.approx(127.95)
    assert octave(127.98, 128.0) == pytest.approx(127.98)
    # Nothing near any octave of it: the measurement stands, unfolded.
    assert octave(100.0, 128.0) == pytest.approx(100.0)


def test_with_no_tempo_known_it_folds_into_the_dj_range() -> None:
    assert octave(70.0, None) == pytest.approx(140.0)
    assert octave(180.0, None) == pytest.approx(90.0)
    for bpm in (40.0, 87.9, 88.0, 130.0, 175.9, 176.0, 400.0):
        assert FOLD_LOW <= octave(bpm, None) < FOLD_HIGH, bpm
