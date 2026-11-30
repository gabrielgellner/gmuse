//! The display format language (DESIGN §7).
//!
//! `"{artist} — {title}"`, with `[…]` groups that vanish when a field inside
//! them is missing. A literal delimiter is backslash-escaped — `\[`, `\{` —
//! rather than doubled, because `]]` cannot be told apart from two nested
//! groups closing together.
//!
//! **Parsed once, rendered per frame.** The now-playing line is drawn at the UI
//! tick rate, so a [`Template`] holds the parsed atoms and `render` does no
//! parsing at all. Bad templates are rejected at config-load time, where the
//! error can name the line it came from.

use std::fmt::Write as _;

/// What stands where a duration would go on a row the library holds no file
/// for — #155.
///
/// The same width as `m:ss`, so a column still lines up, and dashes rather
/// than blanks because a blank reads as a rendering fault. **One spelling**,
/// because the tree renders a row through a template and the flat lists render
/// it in `ui::list`, and two answers to "how long is a track I do not have"
/// is how one pane comes to say `0:00`.
pub const NO_DURATION: &str = "-:--";

/// One field of a track that a template can name.
///
/// Named rather than single-letter (`%a`): the alphabet runs out, and fields
/// worth adding later — `play_count`, `rating` — have no sensible letter left.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Field {
    Artist,
    AlbumArtist,
    /// The artist a track files under: album artist, or artist. What the
    /// library tree groups by.
    FileUnder,
    Album,
    Title,
    /// Title, falling back to the file name — never empty.
    DisplayTitle,
    Track,
    Disc,
    Year,
    /// A concept on one axis — `genre=techno`, `version=live`,
    /// `function=dance-floor`.
    ///
    /// **One variant for every axis** (#117), where `Genre` was one variant
    /// for one. The id is derived from the facet's key, so the parser resolves
    /// a name without a vocabulary to consult and two axes cannot collide.
    Facet(crate::model::id::Id<crate::model::entity::Facet>),
    /// The record label (`TPUB`), which is where a label sampler's imprint
    /// belongs — not in `albumartist`, where it looks like an artist.
    Label,
    /// **Album, single, EP — and whatever else the release also is** (#133).
    ///
    /// Matches the primary type *or* any secondary, so
    /// `release_type="compilation"` finds an `album/compilation` — which is
    /// what somebody asking for their compilations means.
    ///
    /// **Not `kind`**, which `derived[kind=remix]` already spends on the
    /// derivation kind. Two meanings for one word in two scopes is how a
    /// reader stops trusting either.
    ReleaseType,
    /// **How much of the release this row's copy sits on is here** — #134.
    ///
    /// `complete`, `partial`, or `unknown`. The third is not a hedge: 12% of
    /// this library carries no track total and a release nothing identified
    /// never will, and reading that as "I have them all" is the wrong answer
    /// that this field exists to stop.
    ReleaseHeld,
    Duration,
    Bitrate,
    /// **The tempo, from whoever ranks highest** — #138. A tag, an analyser or a person;
    /// see `Fact::RecordingTempoAsserted`. Compared in hundredths, so `bpm>127.5` means what it says.
    Bpm,
    /// **Where the spectrum actually stops** — a `quality` measurement, not a
    /// header. `bitrate` is what the file claims and this is what it turned
    /// out to be, so the two disagreeing is what "wants replacing" looks like.
    ///
    /// `None` until something has measured it, which is a third answer and not
    /// a zero: nobody has looked is different from it reaches 20 kHz.
    Cutoff,
    /// **How far the spectrum falls above the cutoff.** An encoder's lowpass
    /// is a cliff and music is a slope, so this is what separates a transcode
    /// from a quiet recording — `cutoff<16000` on its own finds both.
    Cliff,
    /// **What the numbers say, as against what the file claims** — #254.
    ///
    /// `suspect`, `unmeasured` or `good`. `query-language.md` has specified this twice
    /// since it was written — §111 lists it under *observed* fields, and §144 gives
    /// `any(encoding).verdict = suspect` annotated "the re-buy list — the point of the
    /// FFT pass" — and nothing implemented it, so the re-buy list stayed a `tools/` pass
    /// writing a TSV.
    ///
    /// Text rather than a number, because the three values are not ordered in a way a
    /// person would mean: `unmeasured` sits between the other two in the enum so that
    /// "nobody looked" is not silently ranked as bad, and `verdict > good` would be a
    /// question with no answer.
    Verdict,
    SampleRate,
    Channels,
    Path,
    FileName,
}

/// Whether a field compares as text or as a number. Only the filter language
/// (§7) cares, but it lives here because the field vocabulary is shared: one
/// place to add `play_count`, and both languages get it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Text,
    Number,
}

impl Field {
    pub fn kind(self) -> Kind {
        match self {
            Field::Artist
            | Field::AlbumArtist
            | Field::FileUnder
            | Field::Album
            | Field::Title
            | Field::DisplayTitle
            | Field::Facet(_)
            | Field::Label
            | Field::ReleaseType
            | Field::ReleaseHeld
            | Field::Path
            | Field::FileName => Kind::Text,
            Field::Track
            | Field::Disc
            | Field::Year
            | Field::Duration
            | Field::Bitrate
            | Field::Bpm
            | Field::Cutoff
            | Field::Cliff
            | Field::SampleRate
            | Field::Channels => Kind::Number,
            // **Text, though it sits beside two numbers.** `unmeasured` is between
            // `suspect` and `good` in the enum so that "nobody looked" is not ranked as
            // bad, which makes `verdict > good` a question with no answer.
            Field::Verdict => Kind::Text,
        }
    }

