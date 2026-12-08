//! Command-line interface.
//!
//! DESIGN §12: parse at the boundary. Every knob is turned into a typed value
//! here and passed down as `PlayerConfig`, so no module below reads the
//! environment or handles a raw string.

use std::path::PathBuf;

use clap::Parser;

use crate::audio::{PlayerConfig, resample::Quality};

/// **The resampler quality, as a command line spells it** — #213, §12.
///
/// A separate enum from `audio::resample::Quality` because this one carries
/// clap's `ValueEnum` derive, and that derive is a CLI concern: having it on the
/// audio type made `gmuse-engine` depend on clap to describe a sound. The two
/// have the same three arms and [`Resample::quality`] is the boundary between
/// them.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Default, clap::ValueEnum)]
pub enum Resample {
    /// Polynomial. Cheapest, with artefacts on some material.
    Fast,
    /// FFT. Transparent for fixed ratios, and the cheapest of the three.
    #[default]
    Balanced,
    /// Sinc. Same quality as `balanced` at ~16x the cost.
    High,
}

impl Resample {
    pub fn quality(self) -> Quality {
        match self {
            Resample::Fast => Quality::Fast,
            Resample::Balanced => Quality::Balanced,
            Resample::High => Quality::High,
        }
    }
}

/// gmuse — Gabriel's MUSical Experience.
///
/// A terminal music player and library manager.
#[derive(Debug, Parser)]
#[command(name = "gmuse", version, about, long_about = None)]
pub struct Cli {
    /// A library operation, instead of launching the player.
    ///
    /// **A subcommand rather than another flag**, and the difference is
    /// lifetime. `--rescan` and `--migrate-log` modify a launch; these do not
    /// launch anything. `library-api.md` §2 names five of them, and they share
    /// a shape — read a file or a spec, say what would happen, and do it only
    /// when told.
    #[command(subcommand)]
    pub command: Option<Command>,

    /// Output device, matched by substring against the device id.
    #[arg(short, long, env = "GMUSE_DEVICE")]
    pub device: Option<String>,

    /// Force the device sample rate, in Hz. Mainly for measuring the cost of
    /// sample-rate conversion; normally the device picks.
    #[arg(short, long, env = "GMUSE_RATE")]
    pub rate: Option<u32>,

    /// Resampler quality.
    #[arg(short = 'q', long, env = "GMUSE_RESAMPLE", default_value = "balanced")]
    pub resample: Resample,

    /// Start fresh: do not restore the last session, and do not save this one.
    #[arg(long)]
    pub no_resume: bool,

    /// Initial volume as a fader position: 1.0 is unity, 0.0 silence.
    #[arg(short = 'v', long, default_value_t = 1.0)]
    pub volume: f32,

