//! **Where phrases start** — #635, `phrasing.md` §9.
//!
//! A phrase is the deck's length in bars, counted from the grid's first downbeat — and from each
//! **phrase start** a person has put down, which restarts the count. So the phrase before a start
//! is whatever is left, the short phrase between normal ones: a three-bar lead-in, a four-bar
//! break before a drop. Nothing moves — the grid, the tempo and the audio are untouched — only
//! the counting. Bar numbers never reset; phrase numbers keep climbing.
//!
//! Counted here once, for the engine and the views alike, so the meter, the bands, a landing and
//! a runway's jump cannot disagree about where a phrase begins.

use crate::encoding::Grid;

/// How many phrase starts a track may have, beyond the implicit first.
pub const MOST: usize = 16;

/// **A track's phrase starts**, as places in it in seconds — as hot cues are kept, so a grid
/// measured again does not move them. Unordered, and `None` where there is none.
pub type Starts = [Option<f32>; MOST];

/// **Starts from the library's milliseconds** (#635): the first [`MOST`], in order.
pub fn starts_of(ms: &[u32]) -> Starts {
    let mut starts = [None; MOST];
    for (slot, at) in starts.iter_mut().zip(ms) {
        *slot = Some(*at as f32 / 1000.0);
    }
    starts
}

/// **And back** — the starts a deck holds, as the library keeps them, in order.
pub fn ms_of(starts: &Starts) -> Vec<u32> {
    let mut ms: Vec<u32> = starts
        .iter()
        .flatten()
        .map(|s| (f64::from(*s) * 1000.0).round().max(0.0) as u32)
        .collect();
    ms.sort_unstable();
    ms.dedup();
    ms
}

/// **A hot cue as the library keeps it** — #658: its letter and where it is, in milliseconds
/// into the track. Signed, because a hot cue can be set in the lead-in, before the track's top.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, serde::Serialize, serde::Deserialize,
)]
pub struct HotCue {
    pub letter: char,
    pub at_ms: i32,
}

/// The 26 hot cues a deck holds, `a` first, in seconds — the engine's `Marks`.
pub type Marks = [Option<f32>; 26];

/// **Hot cues from the library's** (#658): a letter outside `a`–`z` is dropped.
pub fn marks_of(cues: &[HotCue]) -> Marks {
    let mut marks = [None; 26];
    for cue in cues {
        if cue.letter.is_ascii_lowercase() {
            marks[usize::from(cue.letter as u8 - b'a')] = Some(cue.at_ms as f32 / 1000.0);
        }
    }
    marks
}

/// **And back** — a deck's hot cues as the library keeps them, by letter.
pub fn cues_of(marks: &Marks) -> Vec<HotCue> {
    marks
        .iter()
        .zip(b'a'..=b'z')
        .filter_map(|(at, letter)| {
            at.map(|at| HotCue {
                letter: char::from(letter),
                at_ms: (f64::from(at) * 1000.0).round() as i32,
            })
        })
        .collect()
}

/// **One phrase**: its number, and where it starts and ends, in the grid's beats.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Phrase {
    /// From 1 at the first downbeat; 0 and below before it.
    pub number: i64,
    pub start: f64,
    pub end: f64,
}

impl Phrase {
    /// Its length in bars — the deck's, or less for the short one before a start.
    pub fn bars(&self) -> f64 {
        (self.end - self.start) / 4.0
    }
}

/// Within this of a boundary, a beat is on it: a playhead worked out in floating point is
/// 15.999999 beats as often as 16.
const ON: f64 = 1e-6;

/// **A deck's phrases**: its grid, its length in bars, and where the count restarts.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Phrasing {
    /// The length of a phrase, in beats.
    every: f64,
    /// Where each run of phrases starts, in beats: the first downbeat, then each start, sorted.
    anchors: [f64; MOST + 1],
    count: usize,
}

