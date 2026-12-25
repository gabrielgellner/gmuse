//! **What a command does, in words** — #420, `ui-direction.md` step 2.
//!
//! The which-key panel and `<leader>?` printed the command a key runs — `view-next`,
//! `go next-section`, `fold open-deep` — which is the language, not what it means. vimtracker
//! keeps a description on every binding; this keeps one on every *command* instead, because
//! gmuse binds command strings: a `:bind` a person makes is described as soon as it exists,
//! and there is no second table of keys to keep in step with the first.
//!
//! **An exhaustive match**, so a new `Command` does not compile until it says what it does.

use super::{AddTarget, Command, Fold, Mode, Motion, PaneTarget, Place, ViewId, parse};
use crate::ui::picker::Source;

/// A short phrase for what `cmd` does, lower case like the rest of the interface.
pub fn describe(cmd: &Command) -> String {
    use gmuse_engine::instruction::{Jump, To};
    // The words after the verb, for a command whose argument *is* the description.
    let args = || {
        let text = parse::format(cmd);
        text.split_once(' ')
            .map(|(_, rest)| rest.to_owned())
            .unwrap_or_default()
    };
    match cmd {
        Command::Up => "up a row".into(),
        Command::Down => "down a row".into(),
        Command::PageUp => "up a page".into(),
        Command::PageDown => "down a page".into(),
        Command::HalfPageUp => "up half a page".into(),
        Command::HalfPageDown => "down half a page".into(),
        Command::Top => "to the top".into(),
        Command::Bottom => "to the bottom".into(),
        Command::Activate => "open, or play".into(),
        Command::Descend => "open, and move in".into(),
        Command::Fold(fold) => match fold {
            Fold::Open => "open the fold",
            Fold::Close => "close the fold",
            Fold::Toggle => "open or close the fold",
            Fold::OpenDeep => "open the fold and all inside",
            Fold::CloseDeep => "close the fold and all inside",
            Fold::ToggleDeep => "open or close it and all inside",
            Fold::All => "open every fold",
            Fold::None => "close every fold",
            Fold::More => "open one more level",
            Fold::Less => "close one more level",
            Fold::Only => "close every other fold",
        }
        .into(),
        Command::Place(place) => match place {
            Place::Top => "scroll this row to the top",
            Place::Centre => "scroll this row to the middle",
            Place::Bottom => "scroll this row to the bottom",
        }
        .into(),
        Command::Go(motion) => match motion {
            Motion::NextSibling => "next at this level",
            Motion::PrevSibling => "previous at this level",
            Motion::NextSection => "next section",
            Motion::PrevSection => "previous section",
            Motion::NextSectionEnd => "end of the next section",
            Motion::PrevSectionEnd => "end of the previous section",
            Motion::Parent => "up to the parent",
            Motion::GroupEnd => "end of this group",
            Motion::NextFold => "next fold",
            Motion::PrevFold => "previous fold",
        }
        .into(),
        Command::Playing => "go to what is playing".into(),
        Command::ClearQueue => "clear the queue".into(),
        Command::Remove => "remove the row".into(),
        Command::Yank => "copy the row".into(),
        Command::YankToEnd => "copy to the end".into(),
        Command::Put { before: true } => "paste above".into(),
        Command::Put { before: false } => "paste below".into(),
        Command::Undo => "undo".into(),
        Command::Redo => "redo".into(),
        Command::RemoveToEnd => "remove to the end".into(),
        Command::PaneNext => "the other pane".into(),
        Command::PaneLeft => "the pane to the left".into(),
        Command::PaneRight => "the pane to the right".into(),
        Command::In { pane, cmd } => format!(
            "{}, in the {} pane",
            describe(cmd),
            match pane {
                PaneTarget::Tree => "list",
                PaneTarget::Tracks => "tracks",
            }
        ),
        Command::Play => "play".into(),
        Command::Pause => "pause or play".into(),
        Command::Cue => "back to the cue, or set it".into(),
        Command::CuePreview => "hear from the cue while held".into(),
        Command::Next => "next track".into(),
        Command::Prev => "previous track".into(),
        Command::Seek(_) => format!("seek {}", args()),
        Command::Speed(_) => format!("speed {}", args()),
        Command::Tempo(None) => "tempo off".into(),
        Command::Tempo(Some(_)) => format!("tempo {}", args()),
        Command::Eq(..) => format!("eq {}", args()),
        Command::Sweep(_) => format!("filter {}", args()),
        Command::Pfl(None) => "pre-listen on or off".into(),
        Command::Pfl(Some(true)) => "pre-listen on".into(),
        Command::Pfl(Some(false)) => "pre-listen off".into(),
        Command::KeyLock(None) => "key lock on or off".into(),
        Command::KeyLock(Some(true)) => "key lock on".into(),
        Command::KeyLock(Some(false)) => "key lock off".into(),
        Command::Enter(crate::audio::Mode::Dj) => {
            "into DJ mode, taking what plays onto deck a".into()
        }
        Command::Enter(crate::audio::Mode::Listen) => "back to listening".into(),
        Command::Follow(None) => "scroll under a centre, or turn pages".into(),
        Command::Follow(Some(crate::cmd::Follow::Page)) => "turn pages".into(),
        Command::Follow(Some(crate::cmd::Follow::Scroll)) => "scroll under a centre".into(),
        Command::Zoom(crate::cmd::ZoomTo::In) => "zoom in, by two".into(),
        Command::Zoom(crate::cmd::ZoomTo::Out) => "zoom out, by two".into(),
        Command::Zoom(crate::cmd::ZoomTo::Whole) => "the whole track".into(),
        Command::Zoom(crate::cmd::ZoomTo::Phrase) => "a phrase across".into(),
        // **The named deck's words, for whichever has the focus** (#517).
        Command::OtherDeck(verb) => describe(&Command::Deck(crate::audio::deck::DeckId::A, *verb))
            .replace("deck a's", "the other deck's")
            .replace("deck a", "the other deck"),
        Command::OtherOnce => "the next key to the other deck, once".into(),
        Command::Visual(None) => "select from here by motions, or stop".into(),
        Command::PhrasePick => "the deck's phrase, picked: 4, 8, 16 or 32 bars".into(),
        Command::PhraseKeep(_) => "keep the deck's phrase as its track's, for the next load".into(),
        Command::Visual(Some(true)) => "select from here by motions".into(),
        Command::Visual(Some(false)) => "drop the selection".into(),
        Command::FocusedDeck(verb) => {
            describe(&Command::Deck(crate::audio::deck::DeckId::A, *verb))
                .replace("deck a's", "the focused deck's")
                .replace("deck a", "the focused deck")
        }
        Command::Link(None, None) => "link the knob here between the decks, or unlink it".into(),
        Command::Link(None, Some(true)) => "link every knob between the decks".into(),
        Command::Link(None, Some(false)) => "unlink every knob".into(),
        Command::Link(Some(knob), None) => {
            format!("link the decks' {}, or unlink them", knob.label())
        }
        Command::Link(Some(knob), Some(true)) => format!("link the decks' {}", knob.label()),
        Command::Link(Some(knob), Some(false)) => format!("unlink the decks' {}", knob.label()),
        Command::Focus(gmuse_engine::instruction::FocusTo::Next) => {
            "the deck keys to the next deck or ghost".into()
        }
        Command::Focus(gmuse_engine::instruction::FocusTo::To(focus)) => {
            format!(
                "the deck keys to {}",
                if focus.ghost() {
                    format!("deck {}'s ghost", focus.deck().label())
                } else {
                    format!("deck {}", focus.deck().label())
                }
            )
        }
        Command::Record(true) => "record".into(),
        Command::Record(false) => "stop recording".into(),
        // **Said as what it does to that deck** — #439, so which-key under `<leader>a` reads
        // as deck a's verbs rather than as the line that runs them.
        Command::Deck(deck, verb) => {
            use super::DeckVerb;
            let d = deck.label();
            match verb {
                DeckVerb::Load { force: false } => format!("load the selection onto deck {d}"),
                DeckVerb::Load { force: true } => {
                    format!("load onto deck {d}, even while it plays")
                }
                DeckVerb::Play => format!("play deck {d}"),
                DeckVerb::Pause => format!("pause deck {d}"),
                DeckVerb::Toggle => format!("play or pause deck {d}"),
                DeckVerb::Cue => format!("deck {d} back to its cue, or set it"),
                DeckVerb::Pfl(None) => format!("deck {d} in the headphones, or out"),
                DeckVerb::Sync(None) => format!("deck {d} on the other's beat, or free"),
                DeckVerb::KeyLock(None) => {
                    format!("deck {d}'s key held as its speed moves, or not")
                }
                DeckVerb::Jump(Jump {
                    to: To::Beats(beats),
                    ..
                }) if *beats < 0.0 => format!("deck {d} back {} beats", -beats),
                DeckVerb::Jump(Jump {
                    to: To::Beats(beats),
                    ..
                }) => format!("deck {d} on {beats} beats"),
                DeckVerb::Ghost(crate::cmd::GhostSpec::Switch(None)) => {
                    format!("deck {d} somewhere else in the headphones, or not")
                }
                DeckVerb::Jump(Jump {
                    to: To::Address(gmuse_engine::instruction::Address::NextMark),
                    ..
                }) => {
                    format!("deck {d} to its next hot cue")
                }
                DeckVerb::Jump(Jump {
                    to: To::Address(gmuse_engine::instruction::Address::PrevMark),
                    ..
                }) => {
                    format!("deck {d} to its hot cue before")
                }
                DeckVerb::Jump(Jump { to: To::Back, .. }) => {
                    format!("deck {d} back to before its last jump")
                }
                DeckVerb::Jump(Jump { to: To::Older, .. }) => {
                    format!("deck {d} to an older jump")
                }
                DeckVerb::Loop(gmuse_engine::instruction::LoopOp::Range(..)) => {
                    format!("deck {d} round a stretch of the track")
                }
                DeckVerb::Loop(gmuse_engine::instruction::LoopOp::Bars(n)) => {
                    format!("deck {d} round {n} bars from the bar it is in")
                }
                DeckVerb::Runway(n) if *n > 0 => {
                    format!("deck {d}'s runway {n} phrase(s) longer: the phrase it is in again")
                }
                DeckVerb::Runway(n) => {
                    format!(
                        "deck {d}'s runway {} phrase(s) shorter: the next skipped",
                        -n
                    )
                }
                DeckVerb::Land(None) => {
                    format!("start deck {d} so its cue meets the other deck's next phrase")
                }
                DeckVerb::Land(Some(mark)) => {
                    format!(
                        "start deck {d} so its hot cue {mark} meets the other deck's next phrase"
                    )
                }
                DeckVerb::Rehearse(_) => {
                    format!("rehearse against deck {d}'s ghost, the other deck out of the room")
                }
                DeckVerb::Loop(gmuse_engine::instruction::LoopOp::Half) => {
                    format!("deck {d}'s loop half as long")
                }
                DeckVerb::Loop(gmuse_engine::instruction::LoopOp::Double) => {
                    format!("deck {d}'s loop twice as long")
                }
                DeckVerb::Loop(gmuse_engine::instruction::LoopOp::Move(by)) if *by < 0.0 => {
                    format!("deck {d}'s loop back its length")
                }
                DeckVerb::Loop(gmuse_engine::instruction::LoopOp::Move(_)) => {
                    format!("deck {d}'s loop on its length")
                }
                DeckVerb::Loop(_) => format!("deck {d}'s loop off, or on again"),
                DeckVerb::Jump(Jump {
                    to: To::Address(gmuse_engine::instruction::Address::BarStart),
                    ..
                }) => {
                    format!("deck {d} to its bar's downbeat")
                }
                DeckVerb::Jump(Jump {
                    to: To::Address(gmuse_engine::instruction::Address::BarEnd),
                    ..
                }) => {
                    format!("deck {d} to its bar's last beat")
                }
                DeckVerb::Jump(Jump {
                    to: To::Address(gmuse_engine::instruction::Address::First),
                    ..
                }) => {
                    format!("deck {d} to bar 1, or bar n with a count")
                }
                DeckVerb::Jump(Jump {
                    to: To::Address(gmuse_engine::instruction::Address::Last),
                    ..
                }) => {
                    format!("deck {d} to the last bar, or bar n with a count")
                }
                DeckVerb::Jump(Jump {
                    to: To::By(unit, by),
                    ..
                }) if by.abs() == 1.0 => format!(
                    "deck {d} a {} {}",
                    unit.label(),
                    if *by < 0.0 { "back" } else { "on" }
                ),
                DeckVerb::Ghost(crate::cmd::GhostSpec::By(-4.0)) => {
                    format!("deck {d}'s ghost a bar back")
                }
                DeckVerb::Ghost(crate::cmd::GhostSpec::By(4.0)) => {
                    format!("deck {d}'s ghost a bar on")
                }
                DeckVerb::Ghost(crate::cmd::GhostSpec::By(by)) if *by < 0.0 => {
                    format!("deck {d}'s ghost back {} beats", -by)
                }
                DeckVerb::Ghost(crate::cmd::GhostSpec::By(by)) => {
                    format!("deck {d}'s ghost on {by} beats")
                }
                DeckVerb::Ghost(crate::cmd::GhostSpec::Play(None)) => {
                    format!("deck {d}'s ghost, pause or play")
                }
                DeckVerb::Ghost(crate::cmd::GhostSpec::Cue) => {
                    format!("deck {d}'s ghost back to its cue, or set it")
                }
                DeckVerb::Ghost(crate::cmd::GhostSpec::Keep) => {
                    format!("deck {d}'s rehearsed place kept as its hot cue o, mix out")
                }
                _ => format!("deck {}", args()),
            }
        }
        Command::Vol(_) => format!("volume {}", args()),
        Command::Add { target, .. } => match target {
            AddTarget::Library => "add to the library",
            AddTarget::Playlist => "add to the playlist",
            AddTarget::Queue => "add to the queue",
            AddTarget::QueueNext => "play next",
            AddTarget::View => "add to the view",
        }
        .into(),
        Command::Rescan => "rescan the library".into(),
        Command::Reshuffle => "shuffle again".into(),
        Command::Set { .. } => format!("set {}", args()),
        Command::Toggle(_) => format!("{} on or off", args()),
        Command::Bind { .. } => "bind a key".into(),
        Command::Unbind { .. } => "unbind a key".into(),
        Command::Group { .. } => "name a prefix, for the key hints".into(),
        Command::View(id) => match id {
            ViewId::Library => "the library",
            ViewId::Sorted => "the library, flat",
            ViewId::Playlist => "playlists",
            ViewId::Filters => "pick a group",
            ViewId::Guide => "the guide",
            ViewId::Info => "info",
            ViewId::Settings => "the settings",
            ViewId::Mixer => "the mixer",
        }
        .into(),
        Command::ViewNext => "next view".into(),
        Command::ViewPrev => "previous view".into(),
        Command::ViewForward => "next view".into(),
        Command::ViewBack => "previous view".into(),
        Command::InfoWindow => "info, beside".into(),
        Command::QueuePanel => "the queue, beside".into(),
        Command::QueueNext => "next in the queue".into(),
        Command::QueuePrev => "previous in the queue".into(),
        Command::Mode(Mode::Normal) => "leave transport mode".into(),
        Command::Mode(Mode::Transport) => "transport mode".into(),
        Command::SeekPercent => "seek to a percentage".into(),
        Command::ViewLast => "the view you were in".into(),
        Command::Playlist(_) => format!("playlist {}", args()),
        Command::Queue(_) => format!("queue {}", args()),
        Command::Collect(_) => format!("collect into {}", args()),
        Command::File(None) => "file in a crate".into(),
        Command::File(Some(_)) => format!("file in {}", args()),
        Command::Export(_) => format!("export to {}", args()),
        Command::Split(crate::ui::Axis::Horizontal) => "split, one above the other".into(),
        Command::Split(crate::ui::Axis::Vertical) => "split, side by side".into(),
        Command::Only => "back to one window".into(),
        Command::OtherPane => "the other window".into(),
        Command::Find(source) => match source {
            Source::Tracks => "find a track".into(),
            Source::Groups => "find a group".into(),
            Source::Views => "pick a view".into(),
            Source::Mixes => "find what mixes with the playing deck".into(),
            Source::Crates => "pick a crate".into(),
            Source::Among(what) => format!("pick {what}"),
            Source::Values(knob) => format!("pick a {}", knob.param().name),
        },
        Command::Freeze(_) => format!("save the view as {}", args()),
        Command::Rate(..) => format!("rate {}", args()),
        Command::Filter(None) => "clear the filter".into(),
        Command::Filter(Some(_)) => format!("filter {}", args()),
        Command::Compose(_) => format!("view {}", args()),
        Command::Info(None) => "what the library says about this".into(),
        Command::Info(Some(_)) => format!("info {}", args()),
        Command::Back => "back to where you came from".into(),
        Command::Edit => "edit the view's query in $EDITOR".into(),
        Command::Search { .. } => "search".into(),
        Command::SearchNext => "next match".into(),
        Command::SearchPrev => "previous match".into(),
        Command::NoHighlight => "clear the highlight".into(),
        Command::Help => "the keys that work here".into(),
        Command::Step { up, large } => match (up, large) {
            (true, false) => "nudge up",
            (false, false) => "nudge down",
            (true, true) => "jump up",
            (false, true) => "jump down",
        }
        .into(),
        Command::Reset => "back to the default".into(),
        Command::Nothing => "to nothing: its middle, or its lowest".into(),
        Command::Kill(None) => "kill the band here, or bring it back".into(),
        Command::Kill(Some(knob)) => format!("kill {}, or bring it back", knob.param().name),
        Command::MarkHere(_) => "a hot cue here, by letter".into(),
        Command::RecallHere(_, gmuse_engine::instruction::When::Next(_)) => {
            "to a hot cue, by letter, on the next bar".into()
        }
        Command::RecallHere(..) => "to a hot cue, by letter".into(),
        Command::Choose => "pick a value".into(),
        Command::TypeValue => "type a value".into(),
        Command::Quit => "quit".into(),
        Command::Midi => "the MIDI controller, and what each knob does".into(),
        Command::QuitAll { force: false } => "quit and stop the engine".into(),
        Command::QuitAll { force: true } => "quit and stop the engine, now".into(),
    }
}

/// A binding's commands, described — `then` between them, as [`parse::one_line`] joins
/// the commands themselves.
pub fn describe_all(cmds: &[Command]) -> String {
    cmds.iter()
        .map(describe)
        .collect::<Vec<_>>()
        .join(", then ")
}
