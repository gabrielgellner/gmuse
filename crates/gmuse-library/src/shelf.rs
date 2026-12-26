//! Where what you hold is arranged, so you can find it — DESIGN §4.
//!
//! It was called `Shelf` after this rename and `Library` before it, and the
//! old name claimed too much in the same way `Store` did: this holds no
//! truth, only an arrangement of it. Views 1 and 2 are one membership in two
//! shapes — a tree by artist then album, and the same tracks in one order.
//!
//! Named for the vocabulary the rest of the model speaks — catalogue, spine,
//! holdings, imprint — and deliberately not `view`, which #92 is about to
//! give a precise meaning over the model rather than over `CopyId`s.
//!
//! Views 1 and 2 share membership and differ only in shape: view 1 is an
//! artist → album → tracks tree, view 2 the same tracks as one sorted list.
//! Both are rebuilt from the `Scan`, never mutated in place, which is what
//! makes `CopyId` indices worth having.

use std::collections::{BTreeMap, HashSet};

use crate::model::rows::CopyId;
use crate::model::rows::Listing;
use crate::model::seam::Librarian;

/// Re-exported so callers keep saying `shelf::SortKey`. It lives in the
/// model now, because how a library orders its own names is a librarian
/// question rather than a player one (#84).
pub use crate::model::sortkey::SortKey;

/// What one track's line shows, held beside the ordering so a page can be drawn from it alone.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Line {
    pub title: String,
    /// The track's own credit, which is not always who it files under.
    pub credit: Option<String>,
    pub length_ms: u64,
}

/// Views 1 and 2. Same membership, two shapes.
#[derive(Debug, Default)]
pub struct Shelf {
    /// The last spine walked, and the folds it was walked for — #285.
    ///
    /// **`spine` was the whole cost of moving in the tree.** `current_len` asks
    /// for it on every keystroke, and it built every visible `Node` — display
    /// strings and all — to reduce them to four bits a line: 1.6 ms on a
    /// four-thousand-artist library with the folds open, felt as lag on `j`.
    ///
    /// Folds change on expand and collapse and on nothing else, so the same
    /// answer was being rebuilt for every key that moved a cursor. **No
    /// staleness against the library**, because a refold builds a new `Shelf`
    /// and a new `Shelf` starts with an empty cache.
    ///
    /// **A `Mutex` rather than a `RefCell`**: the engine holds a `Shelf` and
    /// `Answers` requires `Sync`, so a cache that was not would make the
    /// projection unshareable. Uncontended, it is tens of nanoseconds against
    /// the 1.6 ms it saves, and nothing in the audio path is anywhere near it.
    spine_cache: std::sync::Mutex<Option<(u64, crate::browse::Spine)>>,
    members: HashSet<CopyId>,
    tree: BTreeMap<SortKey, BTreeMap<SortKey, Vec<CopyId>>>,
    /// What to *show* for each sort key.
    ///
    /// The tree is keyed by a normalised sort key — case folded, marks
    /// flattened, article moved — which is right for ordering and unreadable
    /// on screen. Without this every renderer has to reach back into the
    /// `Scan` for a track under the node just to recover the string, which is
    /// how a projection that exists to answer questions ends up unable to
    /// answer the simplest one.
    artist_names: BTreeMap<SortKey, String>,
    album_names: BTreeMap<(SortKey, SortKey), String>,
    /// **How many tracks the record has, where the row is short of them** —
    /// #137. Absent when the album is complete, when nothing counted it, or
    /// when the group's copies come off more than one pressing.
    album_totals: BTreeMap<(SortKey, SortKey), u16>,
    /// Which pressing a tree node's copies come off, or `None` where they come
    /// off more than one — #137. A group spanning editions has no single
    /// count, and saying one would print halves that do not belong together.
    album_pressing:
        BTreeMap<(SortKey, SortKey), Option<crate::model::id::Id<crate::model::entity::Release>>>,
    /// **Which disc of its record each row sits on** — #169.
    ///
    /// A five-disc *Let It Be* has five track 1s, and drawn flat they sit
    /// adjacent under identical numbering, which reads as the library holding
    /// one song five times. The model has always known better — `place_of`
    /// returns `(disc, track)` and the tree already sorts by it — so what was
    /// missing was never the ordering, only a row to say where one disc ends.
    ///
    /// Absent for a copy nothing placed, which is an ordinary row.
    discs: BTreeMap<CopyId, u16>,
    /// **What a track's own line shows** — #261.
    ///
    /// The same reason `artist_names` and `album_names` are here, applied one level down.
    /// That field's note says it plainly: without it "every renderer has to reach back into
    /// the `Scan` for a track under the node just to recover the string, which is how a
    /// projection that exists to answer questions ends up unable to answer the simplest one".
    /// Tracks were the level left out, and the renderer did exactly that — which is what kept
    /// a view needing a `Librarian` to draw a row it already had.
    lines: BTreeMap<CopyId, Line>,
    /// The discs an album's *held* copies span, which is not how many the
    /// record has. A two-disc set you own half of spans one, and drawing a
    /// disc header over the only disc present would be a level that opens onto
    /// everything under it — #135's rule, one level up.
    album_discs: BTreeMap<(SortKey, SortKey), std::collections::BTreeSet<u16>>,
    /// `CD`, `12" Vinyl`, `Digital Media` — what the authority called this
    /// disc, where it said. Carried because a header reading `Disc 2 · CD`
    /// tells you what the sleeve does and a bare number does not.
    disc_formats: BTreeMap<(SortKey, SortKey, u16), String>,
    sorted: Vec<CopyId>,
    /// **The one node a copy is at home under** — #690: its first artist, and its record
    /// there. `sorted`, `locate` and `album_count` each want one answer for a copy the tree
    /// holds under several nodes.
    home: std::collections::HashMap<CopyId, (SortKey, SortKey)>,
    /// Which two fields this was grouped by (#97).
    levels: Levels,
}

/// What a view is grouped by.
///
/// **Two fields, and the outer one may be multi-valued.** A row has one artist
/// and many genres, so grouping by genre files a copy under each of them —
/// which is what you want, and which means every count over the tree has to be
/// distinct rather than a sum. `tree-view-design.md` §6 named this before it
/// could happen; grouping by a chosen field is what made it possible.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Levels {
    /// No grouping — one row per track, which is what view 2 was.
    ///
    /// **`levels: []` in `query-language.md` §10**, and the reason views 1 and
    /// 2 were "one set drawn two ways": nothing about the *membership*
    /// differed, only whether it was grouped.
    Flat,
    /// Grouped by two fields. `[artist, album]` is the tree as it has always
    /// been, said out loud rather than hardcoded.
    By { outer: Level, inner: Level },
}

/// One level of the tree: a field, and optionally where in its hierarchy.
///
/// **`genre@1` is what the `Broad; Style` tag convention imitates** — issue
/// #79, `domain-model.md` §5. The convention exists because a view could not
/// say "group by the broad term, then by the specific one"; a level that can
/// name a depth is that sentence, and the compound string stops being
/// load-bearing.
///
/// Depth is **1-based from the top**, as the issue writes it: `genre@1` is the
/// broadest ancestor, `genre@2` the one under it. A concept shallower than the
/// level asked for stands for itself rather than vanishing — the ragged case,
/// and a row that dropped out of the tree because its genre had no parent
/// would be a worse answer than a repeated one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Level {
    pub field: crate::query::format::Field,
    /// `None` is the value itself — every level before #79 was this.
    ///
    /// **A depth on a hierarchy, a band width on a number** (#138): `genre@1` is the broad
    /// term, `bpm@4` files 127.5 under `124–127`. The field says which.
    pub at: Option<u8>,
}