    pub fn parse(name: &str) -> Option<Self> {
        Some(match name {
            "artist" => Field::Artist,
            "albumartist" => Field::AlbumArtist,
            "file_under" => Field::FileUnder,
            "album" => Field::Album,
            "title" => Field::Title,
            "display_title" => Field::DisplayTitle,
            "track" => Field::Track,
            "disc" => Field::Disc,
            "year" => Field::Year,
            // Any axis, resolved by key — so adding one costs a line in
            // `facet::ALL` and nothing here (#117).
            name if crate::model::facet::key_of(name).is_some() => {
                Field::Facet(crate::model::id::Id::of_key(name))
            }
            "label" => Field::Label,
            "release_type" => Field::ReleaseType,
            "release_held" => Field::ReleaseHeld,
            "duration" => Field::Duration,
            "bitrate" => Field::Bitrate,
            "bpm" => Field::Bpm,
            // **`cutoff_hz` is the name, and `cutoff` still answers** — #254.
            //
            // One quantity had two spellings: `Listed.cutoff_hz`, the `shelf query` JSON
            // key and the proposal format all carry the units, and only this vocabulary
            // did not. The cost was measured on a person: reading `cutoff_hz` off the
            // output, putting it in a filter, and being told `unknown field` reads as
            // "the feature does not exist" — which is the conclusion #254 was filed on.
            //
            // The short forms stay because a saved rule or a `now_playing` template may
            // hold one, and breaking those to tidy a name would be the worse trade.
            // `FIXED` below lists only the canonical spelling, so the error message and
            // the completions suggest the one that matches the output.
            "cutoff_hz" | "cutoff" => Field::Cutoff,
            "cliff_db" | "cliff" => Field::Cliff,
            "verdict" => Field::Verdict,
            "samplerate" => Field::SampleRate,
            "channels" => Field::Channels,
            "path" => Field::Path,
            "filename" => Field::FileName,
            _ => return None,
        })
    }
}

/// Whether a person may assert this, and how — #96, `query-language.md` §4.
///
/// **Authorship, not ambiguity.** An earlier draft said a view is editable
/// when the translation is unambiguous, and that is too permissive: `year >=
/// 2015` translates perfectly well — assert a year — and dragging a recording
/// into it must absolutely not rewrite a release date.
///
/// The question is not "can this be turned into a fact" but "is this a fact a
/// *person* authors", and the answer is a property of the field.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Authorship {
    /// Nothing anybody asserts. A duration is what the file is; a play count
    /// is what happened. **No affordance at all** — not a disabled one.
    Observed,
    /// Read off the world and correctable when the world was wrong: a year, a
    /// title, an id. **Never by dragging.** Correcting a release date is a
    /// deliberate act about a release, and it must look like one.
    Correctable,
    /// A judgement somebody made: a genre, a rating, what is in a crate.
    /// Editable, and the confirmation names the fact rather than the list.
    Authored,
}

impl Field {
    /// Which of the three this field is.
    ///
    /// **In one place**, so a new field cannot quietly arrive uncategorised
    /// and get an affordance nobody decided on. A test asserts every field
    /// reaches this.
    pub fn authorship(self) -> Authorship {
        match self {
            // A concept on an axis is the paradigm authored fact: somebody
            // judged it, it carries who and how sure, and it is retractable.
            Field::Facet(_) => Authorship::Authored,
            // What the file is. Nothing to assert, and no honest way to.
            Field::Duration
            | Field::Bitrate
            | Field::Cutoff
            | Field::Cliff
            // Derived from the two above and the declared bitrate, so it is observed
            // twice over: a person cannot assert it and could not usefully.
            | Field::Verdict
            | Field::SampleRate
            | Field::Channels
            | Field::Path
            | Field::FileName => Authorship::Observed,
            // Read from tags or from an authority, and wrong often enough to
            // be worth correcting — deliberately, never as a side effect.
            Field::Artist
            | Field::AlbumArtist
            | Field::FileUnder
            | Field::Album
            | Field::Title
            | Field::DisplayTitle
            | Field::Track
            | Field::Disc
            | Field::Year
            | Field::Label
            | Field::ReleaseType
            // A tag or an analyser said it, and half-time is the classic way both are wrong
            // (#138): a person correcting it outranks them, deliberately.
            | Field::Bpm => Authorship::Correctable,
            // **Nothing to correct here**: it is counted, not claimed —
            // `Observed`, like a duration. The track and disc totals behind it
            // are what a person would fix.
            Field::ReleaseHeld => Authorship::Observed,
        }
    }
}