impl Phrasing {
    /// **From a grid, a phrase length in bars, and the starts.** A start is put on the downbeat
    /// nearest it — phrases are whole bars — and one on or before the first downbeat says
    /// nothing the implicit first does not, so it is left out; two on one bar are one.
    pub fn new(grid: &Grid, bars: u8, starts: &Starts) -> Phrasing {
        let phase = f64::from(grid.bar_phase);
        let mut anchors = [0.0; MOST + 1];
        anchors[0] = phase;
        let mut count = 1;
        for at in starts.iter().flatten() {
            let beat = grid.beats_at(f64::from(*at));
            let downbeat = phase + ((beat - phase) / 4.0).round() * 4.0;
            if downbeat > phase && count < anchors.len() {
                anchors[count] = downbeat;
                count += 1;
            }
        }
        anchors[1..count].sort_by(f64::total_cmp);
        let mut kept = 1;
        for i in 1..count {
            if anchors[i] > anchors[kept - 1] {
                anchors[kept] = anchors[i];
                kept += 1;
            }
        }
        Phrasing {
            every: 4.0 * f64::from(bars.max(1)),
            anchors,
            count: kept,
        }
    }

    /// The deck's phrase length, in beats.
    pub fn every(&self) -> f64 {
        self.every
    }

    /// Where each run of phrases starts, in beats — the first downbeat first.
    pub fn anchors(&self) -> &[f64] {
        &self.anchors[..self.count]
    }

    /// **The phrase a beat is in.** Before the first downbeat, counted back from it in whole
    /// phrases, numbered 0 and down; after it, each run from its anchor in whole phrases, the
    /// last of a run cut short by the next anchor.
    pub fn phrase_at(&self, beat: f64) -> Phrase {
        let anchors = self.anchors();
        let first = anchors[0];
        if beat + ON < first {
            let k = ((beat - first) / self.every + ON).floor();
            let start = first + k * self.every;
            return Phrase {
                number: 1 + k as i64,
                start,
                end: start + self.every,
            };
        }
        let mut before = 0i64;
        for (i, &from) in anchors.iter().enumerate() {
            let next = anchors.get(i + 1).copied();
            if next.is_some_and(|next| beat + ON >= next) {
                let next = next.unwrap_or(f64::INFINITY);
                before += ((next - from) / self.every - ON).ceil() as i64;
                continue;
            }
            let k = ((beat - from) / self.every + ON).floor().max(0.0);
            let start = from + k * self.every;
            let end = next.map_or(start + self.every, |next| (start + self.every).min(next));
            return Phrase {
                number: 1 + before + k as i64,
                start,
                end,
            };
        }
        unreachable!("the first anchor is always there")
    }

    /// **The next phrase boundary at or after a beat**: itself when it is on one.
    pub fn boundary_at_or_after(&self, beat: f64) -> f64 {
        let phrase = self.phrase_at(beat);
        if (beat - phrase.start).abs() < ON {
            phrase.start
        } else {
            phrase.end
        }
    }

    /// **Whether a beat starts a phrase.**
    pub fn is_boundary(&self, beat: f64) -> bool {
        (beat - self.phrase_at(beat).start).abs() < ON
    }