impl Level {
    pub fn of(field: crate::query::format::Field) -> Self {
        Level { field, at: None }
    }

    /// How it would be typed, so `:view levels …` round-trips.
    pub fn written(self) -> String {
        match self.at {
            None => self.field.name(),
            Some(n) => format!("{}@{n}", self.field.name()),
        }
    }
}

impl Default for Levels {
    fn default() -> Self {
        Levels::By {
            outer: Level::of(crate::query::format::Field::FileUnder),
            inner: Level::of(crate::query::format::Field::Album),
        }
    }
}

impl Levels {
    /// The pair to group by, or `None` when flat.
    pub fn pair(self) -> Option<(Level, Level)> {
        match self {
            Levels::Flat => None,
            Levels::By { outer, inner } => Some((outer, inner)),
        }
    }

    pub fn is_flat(self) -> bool {
        matches!(self, Levels::Flat)
    }

    /// How it would be typed, so `:view levels …` round-trips.
    pub fn written(self) -> String {
        match self {
            Levels::Flat => "flat".to_string(),
            Levels::By { outer, inner } => format!("{},{}", outer.written(), inner.written()),
        }
    }
    /// Whether the outer level can put one row in more than one node.
    ///
    /// The **declared** answer, not a guess: a level is single-valued unless
    /// it says otherwise, and this is the flag `tree-view-design.md` §6 said
    /// must exist before a multi-valued grouping does.
    pub fn outer_is_multi(self) -> bool {
        // **Who a record files under is one value per credited artist** — #690. `Flat` is
        // the default pair drawn another way, so it answers as the default does.
        use crate::query::format::Field;
        match self {
            Levels::By { outer, .. } => matches!(outer.field, Field::Facet(_) | Field::FileUnder),
            Levels::Flat => true,
        }
    }
}

// **`smart_artist_sort` was a field here and is not one any more** (#116). It
// was held so `reindex` could fold a name the same way twice; there is one
// projection now, and it passes the setting straight to `Tree::of`, which is
// the only thing that folds a name at all.

// Some of this is ahead of its callers: the filter and command layers (M6,
// M8) are what will ask a library whether it contains a track.
#[allow(dead_code)]
impl Shelf {
    /// Every row the library holds.
    pub fn rebuild(librarian: &Librarian, smart_artist_sort: bool) -> Self {
        let all = Listing::rows(librarian).into_iter().collect();
        Self::from_members(librarian, all, smart_artist_sort)
    }

    /// Rebuild from an explicit membership.
    ///
    /// This is how catalogs work: §4 makes the library a projection over a
    /// *subset* of the rows, so confining the subset confines browsing,
    /// shuffle and `scope` without `next()` knowing catalogs exist.
    ///
    /// **There was a second one of these** (#116). `project` grouped by what
    /// the model says and this grouped by what the tags carried, and #84 chose
    /// between them. Both read `rows::Listing` after #86, so both read the
    /// model — and measured over 6,485 real rows they built the same shelf,
    /// once `Tree` was given a total order. One of them had to go, and the
    /// one that stayed is the one carrying #59's reissue ordering.
    pub fn from_members(
        librarian: &Librarian,
        members: HashSet<CopyId>,
        smart_artist_sort: bool,
    ) -> Self {
        Self::project(librarian, members, smart_artist_sort)
    }

    pub fn project(
        librarian: &Librarian,
        members: HashSet<CopyId>,
        smart_artist_sort: bool,
    ) -> Self {
        Self::grouped(librarian, members, Levels::default(), smart_artist_sort)
    }

    /// The same, grouped by two chosen fields — #97.
    ///
    /// **`levels` is a value, not a shape somebody hardcoded.** Views 1 and 2
    /// were one set drawn two ways; `[artist, album]` is the tree as it was,
    /// and `[genre, album]` is a grouping that could not be expressed at all.
    pub fn grouped(
        librarian: &Librarian,
        members: HashSet<CopyId>,
        levels: Levels,
        smart_artist_sort: bool,
    ) -> Self {
        let mut lib = Shelf {
            members,
            ..Default::default()
        };

        // **This map used to be here and is now the identity** (#86). It went
        // from a copy's id to the files holding it, because a row was an arena
        // index and several could name one copy. A row *is* the copy now — the
        // durable id of its bytes — so two files with identical audio are one
        // row rather than two rows to be grouped, and the lookup below is
        // "is this copy one of ours".
        lib.levels = levels;
        // **Flat is still grouped underneath**, by the default pair, because
        // the flat list is the tree read in order — `sorted` is built from it
        // below. What flat changes is how it is *drawn*, which is the whole
        // point of `levels` being presentation (#97).
        let pair = levels
            .pair()
            .or_else(|| Levels::default().pair())
            .expect("the default is grouped");
        // **The tree is built over the members** (#121). It used to be built
        // over the whole library and filtered here, so narrowing to 786 rows
        // cost what drawing all 6,485 did — and every `:view` paid it again.
        let tree =
            crate::model::tree::Tree::grouped(librarian, pair, smart_artist_sort, &lib.members);
        let mut placed: HashSet<CopyId> = HashSet::new();
        for (artist_key, albums) in tree.artists() {
            for (album_key, album) in albums {
                for listing in &album.tracks {
                    // **The row is the appearance** (#155); the copy filling
                    // it is a property, and the pressing question is about it.
                    let here = listing.row;
                    lib.artist_names
                        .entry(artist_key.clone())
                        .or_insert_with(|| tree.artist_name(artist_key).to_string());
                    lib.album_names
                        .entry((artist_key.clone(), album_key.clone()))
                        .or_insert_with(|| album.title.clone());
                    // **Which pressing this group's copies come off** (#137).
                    // A tree node is a release *group* — the album across its
                    // editions — and the count is a fact about one pressing.
                    // Copies off two of them have no single answer, so the
                    // group is marked mixed and says nothing rather than
                    // printing halves that do not belong together.
                    // **Which disc, from the model's own answer** (#169).
                    // `place_of` is what the tree already sorts by, so the
                    // header and the order cannot disagree about where a disc
                    // starts.
                    if let Some(listed) = librarian.describe(here) {
                        lib.lines.insert(
                            here,
                            Line {
                                title: listed.title.to_owned(),
                                credit: listed.artist.map(str::to_owned),
                                length_ms: listed.duration.as_millis() as u64,
                            },
                        );
                    }
                    let (disc, _) = librarian.place_of(here.slot());
                    if disc != u16::MAX {
                        lib.discs.insert(here, disc);
                        lib.album_discs
                            .entry((artist_key.clone(), album_key.clone()))
                            .or_default()
                            .insert(disc);
                        if let Some(what) = librarian.medium_format(here.slot()) {
                            lib.disc_formats
                                .insert((artist_key.clone(), album_key.clone(), disc), what);
                        }
                    }
                    let seen = librarian
                        .shown_copy(here)
                        .and_then(|copy| librarian.release_of(librarian.placed_at(copy)));
                    lib.album_pressing
                        .entry((artist_key.clone(), album_key.clone()))
                        .and_modify(|known| {
                            if *known != seen {
                                *known = None;
                            }
                        })
                        .or_insert(seen);

                    let into = lib
                        .tree
                        .entry(artist_key.clone())
                        .or_default()
                        .entry(album_key.clone())
                        .or_default();
                    into.push(here);
                    placed.insert(here);
                    if tree.home_of(here) == Some(artist_key) {
                        lib.home
                            .insert(here, (artist_key.clone(), album_key.clone()));
                    }
                }
            }
        }

        // **`file_by_tag` used to run here and is gone** (#86).
        //
        // It filed anything the model could not place under the names its tags
        // carried — the pre-#84 rule, kept as a fallback while the store and
        // the librarian were two sources that could disagree about what
        // existed. They are one source now: membership is asked of the same
        // seam the rows come from, so a row the model cannot place is not a
        // row. What is left of the case it covered is a track on no album,
        // and the tree files that under a stand-in rather than dropping it.
        // **The counts, once the pressings are settled** (#137). Only where
        // the record is short: `12 of 12` would be noise on 5,577 of the
        // 6,485 files here, and an uncounted record has nothing to be short
        // of.
        for (key, pressing) in &lib.album_pressing {
            if let Some(release) = pressing
                && librarian.held_of(*release) == crate::model::seam::Held::Partial
                && let Some((_, total)) = librarian.counted_of(*release)
            {
                lib.album_totals.insert(key.clone(), total);
            }
        }

        // **Each copy once, where it is at home** — #690. The tree may hold a copy under
        // several nodes, and this list is what view 2 draws and what `Scope::All` plays, so a
        // record by two artists would otherwise be listed and played twice.
        lib.sorted = lib
            .tree
            .iter()
            .flat_map(|(artist, albums)| {
                albums
                    .values()
                    .flatten()
                    .copied()
                    .map(move |id| (artist, id))
            })
            .filter(|(artist, id)| lib.home.get(id).is_none_or(|(home, _)| home == *artist))
            .map(|(_, id)| id)
            .collect();
        lib
    }