    /// Shelf root to scan. Repeat for several. Remembered in the cache, so
    /// later runs need no argument.
    #[arg(
        short = 'L',
        long = "library",
        env = "GMUSE_LIBRARY",
        value_delimiter = ':'
    )]
    pub library: Vec<PathBuf>,

    /// Move ratings, playlists and event logs from the previous `data_dir`.
    ///
    /// Not automatic: gmuse cannot tell a moved `data_dir` from a first run,
    /// or from another machine's data not having synced yet, and copying from
    /// somewhere else on a guess is how you attach one library's ratings to
    /// another (#27).
    #[arg(long)]
    pub migrate_data: bool,

    /// Convert the path-keyed event log into the identity-keyed one, once.
    ///
    /// Scans the library so it can answer what each recorded path *was*, then
    /// writes the facts it could place and names the ones it could not. It
    /// reads the old log and never deletes it, so it can be run again after a
    /// scan that identifies more (#82).
    #[arg(long)]
    pub migrate_log: bool,

    /// Re-read every file, ignoring the mtime fast path.
    #[arg(long)]
    pub rescan: bool,

    /// Do not read or write the library cache.
    #[arg(long)]
    pub no_cache: bool,

    /// Where the library cache lives.
    #[arg(long, env = "GMUSE_CACHE")]
    pub cache: Option<PathBuf>,

    /// Where `:record` writes. Defaults to ~/Music/gmuse.
    #[arg(long, env = "GMUSE_RECORDINGS")]
    pub recordings: Option<PathBuf>,

    /// TOML config file. Defaults to $XDG_CONFIG_HOME/gmuse/config.toml.
    #[arg(long, env = "GMUSE_CONFIG")]
    pub config: Option<PathBuf>,

    /// Skip the config file entirely.
    #[arg(long)]
    pub no_config: bool,

    /// Log the session for auditing playback. With no path, writes to
    /// $XDG_STATE_HOME/gmuse/session.log.
    ///
    /// `Option<Option<_>>` is clap's idiom for a flag whose value is optional:
    /// absent is `None`, bare `--log` is `Some(None)`, and `--log <path>` is
    /// `Some(Some(path))`. An empty `default_missing_value` does not work —
    /// clap ignores it and then insists on a value.
    #[arg(long, num_args = 0..=1, env = "GMUSE_LOG")]
    pub log: Option<Option<PathBuf>>,

    /// Sort artists ignoring a leading "The"/"A"/"An".
    #[arg(long, default_value_t = true, action = clap::ArgAction::Set)]
    pub smart_artist_sort: bool,

    /// Drive the engine over the socket instead of opening a device — #219, #233.
    ///
    /// **The default, and a view rather than a player.** The TUI takes no audio
    /// device and no player lock; it asks the engine, renders what the `playback`
    /// and `queue` topics say, and leaves what is playing alone when it starts and
    /// when it exits. It starts an engine if none answers, which is §4.2's tmux
    /// model — so `gmuse` still just plays music, and now quitting it does not stop
    /// the music.
    ///
    /// `--attach=false` (or `--no-attach`) goes back to a player in this process:
    /// one device, one lock, playback that ends when the program does. Worth
    /// keeping for measuring the audio path, where a second process between the
    /// keypress and the callback is noise.
    ///
    /// **`GMUSE_ATTACH=0` works**, which needed saying in code. clap's `bool`
    /// parser accepts `true` and `false` and nothing else, so the first thing
    /// anyone writes in a shell profile is an error message — and it is an
    /// error message about the *flag*, which reads as the flag being broken
    /// rather than the value. `truthy` is the boundary doing its job (§12).
    #[arg(
        long,
        env = "GMUSE_ATTACH",
        num_args = 0..=1,
        default_missing_value = "true",
        default_value_t = true,
        value_parser = truthy,
    )]
    pub attach: bool,

    /// Keep playback in this process, which `--attach=false` also does.
    ///
    /// A spelling, not a second setting: `--no-attach` is what a person reaches
    /// for, and clap does not generate it for a flag that takes an optional value.
    #[arg(long, conflicts_with = "attach")]
    pub no_attach: bool,

    /// Start even if another gmuse is already running.
    ///
    /// The lock exists because two instances both open the audio device and
    /// both write `session.toml`. Nothing stops you wanting a second one
    /// anyway — a second machine's session over SSH, say — so the refusal is a
    /// default, not a rule.
    #[arg(long)]
    pub no_lock: bool,
}

/// The spellings a person actually writes for "yes" in an environment variable.
///
/// Deliberately not a general-purpose parser: it is one flag's value, it lists
/// what it accepts, and it names what it was given when it refuses.
fn truthy(text: &str) -> Result<bool, String> {
    match text.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" | "y" | "on" => Ok(true),
        "0" | "false" | "no" | "n" | "off" | "" => Ok(false),
        other => Err(format!(
            "{other:?} is not a yes or a no — try 1, true, yes, on, or their opposites"
        )),
    }
}

