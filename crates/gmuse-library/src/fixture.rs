//! Libraries for tests to read.
//!
//! **What replaced the `Scan`/`Track` fixtures** (#86). A dozen test modules
//! built a store out of `Track` literals and handed it to whatever was under
//! test, because the store was what the player read. The library is what it
//! reads now, and a `Librarian` is built by *ingesting* — so a fixture goes
//! through the same ladder a real scan does rather than assembling the answer
//! by hand.
//!
//! That is worth more than convenience. A fixture that skipped ingest could
//! assert a projection nothing could actually produce; going through the fold
//! means a test that passes is a test of something reachable.

use crate::model::encoding::Format;
use crate::model::entity::{Device, Encoding};
use crate::model::id::Id;
use crate::model::instance::Scanned;
use crate::model::seam::Librarian;

/// The device a fixture library is held on.
pub fn device() -> Id<Device> {
    Id::<Device>::derived(b"fixture")
}

/// A file described the way its **tags** describe it.
///
/// The shape `store::Track` had, kept for fixtures only. A test that says what
/// a file is tagged with reads better than one that assembles a `Scanned` by
/// hand, and every one of these literals was already written — so this is the
/// old shape crossing into the new one, in one place, rather than a hundred
/// rewrites that would each be a chance to change what a test asserts.
///
/// **It is wider than anything needs** (#116). Ten modules use it and six
/// fields carry them: `path`, `album`, `artist`, `title`, `duration` and
/// `tracknumber`, between 15 and 27 uses each. The other thirteen are used
/// nought to five times, and exist because mirroring the whole of `Track` made
/// the migration one edit.
///
/// Not a fake, though: `held` goes through `ingest` and the real fold, so a
/// fixture cannot assert a row the library could not produce. What it is is
/// tag-shaped, and every module using it is asking a *row* question — which is
/// a small mismatch repeated a hundred times. Worth narrowing to a builder
/// over the six, a module at a time, when a module is being touched anyway.
#[derive(Debug, Clone, Default)]
pub struct Tagged {
    pub path: std::path::PathBuf,
    pub artist: Option<String>,
    pub albumartist: Option<String>,
    pub album: Option<String>,
    pub title: Option<String>,
    pub tracknumber: Option<u32>,
    pub discnumber: Option<u32>,
    pub date: Option<i32>,
    pub genres: Vec<String>,
    pub label: Option<String>,
    pub duration: std::time::Duration,
    pub bitrate: Option<u32>,
    pub samplerate: Option<u32>,
    pub channels: Option<u8>,
    pub mtime: i64,
    pub size: u64,
    pub audio_id: Option<crate::audio_id::AudioId>,
    pub levels: crate::model::encoding::Levels,
    pub mb_recording: Option<uuid::Uuid>,
    /// Which **pressing** this file came off. Two values under one album title
    /// are two releases in one group — the shape a test about editions needs
    /// (#137), and the only way to mint a second pressing.
    pub mb_release: Option<uuid::Uuid>,
    /// Which **album** it is, where two share a title — #322. Without it the
    /// group derives from the credit and the title, so two performances of one
    /// work under one composer are one group and cannot be told apart.
    pub mb_release_group: Option<uuid::Uuid>,
    /// When the album first appeared, as opposed to `date`, the pressing's.
    pub first_released: Option<i32>,
    /// What kind of release the album is — #133. `Album` unless a test says
    /// otherwise, which is what a file with no tag reads as.
    pub release_kind: crate::model::spine::ReleaseType,
    pub release_secondary: std::collections::BTreeSet<crate::model::spine::ReleaseSecondary>,
    /// How many tracks the disc has and how many discs the pressing has —
    /// #134. `None` is nobody saying, which a test about a partial album has
    /// to be able to say too.
    pub track_total: Option<u16>,
    pub disc_total: Option<u16>,
    /// What key and tempo its tags say — #488, for a test about what mixes with what.
    pub key: Option<crate::model::key::Key>,
    pub bpm: Option<crate::model::spine::Bpm>,
}