    pub fn len(&self) -> usize {
        self.members.len()
    }

    pub fn is_empty(&self) -> bool {
        self.members.is_empty()
    }

    /// View 2: every track, in tree order.
    pub fn sorted(&self) -> &[CopyId] {
        &self.sorted
    }

    /// Artists, in sort order.
    /// What to show for an artist, rather than what to sort it by.
    pub fn artist_name<'a>(&'a self, artist: &'a SortKey) -> &'a str {
        self.artist_names
            .get(artist)
            .map(String::as_str)
            .unwrap_or_else(|| artist.as_str())
    }

    /// What to show for an album under an artist.
    pub fn album_name<'a>(&'a self, artist: &SortKey, album: &'a SortKey) -> &'a str {
        self.album_names
            .get(&(artist.clone(), album.clone()))
            .map(String::as_str)
            .unwrap_or_else(|| album.as_str())
    }

    /// How many tracks the record has, when the row is short of them — #137.
    pub fn album_total(&self, artist: &SortKey, album: &SortKey) -> Option<u16> {
        self.album_totals
            .get(&(artist.clone(), album.clone()))
            .copied()
    }

    /// Which disc a row sits on, where anything placed it — #169.
    /// What this track's line shows, or `None` for a copy the library cannot draw.
    pub fn line(&self, id: CopyId) -> Option<&Line> {
        self.lines.get(&id)
    }

    pub fn disc_of(&self, id: CopyId) -> Option<u16> {
        self.discs.get(&id).copied()
    }

    /// **How many discs this album's held copies span** — #169, and held is
    /// the operative word. One means no header: a level that opens onto
    /// everything beneath it costs a keystroke and says nothing, which is
    /// #135's rule applied to discs instead of tracks.
    pub fn album_discs(&self, artist: &SortKey, album: &SortKey) -> usize {
        self.album_discs
            .get(&(artist.clone(), album.clone()))
            .map_or(0, std::collections::BTreeSet::len)
    }

    /// What the authority called this disc, where it said — #169.
    pub fn disc_format(&self, artist: &SortKey, album: &SortKey, disc: u16) -> Option<String> {
        self.disc_formats
            .get(&(artist.clone(), album.clone(), disc))
            .cloned()
    }

    /// The spine cache, for `Browsing::spine` — #285.
    ///
    /// `pub(crate)` rather than the field itself, so nothing outside the
    /// projection can hold a borrow across a walk.
    pub(crate) fn spine_cache(&self) -> &std::sync::Mutex<Option<(u64, crate::browse::Spine)>> {
        &self.spine_cache
    }

    pub fn artists(&self) -> impl Iterator<Item = (&SortKey, &BTreeMap<SortKey, Vec<CopyId>>)> {
        self.tree.iter()
    }

    pub fn artist_count(&self) -> usize {
        self.tree.len()
    }

    /// **Records, each counted once** — #690. A record by two artists is a node under each,
    /// so it is counted under the one its first track is at home with.
    pub fn album_count(&self) -> usize {
        self.tree
            .iter()
            .flat_map(|(artist, albums)| {
                albums
                    .iter()
                    .map(move |(album, tracks)| (artist, album, tracks))
            })
            .filter(|(artist, album, tracks)| {
                tracks
                    .first()
                    .and_then(|id| self.home.get(id))
                    .is_none_or(|home| home.0 == **artist && home.1 == **album)
            })
            .count()
    }

    /// How this was grouped.
    pub fn levels(&self) -> Levels {
        self.levels
    }

    /// **Distinct copies, not a sum over nodes** — `tree-view-design.md` §6.
    ///
    /// A multi-valued outer level files one copy under several nodes, so
    /// adding up the nodes counts it twice. That is the difference between "a
    /// subtree reports 42 tracks" and "it enqueues 37", and the two must not
    /// be allowed to disagree.
    pub fn distinct(&self, ids: &[CopyId]) -> usize {
        if !self.levels.outer_is_multi() {
            return ids.len();
        }
        ids.iter().collect::<HashSet<_>>().len()
    }

    pub fn contains(&self, id: CopyId) -> bool {
        self.members.contains(&id)
    }

    /// Which artist and album a track sits under.
    ///
    /// `scope` needs this to narrow the candidate pool, and getting it from
    /// the tree rather than the `Scan` keeps `next()`'s inputs to exactly what
    /// DESIGN §5 lists.
    ///
    /// **Its home, where it has several** — #690: the first artist credited, so a scope of
    /// "this artist" narrows to the one the record leads with.
    pub fn locate(&self, id: CopyId) -> Option<(&SortKey, &SortKey)> {
        match self.home.get(&id) {
            Some((artist, album)) => Some((artist, album)),
            None => self.everywhere(id).into_iter().next(),
        }
    }

    /// **Every node a copy sits under** — §6's third call site.
    ///
    /// Revealing a track grouped by genre has to highlight it under each of
    /// its genres, or "go to what is playing" lands on one arbitrary node and
    /// looks like the others do not hold it.
    pub fn everywhere(&self, id: CopyId) -> Vec<(&SortKey, &SortKey)> {
        self.tree
            .iter()
            .flat_map(|(artist, albums)| {
                albums
                    .iter()
                    .filter(move |(_, tracks)| tracks.contains(&id))
                    .map(move |(album, _)| (artist, album))
            })
            .collect()
    }