    /// **Every phrase's start from `from` to `to`**, in beats.
    pub fn boundaries(&self, from: f64, to: f64) -> Vec<f64> {
        let mut out = Vec::new();
        let mut at = self.boundary_at_or_after(from);
        while at <= to + ON && out.len() < 100_000 {
            out.push(at);
            at = self.phrase_at(at).end;
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// **Hot cues go to the library and back unchanged** — #658: a cue in the lead-in keeps its
    /// sign, and a letter outside `a`–`z` is dropped rather than put somewhere.
    #[test]
    fn hot_cues_go_to_the_library_and_back() {
        let mut marks: Marks = [None; 26];
        marks[0] = Some(-0.25);
        marks[1] = Some(64.0);
        marks[25] = Some(301.5);
        let cues = cues_of(&marks);
        assert_eq!(cues.len(), 3, "the instrument: three marks set");
        assert_eq!(
            cues[0],
            HotCue {
                letter: 'a',
                at_ms: -250
            }
        );
        assert_eq!(marks_of(&cues), marks, "not the same marks back");
        let stray = [
            HotCue {
                letter: 'A',
                at_ms: 1,
            },
            HotCue {
                letter: 'q',
                at_ms: 2,
            },
        ];
        let back = marks_of(&stray);
        assert_eq!(back.iter().flatten().count(), 1, "a capital found a slot");
        assert_eq!(back[16], Some(0.002));
    }

    /// A 120 grid with its first downbeat on beat 0: a bar is two seconds, a phrase sixteen.
    const GRID: Grid = Grid {
        bpm_milli: 120_000,
        first_beat_us: 0,
        bar_phase: 0,
        analyser: 1,
    };

    fn starts(at: &[f32]) -> Starts {
        let mut s = [None; MOST];
        for (i, a) in at.iter().enumerate() {
            s[i] = Some(*a);
        }
        s
    }

    /// **With no starts, phrases are the length from the first downbeat** — as before #635:
    /// beat 40 is phrase 2 (32–64), beat −4 phrase 0.
    #[test]
    fn with_no_starts_phrases_count_from_the_first_downbeat() {
        let p = Phrasing::new(&GRID, 8, &starts(&[]));
        assert_eq!(
            p.phrase_at(40.0),
            Phrase {
                number: 2,
                start: 32.0,
                end: 64.0
            }
        );
        assert_eq!(
            p.phrase_at(-4.0),
            Phrase {
                number: 0,
                start: -32.0,
                end: 0.0
            }
        );
        assert_eq!(p.boundaries(0.0, 100.0), [0.0, 32.0, 64.0, 96.0]);
    }

    /// **After Dark's shape** — a start on bar 4 (beat 12, 6 s): phrase 1 is bars 1–3, three bars
    /// long, phrase 2 starts at bar 4 and goes in eights — so the drops measured on bars 196 and
    /// 212 (beats 780, 844) are both a phrase's first beat. The instrument is the same beats
    /// without the start, where neither is.
    #[test]
    fn a_start_makes_the_phrase_before_it_short_and_counts_on_from_it() {
        let p = Phrasing::new(&GRID, 8, &starts(&[6.0]));
        let one = p.phrase_at(5.0);
        assert_eq!(
            one,
            Phrase {
                number: 1,
                start: 0.0,
                end: 12.0
            }
        );
        assert_eq!(one.bars(), 3.0);
        assert_eq!(
            p.phrase_at(12.0),
            Phrase {
                number: 2,
                start: 12.0,
                end: 44.0
            }
        );
        assert!(p.is_boundary(780.0) && p.is_boundary(844.0));
        let plain = Phrasing::new(&GRID, 8, &starts(&[]));
        assert!(!plain.is_boundary(780.0) && !plain.is_boundary(844.0));
    }

    /// **A short phrase in the middle** — starts at bars 9 and 13 (beats 32, 48): bars 9–12 are a
    /// four-bar phrase 2, bar 13 starts phrase 3, and the count goes on from there. Unordered
    /// starts, a start off its downbeat and a second on the same bar change nothing.
    #[test]
    fn a_short_phrase_in_the_middle_and_the_count_goes_on() {
        let p = Phrasing::new(&GRID, 8, &starts(&[24.3, 16.0, 24.0]));
        assert_eq!(p.anchors(), [0.0, 32.0, 48.0]);
        assert_eq!(
            p.phrase_at(40.0),
            Phrase {
                number: 2,
                start: 32.0,
                end: 48.0
            }
        );
        assert_eq!(
            p.phrase_at(50.0),
            Phrase {
                number: 3,
                start: 48.0,
                end: 80.0
            }
        );
        assert_eq!(p.phrase_at(81.0).number, 4);
        assert_eq!(p.boundaries(0.0, 90.0), [0.0, 32.0, 48.0, 80.0]);
        assert_eq!(p.boundary_at_or_after(33.0), 48.0);
        assert_eq!(p.boundary_at_or_after(48.0), 48.0);
        assert_eq!(p.boundary_at_or_after(47.9999999), 48.0);
    }

    /// A start on or before the first downbeat says nothing, and is left out.
    #[test]
    fn a_start_before_the_first_downbeat_is_left_out() {
        let p = Phrasing::new(&GRID, 8, &starts(&[0.0, -4.0]));
        assert_eq!(p.anchors(), [0.0]);
    }
}