impl Field {
    /// What this field is written as. The inverse of [`Field::parse`], so a
    /// command that carries one round-trips through the line (#97).
    pub fn name(self) -> String {
        if let Field::Facet(id) = self {
            for (key, _) in crate::model::facet::ALL {
                if crate::model::id::Id::of_key(key) == id {
                    return (*key).to_string();
                }
            }
        }
        match self {
            Field::Artist => "artist",
            Field::AlbumArtist => "albumartist",
            Field::FileUnder => "file_under",
            Field::Album => "album",
            Field::Title => "title",
            Field::DisplayTitle => "display_title",
            Field::Track => "track",
            Field::Disc => "disc",
            Field::Year => "year",
            Field::Label => "label",
            Field::ReleaseType => "release_type",
            Field::ReleaseHeld => "release_held",
            Field::Duration => "duration",
            Field::Bitrate => "bitrate",
            Field::Bpm => "bpm",
            Field::Cutoff => "cutoff_hz",
            Field::Cliff => "cliff_db",
            Field::Verdict => "verdict",
            Field::SampleRate => "samplerate",
            Field::Channels => "channels",
            Field::Path => "path",
            Field::FileName => "filename",
            Field::Facet(_) => "genre",
        }
        .to_string()
    }

    /// Every name a field can be written as, sorted.
    ///
    /// **Built rather than typed out**, so a new axis in `facet::ALL` reaches
    /// completion and the "unknown field" message with no second list to keep
    /// in step (#117).
    pub fn names() -> Vec<&'static str> {
        let mut out = Self::FIXED.to_vec();
        out.extend(crate::model::facet::ALL.iter().map(|(key, _)| *key));
        out.sort_unstable();
        out
    }

    /// The fields that are not an axis.
    const FIXED: &'static [&'static str] = &[
        "album",
        "albumartist",
        "artist",
        "bitrate",
        "bpm",
        "channels",
        "cliff_db",
        "cutoff_hz",
        "disc",
        "display_title",
        "duration",
        "file_under",
        "filename",
        "label",
        "path",
        "samplerate",
        "title",
        "track",
        "verdict",
        "year",
    ];

    /// The field's value, or `None` when the track does not have it.
    ///
    /// `None` is what makes a `[…]` group disappear, so the fields that always
    /// have a value — `display_title`, `file_under` — deliberately never
    /// return it.
    /// **Asked of a row, not of a file** — issue #78.
    ///
    /// It took a `&Track` and read sixteen fields of it, which is why five of
    /// the player's remaining reaches into the store were this one function.
    /// A `Listed` answers fourteen of them; the two it cannot are the two a
    /// row must never carry, and `Template::parse` refuses those outright.
    pub(crate) fn value(self, r: &crate::model::rows::Listed<'_>) -> Option<String> {
        Some(match self {
            Field::Artist => r.artist?.to_string(),
            Field::AlbumArtist => r.album_artist?.to_string(),
            Field::FileUnder => r.file_under.to_string(),
            Field::Album => r.album_if_named?.to_string(),
            Field::Title => r.title_if_named?.to_string(),
            Field::DisplayTitle => r.title.to_string(),
            Field::Track => r.track?.to_string(),
            Field::Disc => r.disc?.to_string(),
            Field::Year => r.year?.to_string(),
            // Joined, because a row carries every concept asserted on this
            // axis and a line has one slot. `; ` is the separator taggers
            // write, so a library that has had no curation renders exactly its
            // tags.
            Field::Facet(f) => {
                let held = r.on(f);
                if held.is_empty() {
                    return None;
                }
                held.join("; ")
            }
            Field::Label => r.label?.to_string(),
            // Primary first, then whatever else it is — the order the tag
            // writes them in, so what shows is what the file says.
            Field::ReleaseType => r.release_types().join("; "),
            Field::ReleaseHeld => r.release_held.written().to_string(),
            // **A row nothing fills has no length** (#155). The library
            // knows the track is on the record and knows nothing about how
            // long it plays, because that is a property of a file and there is
            // no file. `0:00` reads as a twelve-second rip rather than as an
            // absence — and it was the *only* thing telling a missing track
            // apart, in the pane where the greying had not been applied.
            Field::Duration if !r.held => NO_DURATION.to_string(),
            Field::Duration => {
                let secs = r.duration.as_secs();
                format!("{}:{:02}", secs / 60, secs % 60)
            }
            Field::Bitrate => r.bitrate?.to_string(),
            Field::Bpm => r.bpm?.to_string(),
            Field::Cutoff => r.cutoff_hz?.to_string(),
            Field::Cliff => r.cliff_db?.to_string(),
            // Lowercase, so a filter reads as a person writes it — `verdict=suspect`,
            // not `verdict=Suspect`. `Debug` would give the variant's spelling and make
            // the comparison case-sensitive against a name nobody typed.
            Field::Verdict => match r.verdict? {
                crate::model::encoding::Verdict::Suspect => "suspect".into(),
                crate::model::encoding::Verdict::Unmeasured => "unmeasured".into(),
                crate::model::encoding::Verdict::Good => "good".into(),
            },
            Field::SampleRate => r.sample_rate?.to_string(),
            Field::Channels => r.channels?.to_string(),
            // Refused at parse time, so this is unreachable rather than blank.
            Field::Path | Field::FileName => return None,
        })
    }

    /// Whether a row can answer this at all.
    ///
    /// `path` and `file_name` are properties of one device's copy, and a row
    /// holds no location — the omission that stopped history being keyed by
    /// path, learned at the cost of a four-star rating on a file that still
    /// existed. A template asking for one is refused when it is parsed rather
    /// than rendering an empty space, because a silent blank is exactly the
    /// inference this project keeps turning into a declaration.
    const fn is_of_a_row(self) -> bool {
        !matches!(self, Field::Path | Field::FileName)
    }
}