    /// Every track under one node, in sub-node then disc/track order.
    ///
    /// **Deduplicated when the level is multi-valued** (§6): enqueueing a
    /// genre must not queue a track twice because it carries two genres, and
    /// the count beside the node has to be the same number.
    pub fn artist_tracks(&self, artist: &SortKey) -> Vec<CopyId> {
        let mut out: Vec<CopyId> = self
            .tree
            .get(artist)
            .map(|albums| albums.values().flatten().copied().collect())
            .unwrap_or_default();
        if self.levels.outer_is_multi() {
            let mut seen = HashSet::new();
            out.retain(|id| seen.insert(*id));
        }
        out
    }

    /// One album's tracks, in disc/track order.
    pub fn album_tracks(&self, artist: &SortKey, album: &SortKey) -> &[CopyId] {
        self.tree
            .get(artist)
            .and_then(|albums| albums.get(album))
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }
}

// **`track_order` and `key_of` lived here and are gone with `reindex`** (#116).
//
// They ordered tracks inside one album — disc, then track number, then title
// — which is what makes a multi-disc album read as 1-01, 1-02, … 2-01 rather
// than interleaving the two discs' track 1s. `Tree::of` does it now, by the
// same key, so there is one answer rather than two that agreed by luck.

#[cfg(test)]
mod tests {
    // **From where it lives, not from this module's re-export** — #191. The
    // query layer sorts by it and had been reaching up through `shelf` to get
    // at something that sits below both, which the boundary test caught.
    use super::*;
    use crate::fixture::Tagged as Track;
    use crate::model::sortkey::sort_key;
    use crate::operations::scan::Holdings as Scan;
    use std::path::PathBuf;
    use std::time::Duration;

    fn t(path: &str, artist: Option<&str>, album: Option<&str>, title: Option<&str>) -> Track {
        Track {
            path: PathBuf::from(path),
            artist: artist.map(String::from),
            album: album.map(String::from),
            title: title.map(String::from),
            duration: Duration::from_secs(1),
            ..Default::default()
        }
    }

    #[test]
    fn smart_sort_moves_the_article_without_losing_it() {
        assert_eq!(sort_key("The Beatles", true).as_str(), "beatles");
        assert_eq!(
            sort_key("A Tribe Called Quest", true).as_str(),
            "tribe called quest"
        );
        assert_eq!(sort_key("An Horse", true).as_str(), "horse");
        // Off, the article stays.
        assert_eq!(sort_key("The Beatles", false).as_str(), "the beatles");
        // Not an article, just a word starting with the same letters.
        assert_eq!(sort_key("Theatre Royal", true).as_str(), "theatre royal");
        // A band actually called "The" must not vanish.
        assert_eq!(sort_key("The", true).as_str(), "the");
    }

    #[test]
    fn compilations_group_under_albumartist() {
        let mut store = Scan::new();
        for (path, artist, title) in [
            ("/va/01.mp3", "Benjamin Tod", "The Mountain"),
            ("/va/02.mp3", "Sabine McCalla", "Baby, Please Don't Go"),
            ("/va/03.mp3", "Sierra Ferrell", "Years"),
        ] {
            let mut track = t(path, Some(artist), Some("YouTube Sessions"), Some(title));
            track.albumartist = Some("Various Artists".into());
            store.upsert(track);
        }

        let l = crate::fixture::from_holdings(&store);
        let lib = Shelf::rebuild(&l, true);
        // One artist, not three: the whole point of the albumartist rule.
        assert_eq!(lib.artist_count(), 1);
        assert_eq!(lib.album_count(), 1);
        let (artist, albums) = lib.artists().next().unwrap();
        assert_eq!(artist.as_str(), "various artists");
        assert_eq!(albums.values().next().unwrap().len(), 3);
    }

    #[test]
    fn multi_disc_albums_order_by_disc_then_track() {
        let mut store = Scan::new();
        // Deliberately inserted out of order.
        for (disc, num, title) in [
            (2u32, 1u32, "disc two, one"),
            (1, 2, "disc one, two"),
            (2, 2, "disc two, two"),
            (1, 1, "disc one, one"),
        ] {
            let mut track = t(
                &format!("/m/d{disc}t{num}.mp3"),
                Some("Artist"),
                Some("Album"),
                Some(title),
            );
            track.discnumber = Some(disc);
            track.tracknumber = Some(num);
            store.upsert(track);
        }

        let l = crate::fixture::from_holdings(&store);
        let lib = Shelf::rebuild(&l, true);
        let titles: Vec<String> = lib
            .sorted()
            .iter()
            .map(|id| Listing::listed(&l, *id).expect("a row").title.to_string())
            .collect();
        assert_eq!(
            titles,
            [
                "disc one, one",
                "disc one, two",
                "disc two, one",
                "disc two, two"
            ],
            "discs must not interleave"
        );
    }

    #[test]
    fn missing_tags_land_under_unknown_and_keep_the_file_name() {
        let mut store = Scan::new();
        store.upsert(t("/m/mystery.mp3", None, None, None));
        store.upsert(t(
            "/m/known.mp3",
            Some("Burial"),
            Some("Untrue"),
            Some("Archangel"),
        ));

        let l = crate::fixture::from_holdings(&store);
        let lib = Shelf::rebuild(&l, true);
        assert_eq!(lib.artist_count(), 2);

        let unknown = lib
            .artists()
            .find(|(k, _)| k.as_str() == "unknown artist")
            .expect("untagged track should still appear");
        let album = unknown.1.values().next().unwrap();
        let row = Listing::listed(&l, album[0]).expect("a row");
        assert_eq!(row.title, "mystery.mp3");
    }

    #[test]
    fn untracked_tracks_sort_after_numbered_ones() {
        let mut store = Scan::new();
        let mut a = t("/m/a.mp3", Some("X"), Some("Y"), Some("no number"));
        a.tracknumber = None;
        let mut b = t("/m/b.mp3", Some("X"), Some("Y"), Some("number 9"));
        b.tracknumber = Some(9);
        store.upsert(a);
        store.upsert(b);

        let l = crate::fixture::from_holdings(&store);
        let lib = Shelf::rebuild(&l, true);
        let titles: Vec<String> = lib
            .sorted()
            .iter()
            .map(|id| Listing::listed(&l, *id).expect("a row").title.to_string())
            .collect();
        assert_eq!(titles, ["number 9", "no number"]);
    }

    #[test]
    fn view_two_is_the_tree_flattened() {
        let mut store = Scan::new();
        store.upsert(t("/m/1.mp3", Some("Zebra"), Some("Album"), Some("z")));
        store.upsert(t(
            "/m/2.mp3",
            Some("The Aardvarks"),
            Some("Album"),
            Some("a"),
        ));

        let l = crate::fixture::from_holdings(&store);
        let lib = Shelf::rebuild(&l, true);
        let artists: Vec<&str> = lib.artists().map(|(k, _)| k.as_str()).collect();
        assert_eq!(artists, ["aardvarks", "zebra"]);
        // Same order in the flat view.
        let first = Listing::listed(&l, lib.sorted()[0]).expect("a row");
        assert_eq!(first.artist.as_deref(), Some("The Aardvarks"));
        assert_eq!(lib.sorted().len(), 2);
    }