impl Tagged {
    /// The holding this file would be.
    ///
    /// **The audio id is derived from the path** unless the fixture names one,
    /// because distinct paths in a test mean distinct files — and a test about
    /// two copies of one recording says so by giving them the same id.
    /// The `Scanned` this file's tags describe.
    ///
    /// **Where a fixture's tags live now** (#141): a holding carries the audio
    /// id alone, so what a test *means* by "this file has these tags" is this,
    /// and it reaches the library the way a real one does — through `import`.
    pub fn scanned(&self) -> Scanned {
        let audio = self.audio_id.unwrap_or(crate::audio_id::AudioId {
            scheme: 1,
            hash: u128::from(
                self.path
                    .to_string_lossy()
                    .bytes()
                    .fold(0u64, |a, b| a.wrapping_mul(31).wrapping_add(u64::from(b))),
            ),
        });
        Scanned {
            release_kind: self.release_kind,
            track_total: self.track_total,
            disc_total: self.disc_total,
            release_secondary: self.release_secondary.clone(),
            audio,
            title: self
                .title
                .clone()
                .unwrap_or_else(|| stem(&self.path).to_string()),
            artist: self.artist.clone().unwrap_or_default(),
            album: self.album.clone(),
            album_artist: self.albumartist.clone(),
            disc: self.discnumber.map(|n| n as u16),
            track: self.tracknumber.map(|n| n as u16),
            genres: self.genres.clone(),
            label: self.label.clone(),
            released: self
                .date
                .map(|y| crate::model::spine::PartialDate::year(y as i16)),
            identity: self
                .mb_recording
                .map(crate::model::basis::Basis::MusicBrainz),
            mb_release: self.mb_release,
            mb_release_group: self.mb_release_group,
            first_released: self
                .first_released
                .map(|y| crate::model::spine::PartialDate::year(y as i16)),
            levels: self.levels,
            format: format_of(&self.path),
            bitrate: self.bitrate.unwrap_or(0),
            sample_rate: self.samplerate,
            channels: self.channels,
            length_ms: self.duration.as_millis() as u32,
            key: self.key,
            bpm: self.bpm,
            ..Default::default()
        }
    }

    pub fn held(&self) -> crate::operations::scan::Held {
        let seen = self.scanned();
        crate::operations::scan::Held {
            at: self.path.clone(),
            mtime: self.mtime,
            size: self.size,
            audio: seen.audio,
        }
    }
}

/// A file's name, for a fixture with no title tag.
fn stem(path: &std::path::Path) -> &str {
    path.file_name().and_then(|n| n.to_str()).unwrap_or("")
}

/// The container, from the extension — what the old bridge guessed.
fn format_of(path: &std::path::Path) -> Option<Format> {
    Some(
        match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
            "flac" => Format::Flac,
            "m4a" | "alac" => Format::Alac,
            "wav" | "aiff" | "aif" => Format::Wav,
            "mp3" => Format::Mp3,
            "aac" => Format::Aac,
            "ogg" | "oga" => Format::Vorbis,
            "opus" => Format::Opus,
            _ => return None,
        },
    )
}

impl crate::operations::scan::Holdings {
    /// Take in a fixture file, and say which **copy** it became. **Tests only.**
    ///
    /// A copy rather than a row: a row is an appearance (#155) and this takes
    /// in a file. [`row_of`] turns one into the other.
    pub fn upsert(&mut self, tagged: Tagged) -> Id<Encoding> {
        let seen = tagged.scanned();
        let id = Id::<Encoding>::of_audio(&seen.audio);
        self.take(tagged.path.clone(), tagged.mtime, tagged.size, seen);
        id
    }
}

/// A librarian holding what a scan found.
///
/// The other half of [`Tagged`]: a fixture builds holdings in tag terms and
/// this folds them the way a real launch does, so what a test reads is what
/// the player would.
/// The row a copy belongs to. **Tests only.**
///
/// A fixture mints a copy from its audio, and a row is an appearance where
/// there is one and the recording where there is not (#155).
pub fn row_of(l: &Librarian, copy: Id<Encoding>) -> Option<crate::model::rows::CopyId> {
    l.row_of_copy(copy)
}

pub fn from_holdings(held: &crate::operations::scan::Holdings) -> Librarian {
    from_holdings_and(held, &std::collections::BTreeSet::new())
}

/// The same, with a log — for a test about something only facts can say.
///
/// Collections are the case: nothing on disk says a recording is in one, so a
/// test about a catalog defined by one has to hand the fold some records.
pub fn from_holdings_and(
    held: &crate::operations::scan::Holdings,
    records: &std::collections::BTreeSet<crate::facts::Record>,
) -> Librarian {
    // **Imported, not merely present** (#140). A scan no longer catalogues
    // what it walks past, so a fixture that means "these files are in the
    // library" has to say so — which is what a person does with
    // `gmuse shelf import`.
    let mut log = crate::model::instance::Instance::new(device());
    log.merge(100, records);
    log.ingest(100, &held.tags());
    crate::bridge::librarian(held, log.records(), device(), 100)
}

impl Tagged {
    /// The row this file would draw, for a test that renders or matches one.
    ///
    /// Goes through the fold rather than assembling a `Listed` by hand, so a
    /// fixture cannot assert a row the library could not produce.
    pub fn drawn(&self) -> crate::model::rows::Drawn {
        let mut h = crate::operations::scan::Holdings::new();
        h.upsert(self.clone());
        let l = from_holdings(&h);
        let id = row_of(&l, Id::<Encoding>::of_audio(&self.held().audio)).expect("a copy's row");
        l.describe(id).expect("a fixture file draws a row").owned()
    }
}