/// How a field is sized. `{track:02}`, `{artist:20}`, `{duration:>8}`,
/// `{title:.30}`, `{title:10.30}`.
///
/// A minimum pads, a maximum truncates, and **the maximum always wins**: the
/// value is padded to `min` and then cut to `max`, which is foobar2000's
/// `$padcut` and the only rule that stays predictable when both are given.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Pad {
    align: Align,
    min: Option<usize>,
    /// Truncation is a plain cut, with no ellipsis. An ellipsis would be
    /// friendlier and would make the width arithmetic depend on whether the
    /// cut happened, which is worse in a status line that is already tight.
    max: Option<usize>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Align {
    /// Padded on the right, so the text is left-aligned.
    #[default]
    Left,
    /// Padded on the left with spaces.
    Right,
    /// Padded on the left with zeros — `{track:02}`, the reason this exists.
    Zero,
}

impl Pad {
    fn parse(spec: &str) -> Option<Self> {
        if spec.is_empty() {
            return Some(Pad::default());
        }
        let (align, rest) = match spec.strip_prefix('>') {
            Some(r) => (Align::Right, r),
            None => match spec.strip_prefix('0') {
                Some(r) => (Align::Zero, r),
                None => (Align::Left, spec),
            },
        };
        let (min_text, max_text) = match rest.split_once('.') {
            Some((a, b)) => (a, Some(b)),
            None => (rest, None),
        };
        let min = if min_text.is_empty() {
            None
        } else {
            Some(min_text.parse().ok()?)
        };
        let max = match max_text {
            Some(t) => Some(t.parse().ok()?),
            None => None,
        };
        // A spec that sizes nothing is a typo, not a rule — `{track:0}` and
        // `{title:.}` should say so rather than silently doing nothing.
        if min.is_none() && max.is_none() {
            return None;
        }
        Some(Pad { align, min, max })
    }

    fn apply(self, s: &str) -> String {
        let mut out = s.to_string();
        if let Some(min) = self.min {
            let len = out.chars().count();
            if len < min {
                let fill = min - len;
                out = match self.align {
                    Align::Left => format!("{out}{}", " ".repeat(fill)),
                    Align::Right => format!("{}{out}", " ".repeat(fill)),
                    Align::Zero => format!("{}{out}", "0".repeat(fill)),
                };
            }
        }
        if let Some(max) = self.max {
            // By characters, not bytes: cutting a multi-byte character in half
            // would produce something that is not a string.
            if out.chars().count() > max {
                out = out.chars().take(max).collect();
            }
        }
        out
    }
}

#[derive(Debug, Clone, PartialEq)]
enum Atom {
    Literal(String),
    Field {
        field: Field,
        pad: Pad,
    },
    /// What the library has heard about the row's recording — #327.
    Heard {
        heard: Heard,
        pad: Pad,
    },
    /// Emitted only if every field inside it has a value. This is what lets one
    /// template cope with tracks that are tagged differently, without a
    /// conditional in the caller.
    Group(Vec<Atom>),
}

/// **What the library has heard about a row, as a template can show it** — #327.
///
/// Not a [`Field`], because that vocabulary is shared with the filter and the tree's levels
/// and every name in it is a property of the row: the tree can group by it and `:add-view` asks
/// who authors it. A rating is neither. It lives in what the library has heard, keyed by the
/// recording, where the filter language reads `rating` through its own `HistoryField` — so a
/// template asks for it the same way, beside the row rather than of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Heard {
    /// The stars as a digit, `1`–`5`.
    Rating,
    /// The stars drawn out of five, `★★★☆☆`, so a column of them lines up.
    Stars,
}

impl Heard {
    const NAMES: &[&str] = &["rating", "stars"];

    fn parse(name: &str) -> Option<Self> {
        match name {
            "rating" => Some(Heard::Rating),
            "stars" => Some(Heard::Stars),
            _ => None,
        }
    }

    /// **Nothing for an unrated row**, so `[  {stars}]` leaves no gap behind it.
    fn value(self, about: About) -> Option<String> {
        let n = about.rating.filter(|n| (1..=5).contains(n))?;
        Some(match self {
            Heard::Rating => n.to_string(),
            Heard::Stars => {
                let n = usize::from(n);
                format!("{}{}", "★".repeat(n), "☆".repeat(5 - n))
            }
        })
    }
}

/// What a caller knows about a row beyond the row itself — #327.
///
/// The default knows nothing, which is what [`Template::render`] passes: a template naming
/// `{stars}` then renders as an unrated row does, rather than refusing.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct About {
    pub rating: Option<u8>,
}

impl About {
    /// The stars as `{stars}` draws them, for a list that is not drawn from a template.
    pub fn stars(self) -> Option<String> {
        Heard::Stars.value(self)
    }
}

/// Every name a template takes, sorted — the row's fields and what has been heard.
fn template_names() -> String {
    let mut names = Field::names();
    names.extend(Heard::NAMES);
    names.sort_unstable();
    names.join(", ")
}