    /// `ö` is U+00F6 and `z` is U+007A, so an unflattened key files Löffler
    /// past every artist beginning `lz` — off the end of the L section.
    #[test]
    fn an_umlaut_sorts_among_its_own_letters_not_after_z() {
        let mut keys = [
            sort_key("Lz Top", false),
            sort_key("Christian Löffler", false),
            sort_key("Lonnie Holley", false),
            sort_key("La Luz", false),
        ];
        keys.sort();
        let order: Vec<&str> = keys.iter().map(SortKey::as_str).collect();
        assert_eq!(
            order,
            ["christian loffler", "la luz", "lonnie holley", "lz top"],
            "Löffler must file under Lo, not after Lz"
        );
    }

    #[test]
    fn a_leading_article_is_still_stripped_after_flattening() {
        assert_eq!(
            sort_key("The Österreichers", true).as_str(),
            "osterreichers"
        );
    }
}

#[cfg(test)]
mod projection {
    //! **Where the two grouping decisions come from** — issue #84.

    use super::*;
    use crate::model::instance::{Instance, Scanned};

    fn scan(title: &str, artist: &str, album_artist: Option<&str>, album: &str) -> Scanned {
        Scanned {
            audio: crate::audio_id::AudioId {
                scheme: 1,
                hash: title.bytes().fold(1u128, |h, b| h * 31 + b as u128)
                    + album.len() as u128 * 7919,
            },
            title: title.into(),
            artist: artist.into(),
            album: Some(album.into()),
            album_artist: album_artist.map(str::to_string),
            disc: Some(1),
            track: Some(1),
            ..Default::default()
        }
    }

    /// A library holding these files, folded the way a launch would.
    ///
    /// **Ingested once.** This used to fold the scan, then rebuild the same
    /// library a second way through a `Track`-shaped copy — which silently
    /// dropped `mb_release_group`, so the fixture could not produce the
    /// grouping the test was about (#86).
    fn build(scan: &[Scanned]) -> (crate::model::seam::Librarian, Shelf) {
        let mut i = Instance::new(crate::fixture::device());
        i.ingest(100, scan);
        i.assert_holdings(
            100,
            scan.iter()
                .map(|s| {
                    (
                        crate::model::id::Id::<crate::model::entity::Encoding>::of_audio(&s.audio),
                        format!("/m/{}-{}.mp3", s.album.as_deref().unwrap_or(""), s.title),
                    )
                })
                .collect(),
        );
        let mut l = Librarian::from_catalogue(&i.catalogue());
        l.here(crate::fixture::device());

        let members: HashSet<CopyId> = Listing::rows(&l).into_iter().collect();
        let lib = Shelf::project(&l, members, false);
        (l, lib)
    }

    /// **The tree is grouped by chosen fields** — #97's headline, and the
    /// thing that could not be expressed before: `levels: [genre]`.
    #[test]
    fn levels_choose_what_the_tree_groups_by() {
        let mut techno = scan("Callisto", "Bodzin", Some("Bodzin"), "Luna");
        techno.genres = vec!["Techno".into()];
        let mut folk = scan("The Sea", "Ferrell", Some("Ferrell"), "Long Time Coming");
        folk.genres = vec!["Folk".into()];

        let mut i = Instance::new(crate::fixture::device());
        i.ingest(100, &[techno.clone(), folk.clone()]);
        i.assert_holdings(
            100,
            [&techno, &folk]
                .iter()
                .map(|s| {
                    (
                        crate::model::id::Id::<crate::model::entity::Encoding>::of_audio(&s.audio),
                        format!("/m/{}.mp3", s.title),
                    )
                })
                .collect(),
        );
        let mut l = Librarian::from_catalogue(&i.catalogue());
        l.here(crate::fixture::device());
        let members: HashSet<CopyId> = Listing::rows(&l).into_iter().collect();

        let by_artist = Shelf::grouped(&l, members.clone(), Levels::default(), false);
        assert_eq!(by_artist.artist_count(), 2, "two artists");

        let genre = crate::query::format::Field::parse("genre").unwrap();
        let by_genre = Shelf::grouped(
            &l,
            members,
            Levels::By {
                outer: Level::of(genre),
                inner: Level::of(crate::query::format::Field::Album),
            },
            false,
        );
        let names: Vec<&str> = by_genre
            .artists()
            .map(|(k, _)| by_genre.artist_name(k))
            .collect();
        assert_eq!(names, ["Folk", "Techno"], "not grouped by genre");
    }

    /// **`genre@1` groups by the broad term** — #79, and the sentence the
    /// `Broad; Style` tag convention was imitating in a string.
    ///
    /// Two rows tagged `Techno` and `House`, both narrower-of `Electronic`,
    /// are one node at level 1 and two at level 2. That is the whole shape
    /// `domain-model.md` §5 said a view could not express.
    #[test]
    fn a_level_can_name_a_depth_in_the_genre_hierarchy() {
        let mut techno = scan("Callisto", "Bodzin", Some("Bodzin"), "Luna");
        techno.genres = vec!["Techno".into()];
        let mut house = scan("The Sea", "Ferrell", Some("Ferrell"), "Long Time Coming");
        house.genres = vec!["House".into()];

        let mut i = Instance::new(crate::fixture::device());
        i.ingest(100, &[techno.clone(), house.clone()]);
        i.assert_holdings(
            100,
            [&techno, &house]
                .iter()
                .map(|s| {
                    (
                        crate::model::id::Id::<crate::model::entity::Encoding>::of_audio(&s.audio),
                        format!("/m/{}.mp3", s.title),
                    )
                })
                .collect(),
        );
        // The hierarchy is curated, not read off the tags — which is the point:
        // once it exists, the compound string stops being load-bearing.
        let h = crate::model::id::Id::<crate::model::entity::Hierarchy>::derived(b"browse");
        i.narrows(100, h, crate::model::facet::GENRE, "Electronic", "Techno");
        i.narrows(100, h, crate::model::facet::GENRE, "Electronic", "House");

        let mut l = Librarian::from_catalogue(&i.catalogue());
        l.here(crate::fixture::device());
        let members: HashSet<CopyId> = Listing::rows(&l).into_iter().collect();

        let genre = crate::query::format::Field::parse("genre").unwrap();
        let names = |at: Option<u8>| {
            let shelf = Shelf::grouped(
                &l,
                members.clone(),
                Levels::By {
                    outer: Level { field: genre, at },
                    inner: Level::of(crate::query::format::Field::Album),
                },
                false,
            );
            shelf
                .artists()
                .map(|(k, _)| shelf.artist_name(k).to_string())
                .collect::<Vec<_>>()
        };

        assert_eq!(names(Some(1)), ["Electronic"], "the broad term is one node");
        // **Two parents put the row under both**, because genre is many-valued
        // and picking one would be an arbitrary tie-break deciding where a row
        // appears. `Techno` is filed under `Rock` as well, absurdly but
        // decisively — and level 1 now says so rather than choosing.
        i.narrows(100, h, crate::model::facet::GENRE, "Rock", "Techno");
        let mut l2 = Librarian::from_catalogue(&i.catalogue());
        l2.here(crate::fixture::device());
        let members2: HashSet<CopyId> = Listing::rows(&l2).into_iter().collect();
        let shelf = Shelf::grouped(
            &l2,
            members2,
            Levels::By {
                outer: Level {
                    field: genre,
                    at: Some(1),
                },
                inner: Level::of(crate::query::format::Field::Album),
            },
            false,
        );
        let mut both: Vec<String> = shelf
            .artists()
            .map(|(k, _)| shelf.artist_name(k).to_string())
            .collect();
        both.sort();
        assert_eq!(both, ["Electronic", "Rock"], "a second parent was dropped");

        assert_eq!(names(Some(2)), ["House", "Techno"], "and level 2 is both");
        assert_eq!(names(None), ["House", "Techno"], "no depth is the value");
    }