/// What gmuse can be asked to do instead of playing music.
#[derive(Debug, clap::Subcommand)]
pub enum Command {
    /// Operations on the library itself.
    #[command(subcommand)]
    Shelf(Shelf),
    /// Run the engine daemon — #214, §4.2.
    ///
    /// One instance per user, holding an exclusive lock beside its socket.
    Engine {
        /// Stay in the foreground rather than detaching.
        ///
        /// **The default today, and the flag exists so the invocation does not
        /// change when detaching lands.** A view auto-starting the engine
        /// (§4.2) wants it detached; a person debugging one wants the log on
        /// their terminal.
        #[arg(long)]
        foreground: bool,
        /// Render through the virtual clock instead of a device (§14, #210).
        ///
        /// What makes the engine startable in a test, in CI, and on a machine
        /// with no sound card.
        #[arg(long)]
        null_audio: bool,
        /// Answer the keyboard's play, next and previous keys — macOS only so far.
        ///
        /// On by default, and done by a second process the engine starts beside
        /// itself (`gmuse media-keys`), so none of it is in the audio path.
        /// `--media-keys=false` or `GMUSE_MEDIA_KEYS=0` leaves the keys to
        /// whatever else wants them. Never started with `--null-audio`: an engine
        /// nobody can hear has no business claiming the system's now-playing.
        #[arg(
            long,
            env = "GMUSE_MEDIA_KEYS",
            num_args = 0..=1,
            default_missing_value = "true",
            default_value_t = true,
            value_parser = truthy,
        )]
        media_keys: bool,
        /// Come back where it was: the last track loaded, at its position, paused.
        ///
        /// On by default, so the play key has something to play on an engine that
        /// has just started and no view is needed to hand it a track. `--resume=false`,
        /// `GMUSE_RESUME=0` or the global `--no-resume` start with nothing loaded and
        /// leave the saved place alone.
        ///
        /// **Off with `--null-audio` unless asked for**: an engine nobody can hear is
        /// a test's or a script's, and it should neither take up where you stopped
        /// listening nor overwrite it with where it stopped.
        #[arg(
            long,
            env = "GMUSE_RESUME",
            num_args = 0..=1,
            default_missing_value = "true",
            value_parser = truthy,
        )]
        resume: Option<bool>,
        /// Drive a Midi Fighter Twister, if one is plugged in (`docs/design/midi.md`).
        ///
        /// On by default: plugged in, it is set up for DJ mode with no configuration, and
        /// found again when it comes back. `--midi=false` or `GMUSE_MIDI=0` leaves it alone.
        ///
        /// **Off with `--null-audio` unless asked for**, as `--resume` is: the test suite
        /// starts dozens of engines nobody can hear, and none of them should take the
        /// controller from the one that is playing.
        #[arg(
            long,
            env = "GMUSE_MIDI",
            num_args = 0..=1,
            default_missing_value = "true",
            value_parser = truthy,
        )]
        midi: Option<bool>,
    },
    /// Answer the media keys for the running engine — macOS only so far.
    ///
    /// **The engine starts this itself**; it is a command so that it can, and so
    /// it can be run by hand to see what it says. It is a client like `ctl`: it
    /// subscribes to `playback`, tells the system what is playing, and sends the
    /// engine a request when a key is pressed. It exits when the engine does.
    MediaKeys,
    /// Send one command to the running engine and print the reply — §4.2.
    ///
    /// **This is what `--remote` became.** The same job with a protocol behind
    /// it, rather than a second ad-hoc IPC over the same socket-shaped problem.
    Ctl {
        /// The command, in the `:` line's language: `gmuse ctl seek +10`.
        ///
        /// Taken as words and joined, so a shell does not have to be fought
        /// over quoting for the common case.
        ///
        /// **Flags go before it**: `gmuse ctl --json seek +10`. Everything
        /// after the command is part of the command, because `seek -5` and
        /// `vol -10` have to reach the parser intact — and a rule that let
        /// `--json` through would have to guess which leading-dash words are
        /// arguments, which is exactly the guess that makes a CLI surprising.
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        words: Vec<String>,
        /// Print the engine's reply as NDJSON rather than for a person.
        ///
        /// Must come **before** the command: `gmuse ctl --json pause`.
        #[arg(long)]
        json: bool,
    },
    /// Subscribe and print events as NDJSON — §4.2, §13.3.
    Events {
        /// Which topics. Every topic when not given.
        #[arg(long, value_delimiter = ',')]
        topics: Vec<String>,
        /// Stop after this many events. Runs until interrupted when not given.
        #[arg(long)]
        count: Option<usize>,
    },
}

