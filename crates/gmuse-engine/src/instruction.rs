//! **What the control thread can be asked to do** — #213, I9, §12.
//!
//! ## Why this exists, which is the one thing the crate split was not supposed to
//! prove
//!
//! §4.3 calls the split "mostly mechanical". It was not, and this is where it
//! stopped being: the control thread matched on `cmd::Command`, the TUI's
//! vocabulary — sixty-three variants including `Up`, `Fold` and `PaneNext`, of
//! which it acted on ten and silently ignored the rest. A crate cannot depend on
//! the crate that depends on it, so drawing the line forced the question rather
//! than letting it stand.
//!
//! ## And it dissolves a bug rather than guarding against one
//!
//! Those two lists had drifted in both directions: `vol`, `rate`, `prev`, `set` and
//! `toggle` were admitted by the old socket's `is_remotable` and dropped by `apply` — each
//! answering `{"accepted": true}` and doing nothing — while `play` was handled and
//! refused at the gate, so unreachable. #233 caught that with a pair of tests that
//! scraped both functions' source and compared the names.
//!
//! A source scrape is a poor guard and it knew it: the first version read
//! `Command::` out of *comments*. What replaces it is a shape in which the drift
//! cannot be expressed — one total translation at the boundary, and an exhaustive
//! match here. A command the engine cannot carry out has no `Instruction`, so the
//! ingress has nothing to send and must say why.

/// One thing the engine can do on its own, with no view and no cursor.
///
/// **Every variant is reachable**, which is the property the two source-scraping
/// tests were approximating. `apply` matches exhaustively and there is no
/// catch-all, so a new variant here does not compile until it is handled.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Instruction {
    /// Pause if running, resume if not — the cmus toggle.
    ///
    /// Named for what it does rather than for the `pause` that spells it. **It is
    /// resolved here rather than by the sender** (#225, D-8): a view computing
    /// `if playing { Pause } else { Play }` races itself, because two presses
    /// arriving faster than the snapshot refresh both read `paused` and both send
    /// `Play`.
    Toggle,
    /// Start, or keep going — **idempotent** (#225, D-7).
    ///
    /// Not the text language's `play`, which starts the *selected* track and needs a
    /// cursor. This is the wire's, and it exists because `Toggle` alone is not enough:
    /// without the kitty keyboard protocol a held key arrives as repeated presses, and
    /// a toggle bound to one flutters where this is a no-op.
    /// Return to the reference point, or set it — **resolved by the engine**
    /// (#229, D-14), for the same reason `Toggle` is.
    Cue,
    /// Play from the reference without moving it — #228. The end of a preview
    /// is `Cue`, not a second instruction.
    CuePreview,
    Play,
    /// Halt, leaving the playhead where it is — **idempotent** (#225, D-7).
    ///
    /// The verb a broadcast needs: "pause everything" must leave everything paused,
    /// where "toggle everything" starts whatever was stopped. Nothing broadcasts yet
    /// — #224 settled that decks come later — but the verb is what makes it
    /// expressible without a loop over toggles.
    Pause,
    /// **Already an audio type.** `SeekSpec` is text-shaped — "+10", "50%" — and
    /// resolving it is the boundary's job, so what arrives here is frames.
    Seek(crate::audio::SeekTo),
    /// **Faster or slower, pitch moving with it** — #405. A factor: 1.04 is +4%.
    Speed(f64),
    /// **Bring every track to this tempo, in BPM**, or `None` to play them as cut — #407.
    Tempo(Option<f64>),
    /// **A band of the strip to a linear gain**, 0.0 a kill; `None` is every band — #409.
    Eq(Option<crate::audio::Band>, f32),
    /// **The strip's filter knob**, −1 low-pass, 0 none, +1 high-pass — #409.
    Filter(f32),
    /// **Pre-fader listen on the player's channel** — #412: it also goes to the cue bus.
    Pfl(Switch),
    /// **Key lock on the player's channel** — #501: its speed moves without its pitch.
    KeyLock(Switch),
    /// **How the program and cue buses reach the outputs** — #412. A setting.
    Routing(crate::audio::Routing),
    /// **The cue mix**, 0.0 all program to 1.0 all cue — #412. A setting.
    CueMix(f32),
    /// **Whether a synced start lands 1 on 1** — #509. A setting.
    SyncBars(Switch),
    /// **Whether a track landing on a deck is synced to the other** — a setting, on by default.
    SyncOnLoad(Switch),
    /// **Record the program bus**, or stop — #412. Where it goes is the engine's to know.
    Record(bool),
    /// **Into DJ mode, or back to listening** — #453. Entering hands what is playing to a
    /// deck without a gap.
    Enter(crate::audio::Mode),
    /// **Something done to a deck** — #416. Loading one is not here: it names a recording,
    /// which an `Instruction` cannot carry, and goes as `deck.load`.
    Deck(crate::audio::deck::DeckId, DeckOp),
    /// **Which target the deck keys move** — #516, `deck-navigation.md` N-3.
    Focus(FocusTo),
    /// **A knob linked between the decks, or unlinked** — #677: while linked, a move of one
    /// deck's moves the other's the opposite way. `None` is every knob.
    Link(Option<crate::audio::mixing::Linked>, Switch),
    /// **Something done to the focused target** — #517, deck mode's keys. The engine resolves
    /// the focus where it holds it (D-5); on a ghost, the transport verbs are the ghost's.
    Focused(DeckOp),
    /// **Something done to the deck that is not focused, once** — #523, `o`: the focus stays
    /// where it is (transport-keymap-spec D-4's `Other`), resolved where the focus is held.
    Other(DeckOp),
    /// Skip forward, which the engine answers from the queue it owns.
    Next,
    /// **And backward, which is the pool's previous.** Not the inverse of `Next`:
    /// the queue is consumed by being played from, so this never reads it.
    Prev,
    Volume(Fader),
    /// Rate what is playing. `None` clears it, which the model distinguishes from
    /// rating it zero.
    Rate(Option<u8>),
    Mode(Mode, Switch),
    Scope(ScopeTo),
    /// What a departed output does to playback — #318. The engine's, because the
    /// engine holds the stream that is rerouted.
    OnDeviceGone(crate::audio::OnDeviceGone),
    /// How far into a track `prev` restarts it rather than going back — #391. The
    /// engine's, because the engine holds the playhead it is measured against.
    PrevRestartsAfter(std::time::Duration),
    /// Reconcile the roots the engine was started with.
    Rescan,
}