    /// **A multi-valued level files one copy under several nodes, and every
    /// count over the tree has to know** — `tree-view-design.md` §6, named
    /// before it could happen and true the moment grouping became a choice.
    ///
    /// Without this "a subtree reports 42 tracks and enqueues 37".
    #[test]
    fn a_track_with_two_genres_is_counted_once_and_enqueued_once() {
        let mut both = scan("Callisto", "Bodzin", Some("Bodzin"), "Luna");
        both.genres = vec!["Techno".into(), "Electronic".into()];

        let mut i = Instance::new(crate::fixture::device());
        i.ingest(100, std::slice::from_ref(&both));
        i.assert_holdings(
            100,
            [(
                crate::model::id::Id::<crate::model::entity::Encoding>::of_audio(&both.audio),
                "/m/callisto.mp3".to_string(),
            )]
            .into_iter()
            .collect(),
        );
        let mut l = Librarian::from_catalogue(&i.catalogue());
        l.here(crate::fixture::device());
        let members: HashSet<CopyId> = Listing::rows(&l).into_iter().collect();
        let id = *members.iter().next().unwrap();

        let levels = Levels::By {
            outer: Level::of(crate::query::format::Field::parse("genre").unwrap()),
            inner: Level::of(crate::query::format::Field::Album),
        };
        assert!(levels.outer_is_multi(), "genre must declare itself multi");
        let lib = Shelf::grouped(&l, members, levels, false);

        // Under both, which is the point of grouping by a multi-valued field.
        assert_eq!(lib.artist_count(), 2, "one track, two genres, two nodes");
        assert_eq!(
            lib.everywhere(id).len(),
            2,
            "revealing it must find both places it sits"
        );

        // **But counted once and enqueued once.** The two numbers may not
        // disagree, which is exactly the failure §6 predicted.
        let flat: Vec<CopyId> = lib
            .artists()
            .flat_map(|(_, albums)| albums.values().flatten().copied())
            .collect();
        assert_eq!(flat.len(), 2, "the tree really does hold it twice");
        assert_eq!(lib.distinct(&flat), 1, "counted twice");

        let queued = lib.artist_tracks(lib.artists().next().unwrap().0);
        assert_eq!(queued.len(), 1, "enqueued twice");
    }

    /// A library whose record *Joint* is credited to Zzz then Bbb, in that order, beside three
    /// records by one artist each — #690.
    ///
    /// Ingested under one joined name, as a tag gives it, then split by the proposal a person
    /// applies. Returns the librarian before the split and after it, and *Joint*'s first track.
    fn two_on_one_record() -> (Librarian, Librarian, CopyId) {
        use crate::model::proposal::{self, CreditedOn, Proposal, Subject};
        use crate::model::reference::Source;

        /// Holds whatever it is asked about: the proposal names a group this library minted.
        struct Anything;
        impl proposal::Holdings for Anything {
            fn holds(&self, _: Subject) -> bool {
                true
            }
            fn bound(
                &self,
                _: crate::model::id::Id<crate::model::entity::Encoding>,
            ) -> Option<crate::model::id::Id<crate::model::entity::Recording>> {
                None
            }
            fn identified(
                &self,
                _: crate::model::id::Id<crate::model::entity::Recording>,
            ) -> Option<crate::model::basis::Basis> {
                None
            }
            fn slot(
                &self,
                _: crate::model::id::Id<crate::model::entity::Encoding>,
            ) -> Option<proposal::Slot> {
                None
            }
            fn claim(
                &self,
                _: crate::model::id::Id<crate::model::entity::Encoding>,
            ) -> Option<(String, String)> {
                None
            }
            fn sleeve(
                &self,
                _: crate::model::id::Id<crate::model::entity::Track>,
            ) -> Option<String> {
                None
            }
            fn named(
                &self,
                _: crate::model::id::Id<crate::model::entity::Artist>,
            ) -> Option<String> {
                None
            }
            fn artist_named(
                &self,
                _: &str,
            ) -> Option<crate::model::id::Id<crate::model::entity::Artist>> {
                None
            }
        }

        let mut second = scan("Second", "Zzz,Bbb", Some("Zzz,Bbb"), "Joint");
        second.track = Some(2);
        let scans = [
            scan("Alone", "Aaa", Some("Aaa"), "Solo"),
            scan("First", "Zzz,Bbb", Some("Zzz,Bbb"), "Joint"),
            second,
            scan("Between", "Mmm", Some("Mmm"), "Middle"),
            scan("Own", "Zzz", Some("Zzz"), "Late"),
        ];
        let mut i = Instance::new(crate::fixture::device());
        i.ingest(100, &scans);
        i.assert_holdings(
            100,
            scans
                .iter()
                .map(|s| {
                    (
                        crate::model::id::Id::<crate::model::entity::Encoding>::of_audio(&s.audio),
                        format!("/m/{}-{}.mp3", s.album.as_deref().unwrap_or(""), s.title),
                    )
                })
                .collect(),
        );
        let folded = |i: &Instance| {
            let mut l = Librarian::from_catalogue(&i.catalogue());
            l.here(crate::fixture::device());
            l
        };
        let before = folded(&i);
        let first = Listing::rows(&before)
            .into_iter()
            .find(|row| before.describe(*row).is_some_and(|r| r.title == "First"))
            .expect("the fixture holds it");
        let album = before.group_of(first.slot()).expect("it is on a record");

        let split = Proposal::Credited {
            on: CreditedOn::Album { album },
            artists: vec!["Zzz".into(), "Bbb".into()],
            joins: vec![" & ".into()],
            basis: Source::Manual,
        };
        let elsewhere = crate::model::id::Id::<crate::model::entity::Device>::derived(b"a hand");
        let (records, report) = proposal::parse(
            &serde_json::to_string(&split).expect("serialises"),
            elsewhere,
            200,
            &Anything,
        );
        assert_eq!(report.applied, 1, "{report}");
        i.record_elsewhere(200, &records);
        (before, folded(&i), first)
    }

    fn names_of(lib: &Shelf) -> Vec<String> {
        lib.artists()
            .map(|(key, _)| lib.artist_name(key).to_string())
            .collect()
    }