#[derive(Debug, clap::Subcommand)]
pub enum Shelf {
    /// Apply a file of proposed facts.
    ///
    /// **A dry run unless given `--write`.** The genre pipeline already
    /// learned this one: a pass that writes by default is a pass nobody reads
    /// the output of first, and these files are produced by tools that are
    /// wrong often enough to be worth reviewing.
    Apply {
        /// The `.jsonl` file to read.
        file: PathBuf,
        /// Append the facts. Without this, nothing is written.
        #[arg(long)]
        write: bool,
    },
    /// Hand a tool the work list: an id and a locator per row.
    ///
    /// The other half of the contract `apply` completes. A tool opens the
    /// **locator** and proposes against the **id**, so it never computes an
    /// identity and never keys anything by a path.
    Query {
        /// Only recordings resting on their bytes — the ones no authority has
        /// named, and the only ones an identification pass should spend a rate
        /// limit on.
        #[arg(long)]
        unidentified: bool,
        /// **One row per copy rather than per recording** — #183.
        ///
        /// The default hands over the copy this device would open, which is
        /// right for a pass about the *performance*: an identification or a
        /// credit is true of the recording however many files hold it.
        ///
        /// A pass about the **bytes** wants this instead. `EncodingMeasured`
        /// is keyed by encoding, so a library holding one recording as both a
        /// FLAC and an MP3 — the shape #159 supports — could otherwise only
        /// ever measure whichever one `open` happened to pick, and the two
        /// answer different questions: a FLAC's cutoff says whether it is
        /// really lossless or a transcode in a lossless container, an MP3's
        /// says whether it delivers what its bitrate declares.
        #[arg(long)]
        every_copy: bool,
        /// **Narrow the list the way `:filter` narrows the browser** — #186.
        ///
        /// The same filter language, through the same parser, so a spec the
        /// `:` line accepts this accepts. The re-buy list #87 asks for is
        /// `--filter 'cutoff<17000 & cliff>2500' --every-copy`: a cutoff
        /// alone is not evidence, because a quiet track stops early without an
        /// encoder having stopped it — measured, that difference is 38 rows
        /// against 7.
        ///
        /// Asked of the copy each row names, which is why it pairs with
        /// `--every-copy`: the measurements are keyed by encoding, and a
        /// filter over one copy per recording is asking about whichever file
        /// `open` picked.
        #[arg(long, value_name = "EXPR")]
        filter: Option<String>,
        /// **Only what a view holds, the way `:view` composes one** — #447.
        ///
        /// `in="Dance"` is a collection, `saved="dance"` a saved view, and
        /// they stack as they do in the browser: `in="Dance" -in="General"`.
        /// Collections are how the library is navigated, and a filter field
        /// cannot name one. A collection that does not exist is an error
        /// rather than an empty list. Pairs with `--filter`, which narrows
        /// what the view holds.
        #[arg(long, value_name = "STACK")]
        view: Option<String>,
    },
    /// **Catalogue this audio — the declaration a scan no longer makes** (#62).
    ///
    /// `library-api.md` §2: a file appearing in a watched root is noticed, not
    /// catalogued. This is how it becomes part of the library, and it is a
    /// person saying so rather than a walk inferring it.
    ///
    /// **A dry run unless given `--write`**, like `apply`, and for the same
    /// reason: this one reads tags, and what it reads becomes claims in the
    /// log.
    ///
    /// With no paths it imports everything the last scan reported as unknown,
    /// which is the common case — "yes, those, I meant those".
    Import {
        /// **The collection this music is being brought in as** — #94.
        ///
        /// A declaration, said at the moment the declaring happens. Bringing
        /// music in and saying what it is *for* are one act, and splitting
        /// them means every import is followed by a second pass that has to
        /// re-derive from the folder what the person already knew — which is
        /// the inference #90 and #94 took away.
        ///
        /// The same shape a package manager gives a dependency group: you say
        /// which section you are installing into, once, rather than sorting it
        /// out afterwards.
        ///
        /// Optional, because a collection is a judgement and not every import
        /// carries one.
        #[arg(long, value_name = "NAME")]
        into: Option<String>,
        /// Files or folders to catalogue. Empty means whatever the library
        /// roots hold that is not known yet.
        paths: Vec<PathBuf>,
        /// **Take files no authority names** — #160, and the escape hatch the
        /// gate needs to be honest.
        ///
        /// Without this, a file carrying no MusicBrainz id is refused rather
        /// than catalogued on its own bytes. `library-api.md` §7 states that
        /// rule; the code did the opposite of it until this existed, and 479
        /// recordings arrived resting on their bytes in a single import
        /// because nothing ever asked.
        ///
        /// **The hatch is not a formality.** A white label, a live rip, a
        /// friend's record — MusicBrainz has never heard of any of them and
        /// they belong here. What changes is that taking one is something you
        /// say, and the refusal above it names what a lookup would need.
        #[arg(long)]
        unidentified: bool,
        /// Append the facts. Without this, nothing is written.
        #[arg(long)]
        write: bool,
    },
    /// **Say where every file belongs, and what stands in the way** — #132.
    ///
    /// One readable tree, rendered from the library rather than from the tags:
    /// `{file_under}/{album}/{disc-}{track} {title}.{ext}`. Structural facts
    /// only — never genre, era or catalog, because those are views.
    ///
    /// **A dry run unless given `--write`.** A path that is illegal, too long,
    /// or wanted by two copies goes to the list rather than being mangled, and
    /// the file stays where it is. That is safe because the path is not the
    /// binding — identity is the audio.
    Render {
        /// Actually move the files. Without this, nothing is touched.
        #[arg(long)]
        write: bool,
    },
    /// Propose filing whatever is in no collection, by the folder it sits in.
    ///
    /// **A proposal, printed, and never applied.** The folder is evidence a
    /// person left, and reading it once is the whole of what it is for: a
    /// scan that filed by folder would make the filesystem authoritative
    /// again, which is exactly what #90 and #94 took away.
    ///
    /// Review it, then `gmuse shelf apply --write`.
    Unfiled,
    /// **Albums the library holds more than once** — #156.
    ///
    /// A group's id is a function of what the tags said, so learning an
    /// album's MusicBrainz id changes its identity and `import` mints a second
    /// album beside the first. Nothing else in this tool prints a group id, so
    /// without this the merge that repairs it cannot be written by hand.
    ///
    /// **Reported, never decided.** Two albums sharing a name are not always
    /// one record: `AC/DC — High Voltage` is the 1975 Australian and the 1976
    /// international, and they are correctly two. So this prints what it found
    /// and how many files sit on each, and a person says which is the winner.
    Duplicates,
    /// **Recordings this device holds more than one file of.**
    ///
    /// One performance, several encodings: a FLAC bought over an MP3 already
    /// held, a re-download, a friend's rip. That is a supported shape — one
    /// recording with two encodings is what `replace` settled on, and history
    /// hangs off the recording so it crosses whichever copy is kept — but
    /// nothing could list them.
    ///
    /// The gap that hid: `query` hands out **one locator per recording**, so
    /// the second copy is not on any work list. `audit duplicates` asks the
    /// neighbouring question — which *recordings* are the same music — and is
    /// structurally unable to see two copies of one recording, because it only
    /// ever sees the one locator. `verify` checks each file against its own
    /// hash and says nothing about siblings.
    ///
    /// So this is the one thing that answers "what do I hold twice", and the
    /// answer is a question for a person: which to keep, or whether to keep
    /// both, is not decidable from bitrate alone — a second copy can carry the
    /// better tags, as the `Early James` pair did.
    Copies,
    /// **Positions on a disc that more than one recording claims** — #168.
    ///
    /// A slot is a place on a medium and exactly one thing can be in it. But
    /// `Id::<Track>::of_track` mints a slot from **medium and recording**, not
    /// medium and position, and that is deliberate: keyed by position,
    /// correcting a tracklist re-mints every row that shifted and strands
    /// whatever hung off the old ones. Its own doc names the cost it accepted
    /// — the album that plays one recording twice, which folds to one slot.
    ///
    /// It did not anticipate the other direction. **Two recordings claiming one
    /// position** mint two slots, and nothing notices. That is what cataloguing
    /// 487 MusicBrainz tracklists produced here: 202 positions across 77 media,
    /// each a place where the library already believed something and the
    /// tracklist said otherwise.
    ///
    /// It is almost always a misidentification, and the shape is legible. Our
    /// `Adele/21/11 Someone Like You.mp3` runs 295.4s; MusicBrainz's live
    /// Royal Albert Hall recording runs 294.0s and the studio one 285.0s, so
    /// an identification matching on length took the live one by 1.4 seconds.
    /// The tracklist then placed the studio recording in the same slot, and
    /// the row nobody can play is the one that is right.
    ///
    /// **Reported, never decided.** A disc really can play one recording twice
    /// and a compilation really can carry two versions, so what to do is a
    /// person's call. What this gives them is the position, both claimants,
    /// and which of them this device can actually open.
    Slots {
        /// **Hand a tool the copies to listen to** — #169's neighbour.
        ///
        /// A contested position is exactly the case a name cannot settle:
        /// both claimants are called the same thing, both are on the same
        /// record, and the only difference is which audio is in the seat.
        /// Measured on the first run over this library, duration alone left
        /// 36 of 80 undecidable and a fingerprint settled 36 of them.
        ///
        /// Emits the same rows `query` does, narrowed to the copies sitting
        /// at a contested position, so `identify fingerprint` reads it with
        /// no new vocabulary.
        #[arg(long)]
        work: bool,
    },
    /// **Does every file still hash to what the log says it is?**
    ///
    /// Identity here is the audio, so the library's whole account of itself
    /// rests on one claim per copy: these bytes produce this `AudioId`. Nothing
    /// checked it. A file replaced in place, a re-encode written over its
    /// original, a copy that came back wrong off a backup — all of them leave
    /// the log describing bytes that are no longer there, and every id derived
    /// from those bytes silently names the wrong thing.
    ///
    /// **Reads only, and reads everything.** About twenty seconds for seven
    /// thousand files, because each one is decoded far enough to hash. That is
    /// cheap for the question, which is whether anything the library says is
    /// still true.
    ///
    /// A file on disk that no holding names is not reported here — that is
    /// `import`'s offer, and a different question.
    Verify,
    /// **Artists the library holds more than once** — `merge.rs`, and the
    /// split `of_artist` documents as the price of its name fallback.
    ///
    /// An artist is minted from its MusicBrainz id where the tags carry one
    /// and from its name otherwise, so one artist arriving both ways mints
    /// two. Of 1015 named artists here, **82 names are held by more than one
    /// id** — and almost none of it shows: `line_of` dedupes by rendered
    /// name, so two ids that both say `Daft Punk` draw as one. Only where the
    /// casing also differs does the split reach a folder.
    ///
    /// **Reported with a direction, because here there is a rule.** Unlike a
    /// duplicate album, the winner is not a judgement call: the
    /// MusicBrainz-derived id is the higher rung. The line is still printed
    /// for a person to read, and a pair where *both* ids came from
    /// MusicBrainz gets no line at all — two MusicBrainz artists sharing a
    /// name is evidence for two.
    Artists,
    /// **Bring a retired copy back** — `storage-layout.md` §6.
    ///
    /// The other half of `remove`, and `Fact::EncodingRestored` has existed
    /// since it was written: *"a step you cannot take back is one nobody
    /// takes, and §6's whole design is that retiring is reversible and purging
    /// is not."* Nothing could emit it, so the reversibility was a promise the
    /// vocabulary made and the command line could not keep.
    ///
    /// **The bytes move first, then this.** A retirement puts them under
    /// `.departed` keeping the path they had, so a restore is a move back —
    /// and this lifts the tombstone off what is now there. Naming a file the
    /// library never retired is reported, not guessed at.
    Restore {
        /// Files or folders to bring back
        paths: Vec<PathBuf>,
        /// Lift the tombstones. Without this, nothing happens
        #[arg(long)]
        write: bool,
    },
    /// **Retire these copies** — `storage-layout.md` §6, #159.
    ///
    /// How a file leaves, and it is two steps because the first is reversible
    /// and the second is not: this writes a tombstone and moves the bytes to
    /// `.departed/`, keeping the path they had beneath it. **Nothing is
    /// deleted.** A purge is a separate operation and does not exist.
    ///
    /// The recording stays, and so does everything said about it — a row the
    /// library holds no copy of is ordinary, and a track you do not own is a
    /// row on purpose (#155). What stops is the library claiming a *copy* it
    /// has retired.
    ///
    /// **A file already under `.departed` is accepted**, because that is the
    /// album somebody retired by hand before this existed, and the tombstone
    /// is the only thing it is missing.
    //
    // **Its description sat above `Restore`**, so `shelf restore --help` said "Retire these
    // copies" and `remove` said nothing — help naming the opposite of what a command does.
    Remove {
        /// Files or folders to retire.
        paths: Vec<PathBuf>,
        /// Write the tombstones and move the bytes. Without this, nothing
        /// happens.
        #[arg(long)]
        write: bool,
    },
    /// **Reconcile what this device holds with what is on disk** — #196.
    ///
    /// `library-api.md`: _a scan reconciles holdings and reads no tags._ It
    /// catalogues nothing and identifies nothing — it says where the bytes the
    /// library already knows about currently sit, and names the files it found
    /// that the library has never been told about.
    ///
    /// **This is the door the filesystem gets**, and reads stop walking
    /// because it exists (#195). A file that moved is the same encoding at a
    /// new locator — identity is the audio, so a move needs no operation and
    /// cannot lose anything — and this is what carries that into the log.
    ///
    /// It cannot find new music. Every file under the root is there because
    /// `import` put it there and `render` placed it, so a scan finds **drift**
    /// rather than news: something moved, went missing, or was replaced from
    /// outside. That is the 2026-09-10 Decision Log entry, and it is why this
    /// is a repair rather than an ingestion.
    ///
    /// **A dry run unless given `--write`.**
    Scan {
        /// Append the holdings it found. Without this, nothing is written.
        #[arg(long)]
        write: bool,
    },
    /// **Drop the holdings assertions nothing reads any more** — #201.
    ///
    /// A `HoldingsAsserted` carries the **whole map** of what a device holds,
    /// and one is written every time anything moves — an import, a render, a
    /// retire, a rescan. Only the newest per device says anything: holdings
    /// are last-writer-wins, so every earlier snapshot is superseded outright.
    ///
    /// Measured on this library, 62 of them are **54 MB — 42% of a 128 MB
    /// log** — against 35,468 `ConceptAsserted` at 10 MB. The largest thing in
    /// the log is the one part of it nothing keys off.
    ///
    /// **This is the only event type that may be dropped**, and the asymmetry
    /// is the whole of why: a superseded assertion carries nothing the later
    /// one does not, where a superseded play still carries a listen and a
    /// superseded rating still carries what somebody once thought.
    ///
    /// Safe whenever: folding a compacted log gives exactly what folding the
    /// original gives, and a compacted record arriving back from a stale
    /// replica is simply superseded again. **A dry run unless given
    /// `--write`**, like every other command here that changes something.
    Compact {
        /// Rewrite the logs. Without this, nothing is touched.
        #[arg(long)]
        write: bool,
    },
    /// **Artists whose name is in doubt** — #154.
    ///
    /// Two shapes, and they are the two ends of one guard. An artist with a
    /// right id and **no name** is what #145 leaves behind when it withholds a
    /// joined credit — correct, and it makes the artist unreachable in a
    /// browse. An artist named **more than one thing** is where that guard did
    /// not fire: `ArtistNamed` is last-writer-wins, so the last file folded
    /// owns the label, and a joined credit that slipped through renames the
    /// artist it merely starts with.
    ///
    /// Nothing else prints an artist id, so without this neither is fixable by
    /// hand.
    Names,
    /// **Remove the files the operating system left in the library** — #239.
    ///
    /// A thumbnail cache, a folder's window position, a resource fork. Each was
    /// written without being asked for, means nothing to anything but the file
    /// browser that wrote it, and is remade the moment that browser looks again.
    ///
    /// **The one thing in a library that is removed rather than reported.** This
    /// project's standing rule is that a measurement marks a file and never moves it
    /// — a low-bitrate rip is recorded and queried, never quarantined, because what
    /// looks redundant depends on what the library is *for*. Nothing here depends on
    /// that: `Thumbs.db` is not a copy of anything and answers no question.
    ///
    /// A move within the library already drops them (`shelf render --write`). This is
    /// for the ones sitting in folders nothing is moving.
    ///
    /// **A dry run unless given `--write`**, like every other writing operation.
    Tidy {
        /// Remove what it found. Without this, nothing is deleted.
        #[arg(long)]
        write: bool,
    },
    /// **What the tree would draw** — the levels, without a terminal (#182).
    ///
    /// `:view levels genre@1,album` reshapes the browser, and until now that
    /// sentence could only be said *to* the TUI and only be answered *by*
    /// looking at it. So the one thing a level does — decide which rows fall
    /// under which heading — had no reading outside the thing being read.
    ///
    /// Read-only, and it groups exactly what the browser groups: same
    /// `Tree::grouped`, same member set, same smart artist sort the UI starts
    /// with. A disagreement between this and the pane is a bug in one of them
    /// rather than a difference in how they were asked.
    Tree {
        /// `outer,inner` — the two fields to group by, as `:view levels`
        /// takes them. Empty is the default pair, `file_under,album`.
        ///
        /// A level may name a depth: `genre@1` is the broadest ancestor,
        /// `genre@2` the one under it (#79).
        #[arg(long, value_name = "SPEC", default_value = "")]
        levels: String,
        /// Print each album's tracks too, not just the two headings.
        #[arg(long)]
        tracks: bool,
    },
}