#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum FormatError {
    #[error("unknown field {name:?} — try one of: {}", template_names())]
    UnknownField { name: String },
    #[error(
        "{name:?} is a property of this machine's copy, not of the track — a displayed row carries no location"
    )]
    NotOnARow { name: String },
    #[error("bad width {0:?} — expected a number, optionally prefixed with 0 or >")]
    BadPad(String),
    #[error("unclosed {0}")]
    Unclosed(&'static str),
    #[error("stray backslash before {0:?} — escapable characters are {{ }} [ ] and \\")]
    BadEscape(char),
    #[error("a backslash at the end of the template escapes nothing")]
    TrailingEscape,
    #[error("unexpected {0} — a literal one must be doubled")]
    Unexpected(char),
}

/// A parsed template. Cheap to render, so build one at config load and keep it.
#[derive(Debug, Clone, PartialEq)]
pub struct Template {
    atoms: Vec<Atom>,
}

impl Default for Template {
    /// What the status line showed before it was configurable.
    fn default() -> Self {
        Self::parse("{file_under} — {display_title}").expect("the default template must parse")
    }
}

impl Template {
    /// The transport panel's headline (#34).
    ///
    /// Richer than the status line's, because the panel has a whole line
    /// where the status line has whatever is left over — which is the reason
    /// the panel exists. Every optional part is bracketed, so a track with
    /// nothing but a filename still reads as one line rather than as dangling
    /// punctuation.
    pub fn transport_default() -> Self {
        Self::parse("{file_under} — {display_title}[  ·  {album}][  ·  {year}]")
            .expect("the transport template must parse")
    }

    pub fn parse(source: &str) -> Result<Self, FormatError> {
        let mut chars = source.chars().peekable();
        let atoms = parse_atoms(&mut chars, false)?;
        Ok(Template { atoms })
    }

    pub fn render(&self, row: &crate::model::rows::Listed<'_>) -> String {
        self.render_about(row, About::default())
    }

    /// The same, with what the library has heard about the row — #327.
    pub fn render_about(&self, row: &crate::model::rows::Listed<'_>, about: About) -> String {
        let mut out = String::new();
        render_atoms(&self.atoms, row, about, &mut out);
        out
    }
}

fn parse_atoms(
    chars: &mut std::iter::Peekable<std::str::Chars<'_>>,
    in_group: bool,
) -> Result<Vec<Atom>, FormatError> {
    let mut atoms = Vec::new();
    let mut literal = String::new();

    macro_rules! flush {
        () => {
            if !literal.is_empty() {
                atoms.push(Atom::Literal(std::mem::take(&mut literal)));
            }
        };
    }

    while let Some(c) = chars.next() {
        match c {
            // Backslash, not doubling. Doubling is what Rust's format strings
            // use and it cannot work here: `]]` is ambiguous between a literal
            // `]` and two nested groups closing together, and Rust only avoids
            // that by having nothing that nests.
            '\\' => match chars.next() {
                Some(c @ ('{' | '}' | '[' | ']' | '\\')) => literal.push(c),
                // Strict, because a stray backslash in a template is far more
                // likely a mistake than an intention, and this is checked at
                // config load where saying so costs nothing.
                Some(other) => return Err(FormatError::BadEscape(other)),
                None => return Err(FormatError::TrailingEscape),
            },
            '{' => {
                flush!();
                let mut name = String::new();
                loop {
                    match chars.next() {
                        Some('}') => break,
                        Some(c) => name.push(c),
                        None => return Err(FormatError::Unclosed("{")),
                    }
                }
                let (name, spec) = match name.split_once(':') {
                    Some((n, s)) => (n, s),
                    None => (name.as_str(), ""),
                };
                let pad = || Pad::parse(spec).ok_or_else(|| FormatError::BadPad(spec.into()));
                if let Some(heard) = Heard::parse(name.trim()) {
                    atoms.push(Atom::Heard { heard, pad: pad()? });
                    continue;
                }
                let field = Field::parse(name.trim())
                    .ok_or_else(|| FormatError::UnknownField { name: name.into() })?;
                // Refused here rather than rendered blank. A row holds no
                // location, so a template asking for one is a mistake worth
                // being told about at the moment it is written (#78).
                if !field.is_of_a_row() {
                    return Err(FormatError::NotOnARow {
                        name: name.trim().into(),
                    });
                }
                atoms.push(Atom::Field { field, pad: pad()? });
            }
            '[' => {
                flush!();
                atoms.push(Atom::Group(parse_atoms(chars, true)?));
            }
            ']' if in_group => {
                flush!();
                return Ok(atoms);
            }
            ']' => return Err(FormatError::Unexpected(']')),
            '}' => return Err(FormatError::Unexpected('}')),
            c => literal.push(c),
        }
    }
    if in_group {
        return Err(FormatError::Unclosed("["));
    }
    flush!();
    Ok(atoms)
}