/// **What can be done to a loaded deck** — #416. Each is resolved by the engine against the
/// deck as it is, for the reason `Toggle` is: a toggle or a relative move computed by the
/// sender races itself.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum DeckOp {
    Play,
    Pause,
    Toggle,
    /// D-14's cue: a running deck returns to its cue point and pauses, a stopped one marks it.
    Cue,
    /// **Go somewhere in the track** — #226: every motion, one op. See [`Jump`].
    Jump(Jump),
    /// The rate as a factor, 1.04 is +4%; clamped to the pitch fader's range.
    Speed(f64),
    Fader(Fader),
    Pfl(Switch),
    /// **Kept on the other deck's beat** — #444, `audio::sync`.
    Sync(Switch),
    /// **The deck's trim, in dB** — #452: gain before everything else on the channel.
    Trim(f32),
    /// **A band of the deck's isolator, or all three**, as a linear gain — #452, as the
    /// player's `Instruction::Eq`.
    Eq(Option<crate::audio::Band>, f32),
    /// **The deck's filter knob**, −1 low-pass to +1 high-pass — #452.
    Filter(f32),
    /// **A band's kill switch** — #507: out, or back to where it was before. Resolved here
    /// against the band as it is, and where it was kept beside it (#677), so a kill is a switch
    /// and never a turn a link carries to the other deck.
    Kill(crate::audio::Band),
    /// **A hot cue, as a vim mark** — #467: set the letter at the playhead.
    Mark(char),
    /// **Hot cues taken away, as vim's `:delmarks`**: a bit a letter, `a` the lowest. One not
    /// set is nothing to take away.
    Unmark(u32),
    /// **Key lock** — #482: the deck's speed moves without its pitch.
    KeyLock(Switch),
    /// **The deck's ghost** — #514, `decks.md` §10: a second playhead, heard on the cue only.
    Ghost(Ghost),
    /// **This deck's phrase, in bars** — #518, N-10, until the next load.
    Phrase(u8),
    /// **The deck's loop** — #574, `loops.md`: set, or turned off and on again.
    Loop(LoopOp),
    /// **Rehearse against this deck's ghost** — #532, `decks.md` §10 step 3: the other deck
    /// held out of the room, the ghost with a strip of its own; off puts the other deck back on
    /// its cue, paused.
    Rehearse(Switch),
    /// **Land it** — #623, `phrasing.md` PH-3: start the deck so its cue, or the named hot cue,
    /// meets the other deck's next phrase.
    Land(Option<char>),
    /// **A phrase more, a phrase less** — #624, `phrasing.md` PH-4: `+1` plays the phrase the
    /// deck is in once more, `-1` skips the next, each made on the deck's next phrase boundary,
    /// so the runway to its out is that many phrases longer or shorter and its phrases stay on
    /// the grid they were on.
    Runway(i32),
    /// **A phrase starts here, or no longer does** — #635, `phrasing.md` §9: the bar under the
    /// ghost, or the playhead, toggled as a phrase start.
    PhraseStart,
    /// **This beat is the 1** — #638: the beat nearest the ghost, or the playhead, made a
    /// downbeat.
    Downbeat,
}