impl Cli {
    /// Where to write the session log, if at all.
    pub fn log_path(&self) -> Option<PathBuf> {
        self.log
            .clone()
            .map(|p| p.unwrap_or_else(crate::audit::default_path))
    }

    /// `--library` roots, with `~` expanded.
    ///
    /// A shell expands `~` before gmuse sees it, but an env var does not —
    /// `GMUSE_LIBRARY=~/Music` and a quoted `-L '~/Music'` both arrive
    /// literally, and a literal `~/Music` silently walks nothing.
    pub fn library_roots(&self) -> Vec<PathBuf> {
        self.library
            .iter()
            .map(|p| crate::config::expand_tilde(p))
            .collect()
    }

    /// **Whether playback belongs to this process** — #233.
    ///
    /// One answer from two spellings, resolved at the boundary so nothing below
    /// reads either flag.
    pub fn attached(&self) -> bool {
        self.attach && !self.no_attach
    }

    pub fn player_config(&self) -> PlayerConfig {
        PlayerConfig {
            device: self.device.clone(),
            rate: self.rate,
            resample: self.resample.quality(),
            volume: self.volume,
            // **A setting, not a flag** — #318. `config.toml` speaks for it, and
            // the view hands it on to whichever player it ends up with.
            on_device_gone: Default::default(),
            // **A directory of their own, beside the library and not in it** — #412. A
            // recording is something you made, not something acquired, and importing it is a
            // decision for later rather than a side effect of pressing record.
            recordings: self.recordings.clone().or_else(|| {
                std::env::var_os("HOME").map(|h| PathBuf::from(h).join("Music").join("gmuse"))
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Cli {
        let mut full = vec!["gmuse"];
        full.extend_from_slice(args);
        Cli::try_parse_from(full).unwrap_or_else(|e| panic!("{args:?}: {e}"))
    }

    /// **Every filter `shelf query --help` shows is one the parser takes** — #314. The help
    /// advertised `cutoff<17000 and cliff>2500` for the re-buy list, and the language conjoins
    /// with `&`: the command failed on stderr, and piped into `grep -c` it read as 0 rows — an
    /// absence asserted by an empty set. So each `--filter '…'` in the rendered help goes
    /// through `Expr::parse`, the parser `--filter` uses; the instrument is that one is found.
    #[test]
    fn every_filter_the_help_shows_parses() {
        use clap::CommandFactory;
        let mut cli = Cli::command();
        let help = cli
            .find_subcommand_mut("shelf")
            .and_then(|shelf| shelf.find_subcommand_mut("query"))
            .expect("the instrument: no `shelf query`")
            .render_long_help()
            .to_string();
        let examples: Vec<&str> = help
            .split("--filter '")
            .skip(1)
            .filter_map(|rest| rest.split('\'').next())
            .collect();
        assert!(
            !examples.is_empty(),
            "the instrument: no `--filter '…'` in the help:\n{help}"
        );
        for example in examples {
            assert!(
                crate::query::filter::Expr::parse(example).is_ok(),
                "the help shows a filter the parser rejects: {example:?}"
            );
        }
    }

    /// **`shelf remove` and `shelf restore` each describe themselves** — their descriptions were
    /// one block above `restore`, so its help said "Retire these copies" and `remove` had none.
    #[test]
    fn remove_and_restore_say_what_they_do() {
        use clap::CommandFactory;
        let mut cli = Cli::command();
        let mut help = |sub: &str| {
            cli.find_subcommand_mut("shelf")
                .and_then(|shelf| shelf.find_subcommand_mut(sub))
                .unwrap_or_else(|| panic!("the instrument: no `shelf {sub}`"))
                .render_long_help()
                .to_string()
        };
        let (remove, restore) = (help("remove"), help("restore"));
        assert!(
            remove.contains("Retire these copies"),
            "remove's help:\n{remove}"
        );
        assert!(
            restore.contains("Bring a retired copy back"),
            "restore's help:\n{restore}"
        );
        assert!(
            !restore.contains("Retire these copies"),
            "restore says it retires"
        );
    }

    /// **`GMUSE_ATTACH=1` is what a person writes, so it has to work** — #219.
    ///
    /// clap's `bool` value parser takes `true`/`false` only, and the failure it
    /// produces names the flag rather than the value: "invalid value '1' for
    /// '--attach'" reads as the flag being broken. Found by running it.
    #[test]
    fn attach_takes_the_spellings_of_yes_that_people_write() {
        assert!(parse(&[]).attached(), "attached by default, since #233");
        assert!(parse(&["--attach"]).attached(), "the bare flag");
        for yes in ["1", "true", "yes", "on", "TRUE"] {
            assert!(
                parse(&["--attach", yes]).attached(),
                "{yes:?} should mean attached"
            );
        }
        for no in ["0", "false", "no", "off"] {
            assert!(
                !parse(&["--attach", no]).attached(),
                "{no:?} should mean local"
            );
        }
        assert!(
            Cli::try_parse_from(["gmuse", "--attach", "maybe"]).is_err(),
            "and it refuses what it cannot read rather than guessing"
        );
    }

    /// **`--no-attach` is the spelling a person reaches for** — #233.
    ///
    /// clap does not generate one for a flag with an optional value, so it is its
    /// own argument and `Cli::attached` is the one place the two are resolved.
    /// Without that, something below would read whichever flag its author
    /// remembered.
    #[test]
    fn no_attach_is_the_way_back_to_a_player_in_this_process() {
        assert!(!parse(&["--no-attach"]).attached());
        assert!(!parse(&["--attach=false"]).attached());
        assert!(
            Cli::try_parse_from(["gmuse", "--attach", "--no-attach"]).is_err(),
            "asking for both is a contradiction, not a precedence puzzle"
        );
    }

    /// `--log` shipped broken because nothing here was tested: clap rejected
    /// the bare flag at runtime, which no compile or unit test could see.
    /// **`import` is a dry run unless told otherwise** — #62, and the same
    /// rule `apply` follows: this one reads tags, and what it reads becomes
    /// claims in the log.
    #[test]
    fn import_writes_nothing_unless_asked() {
        let bare = parse(&["shelf", "import", "/m/a.flac"]);
        let Some(Command::Shelf(Shelf::Import { paths, write, .. })) = bare.command else {
            panic!("not an import: {:?}", bare.command)
        };
        assert_eq!(paths, vec![PathBuf::from("/m/a.flac")]);
        assert!(!write, "a bare import would have written");

        let asked = parse(&["shelf", "import", "--write", "/m/a.flac", "/m/b.flac"]);
        let Some(Command::Shelf(Shelf::Import { paths, write, .. })) = asked.command else {
            panic!("not an import")
        };
        assert_eq!(paths.len(), 2);
        assert!(write);

        // **No paths is the common case**: import whatever the scan said it
        // did not recognise, which is the answer to the offer it made.
        let all = parse(&["shelf", "import"]);
        let Some(Command::Shelf(Shelf::Import { paths, .. })) = all.command else {
            panic!("not an import")
        };
        assert!(paths.is_empty());
    }

    /// A shell expands `~`, but an env var does not — `GMUSE_LIBRARY=~/Music`
    /// arrives literally, and a literal `~/Music` silently walks nothing.
    #[test]
    fn library_roots_expand_a_tilde() {
        let cli = Cli::parse_from(["gmuse", "-L", "~/Music", "-L", "/abs/path"]);
        let home = std::env::var("HOME").expect("HOME");
        assert_eq!(
            cli.library_roots(),
            vec![
                PathBuf::from(&home).join("Music"),
                PathBuf::from("/abs/path")
            ]
        );
    }

    #[test]
    fn log_takes_an_optional_path() {
        assert_eq!(parse(&[]).log_path(), None, "absent means no logging");

        let bare = parse(&["--log"]).log_path().expect("bare --log should log");
        assert!(
            bare.ends_with("gmuse/session.log"),
            "bare --log should use the default place, got {bare:?}"
        );

        assert_eq!(
            parse(&["--log", "/tmp/x.log"]).log_path(),
            Some(PathBuf::from("/tmp/x.log"))
        );
    }

    #[test]
    fn every_flag_parses() {
        let cli = parse(&[
            "--device",
            "built-in",
            "--rate",
            "48000",
            "--resample",
            "high",
            "--volume",
            "0.5",
            "--library",
            "/m",
            "--rescan",
            "--no-cache",
            "--no-config",
            "--no-lock",
            "--log",
            "/tmp/l.log",
        ]);
        assert_eq!(cli.device.as_deref(), Some("built-in"));
        assert_eq!(cli.rate, Some(48_000));
        assert_eq!(cli.volume, 0.5);
        assert!(cli.rescan && cli.no_cache && cli.no_config && cli.no_lock);
    }

    /// clap's own consistency check: duplicate short flags, bad defaults and
    /// the like are a panic at runtime otherwise.
    #[test]
    fn the_command_is_well_formed() {
        use clap::CommandFactory;
        Cli::command().debug_assert();
    }
}