/// Render into `out`, returning whether every field encountered had a value.
fn render_atoms(
    atoms: &[Atom],
    row: &crate::model::rows::Listed<'_>,
    about: About,
    out: &mut String,
) -> bool {
    let mut complete = true;
    for atom in atoms {
        match atom {
            Atom::Literal(text) => out.push_str(text),
            Atom::Field { field, pad } => match field.value(row) {
                Some(v) => {
                    let _ = write!(out, "{}", pad.apply(&v));
                }
                None => complete = false,
            },
            Atom::Heard { heard, pad } => match heard.value(about) {
                Some(v) => {
                    let _ = write!(out, "{}", pad.apply(&v));
                }
                None => complete = false,
            },
            Atom::Group(inner) => {
                // Rendered aside, so a group with a missing field leaves
                // nothing behind — including its literal text, which is the
                // whole point of grouping.
                let mut nested = String::new();
                if render_atoms(inner, row, about, &mut nested) {
                    out.push_str(&nested);
                }
            }
        }
    }
    complete
}

#[cfg(test)]
mod tests {

    /// **A column a row has no value for should not cost it a gap.**
    ///
    /// The tree's track line is `[{track:2}  ]{display_title}  {duration}`,
    /// and the brackets are the whole of this. A field with no value renders
    /// nothing but its separator is literal text and stays, so a single with
    /// no track number read two spaces further in than one with — two
    /// spellings of the same row, and visible the moment the leaf marker gave
    /// the eye a fixed point to measure from.
    #[test]
    fn a_grouped_column_takes_its_separator_with_it() {
        let ungrouped = Template::parse("{track:2}  {display_title}").expect("parses");
        let grouped = Template::parse("[{track:2}  ]{display_title}").expect("parses");

        let mut numbered = full();
        numbered.tracknumber = Some(20);
        numbered.title = Some("After Dark".into());
        let numbered = numbered.drawn();
        assert_eq!(ungrouped.render(&numbered.listed()), "20  After Dark");
        assert_eq!(
            grouped.render(&numbered.listed()),
            "20  After Dark",
            "grouping changed a row that has the field"
        );

        let mut single = full();
        single.tracknumber = None;
        single.title = Some("Trilogy Feat. Sabota".into());
        let single = single.drawn();
        assert_eq!(
            ungrouped.render(&single.listed()),
            "  Trilogy Feat. Sabota",
            "the separator outlived the field it separates"
        );
        assert_eq!(
            grouped.render(&single.listed()),
            "Trilogy Feat. Sabota",
            "the group left its literal behind"
        );
    }

    /// **A rating is drawn out of five, and an unrated row draws nothing** — #327.
    ///
    /// Out of five so a column of them lines up and three reads apart from four. Nothing for
    /// an unrated row, so `[  {stars}]` takes its separator with it — the default track line
    /// leans on that, or every unrated row would end in two stray spaces.
    #[test]
    fn a_rating_draws_as_stars_and_an_unrated_row_draws_none() {
        let line = Template::parse("{display_title}[  {stars}]").expect("parses");
        let digit = Template::parse("{rating}/5").expect("parses");
        let mut row = full();
        row.title = Some("Energy Flash".into());
        let row = row.drawn();
        let rated = |n| About { rating: Some(n) };

        assert_eq!(
            line.render_about(&row.listed(), rated(5)),
            "Energy Flash  ★★★★★"
        );
        assert_eq!(
            line.render_about(&row.listed(), rated(3)),
            "Energy Flash  ★★★☆☆"
        );
        assert_eq!(digit.render_about(&row.listed(), rated(4)), "4/5");
        assert_eq!(
            line.render_about(&row.listed(), About::default()),
            "Energy Flash",
            "an unrated row kept the separator"
        );
        // `render` knows nothing heard, so it draws a rated template as an unrated row does.
        assert_eq!(line.render(&row.listed()), "Energy Flash");
        // Out of range is no rating rather than six stars or a panic on `5 - n`.
        assert_eq!(line.render_about(&row.listed(), rated(6)), "Energy Flash");
    }

    /// **`stars` is a name a template takes, and the error says so** — #327.
    #[test]
    fn an_unknown_field_lists_what_has_been_heard_too() {
        let err = Template::parse("{starz}").expect_err("not a field");
        let said = err.to_string();
        assert!(
            said.contains("title"),
            "the row's fields are listed: {said}"
        );
        assert!(said.contains("stars") && said.contains("rating"), "{said}");
    }

    /// **Every field is classified, in one place** — #96.
    ///
    /// A field that arrives uncategorised would get an affordance nobody
    /// decided on, which is the failure this classification exists to
    /// prevent: `year >= 2015` translates to a fact perfectly well, and
    /// dragging a recording into it must not rewrite a release date.
    #[test]
    fn every_field_says_whether_a_person_authors_it() {
        use crate::query::format::Authorship;

        for name in Field::names() {
            let f = Field::parse(name).unwrap_or_else(|| panic!("{name} does not parse"));
            // The match is exhaustive, so this cannot fail — it is here so
            // that adding a variant without a category fails to compile and
            // adding one *with* the wrong category is at least visible.
            let _ = f.authorship();
        }

        // The three that carry the decision, spot-checked so a careless
        // re-categorisation shows up as a test rather than as an edit.
        assert_eq!(
            Field::parse("genre").unwrap().authorship(),
            Authorship::Authored,
            "a genre is a judgement somebody made"
        );
        assert_eq!(
            Field::Year.authorship(),
            Authorship::Correctable,
            "a year is read off the world and corrected deliberately, never dragged"
        );
        assert_eq!(
            Field::Duration.authorship(),
            Authorship::Observed,
            "nothing anybody asserts about a duration"
        );
    }