    /// **A record by two artists sits under each of them, and the pair gets no node** — #690.
    ///
    /// The tree grouped by the joined filing line, so a record credited to two artists had a
    /// top-level node of its own and sat under neither. The instrument is the library before
    /// the split, which must draw the joined name, or the fixture never had two artists.
    #[test]
    fn a_record_by_two_artists_sits_under_each_of_them() {
        let (before, after, first) = two_on_one_record();
        let shelf = |l: &Librarian| {
            let members: HashSet<CopyId> = Listing::rows(l).into_iter().collect();
            Shelf::project(l, members, false)
        };

        let joined = shelf(&before);
        assert_eq!(names_of(&joined), ["Aaa", "Mmm", "Zzz", "Zzz,Bbb"]);

        let lib = shelf(&after);
        assert_eq!(
            names_of(&lib),
            ["Aaa", "Bbb", "Mmm", "Zzz"],
            "the record should be under each artist, and the pair nowhere"
        );
        let homes: Vec<&str> = lib
            .everywhere(first)
            .into_iter()
            .map(|(artist, _)| lib.artist_name(artist))
            .collect();
        assert_eq!(homes, ["Bbb", "Zzz"], "it sits under both");

        // **And the folder still takes the whole line**, because a file lives in one place.
        assert_eq!(
            after.describe(first).map(|r| r.file_under.to_string()),
            Some("Zzz & Bbb".to_string())
        );
    }

    /// **A copy under two artists is listed once, counted once and at home under the first
    /// credited** — #690.
    ///
    /// `sorted` is view 2 and what `Scope::All` plays, so a copy in it twice is a track played
    /// twice a pass. Zzz is credited first and sorts last, so "the first node holding it" and
    /// "the first artist credited" are different answers here.
    #[test]
    fn a_copy_under_two_artists_is_listed_once_and_at_home_with_the_first_credited() {
        let (_, after, first) = two_on_one_record();
        let members: HashSet<CopyId> = Listing::rows(&after).into_iter().collect();
        let lib = Shelf::project(&after, members, false);

        // The instrument: the tree really holds it twice.
        let in_tree = lib
            .artists()
            .flat_map(|(_, albums)| albums.values().flatten())
            .filter(|id| **id == first)
            .count();
        assert_eq!(
            in_tree, 2,
            "the fixture no longer files it under two artists"
        );

        assert_eq!(
            lib.sorted().iter().filter(|id| **id == first).count(),
            1,
            "listed twice in the flat list"
        );
        assert_eq!(lib.sorted().len(), 5, "five copies, five lines");
        assert_eq!(
            lib.album_count(),
            4,
            "four records, one of them under two artists"
        );

        let (artist, _) = lib.locate(first).expect("it is in the tree");
        assert_eq!(
            lib.artist_name(artist),
            "Zzz",
            "at home with the first credited"
        );
        let at = |title: &str| {
            lib.sorted()
                .iter()
                .position(|id| after.describe(*id).is_some_and(|r| r.title == title))
                .unwrap_or_else(|| panic!("{title} is not listed"))
        };
        assert!(
            at("Between") < at("First"),
            "the flat list should file it with Zzz, after Mmm"
        );
    }

    /// **`gp` lands on the nearest of a track's lines, and from one goes to the next** — #690.
    ///
    /// With every artist shut the lines on screen are Aaa, Bbb, Mmm, Zzz, and *First* is
    /// inside Bbb and inside Zzz. The first line found is always Bbb's, so the cursor on Zzz
    /// is the case that tells nearest from first.
    #[test]
    fn a_reveal_lands_on_the_nearest_line_and_then_the_next() {
        use crate::browse::{Node, Target, flatten, reveal};
        use crate::fold::Expansion;

        let (_, after, first) = two_on_one_record();
        let members: HashSet<CopyId> = Listing::rows(&after).into_iter().collect();
        let lib = Shelf::project(&after, members, false);
        let mut shut = Expansion::default();
        shut.set_level(0);
        let on_screen: Vec<String> = flatten(&lib, &shut, false)
            .iter()
            .map(|n| lib.artist_name(&n.seat()[0]).to_string())
            .collect();
        assert_eq!(on_screen, ["Aaa", "Bbb", "Mmm", "Zzz"], "four shut artists");

        // Where a reveal from `from` lands: the artist over the line, the folds it left open
        // and the cursor.
        let land = |folds: &Expansion<SortKey>, from: usize| {
            let found = reveal(&lib, folds, &Target::Id(first), from).expect("it is held");
            let mut opened = folds.clone();
            for path in &found.open {
                opened.open(path);
            }
            let lines = flatten(&lib, &opened, false);
            let Node::Track { artist, id, .. } = &lines[found.at] else {
                panic!("landed on {:?}", lines[found.at]);
            };
            assert_eq!(*id, first, "landed on another track");
            (lib.artist_name(artist).to_string(), opened, found.at)
        };

        assert_eq!(land(&shut, 0).0, "Bbb", "from Aaa, Bbb is nearer");
        assert_eq!(land(&shut, 3).0, "Zzz", "from Zzz, its own line is nearer");
        assert_eq!(land(&shut, 2).0, "Zzz", "level either way, the one below");

        // From one of its lines, the next, and round again.
        let (_, opened, at) = land(&shut, 0);
        let (second, opened, at) = land(&opened, at);
        assert_eq!(
            second, "Zzz",
            "a second press should move to its other line"
        );
        assert_eq!(land(&opened, at).0, "Bbb", "and a third comes round");
    }

    /// **A group's record is listed under the group and under each recorded member** — #692.
    ///
    /// Zzz Duo's record sorts last and Aaa is its member, so "under the member too" and "at
    /// home with the group" are told apart: the first node holding it is the member's. The
    /// instrument is the library before the relation, which must list the record once, and
    /// Mmm, credited on a record and a member of nothing, which must gain no line.
    #[test]
    fn a_groups_record_is_listed_under_each_recorded_member() {
        use crate::model::entity::Artist;
        use crate::model::id::Id;

        let scans = [
            scan("Alone", "Aaa", Some("Aaa"), "Solo"),
            scan("Together", "Zzz Duo", Some("Zzz Duo"), "Joint"),
            scan("Between", "Mmm", Some("Mmm"), "Middle"),
        ];
        let mut i = Instance::new(crate::fixture::device());
        i.ingest(100, &scans);
        i.assert_holdings(
            100,
            scans
                .iter()
                .map(|s| {
                    (
                        Id::<crate::model::entity::Encoding>::of_audio(&s.audio),
                        format!("/m/{}-{}.mp3", s.album.as_deref().unwrap_or(""), s.title),
                    )
                })
                .collect(),
        );
        let shelf = |i: &Instance| {
            let mut l = Librarian::from_catalogue(&i.catalogue());
            l.here(crate::fixture::device());
            let members: HashSet<CopyId> = Listing::rows(&l).into_iter().collect();
            let lib = Shelf::project(&l, members, false);
            (l, lib)
        };
        let homes = |l: &Librarian, lib: &Shelf, title: &str| -> Vec<String> {
            let id = Listing::rows(l)
                .into_iter()
                .find(|row| l.describe(*row).is_some_and(|r| r.title == title))
                .expect("the fixture holds it");
            lib.everywhere(id)
                .into_iter()
                .map(|(artist, _)| lib.artist_name(artist).to_string())
                .collect()
        };

        let (l, lib) = shelf(&i);
        assert_eq!(
            homes(&l, &lib, "Together"),
            ["Zzz Duo"],
            "nothing is recorded yet"
        );

        i.append_fact(
            200,
            crate::facts::Fact::ArtistRelated {
                from: Id::<Artist>::of_artist(None, "Aaa"),
                to: Id::<Artist>::of_artist(None, "Zzz Duo"),
                kind: crate::model::reference::ArtistRelationKind::MemberOf,
                period: None,
            },
        );
        let (l, lib) = shelf(&i);
        assert_eq!(
            homes(&l, &lib, "Together"),
            ["Aaa", "Zzz Duo"],
            "the group's record should be under its member too"
        );
        assert_eq!(
            homes(&l, &lib, "Between"),
            ["Mmm"],
            "a member of nothing gained a line"
        );
        assert_eq!(
            homes(&l, &lib, "Alone"),
            ["Aaa"],
            "the member's own record moved"
        );

        // The group is still its home: one line in the flat list, after Mmm, and its folder.
        let together = Listing::rows(&l)
            .into_iter()
            .find(|row| l.describe(*row).is_some_and(|r| r.title == "Together"))
            .expect("held");
        let (artist, _) = lib.locate(together).expect("it is in the tree");
        assert_eq!(lib.artist_name(artist), "Zzz Duo", "at home with the group");
        assert_eq!(lib.sorted().len(), 3, "three copies, three lines");
        assert_eq!(lib.album_count(), 3, "three records");
        assert_eq!(
            l.describe(together).map(|r| r.file_under.to_string()),
            Some("Zzz Duo".to_string()),
            "the folder takes the credit alone"
        );
    }