impl DeckOp {
    /// **A jump at the motion's own time** — `DeckOp::Jump(Jump::to(to))`, said once.
    pub const fn jump(to: To) -> Self {
        DeckOp::Jump(Jump::to(to))
    }
}

/// **One jump, three axes** — #226, `transport-keymap-spec.md` D-11: *where* a deck goes and
/// *when* it goes there, every motion a point in that space. A new way to move a deck is a new
/// `To` or a new `When`, never a new `DeckOp`. The third axis, persist (a jump that snaps back,
/// as slip and a loop roll do), waits for slip mode (#661): declared with nothing to hold, it
/// would make a type public before its first user designs it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Jump {
    pub to: To,
    pub when: When,
}

impl Jump {
    /// A jump at the motion's own time — [`When::Natural`].
    pub const fn to(to: To) -> Self {
        Jump {
            to,
            when: When::Natural,
        }
    }
}

/// **Where a jump goes** — the eight motions a deck had before #226, each one place in a track.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum To {
    /// A time in the track, or seconds from where it is.
    Time(crate::audio::SeekTo),
    /// **Whole beats of the deck's grid** — #445's beatjump, refused without a grid.
    Beats(f64),
    /// **A step of the track**: beats with a grid, seconds without — #467, the waveform's jog.
    Jog(f64),
    /// **Signed steps of a unit** — #518, `deck-navigation.md` §1: paused it lands on the grid,
    /// playing it keeps the phase (N-1). Without a grid a beat is a second.
    By(Unit, f64),
    /// **A bar address** — #519: `0`, `$`, `gg`, `G`, `{n}G`, and the next or previous hot cue.
    Address(Address),
    /// **A hot cue**, by its letter — #467; refused if this track has none.
    Mark(char),
    /// **`''`: back to before the last jump** — #520, and `''` again comes back.
    Back,
    /// **`C-o`: an older jump**, walking back through the target's jumplist — #520.
    Older,
}

/// **When a jump is made** — D-11's first axis, resolved by the render step against the grid
/// (D-12): the control side says which boundary, never the frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum When {
    /// **As the motion always has**: on a playing deck with a grid, a beat or a bar at the next
    /// beat, a phrase or an address at the next bar (#522); anything else at once.
    Natural,
    /// At once, whatever the deck is doing.
    Now,
    /// **At the next boundary of a unit**: a beat, the bar's downbeat, or the phrase's first —
    /// on a playing deck with a grid; at once otherwise, since there is nothing to wait for.
    Next(Unit),
}