    use super::*;
    use crate::fixture::Tagged as Track;
    use std::path::PathBuf;
    use std::time::Duration;

    fn full() -> Track {
        Track {
            path: PathBuf::from("/m/Sierra Ferrell/Long Time Coming/01 The Sea.mp3"),
            artist: Some("Sierra Ferrell".into()),
            albumartist: Some("Sierra Ferrell".into()),
            album: Some("Long Time Coming".into()),
            title: Some("The Sea".into()),
            tracknumber: Some(1),
            discnumber: Some(1),
            date: Some(2021),
            genres: vec!["folk".into()],
            duration: Duration::from_secs(221),
            bitrate: Some(320),
            ..Default::default()
        }
    }

    fn render(source: &str, track: &Track) -> String {
        Template::parse(source)
            .unwrap()
            .render(&track.drawn().listed())
    }

    /// **An axis reaches completion and the error message for free** — #117.
    ///
    /// The names were a hand-written list beside the enum, so a new field
    /// meant remembering two places and the second one failed silently: an
    /// axis nobody listed is an axis nobody can be told about when they
    /// mistype it. Built from `facet::ALL` now, so the list cannot fall behind.
    #[test]
    fn every_axis_is_a_field_name() {
        let names = Field::names();
        for (key, _) in crate::model::facet::ALL {
            assert!(names.contains(key), "{key} is an axis and not a field name");
            assert!(
                Field::parse(key).is_some(),
                "{key} is a field name and does not parse"
            );
        }
        assert!(
            names.windows(2).all(|w| w[0] <= w[1]),
            "not sorted: {names:?}"
        );
        assert!(
            Field::parse("genrre").is_none(),
            "a typo resolved to an axis"
        );
    }

    /// A template renders any axis, joined, and disappears when nothing is
    /// asserted on it — the `[…]` group behaviour every optional field has.
    #[test]
    fn a_template_renders_any_axis() {
        use crate::model::facet;
        let mut drawn = full().drawn();
        drawn.concepts.insert(
            crate::model::id::Id::of_key(facet::FUNCTION),
            vec!["dance-floor".to_string()],
        );
        let show = |src: &str, d: &crate::model::rows::Drawn| {
            Template::parse(src).expect("parses").render(&d.listed())
        };
        assert_eq!(show("{genre}", &drawn), "folk");
        assert_eq!(show("{function}", &drawn), "dance-floor");
        assert_eq!(
            show("{title}[ — {function}]", &drawn),
            "The Sea — dance-floor"
        );

        // Nothing on the axis, so the group disappears rather than rendering
        // an empty dash.
        drawn
            .concepts
            .remove(&crate::model::id::Id::of_key(facet::FUNCTION));
        assert_eq!(show("{title}[ — {function}]", &drawn), "The Sea");
    }

    #[test]
    fn fields_and_literals() {
        assert_eq!(
            render("{artist} — {title}", &full()),
            "Sierra Ferrell — The Sea"
        );
        assert_eq!(render("{year} {genre}", &full()), "2021 folk");
        assert_eq!(render("plain text", &full()), "plain text");
    }

    /// `{track:02}` is the reason padding exists at all.
    /// **A row carries no location, so a template may not ask for one.**
    ///
    /// Refused when the template is parsed rather than rendering an empty
    /// space, because a blank field is an inference and this project keeps
    /// turning those into declarations. The two names still parse — they are
    /// real fields of a file — and it is asking a *row* for them that fails.
    #[test]
    fn a_template_cannot_ask_a_row_where_the_file_is() {
        for name in ["path", "filename"] {
            let err = Template::parse(&format!("{{{name}}}")).unwrap_err();
            assert!(
                matches!(err, FormatError::NotOnARow { .. }),
                "{name} was accepted, and would render nothing"
            );
            // Not confused with a typo: the message has to say which mistake
            // it is, or somebody will go looking for a misspelling.
            assert!(err.to_string().contains("carries no location"), "{err}");
        }
        assert!(matches!(
            Template::parse("{pahт}").unwrap_err(),
            FormatError::UnknownField { .. }
        ));
    }

    /// **The stand-in is not a name.** `album` falls back to a placeholder so
    /// a tree node always has a label, and a template must not show that
    /// placeholder as though the tags had said it — `[ — {album}]` is meant to
    /// disappear for a track that is on no album.
    #[test]
    fn a_track_on_no_album_renders_no_album() {
        let mut bare = full();
        bare.album = None;
        assert_eq!(render("{artist}[ — {album}]", &bare), "Sierra Ferrell");
    }

    #[test]
    fn padding() {
        assert_eq!(render("{track:02}", &full()), "01");
        assert_eq!(render(r"\[{duration:>7}\]", &full()), "[   3:41]");
        assert_eq!(render("{genre:8}|", &full()), "folk    |");
        // Already wide enough: a minimum is never a truncation.
        assert_eq!(render("{artist:3}", &full()), "Sierra Ferrell");
    }