    /// **Two pressings of one album are one album**, which the tags cannot
    /// say.
    ///
    /// `Track::album_or_unknown` reads the album string off each file, so a
    /// reissue whose tag capitalises differently is a second album node. The
    /// model groups by the release group both pressings name, and the group
    /// has one title.
    #[test]
    fn the_album_comes_from_the_release_group() {
        let mut a = scan("Callisto", "Bodzin", Some("Bodzin"), "Luna");
        let mut b = scan("Oberon", "Bodzin", Some("Bodzin"), "Luna (Deluxe Edition)");
        // One album to MusicBrainz; two pressings, and the tags say so.
        let group = uuid::Uuid::from_u128(0x9e11);
        a.mb_release_group = Some(group);
        b.mb_release_group = Some(group);
        let (store, lib) = build(&[a.clone(), b.clone()]);

        assert_eq!(lib.album_count(), 1, "two pressings, one album");

        // **Both rows show the group's title, and neither shows its own tag.**
        //
        // This used to prove the point by building the tag-grouped projection
        // beside the model-grouped one and showing two albums against one.
        // There is no tag-grouped projection any more (#86), and there is no
        // per-copy tag album either: a row's album *is* the release group's
        // title, which is what #84 decided. So what is asserted is that — one
        // title over two pressings whose sleeves disagree.
        let shown: std::collections::BTreeSet<String> = Listing::rows(&store)
            .iter()
            .filter_map(|id| Listing::listed(&store, *id).map(|r| r.album.to_string()))
            .collect();
        assert_eq!(
            shown.len(),
            1,
            "two pressings showed two album names: {shown:?}"
        );
        assert!(
            shown.contains("Luna") || shown.contains("Luna (Deluxe Edition)"),
            "and the name is one of the two the sleeves carry: {shown:?}"
        );
    }

    /// **A track on no album is still in the tree**, under a stand-in.
    ///
    /// This used to build a populated store beside an *empty* librarian and
    /// assert the `file_by_tag` fallback caught the difference. That state
    /// cannot occur any more and the fallback is gone (#86): membership is
    /// asked of the same seam the rows come from, so a row the model cannot
    /// place is not a row at all.
    ///
    /// What survives of the case is the one that was always the real one — a
    /// file whose tags name no album — and the answer is that it is filed
    /// rather than dropped.
    #[test]
    fn a_track_on_no_album_is_filed_rather_than_dropped() {
        let mut i = Instance::new(crate::model::id::Id::derived(b"laptop"));
        i.ingest(
            100,
            &[Scanned {
                album: None,
                ..scan("Mystery", "Nobody", None, "")
            }],
        );
        let l = Librarian::from_catalogue(&i.catalogue());

        let members: HashSet<CopyId> = crate::model::rows::Listing::rows(&l).into_iter().collect();
        assert_eq!(members.len(), 1, "the scan produced a row");

        let lib = Shelf::project(&l, members, false);
        assert_eq!(lib.sorted().len(), 1, "a track with no album vanished");
        assert_eq!(lib.artist_count(), 1);
    }
}

#[cfg(test)]
mod the_two_projections {
    //! **`project` and `from_members` must build the same shelf** — #116.
    //!
    //! They were a pair because one read the model and the other read the tags
    //! off a `Track`, and #84 chose between them. Both read `rows::Listing`
    //! now, so they should agree by construction — and "should" is not a thing
    //! to delete a projection on.

    use super::*;
    use crate::model::rows::Listing;

    /// Run deliberately: `cargo test --release -- --ignored projections`.
    #[test]
    #[ignore = "needs the real library; run deliberately"]
    fn they_build_the_same_shelf() {
        let root = std::path::PathBuf::from(std::env::var("HOME").unwrap()).join("MusicLibrary");
        if !root.exists() {
            eprintln!("no library at {}", root.display());
            return;
        }

        let mut held = crate::operations::scan::Holdings::new();
        let report = crate::operations::scan::scan(&mut held, std::slice::from_ref(&root));
        assert_eq!(report.errors.len(), 0);
        let l = crate::bridge::imported(
            &held,
            &std::collections::BTreeSet::new(),
            crate::model::id::Id::derived(b"compare"),
            1_788_000_000_000,
        );

        let members: HashSet<CopyId> = Listing::rows(&l).into_iter().collect();
        let a = Shelf::project(&l, members.clone(), true);
        let b = Shelf::from_members(&l, members, true);

        eprintln!(
            "project   {} artists, {} albums, {} rows",
            a.artist_count(),
            a.album_count(),
            a.sorted().len()
        );
        eprintln!(
            "members   {} artists, {} albums, {} rows",
            b.artist_count(),
            b.album_count(),
            b.sorted().len()
        );

        assert_eq!(a.artist_count(), b.artist_count(), "artist nodes differ");
        assert_eq!(a.album_count(), b.album_count(), "album nodes differ");
        assert_eq!(a.sorted().len(), b.sorted().len(), "row counts differ");

        // Order too, not just membership: view 2 is the flattened tree and a
        // different order is a different library to look at.
        let differ = a
            .sorted()
            .iter()
            .zip(b.sorted())
            .filter(|(x, y)| x != y)
            .count();
        eprintln!(
            "order     {differ} of {} rows in a different place",
            a.sorted().len()
        );
        for (x, y) in a.sorted().iter().zip(b.sorted()).filter(|(x, y)| x != y) {
            let (rx, ry) = (
                Listing::listed(&l, *x).expect("a row"),
                Listing::listed(&l, *y).expect("a row"),
            );
            eprintln!(
                "  disc {:?} track {:?} on {:?} — {} vs {}",
                rx.disc, rx.track, rx.album, rx.title, ry.title
            );
        }
        assert_eq!(differ, 0, "the two projections order rows differently");
    }
}

// **The view bench is in `gmuse::shelf_perf`, not here** — #213.
//
// It measures what drawing a view costs, and a view is `crate::view::Stack`,
// which parses through the command language and so lives with the binary.
// This module moved into `gmuse-library`; the bench could not follow without
// dragging `view` and `cmd` behind it, which would have put the whole command
// language in the library to run one test.
//
// `just bench-shelf` is unchanged.