/// **What to do to a deck's loop** — #574.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum LoopOp {
    /// From and to, in seconds of the track: snapped to the deck's grid, and on.
    Range(f64, f64),
    /// **So many bars from the bar the deck is in** (#575, L-5): from that bar's downbeat, so a
    /// loop made on a playing deck has its playhead inside it already, and nothing moves.
    Bars(f64),
    On,
    Off,
    /// Off if it is on, on again if it is off (`loops.md` L-7) — and a bar from here if there is
    /// no loop yet, so a bare `L` always does something.
    Toggle,
    /// **Half as long, keeping its in** (#577, `loops.md` §3), down to a thirty-second of a beat.
    Half,
    /// **Twice as long, keeping its in** (#577), up to sixty-four bars.
    Double,
    /// **Moved by so many of its own lengths**, the playhead with it (#577): `+1` the stretch
    /// after this one, at the same place in it.
    Move(f64),
}

/// **Where a bar address goes** — #519. Bars count from the grid's first downbeat, bar 1, as
/// the beat line counts them; with no grid a bar is four seconds from the top.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Address {
    /// `0`: the downbeat of the bar the target is in.
    BarStart,
    /// `$`: that bar's last beat.
    BarEnd,
    /// `gg`: bar 1.
    First,
    /// `G`: the last bar the track starts.
    Last,
    /// `{n}G`: bar n.
    Bar(i64),
    /// `]'`: the next hot cue after the target — #520.
    NextMark,
    /// `['`: the one before it.
    PrevMark,
}

impl Address {
    pub fn label(self) -> String {
        match self {
            Address::BarStart => "start".into(),
            Address::BarEnd => "end".into(),
            Address::First => "first".into(),
            Address::Last => "last".into(),
            Address::Bar(n) => format!("bar {n}"),
            Address::NextMark => "next-mark".into(),
            Address::PrevMark => "prev-mark".into(),
        }
    }
}

/// **What a motion steps by** — #518: vim's column, line and paragraph, as a track's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unit {
    Beat,
    Bar,
    Phrase,
}

impl Unit {
    pub fn label(self) -> &'static str {
        match self {
            Unit::Beat => "beat",
            Unit::Bar => "bar",
            Unit::Phrase => "phrase",
        }
    }

    pub fn parse(text: &str) -> Option<Unit> {
        Some(match text {
            "beat" | "beats" => Unit::Beat,
            "bar" | "bars" => Unit::Bar,
            "phrase" | "phrases" => Unit::Phrase,
            _ => return None,
        })
    }
}

/// **Where the focus goes** — #516, `deck-navigation.md` N-3 and N-4.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FocusTo {
    /// The next target, a ghost skipped when it is not there.
    Next,
    To(crate::audio::mixing::Focus),
}

/// What to do with a deck's ghost — #514.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Ghost {
    /// On brings it in at its [home](crate::audio::ghost_home), paused, if it was off; off
    /// takes it away.
    Switch(Switch),
    /// Seconds into the track. Brought in paused if it was off.
    At(f64),
    /// **Moved by a step of the track**, as a jog is: beats with a grid, seconds without —
    /// from its home if it was off. Forward when positive.
    By(f64),
    /// **Its own play and pause**, apart from the deck's. Playing a ghost that is not there
    /// brings it in at home and plays it.
    Play(Switch),
    /// **Its own cue**, D-14's: playing, back to its cue point and paused; paused, its cue
    /// point marked where it is.
    Cue,
    /// **Keep what was rehearsed** — #533, `decks.md` §10 step 4: the ghost's cue point, where
    /// it was lined up, as the deck's hot cue `o` — "mix out here" — which its beat line counts
    /// down to.
    Keep,
}

/// Where to put the fader.
///
/// **Both arms, because a relative change needs the current position** and only
/// the engine knows it. Resolving `+5` at the boundary would mean the sender
/// guessing.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Fader {
    To(f32),
    By(f32),
}

/// A mode that decides what plays next, which §6 makes control state.
///
/// **Three, not eleven.** The `:` line has settings for album headers and gutter
/// numbering too; those are a view's layout and have no meaning in a process with
/// no screen, so they are not expressible here at all.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Shuffle,
    Repeat,
    RepeatCurrent,
}

/// Set it, or flip whatever it is.
///
/// `Flip` rather than the sender reading and negating, for #225's reason: a toggle
/// resolved by the sender races itself, and a repeating key bound to one flutters.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Switch {
    On,
    Off,
    Flip,
}

/// Where to point the scope, or one step round the cycle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScopeTo {
    Set(gmuse_programme::Scope),
    Cycle,
}