    /// The status line is one line, so a long template is otherwise clipped by
    /// the terminal with no say in where. foobar2000 spells this `$padcut`.
    #[test]
    fn truncation() {
        assert_eq!(render("{artist:.6}", &full()), "Sierra");
        assert_eq!(render("{artist:.99}", &full()), "Sierra Ferrell");
        // Padded to the minimum, then cut to the maximum: `$padcut`.
        assert_eq!(render("{genre:.2}", &full()), "fo");
        assert_eq!(render("{genre:8.8}|", &full()), "folk    |");
        assert_eq!(render("{artist:8.8}|", &full()), "Sierra F|");
        // The maximum wins when the two disagree.
        assert_eq!(render("{artist:20.4}", &full()), "Sier");
        // Alignment still applies to the minimum.
        assert_eq!(render("{genre:>8.8}|", &full()), "    folk|");
    }

    /// Cutting by characters, not bytes — half a multi-byte character is not
    /// a string, and this library is full of them.
    #[test]
    fn truncation_is_character_safe() {
        let mut t = full();
        t.artist = Some("Christian Löffler".into());
        assert_eq!(render("{artist:.11}", &t), "Christian L");
        assert_eq!(render("{artist:.12}", &t), "Christian Lö");
        t.artist = Some("日本語のタイトル".into());
        assert_eq!(render("{artist:.3}", &t), "日本語");
    }

    /// A spec that sizes nothing is a typo, not a rule.
    #[test]
    fn an_empty_size_spec_is_rejected() {
        assert_eq!(
            Template::parse("{track:0}"),
            Err(FormatError::BadPad("0".into()))
        );
        assert_eq!(
            Template::parse("{title:.}"),
            Err(FormatError::BadPad(".".into()))
        );
        assert_eq!(
            Template::parse("{title:>}"),
            Err(FormatError::BadPad(">".into()))
        );
    }

    /// A group vanishes entirely — including its literal text — when a field
    /// inside it has no value. Without that, a missing album leaves a stray
    /// " — " behind, which is the whole reason for grouping.
    #[test]
    fn a_group_with_a_missing_field_leaves_nothing_behind() {
        let mut bare = full();
        bare.album = None;
        bare.date = None;

        assert_eq!(
            render("{artist}[ — {album}][ ({year})]", &full()),
            "Sierra Ferrell — Long Time Coming (2021)"
        );
        assert_eq!(
            render("{artist}[ — {album}][ ({year})]", &bare),
            "Sierra Ferrell",
            "the separators should have gone with the fields"
        );
    }

    /// A bare field outside a group leaves a hole rather than the whole line,
    /// so one missing tag does not blank the status line.
    #[test]
    fn a_missing_field_outside_a_group_is_simply_empty() {
        let mut bare = full();
        bare.album = None;
        assert_eq!(
            render("{artist}/{album}/{title}", &bare),
            "Sierra Ferrell//The Sea"
        );
    }

    /// The fields with a fallback never report missing, so a group built on
    /// them cannot vanish — which is what makes the default template safe.
    #[test]
    fn the_fallback_fields_always_have_a_value() {
        let empty = Track {
            path: PathBuf::from("/m/whatever.mp3"),
            ..Default::default()
        };
        assert_eq!(render("{display_title}", &empty), "whatever.mp3");
        assert!(!render("{file_under}", &empty).is_empty());
        assert_eq!(
            Template::default().render(&empty.drawn().listed()),
            format!("{} — whatever.mp3", empty.drawn().file_under)
        );
    }

    /// Backslash rather than doubling — see the note on `parse_atoms`.
    #[test]
    fn a_backslash_writes_a_literal_delimiter() {
        assert_eq!(render(r"\{{artist}\}", &full()), "{Sierra Ferrell}");
        assert_eq!(render(r"\[{title}\]", &full()), "[The Sea]");
        assert_eq!(render(r"a\\b", &full()), r"a\b");
        assert_eq!(Template::parse(r"\q"), Err(FormatError::BadEscape('q')));
        assert_eq!(Template::parse("x\\"), Err(FormatError::TrailingEscape));
    }

    #[test]
    fn bad_templates_are_rejected_with_something_useful() {
        assert_eq!(
            Template::parse("{nosuchfield}"),
            Err(FormatError::UnknownField {
                name: "nosuchfield".into()
            })
        );
        assert_eq!(Template::parse("{artist"), Err(FormatError::Unclosed("{")));
        assert_eq!(
            Template::parse("[{artist}"),
            Err(FormatError::Unclosed("["))
        );
        assert_eq!(Template::parse("a]b"), Err(FormatError::Unexpected(']')));
        assert_eq!(
            Template::parse("{track:x}"),
            Err(FormatError::BadPad("x".into()))
        );
        // The error names the field, so a typo in a config says which one.
        let msg = Template::parse("{titel}").unwrap_err().to_string();
        assert!(msg.contains("titel") && msg.contains("title"), "{msg}");
    }

    /// Nesting is not special-cased anywhere, so it has to be checked: an
    /// inner group that vanishes must not take the outer one with it.
    #[test]
    fn groups_nest() {
        let mut no_year = full();
        no_year.date = None;
        assert_eq!(
            render("[{album}[ ({year})]]", &no_year),
            "Long Time Coming",
            "a missing inner group should not empty the outer one"
        );
        no_year.album = None;
        assert_eq!(render("[{album}[ ({year})]]", &no_year), "");
    }
}
