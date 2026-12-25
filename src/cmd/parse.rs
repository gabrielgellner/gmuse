//! Turning a line of text into a [`Command`].
//!
//! One parser for the rc file, the `:` command line, and `:bind`'s nested
//! command. Hand-rolled recursive descent, per §7's "do not pull in a
//! parser-generator" — the grammar is a verb and some arguments.

use std::path::PathBuf;

use super::keys;
use super::{
    AddTarget, Command, Context, EqLevel, Fold, Motion, PaneTarget, Place, PlaylistSpec, Quality,
    QueueSpec, RateSpec, RateWhat, Scope, SearchDir, SeekSpec, SettingKey, SettingValue, ViewId,
    VolSpec,
};

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ParseError {
    #[error("unknown command {0:?}")]
    UnknownCommand(String),
    #[error("{cmd} needs {what}")]
    Missing {
        cmd: &'static str,
        what: &'static str,
    },
    #[error("{0:?} is not a {1}")]
    Bad(String, &'static str),
    #[error(
        "{0:?} on its own names nothing — a collection is `in={0:?}`, a saved view is `saved={0:?}`, a genre is `genre={0:?}`"
    )]
    Bare(String),
    #[error("{0}")]
    Key(#[from] keys::KeyParseError),
    #[error("{0}")]
    Filter(#[from] crate::query::filter::FilterError),
    #[error("{0}")]
    Sort(#[from] crate::query::sort::SortError),
}

/// Every verb `command` accepts, aliases included.
///
/// Completion needs an enumerable vocabulary and the parser's match arms are
/// not one. Rather than restructure the parser around a table, this list sits
/// beside it and a test scans the source to prove the two agree — a verb added
/// to one and not the other fails rather than silently going uncompletable.
pub const VERBS: &[&str] = &[
    "activate",
    "descend",
    "add",
    "add-view",
    "add-playlist",
    "add-queue",
    "add-queue-next",
    "bind",
    "bottom",
    "clear-queue",
    "collect",
    "delmarks",
    "down",
    "downbeat",
    "eq",
    "file",
    "edit",
    "export",
    "find",
    "only",
    "other-pane",
    "pfl",
    "keylock",
    "record",
    "dj",
    "listen",
    "focus",
    "phrase",
    "zoom",
    "follow",
    "other",
    "visual",
    "phrase-pick",
    "loop",
    "rehearse",
    "deck",
    "split",
    "sweep",
    "vsplit",
    "filter",
    "fold",
    "go",
    "place",
    "help",
    "step",
    "reset",
    "nothing",
    "kill",
    "link",
    "mark",
    "recall",
    "choose",
    "type",
    "back",
    "info",
    "freeze",
    "in",
    "next",
    "playing",
    "page-down",
    "mode",
    "seek-percent",
    "half-page-up",
    "half-page-down",
    "page-up",
    "pane-left",
    "pane-next",
    "pane-right",
    "pause",
    "play",
    "playlist",
    "prev",
    "q",
    // **`qa` and not `quit-all`.** A long alias would make `quit` a prefix of another verb,
    // which is the `search`/`search-next` case: `:qui<Tab>` would stop on `quit` without a
    // space rather than finishing. That is a real everyday cost for an alias nobody asked for.
    //
    // **`qa!` is deliberately not listed.** It is a modifier somebody types on purpose, vim
    // does not complete `:q!` either, and the scan below cannot see a verb with a `!` in it —
    // so listing it would be a claim this guard cannot check.
    "qa",
    "midi",
    "put",
    "put-before",
    "quit",
    "rate",
    "remove",
    "remove-to-end",
    "yank",
    "yank-to-end",
    "redo",
    "queue",
    "rescan",
    "reshuffle",
    "rsearch",
    "search",
    "search-next",
    "nohlsearch",
    "search-prev",
    "seek",
    "speed",
    "tempo",
    "set",
    "cue",
    "cue-preview",
    "toggle",
    "top",
    "unbind",
    "group",
    "undo",
    "up",
    "info-window",
    "queue-next",
    "queue-panel",
    "queue-prev",
    "view",
    "view-back",
    "view-forward",
    "view-last",
    "view-next",
    "view-prev",
    "vol",
];

/// Parse one line. Blank lines and `#` comments give `Ok(None)`, so the rc
/// file and the `:` line can share this without either special-casing.
pub fn line(input: &str) -> Result<Option<Command>, ParseError> {
    let input = input.trim();
    if input.is_empty() || input.starts_with('#') {
        return Ok(None);
    }
    command(input).map(Some)
}

pub fn command(input: &str) -> Result<Command, ParseError> {
    let input = input.trim();
    let (verb, rest) = split_word(input);
    let rest = rest.trim();

    Ok(match verb {
        // Navigation.
        "up" => Command::Up,
        "down" => Command::Down,
        "page-up" => Command::PageUp,
        "page-down" => Command::PageDown,
        "seek-percent" => Command::SeekPercent,
        "half-page-up" => Command::HalfPageUp,
        "half-page-down" => Command::HalfPageDown,
        "top" => Command::Top,
        "bottom" => Command::Bottom,
        "activate" => Command::Activate,
        "descend" => Command::Descend,
        "fold" => {
            let word = rest.trim();
            if word.is_empty() {
                return Err(ParseError::Missing {
                    cmd: "fold",
                    what: "one of open, close, toggle, open-deep, close-deep, all, none, more, less",
                });
            }
            Command::Fold(Fold::parse(word).ok_or_else(|| ParseError::Bad(word.into(), "fold"))?)
        }
        "go" => {
            let word = rest.trim();
            if word.is_empty() {
                return Err(ParseError::Missing {
                    cmd: "go",
                    what: "one of next-sibling, prev-sibling, next-section, prev-section, parent, \
                           group-end, next-fold, prev-fold",
                });
            }
            Command::Go(Motion::parse(word).ok_or_else(|| ParseError::Bad(word.into(), "go"))?)
        }
        "mode" => {
            let word = rest.trim();
            if word.is_empty() {
                return Err(ParseError::Missing {
                    cmd: "mode",
                    what: "normal or transport",
                });
            }
            Command::Mode(
                crate::cmd::Mode::parse(word)
                    .ok_or_else(|| ParseError::Bad(word.into(), "mode"))?,
            )
        }
        "place" => {
            let word = rest.trim();
            if word.is_empty() {
                return Err(ParseError::Missing {
                    cmd: "place",
                    what: "one of top, centre, bottom",
                });
            }
            Command::Place(Place::parse(word).ok_or_else(|| ParseError::Bad(word.into(), "place"))?)
        }
        "playing" => Command::Playing,
        "clear-queue" => Command::ClearQueue,
        "remove" => Command::Remove,
        "remove-to-end" => Command::RemoveToEnd,
        "yank" => Command::Yank,
        "yank-to-end" => Command::YankToEnd,
        "put" => Command::Put { before: false },
        "put-before" => Command::Put { before: true },
        "pane-next" => Command::PaneNext,
        "pane-left" => Command::PaneLeft,
        "pane-right" => Command::PaneRight,
        "in" => {
            let (pane_word, cmd_text) = split_word(rest);
            let pane = PaneTarget::parse(pane_word)
                .ok_or_else(|| ParseError::Bad(pane_word.into(), "pane"))?;
            if cmd_text.trim().is_empty() {
                return Err(ParseError::Missing {
                    cmd: "in",
                    what: "a command to run",
                });
            }
            Command::In {
                pane,
                cmd: Box::new(command(cmd_text)?),
            }
        }

        // Playback. The short aliases are what a person types.
        "play" => Command::Play,
        "pause" => Command::Pause,
        "cue" => Command::Cue,
        "cue-preview" => Command::CuePreview,
        // `query-language.md` §11's third tier. No argument: what it edits is
        // what is composed, which is the only thing it could sensibly mean.
        "edit" => Command::Edit,
        "next" => Command::Next,
        "prev" => Command::Prev,
        "seek" => Command::Seek(seek_spec(rest)?),
        "speed" => Command::Speed(speed_spec(rest)?),
        "tempo" => Command::Tempo(tempo_spec(rest)?),
        "eq" => eq_spec(rest)?,
        "sweep" => Command::Sweep(sweep_spec(rest)?),
        "pfl" => Command::Pfl(pfl_spec(rest)?),
        "keylock" => Command::KeyLock(keylock_spec(rest)?),
        "record" => Command::Record(record_spec(rest)?),
        "dj" => Command::Enter(crate::audio::Mode::Dj),
        "listen" => Command::Enter(crate::audio::Mode::Listen),
        // **The deck editor's zoom** (#545), a view's own.
        "zoom" => Command::Zoom(zoom_spec(rest)?),
        "follow" => Command::Follow(follow_spec(rest)?),
        // **The focused deck's phrase** (#518): `:phrase 16`, as heard.
        // **The focused deck's loop** (#575): `:loop 4`, `:loop`, `:loop off` — `deck focused
        // loop` without the words, as `:phrase` is.
        "loop" => Command::FocusedDeck(crate::cmd::DeckVerb::Loop(loop_spec(rest)?)),
        // **Rehearse against the focused deck's ghost** (#532): `:rehearse`, `:rehearse off`.
        "rehearse" => Command::FocusedDeck(crate::cmd::DeckVerb::Rehearse(rehearse_spec(rest)?)),
        // **This beat is the 1** (#638), on the focused deck.
        // **Hot cues taken away** (vim's `:delmarks`), on the focused deck; `!` all but `o`.
        "delmarks" => Command::FocusedDeck(crate::cmd::DeckVerb::DelMarks(marks_spec(rest)?)),
        "delmarks!" => {
            Command::FocusedDeck(crate::cmd::DeckVerb::DelMarks(crate::cmd::ALL_BUT_THE_OUT))
        }
        "downbeat" => match rest.trim() {
            "" => Command::FocusedDeck(crate::cmd::DeckVerb::Downbeat),
            other => return Err(ParseError::Bad(other.into(), "downbeat takes nothing")),
        },
        "phrase" if rest.trim() == "start" => {
            Command::FocusedDeck(crate::cmd::DeckVerb::PhraseStart)
        }
        "phrase" => match keep_spec(rest)? {
            Some(bars) => Command::PhraseKeep(bars),
            None => Command::FocusedDeck(crate::cmd::DeckVerb::Phrase(phrase_spec(rest)?)),
        },
        // **A link between the decks** (#677).
        "link" => link_spec(rest)?,
        // **The focus** (#516): a target, or the next one.
        "focus" => Command::Focus(match rest.trim() {
            "" | "next" => gmuse_engine::instruction::FocusTo::Next,
            target => gmuse_engine::instruction::FocusTo::To(
                crate::audio::mixing::Focus::parse(target).ok_or_else(|| {
                    ParseError::Bad(target.into(), "focus, next, a, b, a ghost or b ghost")
                })?,
            ),
        }),
        // **The focused deck** (#517): any deck verb, for the target the engine has focused.
        // **The other deck, once** (#523).
        "deck" if rest.split_whitespace().next() == Some("other") => {
            let verb = rest.trim_start().trim_start_matches("other");
            let (_, verb) = deck_spec(&format!("a {verb}"))?;
            Command::OtherDeck(verb)
        }
        "visual" => Command::Visual(visual_spec(rest)?),
        "phrase-pick" => {
            if !rest.trim().is_empty() {
                return Err(ParseError::Bad(
                    rest.trim().into(),
                    "phrase-pick, with nothing after it",
                ));
            }
            Command::PhrasePick
        }
        "other" => {
            if !rest.trim().is_empty() {
                return Err(ParseError::Bad(
                    rest.trim().into(),
                    "other, with nothing after it",
                ));
            }
            Command::OtherOnce
        }
        "deck" if rest.split_whitespace().next() == Some("focused") => {
            let verb = rest.trim_start().trim_start_matches("focused");
            let (_, verb) = deck_spec(&format!("a {verb}"))?;
            Command::FocusedDeck(verb)
        }
        "deck" => {
            let (deck, verb) = deck_spec(rest)?;
            Command::Deck(deck, verb)
        }
        "vol" => Command::Vol(vol_spec(rest)?),

        // Shelf.
        "add" => Command::Add {
            target: AddTarget::Library,
            path: optional_path(rest),
        },
        "add-playlist" => Command::Add {
            target: AddTarget::Playlist,
            path: optional_path(rest),
        },
        "add-queue-next" => Command::Add {
            target: AddTarget::QueueNext,
            path: optional_path(rest),
        },
        "add-queue" => Command::Add {
            target: AddTarget::Queue,
            path: optional_path(rest),
        },
        "add-view" => Command::Add {
            target: AddTarget::View,
            path: optional_path(rest),
        },
        "rescan" => Command::Rescan,
        "reshuffle" => Command::Reshuffle,
        "undo" => Command::Undo,
        "redo" => Command::Redo,

        // State.
        "set" => {
            // **`set routing` with no value picks one** — #422. A key alone was "missing
            // key=value"; it is the question "what can this be?", and a picker answers it.
            if !rest.contains('=')
                && let Some(key) = SettingKey::parse(rest.trim())
            {
                return Ok(Command::Find(crate::ui::picker::Source::Values(
                    crate::cmd::param::Knob::Setting(key),
                )));
            }
            let (k, v) = rest.split_once('=').ok_or(ParseError::Missing {
                cmd: "set",
                what: "key=value",
            })?;
            let key = SettingKey::parse(k.trim())
                .ok_or_else(|| ParseError::Bad(k.trim().into(), "setting"))?;
            Command::Set {
                key,
                value: setting_value(key, v.trim())?,
            }
        }
        "toggle" => {
            let key =
                SettingKey::parse(rest).ok_or_else(|| ParseError::Bad(rest.into(), "setting"))?;
            Command::Toggle(key)
        }
        "bind" => {
            // bind <context> <keys> <command...>
            let (ctx_word, rest) = split_word(rest);
            let (key_word, cmd_text) = take_keys(rest.trim());
            let ctx = Context::parse(ctx_word)
                .ok_or_else(|| ParseError::Bad(ctx_word.into(), "context"))?;
            let key = keys::parse_seq(&key_word)?;
            if cmd_text.trim().is_empty() {
                return Err(ParseError::Missing {
                    cmd: "bind",
                    what: "a command to bind",
                });
            }
            Command::Bind {
                ctx,
                key,
                cmds: vec![command(cmd_text)?],
            }
        }
        "group" => {
            // group <context> <keys> <name...>
            let (ctx_word, rest) = split_word(rest);
            let (key_word, name) = take_keys(rest.trim());
            let ctx = Context::parse(ctx_word)
                .ok_or_else(|| ParseError::Bad(ctx_word.into(), "context"))?;
            let key = keys::parse_seq(&key_word)?;
            if name.trim().is_empty() {
                return Err(ParseError::Missing {
                    cmd: "group",
                    what: "a name for the prefix",
                });
            }
            Command::Group {
                ctx,
                key,
                name: name.trim().to_string(),
            }
        }
        "unbind" => {
            let (ctx_word, rest) = split_word(rest);
            let (key_word, _) = take_keys(rest.trim());
            let ctx = Context::parse(ctx_word)
                .ok_or_else(|| ParseError::Bad(ctx_word.into(), "context"))?;
            Command::Unbind {
                ctx,
                key: keys::parse_seq(&key_word)?,
            }
        }

        // Views.
        // **One verb, dispatching on its argument** (#94). A bare number is
        // the numbered view it has always been; anything else composes. #97
        // removes the numbered views and the first case goes with them.
        "view" => match rest.parse::<u8>() {
            Ok(n) => Command::View(
                ViewId::from_number(n)
                    .ok_or_else(|| ParseError::Bad(rest.into(), "view number"))?,
            ),
            Err(_) => Command::Compose(compose_term(rest)?),
        },
        "info-window" => Command::InfoWindow,
        "queue-panel" => Command::QueuePanel,
        "queue-next" => Command::QueueNext,
        "queue-prev" => Command::QueuePrev,
        "view-next" => Command::ViewNext,
        "view-forward" => Command::ViewForward,
        "view-back" => Command::ViewBack,
        "view-prev" => Command::ViewPrev,
        "view-last" => Command::ViewLast,
        "search" => Command::Search {
            pattern: rest.to_string(),
            dir: SearchDir::Forward,
        },
        "rsearch" => Command::Search {
            pattern: rest.to_string(),
            dir: SearchDir::Backward,
        },
        "nohlsearch" => Command::NoHighlight,
        "search-next" => Command::SearchNext,
        "search-prev" => Command::SearchPrev,
        "rate" => {
            // **A trailing word, not a leading one**, so `rate 4` reads the same
            // with or without it and the common case stays the short one (#324).
            let (rest, what) = match rest.strip_suffix("here") {
                Some(r) if r.is_empty() || r.ends_with(' ') => (r.trim(), RateWhat::Here),
                _ => (rest, RateWhat::Playing),
            };
            Command::Rate(rate_spec(rest)?, what)
        }
        "playlist" => Command::Playlist(playlist_spec(rest)?),
        "queue" => Command::Queue(queue_spec(rest)?),
        "find" => Command::Find(picker_source(rest)?),
        "split" => Command::Split(crate::ui::Axis::Horizontal),
        "vsplit" => Command::Split(crate::ui::Axis::Vertical),
        "only" => Command::Only,
        "other-pane" => Command::OtherPane,
        "export" => {
            if rest.is_empty() {
                return Err(ParseError::Missing {
                    cmd: "export",
                    what: "a path to write",
                });
            }
            Command::Export(rest.to_string())
        }
        "collect" => {
            if rest.is_empty() {
                return Err(ParseError::Missing {
                    cmd: "collect",
                    what: "a collection name",
                });
            }
            Command::Collect(rest.to_string())
        }
        "file" => Command::File((!rest.is_empty()).then(|| rest.to_string())),
        "freeze" => {
            if rest.is_empty() {
                return Err(ParseError::Missing {
                    cmd: "freeze",
                    what: "a collection name",
                });
            }
            Command::Freeze(rest.to_string())
        }
        "filter" => Command::Filter(if rest.is_empty() {
            None
        } else {
            Some(crate::query::filter::Filter::parse(rest)?)
        }),
        "help" => Command::Help,
        // **The field verbs** — #423. `step +`, `step -`, `step ++` and `step --`: one sign
        // is a nudge and two are a jump, as `=` and `+` are one key apart.
        "step" => step_spec(rest)?,
        "reset" => Command::Reset,
        "nothing" => Command::Nothing,
        "kill" => Command::Kill(match rest.trim() {
            "" => None,
            band => Some(crate::cmd::param::Knob::Eq(band_of(band)?)),
        }),
        "mark" => Command::MarkHere(letter_spec(rest)?),
        "recall" => {
            let (rest, when) = timing(rest);
            Command::RecallHere(
                letter_spec(rest)?,
                when.unwrap_or(gmuse_engine::instruction::When::Natural),
            )
        }
        "choose" => Command::Choose,
        "type" => Command::TypeValue,
        "quit" | "q" => Command::Quit,
        // **Four spellings and no `!` parser.** vim's bang is exactly the right convention for
        // "do it anyway", and there is no general one here — so these are verbs in their own
        // right, the way `q` and `quit` already are. A general `!` is a syntax decision worth
        // making on purpose rather than as a side effect of one command wanting it.
        "midi" => Command::Midi,
        "qa" => Command::QuitAll { force: false },
        "qa!" => Command::QuitAll { force: true },
        "info" => Command::Info(info_spec(rest)?),
        "back" => Command::Back,

        other => return Err(ParseError::UnknownCommand(other.to_string())),
    })
}

/// `all`, a list of names, or a run of `+name` / `-name` adjustments.
///
/// Mixing bare names with adjustments is rejected rather than guessed at:
/// `:catalog jazz -rock` could mean either "just jazz, minus rock" or "add
/// jazz, remove rock", and being wrong silently is worse than asking again.
/// `:view` with something other than a number after it.
///
/// ```text
/// :view                    take it apart
/// :view drop 2              drop the second term
/// :view genre="folk"       set it
/// :view +genre="jazz"      or       — widen
/// :view &year>=2015        and      — narrow
/// :view -genre="*xmas*"    and not  — exclude
/// ```
///
/// The sign is the operator and it comes first, because that is how the stack
/// reads back and a line somebody can read back is a line they can retype.
/// One `:view` term, from the text after the verb.
///
/// Public because `view::Stack::parse` reads a saved definition back through
/// it — **one parser, so a saved view cannot mean something the line would
/// not** (#119).
pub fn view_term(rest: &str) -> Result<crate::cmd::ViewTerm, ParseError> {
    compose_term(rest)
}

fn compose_term(rest: &str) -> Result<crate::cmd::ViewTerm, ParseError> {
    use crate::cmd::ViewTerm;
    use crate::model::view::Op;

    let rest = rest.trim();
    if rest.is_empty() {
        return Ok(ViewTerm::Clear);
    }
    // **Dropping is spelled out**, because a bare number is already the
    // numbered view and reaching this function means it was not one. `:view 2`
    // switches to view 2 and always did; `:view drop 2` takes the second term
    // off. When #97 removes the numbered views the number is free again.
    if let Some(n) = rest.strip_prefix("drop") {
        let n = n.trim();
        return n
            .parse::<usize>()
            .map(ViewTerm::Drop)
            .map_err(|_| ParseError::Bad(n.into(), "term number"));
    }

    // **The space is load-bearing.** `saved="mornings"` starts with `save`,
    // so a bare prefix test read a term naming a view as the verb that saves
    // one — caught by the round-trip test, which is what it is for.
    if let Some(spec) = rest
        .strip_prefix("levels")
        .filter(|r| r.is_empty() || r.starts_with(' '))
    {
        return Ok(ViewTerm::Levels(levels_spec(spec.trim())?));
    }
    if let Some(name) = rest
        .strip_prefix("save ")
        .or_else(|| (rest.trim_end() == "save").then_some(""))
    {
        let name = name.trim();
        if name.is_empty() {
            return Err(ParseError::Missing {
                cmd: "view save",
                what: "a name",
            });
        }
        return Ok(ViewTerm::Save(name.to_string()));
    }

    let (op, expr, first) = match rest.split_at(1) {
        ("+", tail) => (Op::Or, tail, false),
        ("&", tail) => (Op::And, tail, false),
        ("-", tail) => (Op::AndNot, tail, false),
        // No sign sets the view rather than adding to it, which is what
        // `:view in="dance"` means in §2.
        _ => (Op::Or, rest, true),
    };
    Ok(ViewTerm::Compose(op, Box::new(source(expr.trim())?), first))
}

/// What `:info` was pointed at — #129.
///
/// **Through the grammar the `:` line already has.** `in=` and a facet key are
/// what a view term spells, and reusing [`source`] is what stops this becoming
/// a second dialect that has to be kept in step with the first.
fn info_spec(rest: &str) -> Result<Option<crate::cmd::Named>, ParseError> {
    use crate::cmd::Named;
    use crate::model::about::Kind;
    use crate::view::What;

    let rest = rest.trim();
    if rest.is_empty() {
        return Ok(None);
    }
    // The exact form first: `recording:0192…` is not a filter term and would
    // only confuse the one below.
    if let Some(focus) = crate::model::focus::Focus::parse(rest) {
        return Ok(Some(Named::Exactly(focus)));
    }
    if let Some(name) = quoted_value(rest, "artist") {
        return Ok(Some(Named::Called(Kind::Artist, name)));
    }
    Ok(Some(match source(rest)? {
        What::Collection(name) => Named::Called(Kind::Collection, name),
        // A facet, on its own axis. `genre="Techno"` and `version="live"` are
        // the same shape and always were (#117).
        What::Where(filter) => {
            let (key, label) = facet_term(&filter.source)
                .ok_or_else(|| ParseError::Bad(rest.into(), "a thing to look up"))?;
            Named::Called(Kind::Concept(key), label)
        }
        // **A saved view is a definition, not a thing** — #96 said the same of
        // adding to one. What it *names* has a page; the name does not.
        What::Saved(name) => {
            return Err(ParseError::Bad(name, "a definition rather than a thing"));
        }
        What::Everything | What::Group(_) => {
            return Err(ParseError::Bad(rest.into(), "a thing to look up"));
        }
    }))
}

/// `genre="Techno"` split into its axis and its label.
fn facet_term(source: &str) -> Option<(&'static str, String)> {
    let (field, _) = source.split_once('=')?;
    let key = crate::model::facet::key_of(field.trim())?;
    let value = quoted_value(source, field.trim())?;
    (!value.is_empty()).then_some((key, value))
}

/// One term's source: a collection, a saved view, or a predicate.
///
/// **A bare word is refused rather than guessed at** (#119). `jazz` could name
/// a collection, a saved view or a genre concept, and the codebase already
/// settled that question for the filter language — `any` is an explicit
/// pseudo-field "so 'search everything' is explicit rather than a bare word
/// with implicit meaning". Three namespaces resolved by guessing would be that
/// rule broken in the place it matters most.
fn source(expr: &str) -> Result<crate::view::What, ParseError> {
    use crate::view::What;

    if let Some(name) = quoted_value(expr, "in") {
        return Ok(What::Collection(name));
    }
    if let Some(name) = quoted_value(expr, "saved") {
        return Ok(What::Saved(name));
    }
    // **`all` is a keyword, not a bare word**, because it is already the
    // written form of `What::Everything` — and without it the round trip was
    // broken where it matters most: `:view -in="Christmas"` normalises to
    // `all -in="Christmas"`, so *every* stack beginning with an exclusion
    // failed to parse back, and a saved view of one reported as missing.
    if expr == "all" {
        return Ok(What::Everything);
    }
    // A word on its own is not a field, and the filter parser's "unknown
    // field" would not say what the two ways of naming a group are.
    if !expr.is_empty()
        && expr
            .chars()
            .all(|c| c.is_alphanumeric() || c == '_' || c == '-' || c == ' ')
    {
        return Err(ParseError::Bare(expr.to_string()));
    }
    Ok(What::Where(Box::new(crate::query::filter::Filter::parse(
        expr,
    )?)))
}

/// `key="value"` or `key=value`, if this is that key.
fn quoted_value(expr: &str, key: &str) -> Option<String> {
    let rest = expr.strip_prefix(key)?.trim_start();
    let rest = rest.strip_prefix('=')?.trim();
    Some(
        match rest.strip_prefix('"').and_then(|r| r.strip_suffix('"')) {
            Some(inner) => inner.to_string(),
            None => rest.to_string(),
        },
    )
}

/// Take the key field, which may be a quoted sequence (`"g g"`) or a single
/// key. Returns the key text and whatever follows.
///
/// Quoting is what makes a chord expressible on one line: without it there is
/// no way to tell where the keys stop and the command starts.
fn take_keys(s: &str) -> (String, &str) {
    let s = s.trim();
    if let Some(rest) = s.strip_prefix('"')
        && let Some(end) = rest.find('"')
    {
        return (rest[..end].to_string(), rest[end + 1..].trim_start());
    }
    let (word, rest) = split_word(s);
    (word.to_string(), rest)
}

fn split_word(s: &str) -> (&str, &str) {
    match s.trim().split_once(char::is_whitespace) {
        Some((a, b)) => (a, b),
        None => (s.trim(), ""),
    }
}

fn optional_path(rest: &str) -> Option<PathBuf> {
    (!rest.is_empty()).then(|| PathBuf::from(unquote(rest)))
}

fn unquote(s: &str) -> String {
    let b = s.as_bytes();
    if b.len() >= 2
        && ((b[0] == b'"' && b[b.len() - 1] == b'"') || (b[0] == b'\'' && b[b.len() - 1] == b'\''))
    {
        return s[1..s.len() - 1].to_string();
    }
    s.replace("\\ ", " ")
}

/// `speed +4`, `speed -2.5`, `speed 0`, with or without a `%` — a percentage away from
/// the record as cut (#405). Refused outside ±16, the pitch fader's range, rather than
/// clamped silently: a typo of `speed 40` should say so, not play at +16.
/// `eq low kill`, `eq mid -6`, `eq high +3`, `eq flat`, `eq all kill` — #409. A level in dB
/// from −60 to +6, the strip's range; past it is refused by name rather than clamped.
fn eq_spec(rest: &str) -> Result<Command, ParseError> {
    let mut words = rest.split_whitespace();
    let (band, level) = match (words.next(), words.next(), words.next()) {
        (Some("flat"), None, None) => return Ok(Command::Eq(None, EqLevel::Db(0.0))),
        (Some(band), Some(level), None) => (band, level),
        _ => {
            return Err(ParseError::Bad(
                rest.trim().into(),
                "eq <low|mid|high|all> <kill|dB|-100%..100%>, or eq flat",
            ));
        }
    };
    let band = match band {
        "all" => None,
        b => Some(
            crate::audio::Band::parse(b)
                .ok_or_else(|| ParseError::Bad(b.into(), "band: low, mid, high or all"))?,
        ),
    };
    let level = match level {
        "kill" => EqLevel::Kill,
        // **A knob's travel, -100 to 100** (#503): what the mixer's field types, and the
        // same taper `=` and `-` step it by. -100 is the kill.
        text if text.ends_with('%') => {
            let at: f64 = text
                .trim_end_matches('%')
                .parse()
                .map_err(|_| ParseError::Bad(text.into(), "a travel from -100% to 100%"))?;
            if !(-100.0..=100.0).contains(&at) {
                return Err(ParseError::Bad(text.into(), "a travel from -100% to 100%"));
            }
            match crate::cmd::param::taper::db(at) {
                None => EqLevel::Kill,
                Some(db) => EqLevel::Db(db as f32),
            }
        }
        text => {
            let db: f32 = text
                .trim_end_matches("db")
                .trim_end_matches("dB")
                .parse()
                .map_err(|_| ParseError::Bad(text.into(), "a level in dB, or kill"))?;
            if !(-60.0..=6.0).contains(&db) {
                return Err(ParseError::Bad(text.into(), "a level from -60 to +6 dB"));
            }
            EqLevel::Db(db)
        }
    };
    Ok(Command::Eq(band, level))
}

/// `sweep -40`, `sweep +25`, `sweep 0`: a percentage of the filter knob — #409.
/// `record`, `record stop` — #412.
fn record_spec(rest: &str) -> Result<bool, ParseError> {
    match rest.trim() {
        "" | "start" => Ok(true),
        "stop" => Ok(false),
        other => Err(ParseError::Bad(other.into(), "record, or record stop")),
    }
}

/// `a play`, `b load force`, `a seek +8`, `b fader 80` — #416. The deck, then a verb, then
/// the verb's argument spelled as the player's own verb spells it.
/// **A jump as the `:` line says it** — #226: the verb its target is spelled with, and its `when`
/// after it unless it is the motion's own.
fn jump_said(jump: &gmuse_engine::instruction::Jump) -> String {
    use gmuse_engine::instruction::To;
    let signed = |n: f64| {
        if n > 0.0 {
            format!("+{n}")
        } else {
            format!("{n}")
        }
    };
    let said = match jump.to {
        To::Time(crate::audio::SeekTo::Absolute(at)) => {
            format(&Command::Seek(SeekSpec::Absolute(at.as_secs_f64())))
        }
        To::Time(crate::audio::SeekTo::Relative(by)) => {
            format(&Command::Seek(SeekSpec::Relative(by)))
        }
        To::Beats(beats) => format!("jump {}", signed(beats)),
        To::Jog(by) => format!("jog {}", signed(by)),
        To::Mark(c) => format!("recall {c}"),
        To::By(unit, by) => format!("move {} {}", unit.label(), signed(by)),
        To::Address(address) => format!("go {}", address.label()),
        To::Back => "back".into(),
        To::Older => "older".into(),
    };
    said + &when_said(jump.when)
}

/// **A `when` as the `:` line ends with it** — #226; nothing for the motion's own.
fn when_said(when: gmuse_engine::instruction::When) -> String {
    use gmuse_engine::instruction::When;
    match when {
        When::Natural => String::new(),
        When::Now => " now".into(),
        When::Next(unit) => format!(" next {}", unit.label()),
    }
}

/// **A jump's `when`, said at the end of the line** — #226: `now`, or `next` and a unit. Taken
/// off before the verb is read, so `go bar 33 next bar` reads `go bar 33`.
fn timing(rest: &str) -> (&str, Option<gmuse_engine::instruction::When>) {
    use gmuse_engine::instruction::{Unit, When};
    let rest = rest.trim_end();
    let words: Vec<&str> = rest.split_whitespace().collect();
    let cut = |n: usize| {
        // The line up to the last `n` words, by where the first of them starts.
        let keep = words.len() - n;
        let mut at = 0;
        for word in &words[..keep] {
            at = rest[at..].find(word).map_or(at, |i| at + i + word.len());
        }
        rest[..at].trim_end()
    };
    match words.as_slice() {
        [.., "now"] => (cut(1), Some(When::Now)),
        [.., "next", unit] => match Unit::parse(unit) {
            Some(unit) => (cut(2), Some(When::Next(unit))),
            None => (rest, None),
        },
        _ => (rest, None),
    }
}

/// **`seek`'s spec as a place in the track** — #226. A time before the top is the top.
fn seek_to(spec: SeekSpec) -> crate::audio::SeekTo {
    match spec {
        SeekSpec::Absolute(secs) => {
            crate::audio::SeekTo::Absolute(std::time::Duration::from_secs_f64(secs.max(0.0)))
        }
        SeekSpec::Relative(by) => crate::audio::SeekTo::Relative(by),
    }
}

fn deck_spec(rest: &str) -> Result<(crate::audio::deck::DeckId, crate::cmd::DeckVerb), ParseError> {
    use crate::cmd::DeckVerb;
    const VERBS: &str = "deck verb: load, play, pause, toggle, cue, seek, speed, fader, pfl, sync, keylock, jump, trim, eq, sweep, jog, mark, recall, ghost, move, phrase, go, back or older";
    let rest = rest.trim();
    let (which, rest) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
    if which.is_empty() {
        return Err(ParseError::Missing {
            cmd: "deck",
            what: "a deck, a or b",
        });
    }
    let deck = crate::audio::deck::DeckId::parse(which)
        .ok_or_else(|| ParseError::Bad(which.into(), "deck, a or b"))?;
    let (rest, when) = timing(rest.trim());
    let (verb, arg) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
    let arg = arg.trim();
    let bare = |verb: DeckVerb| {
        if arg.is_empty() {
            Ok(verb)
        } else {
            Err(ParseError::Bad(
                arg.into(),
                "deck verb with nothing after it",
            ))
        }
    };
    let verb = match verb {
        "" => {
            return Err(ParseError::Missing {
                cmd: "deck",
                what: "a verb: load, play, pause, toggle, cue, seek, speed, fader or pfl",
            });
        }
        "load" => match arg {
            "" => DeckVerb::Load { force: false },
            "force" => DeckVerb::Load { force: true },
            other => {
                return Err(ParseError::Bad(
                    other.into(),
                    "deck load, or deck load force",
                ));
            }
        },
        "play" => bare(DeckVerb::Play)?,
        "pause" => bare(DeckVerb::Pause)?,
        "toggle" => bare(DeckVerb::Toggle)?,
        "cue" => bare(DeckVerb::Cue)?,
        "seek" => DeckVerb::jump(gmuse_engine::instruction::To::Time(seek_to(seek_spec(
            arg,
        )?))),
        "speed" => DeckVerb::Speed(speed_spec(arg)?),
        "fader" => DeckVerb::Fader(vol_spec(arg)?),
        "pfl" => DeckVerb::Pfl(pfl_spec(arg)?),
        "sync" => DeckVerb::Sync(match arg.trim() {
            "" => None,
            "on" => Some(true),
            "off" => Some(false),
            other => return Err(ParseError::Bad(other.into(), "sync, on or off")),
        }),
        "keylock" => DeckVerb::KeyLock(match arg.trim() {
            "" => None,
            "on" => Some(true),
            "off" => Some(false),
            other => return Err(ParseError::Bad(other.into(), "keylock, on or off")),
        }),
        // **Signed, and whole or not**: half a beat is a real jump on a deck that is not
        // synced, and the grid says how long it is either way.
        // **The strip in the player's own words** (#452), through the player's parsers.
        "eq" => match eq_spec(arg)? {
            Command::Eq(band, level) => DeckVerb::Eq(band, level),
            _ => return Err(ParseError::Bad(arg.into(), "eq, a band and a level")),
        },
        "sweep" => DeckVerb::Sweep(sweep_spec(arg)?),
        "kill" => DeckVerb::Kill(band_of(arg.trim())?),
        "jog" => {
            let text = arg.trim();
            match text.trim_start_matches('+').parse::<f64>() {
                Ok(by) if by.is_finite() && by != 0.0 => {
                    DeckVerb::jump(gmuse_engine::instruction::To::Jog(by))
                }
                _ => {
                    return Err(ParseError::Bad(
                        text.into(),
                        "jog and a number of steps, like -1 or +4",
                    ));
                }
            }
        }
        // **A motion** (#518): a unit and a number of steps, signed or forward.
        "move" => {
            let mut words = arg.split_whitespace();
            let unit = words
                .next()
                .and_then(gmuse_engine::instruction::Unit::parse)
                .ok_or_else(|| {
                    ParseError::Bad(arg.into(), "move beat, bar or phrase, and steps")
                })?;
            let steps = match words.next() {
                None => 1.0,
                Some(n) => match n.trim_start_matches('+').parse::<f64>() {
                    Ok(by) if by.is_finite() && by != 0.0 => by,
                    _ => {
                        return Err(ParseError::Bad(
                            n.into(),
                            "move and a number of steps, like -1 or +4",
                        ));
                    }
                },
            };
            if words.next().is_some() {
                return Err(ParseError::Bad(arg.into(), "move, a unit, and steps"));
            }
            DeckVerb::jump(gmuse_engine::instruction::To::By(unit, steps))
        }
        "phrase" if arg.trim() == "start" => DeckVerb::PhraseStart,
        "downbeat" => DeckVerb::Downbeat,
        "delmarks" => DeckVerb::DelMarks(marks_spec(arg)?),
        "delmarks!" => DeckVerb::DelMarks(crate::cmd::ALL_BUT_THE_OUT),
        "phrase" => DeckVerb::Phrase(phrase_spec(arg)?),
        "go" => DeckVerb::jump(gmuse_engine::instruction::To::Address(go_spec(arg)?)),
        "back" => bare(DeckVerb::jump(gmuse_engine::instruction::To::Back))?,
        "loop" => DeckVerb::Loop(loop_spec(arg)?),
        "rehearse" => DeckVerb::Rehearse(rehearse_spec(arg)?),
        "land" => DeckVerb::Land(letter_spec(arg)?),
        "runway" => DeckVerb::Runway(
            arg.trim()
                .trim_start_matches('+')
                .parse::<i32>()
                .ok()
                .filter(|n| *n != 0 && n.abs() <= 64)
                .ok_or(ParseError::Bad(arg.into(), "runway and phrases: +1, -1"))?,
        ),
        "older" => bare(DeckVerb::jump(gmuse_engine::instruction::To::Older))?,
        // **The ghost** (#514): a switch, a time, or a signed number of steps — the sign is
        // what tells `ghost +8` (move it) from `ghost 8` (eight seconds in).
        "ghost" => DeckVerb::Ghost(match arg {
            "" => crate::cmd::GhostSpec::Switch(None),
            "on" => crate::cmd::GhostSpec::Switch(Some(true)),
            "off" => crate::cmd::GhostSpec::Switch(Some(false)),
            "play" => crate::cmd::GhostSpec::Play(Some(true)),
            "pause" => crate::cmd::GhostSpec::Play(Some(false)),
            "toggle" => crate::cmd::GhostSpec::Play(None),
            "cue" => crate::cmd::GhostSpec::Cue,
            "keep" => crate::cmd::GhostSpec::Keep,
            signed if signed.starts_with(['+', '-']) => {
                match signed.trim_start_matches('+').parse::<f64>() {
                    Ok(by) if by.is_finite() && by != 0.0 => crate::cmd::GhostSpec::By(by),
                    _ => {
                        return Err(ParseError::Bad(
                            signed.into(),
                            "ghost and a number of steps, like -4 or +32",
                        ));
                    }
                }
            }
            time => crate::cmd::GhostSpec::At(clock(time).ok_or_else(|| {
                ParseError::Bad(
                    time.into(),
                    "ghost, on, off, play, pause, toggle, cue, a time, or steps like +4",
                )
            })?),
        }),
        "mark" => DeckVerb::Mark(
            letter_spec(arg)?.ok_or(ParseError::Bad(arg.into(), "mark and a letter"))?,
        ),
        "recall" => DeckVerb::jump(gmuse_engine::instruction::To::Mark(
            letter_spec(arg)?.ok_or(ParseError::Bad(arg.into(), "recall and a letter"))?,
        )),
        "trim" => {
            let text = arg.trim().trim_end_matches("dB").trim();
            match text.trim_start_matches('+').parse::<f32>() {
                Ok(db) if db.is_finite() => DeckVerb::Trim(db),
                _ => {
                    return Err(ParseError::Bad(
                        text.into(),
                        "trim and a level in dB, like -3.5",
                    ));
                }
            }
        }
        "jump" => {
            let text = arg.trim();
            match text.trim_start_matches('+').parse::<f64>() {
                Ok(beats) if beats.is_finite() && beats != 0.0 => {
                    DeckVerb::jump(gmuse_engine::instruction::To::Beats(beats))
                }
                _ => {
                    return Err(ParseError::Bad(
                        text.into(),
                        "jump and a number of beats, like -8 or +4",
                    ));
                }
            }
        }
        other => return Err(ParseError::Bad(other.into(), VERBS)),
    };
    // **A `when` is a jump's** (#226): said after anything else, it is a mistake to say so.
    let verb = match (verb, when) {
        (DeckVerb::Jump(jump), Some(when)) => {
            DeckVerb::Jump(gmuse_engine::instruction::Jump { when, ..jump })
        }
        (_, Some(_)) => {
            return Err(ParseError::Bad(
                rest.into(),
                "now or next beat, bar or phrase, after a motion",
            ));
        }
        (verb, None) => verb,
    };
    Ok((deck, verb))
}

/// `step +`, `step -`, `step ++`, `step --` — #423. Its own function so the verb scan over
/// `command` does not read a sign as a verb.
fn step_spec(rest: &str) -> Result<Command, ParseError> {
    let (up, large) = match rest.trim() {
        "+" => (true, false),
        "-" => (false, false),
        "++" => (true, true),
        "--" => (false, true),
        other => return Err(ParseError::Bad(other.into(), "step +, -, ++ or --")),
    };
    Ok(Command::Step { up, large })
}

/// `pfl`, `pfl on`, `pfl off` — #412. Bare flips it.
/// **A mark's letter** — #467: none, or one of `a` to `z`.
/// **Which hot cues `delmarks` takes away**: letters and ranges, as vim's `:delmarks` reads
/// them — `d`, `abc`, `a-d`, `a-c x` — as a bit a letter, `a` the lowest. Nothing named is a
/// mistake, not a request for nothing.
fn marks_spec(rest: &str) -> Result<u32, ParseError> {
    let bad = || {
        ParseError::Bad(
            rest.trim().into(),
            "delmarks and letters: d, a-d, or delmarks!",
        )
    };
    let letters: Vec<char> = rest.chars().filter(|c| !c.is_whitespace()).collect();
    let mut mask = 0u32;
    let mut i = 0;
    while i < letters.len() {
        let from = letters[i];
        if !from.is_ascii_lowercase() {
            return Err(bad());
        }
        let to = if letters.get(i + 1) == Some(&'-') {
            let to = *letters.get(i + 2).ok_or_else(bad)?;
            if !to.is_ascii_lowercase() || to < from {
                return Err(bad());
            }
            i += 3;
            to
        } else {
            i += 1;
            from
        };
        for c in from..=to {
            mask |= 1 << (c as u8 - b'a');
        }
    }
    if mask == 0 {
        return Err(bad());
    }
    Ok(mask)
}

fn letter_spec(rest: &str) -> Result<Option<char>, ParseError> {
    let text = rest.trim();
    let mut chars = text.chars();
    match (chars.next(), chars.next()) {
        (None, _) => Ok(None),
        (Some(c), None) if c.is_ascii_lowercase() => Ok(Some(c)),
        _ => Err(ParseError::Bad(text.into(), "a letter, a to z")),
    }
}

fn pfl_spec(rest: &str) -> Result<Option<bool>, ParseError> {
    match rest.trim() {
        "" => Ok(None),
        "on" => Ok(Some(true)),
        "off" => Ok(Some(false)),
        other => Err(ParseError::Bad(other.into(), "pfl, on or off")),
    }
}

/// `low`, `mid` or `high` — a band of an isolator.
fn band_of(word: &str) -> Result<crate::audio::Band, ParseError> {
    crate::audio::Band::parse(word)
        .ok_or_else(|| ParseError::Bad(word.into(), "band: low, mid or high"))
}

/// **`link`, `link off`, `link low`, `link fader on`** — #677.
fn link_spec(rest: &str) -> Result<Command, ParseError> {
    use crate::audio::mixing::Linked;
    let mut words = rest.split_whitespace();
    let switch = |word: Option<&str>| match word {
        None => Ok(None),
        Some("on") => Ok(Some(true)),
        Some("off") => Ok(Some(false)),
        Some(other) => Err(ParseError::Bad(other.into(), "on or off")),
    };
    let command = match words.next() {
        None => Command::Link(None, None),
        Some("on") => Command::Link(None, Some(true)),
        Some("off") => Command::Link(None, Some(false)),
        Some(knob) => Command::Link(
            Some(Linked::parse(knob).ok_or_else(|| {
                ParseError::Bad(knob.into(), "link low, mid, high, filter or fader")
            })?),
            switch(words.next())?,
        ),
    };
    match words.next() {
        None => Ok(command),
        Some(extra) => Err(ParseError::Bad(extra.into(), "link <knob> [on|off]")),
    }
}

/// `go start`, `go end`, `go first`, `go last`, `go bar 33` — #519.
fn go_spec(arg: &str) -> Result<gmuse_engine::instruction::Address, ParseError> {
    use gmuse_engine::instruction::Address;
    let mut words = arg.split_whitespace();
    let address = match (words.next(), words.next()) {
        (Some("start"), None) => Address::BarStart,
        (Some("end"), None) => Address::BarEnd,
        (Some("first"), None) => Address::First,
        (Some("last"), None) => Address::Last,
        (Some("next-mark"), None) => Address::NextMark,
        (Some("prev-mark"), None) => Address::PrevMark,
        (Some("bar"), Some(n)) => Address::Bar(
            n.parse::<i64>()
                .map_err(|_| ParseError::Bad(n.into(), "go bar and a bar number, like 33"))?,
        ),
        _ => {
            return Err(ParseError::Bad(
                arg.into(),
                "go start, end, first, last, or bar and a number",
            ));
        }
    };
    if words.next().is_some() {
        return Err(ParseError::Bad(arg.into(), "go and one address"));
    }
    Ok(address)
}

/// `follow page`, `follow scroll` — #548; bare turns one into the other.
fn follow_spec(rest: &str) -> Result<Option<crate::cmd::Follow>, ParseError> {
    Ok(match rest.trim() {
        "" => None,
        "page" => Some(crate::cmd::Follow::Page),
        "scroll" => Some(crate::cmd::Follow::Scroll),
        other => return Err(ParseError::Bad(other.into(), "follow, page or scroll")),
    })
}

/// `visual`, `visual on`, `visual off` — #537; bare turns it on or off.
fn visual_spec(rest: &str) -> Result<Option<bool>, ParseError> {
    match rest.trim() {
        "" => Ok(None),
        "on" => Ok(Some(true)),
        "off" => Ok(Some(false)),
        other => Err(ParseError::Bad(other.into(), "visual, on or off")),
    }
}

/// `zoom in`, `out`, `whole`, `phrase` — #545; bare is a phrase across.
fn zoom_spec(rest: &str) -> Result<crate::cmd::ZoomTo, ParseError> {
    Ok(match rest.trim() {
        "in" => crate::cmd::ZoomTo::In,
        "out" => crate::cmd::ZoomTo::Out,
        "whole" => crate::cmd::ZoomTo::Whole,
        "" | "phrase" => crate::cmd::ZoomTo::Phrase,
        other => {
            return Err(ParseError::Bad(
                other.into(),
                "zoom in, out, whole or phrase",
            ));
        }
    })
}

/// **A phrase length in bars** — #518: a whole number from 1 to 64, or nothing for the
/// default back.
/// `phrase keep`, `phrase 16 keep` — #538: `Some` when the line ends in `keep`, with the
/// number before it if there is one.
fn keep_spec(rest: &str) -> Result<Option<Option<u8>>, ParseError> {
    let Some(before) = rest.trim().strip_suffix("keep") else {
        return Ok(None);
    };
    let before = before.trim();
    if before.is_empty() {
        return Ok(Some(None));
    }
    phrase_spec(before).map(|bars| Some(Some(bars)))
}

fn phrase_spec(rest: &str) -> Result<u8, ParseError> {
    if rest.trim().is_empty() {
        return Ok(crate::audio::deck::PHRASE_BARS);
    }
    match rest.trim().parse::<u8>() {
        Ok(bars @ 1..=64) => Ok(bars),
        _ => Err(ParseError::Bad(
            rest.trim().into(),
            "phrase and a number of bars, 1 to 64",
        )),
    }
}

/// `keylock`, `keylock on`, `keylock off` — #501: bare flips it.
fn keylock_spec(rest: &str) -> Result<Option<bool>, ParseError> {
    match rest.trim() {
        "" => Ok(None),
        "on" => Ok(Some(true)),
        "off" => Ok(Some(false)),
        other => Err(ParseError::Bad(other.into(), "keylock, on or off")),
    }
}

fn sweep_spec(rest: &str) -> Result<f32, ParseError> {
    let text = rest.trim().trim_end_matches('%').trim();
    let pct: f32 = match text {
        "off" => 0.0,
        t => t.parse().map_err(|_| {
            ParseError::Bad(rest.trim().into(), "sweep, a percentage like -40 or +25")
        })?,
    };
    if !(-100.0..=100.0).contains(&pct) {
        return Err(ParseError::Bad(rest.trim().into(), "sweep within ±100"));
    }
    Ok(pct)
}

/// `tempo 128`, `tempo 127.5`, `tempo off` — #407. Read by the tag's parser, so a target
/// is a tempo by the same rule a track's is.
fn tempo_spec(rest: &str) -> Result<Option<f64>, ParseError> {
    match rest.trim() {
        "off" => Ok(None),
        text => crate::model::spine::Bpm::parse(text)
            .map(|b| Some(f64::from(b.hundredths()) / 100.0))
            .ok_or_else(|| ParseError::Bad(text.into(), "tempo in BPM, like 128, or off")),
    }
}

fn speed_spec(rest: &str) -> Result<f64, ParseError> {
    let text = rest.trim().trim_end_matches('%').trim();
    let pct: f64 = text
        .parse()
        .map_err(|_| ParseError::Bad(rest.trim().into(), "speed, a percentage like +4 or -2.5"))?;
    if !pct.is_finite() || pct.abs() > 16.0 {
        return Err(ParseError::Bad(rest.trim().into(), "speed within ±16%"));
    }
    Ok(pct)
}

/// `90`, `1:30`, `+10`, `-1:05`. The sign is what makes it relative, so `+0`
/// is a no-op rather than a jump to the start.
/// `loop from 1:04 to 1:12`, `loop on`, `loop off`, `loop toggle` — #574.
fn loop_spec(rest: &str) -> Result<gmuse_engine::instruction::LoopOp, ParseError> {
    use gmuse_engine::instruction::LoopOp;
    const SAY: &str =
        "loop and bars, from a time to a time, on, off, toggle, half, double, or move and laps";
    let words: Vec<&str> = rest.split_whitespace().collect();
    Ok(match words.as_slice() {
        ["on"] => LoopOp::On,
        ["off"] => LoopOp::Off,
        ["toggle"] | [] => LoopOp::Toggle,
        // **Changing one** (#577): halved, doubled, moved by its own length.
        ["half"] => LoopOp::Half,
        ["double"] => LoopOp::Double,
        ["move", n] => match n.trim_start_matches('+').parse::<f64>() {
            Ok(by) if by.is_finite() && by != 0.0 => LoopOp::Move(by),
            _ => return Err(ParseError::Bad((*n).into(), SAY)),
        },
        // **A number is bars from the bar the deck is in** (#575, L-5): `loop 4`.
        [n] if n.parse::<f64>().is_ok_and(|n| n.is_finite() && n > 0.0) => {
            LoopOp::Bars(n.parse().unwrap_or(1.0))
        }
        ["from", from, "to", to] => {
            let at = |t: &str| clock(t).ok_or_else(|| ParseError::Bad(t.into(), SAY));
            LoopOp::Range(at(from)?, at(to)?)
        }
        _ => return Err(ParseError::Bad(rest.into(), SAY)),
    })
}

/// `rehearse`, `rehearse on`, `rehearse off` — #532: bare turns it on or off.
fn rehearse_spec(rest: &str) -> Result<Option<bool>, ParseError> {
    match rest.trim() {
        "" => Ok(None),
        "on" => Ok(Some(true)),
        "off" => Ok(Some(false)),
        other => Err(ParseError::Bad(other.into(), "rehearse, on or off")),
    }
}

fn seek_spec(rest: &str) -> Result<SeekSpec, ParseError> {
    if rest.is_empty() {
        return Err(ParseError::Missing {
            cmd: "seek",
            what: "a time",
        });
    }
    let relative = rest.starts_with('+') || rest.starts_with('-');
    let negative = rest.starts_with('-');
    let body = rest.trim_start_matches(['+', '-']);
    let seconds = clock(body).ok_or_else(|| ParseError::Bad(rest.into(), "time"))?;
    let seconds = if negative { -seconds } else { seconds };
    Ok(if relative {
        SeekSpec::Relative(seconds)
    } else {
        SeekSpec::Absolute(seconds)
    })
}

/// `outer,inner` — the two fields a tree is grouped by.
///
/// Empty is the default pair, which is `artist,album`: `:view levels` puts the
/// tree back rather than being an error, because that is what somebody means
/// by it.
pub fn levels_spec(rest: &str) -> Result<crate::shelf::Levels, ParseError> {
    if rest.is_empty() {
        return Ok(crate::shelf::Levels::default());
    }
    // **`flat` is a level list of none**, which is what view 2 was.
    if rest == "flat" {
        return Ok(crate::shelf::Levels::Flat);
    }
    let (outer, inner) = rest.split_once(',').unwrap_or((rest, "album"));
    Ok(crate::shelf::Levels::By {
        outer: level(outer)?,
        inner: level(inner)?,
    })
}

/// One level: a field, optionally at a depth in its hierarchy (#79, #174).
///
/// `genre@1` is the broad term and `genre@2` the specific one — what the
/// `Broad; Style` tag convention imitates.
///
/// **Two kinds of field have a graph to climb, and they are different
/// graphs.** A facet climbs the codelist; an artist climbs the monikers, so
/// `file_under@1` is the act behind the credit — AFX and Aphex Twin on one
/// shelf, Adele on her own because she needs no relation to have one.
///
/// **On a number, `@` is a band width instead** — #138's tempo bands. `bpm@4` files 127.5
/// under `124–127` and `year@10` is a decade. One slot, read by the field: a hierarchy has
/// depths and a number has widths, and neither has the other. A text field with no
/// hierarchy still refuses it rather than silently ignoring it.
fn level(spec: &str) -> Result<crate::shelf::Level, ParseError> {
    use crate::query::format::Field;

    let spec = spec.trim();
    let (name, at) = match spec.split_once('@') {
        None => (spec, None),
        Some((name, depth)) => {
            let n = depth
                .trim()
                .parse::<u8>()
                .ok()
                .filter(|n| *n >= 1)
                .ok_or_else(|| {
                    ParseError::Bad(
                        depth.trim().into(),
                        "hierarchy level or band width, 1 or more",
                    )
                })?;
            (name.trim(), Some(n))
        }
    };
    let field = Field::parse(name).ok_or_else(|| ParseError::Bad(name.into(), "field"))?;
    let climbable = matches!(
        field,
        Field::Facet(_) | Field::Artist | Field::AlbumArtist | Field::FileUnder
    );
    let banded = field.kind() == crate::query::format::Kind::Number;
    if at.is_some() && !climbable && !banded {
        return Err(ParseError::Bad(
            spec.into(),
            "level on a field with no hierarchy and no number to band",
        ));
    }
    Ok(crate::shelf::Level { field, at })
}

/// Which picker: the library, or the groups you have made.
///
/// **A function rather than a nested match**, like `playlist_spec` — the verb
/// table's audit scans this file for match arms, and a sub-match inside the
/// dispatch reads as two more verbs.
fn picker_source(rest: &str) -> Result<crate::ui::picker::Source, ParseError> {
    match rest.trim() {
        "" | "tracks" => Ok(crate::ui::picker::Source::Tracks),
        "groups" => Ok(crate::ui::picker::Source::Groups),
        "views" => Ok(crate::ui::picker::Source::Views),
        "mixes" => Ok(crate::ui::picker::Source::Mixes),
        other => Err(ParseError::Bad(
            other.into(),
            "picker source — `tracks`, `groups`, `views` or `mixes`",
        )),
    }
}

/// `90`, `1:30`, `1:02:03`.
fn clock(s: &str) -> Option<f64> {
    let mut total = 0.0;
    for part in s.split(':') {
        let v: f64 = part.parse().ok()?;
        if v < 0.0 {
            return None;
        }
        total = total * 60.0 + v;
    }
    Some(total)
}
/// `open <name>`, `save <name>`, or `list`.
///
/// A bare name is **rejected** rather than treated as `open`. It was the
/// spelling for a day, and keeping it would mean a playlist called `save`
/// could never be opened — the ambiguity is small and permanent, and the error
/// names the replacement.
fn playlist_spec(rest: &str) -> Result<PlaylistSpec, ParseError> {
    let rest = rest.trim();
    if rest.is_empty() {
        return Ok(PlaylistSpec::List);
    }
    let (word, name) = match rest.split_once(char::is_whitespace) {
        Some((w, n)) => (w, n.trim()),
        None => (rest, ""),
    };
    let needs_name = |verb: &'static str| -> Result<String, ParseError> {
        if name.is_empty() {
            Err(ParseError::Missing {
                cmd: verb,
                what: "a playlist name",
            })
        } else {
            Ok(name.to_string())
        }
    };
    Ok(match word {
        "list" => PlaylistSpec::List,
        "open" => PlaylistSpec::Open(needs_name("playlist open")?),
        "new" => PlaylistSpec::New(needs_name("playlist new")?),
        "save" => PlaylistSpec::Save(needs_name("playlist save")?),
        "drop" => PlaylistSpec::Drop(needs_name("playlist drop")?),
        // **`sort` is a word, not a position**, because a name may have spaces in it and
        // `late night -rating` could split either way. The last ` sort ` is the one that
        // counts, so a name containing the word still works with an order after it.
        "rule" => {
            // The line arrives trimmed, so `best sort` with the order forgotten has
            // no trailing space to split on — and would otherwise save a rule called
            // "best sort".
            let (name, sort) = match name.rsplit_once(" sort ") {
                Some((n, s)) => (n.trim(), Some(s.trim())),
                None => match name.strip_suffix(" sort") {
                    Some(n) => (n.trim(), Some("")),
                    None => (name, None),
                },
            };
            if name.is_empty() {
                return Err(ParseError::Missing {
                    cmd: "playlist rule",
                    what: "a playlist name",
                });
            }
            let sort = match sort {
                Some("") => {
                    return Err(ParseError::Missing {
                        cmd: "playlist rule … sort",
                        what: "an order, like `-rating, artist`",
                    });
                }
                Some(s) => Some(crate::query::sort::Sort::parse(s)?),
                None => None,
            };
            PlaylistSpec::Rule {
                name: name.to_string(),
                sort,
            }
        }
        other => {
            return Err(ParseError::Bad(
                other.into(),
                "playlist action — try `open`, `new`, `save`, `rule`, `drop`, or `list`",
            ));
        }
    })
}

/// `:queue save <name>` — #321. `save` is the one action, and it needs a name.
fn queue_spec(rest: &str) -> Result<QueueSpec, ParseError> {
    let rest = rest.trim();
    let (word, name) = match rest.split_once(char::is_whitespace) {
        Some((w, n)) => (w, n.trim()),
        None => (rest, ""),
    };
    match word {
        "save" if !name.is_empty() => Ok(QueueSpec::Save(name.to_string())),
        "save" => Err(ParseError::Missing {
            cmd: "queue save",
            what: "a playlist name",
        }),
        other => Err(ParseError::Bad(
            other.into(),
            "queue action — try `save <name>`",
        )),
    }
}

/// `4`, `none`, or nothing at all.
///
/// A helper rather than a nested match inside `command`, like every other verb
/// that takes an argument — the test that keeps `VERBS` in step with the
/// parser reads that function's arms, and a nested match reads to it as more
/// verbs.
fn rate_spec(rest: &str) -> Result<RateSpec, ParseError> {
    Ok(match rest {
        "" => RateSpec::Report,
        "none" => RateSpec::Clear,
        // Zero is not a rating here either: `:rate 0` reads as setting a
        // value, and there is no such value. Same rule as `rating=0`.
        "0" => {
            return Err(ParseError::Bad(
                rest.into(),
                "rating — `rate none` clears it",
            ));
        }
        n => RateSpec::Set(
            n.parse::<u8>()
                .ok()
                .filter(|n| (1..=5).contains(n))
                .ok_or_else(|| ParseError::Bad(rest.into(), "rating, 1 to 5, or `none`"))?,
        ),
    })
}

/// `50`, `50%`, `+10`, `-5%`. Percentages, because that is what a volume is.
fn vol_spec(rest: &str) -> Result<VolSpec, ParseError> {
    if rest.is_empty() {
        return Err(ParseError::Missing {
            cmd: "vol",
            what: "a level",
        });
    }
    let relative = rest.starts_with('+') || rest.starts_with('-');
    let body = rest.trim_end_matches('%');
    let value: f32 = body
        .parse()
        .map_err(|_| ParseError::Bad(rest.into(), "volume"))?;
    Ok(if relative {
        VolSpec::Relative(value / 100.0)
    } else {
        VolSpec::Absolute(value / 100.0)
    })
}

fn setting_value(key: SettingKey, text: &str) -> Result<SettingValue, ParseError> {
    Ok(match key {
        // **Through `Scope::parse`, not a second copy of it.** This was its own
        // three-arm match, which knew `all`, `artist` and `album` — and stopped
        // knowing the whole set the moment #234 added `outer` and `inner`. One
        // declaration is the fix; the round-trip test is what caught it.
        SettingKey::Scope => SettingValue::Scope(
            Scope::parse(text).ok_or_else(|| ParseError::Bad(text.into(), "scope"))?,
        ),
        SettingKey::ReplayGain => SettingValue::ReplayGain(
            crate::cmd::ReplayGainMode::parse(text)
                .ok_or_else(|| ParseError::Bad(text.into(), "replaygain mode"))?,
        ),
        SettingKey::ResampleQuality => SettingValue::Quality(match text {
            "fast" => Quality::Fast,
            "balanced" => Quality::Balanced,
            "high" => Quality::High,
            _ => return Err(ParseError::Bad(text.into(), "resample quality")),
        }),
        // The one setting parsed as a number. Milliseconds, because that is
        // what it is — and a bad one names itself rather than falling through
        // to the boolean arm, where "300" would have been rejected as not a
        // boolean and said so.
        SettingKey::OnDeviceGone => SettingValue::OnDeviceGone(
            crate::audio::OnDeviceGone::parse(text)
                .ok_or_else(|| ParseError::Bad(text.into(), "pause or continue"))?,
        ),
        SettingKey::Routing => SettingValue::Routing(
            crate::audio::Routing::parse(text)
                .ok_or_else(|| ParseError::Bad(text.into(), "combined, split or separate"))?,
        ),
        SettingKey::CueMix => SettingValue::Percent(
            text.trim_end_matches('%')
                .parse::<u8>()
                .ok()
                .filter(|p| *p <= 100)
                .ok_or_else(|| ParseError::Bad(text.into(), "a percentage, 0 to 100"))?,
        ),
        SettingKey::WhichKeyDelay | SettingKey::PrevRestartsAfter => SettingValue::Millis(
            text.parse::<u16>()
                .map_err(|_| ParseError::Bad(text.into(), "milliseconds"))?,
        ),
        _ => SettingValue::Bool(match text {
            "true" | "yes" | "on" | "1" => true,
            "false" | "no" | "off" | "0" => false,
            _ => return Err(ParseError::Bad(text.into(), "boolean")),
        }),
    })
}

/// Render a command back to text, for view 7 and for saving an rc file.
///
/// Must round-trip through [`command`], or `:bind` shown in the settings view
/// would not be the binding that is actually in force.
/// **How a list of commands reads on one line** — #266.
///
/// `then` is a *display* word and not a parseable one, which is deliberate:
/// there is no command separator in this language, because one would collide
/// permanently with the free-form arguments `add`, `view` and the filters carry
/// — `view artist="A;B"` has no unambiguous reading. A macro is built from a
/// TOML list and shown like this; `:bind` still takes exactly one command.
pub fn one_line(cmds: &[Command]) -> String {
    cmds.iter().map(format).collect::<Vec<_>>().join(" then ")
}

pub fn format(cmd: &Command) -> String {
    match cmd {
        Command::Up => "up".into(),
        Command::Edit => "edit".into(),
        Command::Info(None) => "info".into(),
        Command::Info(Some(crate::cmd::Named::Exactly(focus))) => format!("info {focus}"),
        Command::Info(Some(crate::cmd::Named::Called(kind, name))) => {
            use crate::model::about::Kind;
            let field = match kind {
                Kind::Artist => "artist",
                Kind::Collection => "in",
                Kind::Concept(key) => key,
            };
            format!("info {field}={name:?}")
        }
        Command::Back => "back".into(),
        Command::Down => "down".into(),
        Command::Mode(m) => format!("mode {}", m.name()),
        Command::SeekPercent => "seek-percent".into(),
        Command::PageUp => "page-up".into(),
        Command::PageDown => "page-down".into(),
        Command::HalfPageUp => "half-page-up".into(),
        Command::HalfPageDown => "half-page-down".into(),
        Command::Top => "top".into(),
        Command::Bottom => "bottom".into(),
        Command::Activate => "activate".into(),
        Command::Descend => "descend".into(),
        Command::Fold(f) => format!("fold {}", f.name()),
        Command::Place(p) => format!("place {}", p.name()),
        Command::Go(m) => format!("go {}", m.name()),
        Command::Playing => "playing".into(),
        Command::ClearQueue => "clear-queue".into(),
        Command::Remove => "remove".into(),
        Command::RemoveToEnd => "remove-to-end".into(),
        Command::Yank => "yank".into(),
        Command::YankToEnd => "yank-to-end".into(),
        Command::Put { before: false } => "put".into(),
        Command::Put { before: true } => "put-before".into(),
        Command::PaneNext => "pane-next".into(),
        Command::PaneLeft => "pane-left".into(),
        Command::PaneRight => "pane-right".into(),
        Command::In { pane, cmd } => format!("in {} {}", pane.name(), format(cmd)),
        Command::Play => "play".into(),
        Command::Pause => "pause".into(),
        Command::Cue => "cue".into(),
        Command::CuePreview => "cue-preview".into(),
        Command::Next => "next".into(),
        Command::Prev => "prev".into(),
        Command::Eq(None, EqLevel::Db(_)) => "eq flat".into(),
        Command::Eq(None, EqLevel::Kill) => "eq all kill".into(),
        Command::Eq(Some(b), EqLevel::Kill) => format!("eq {} kill", b.label()),
        Command::Eq(Some(b), EqLevel::Db(db)) if *db > 0.0 => format!("eq {} +{db}", b.label()),
        Command::Eq(Some(b), EqLevel::Db(db)) => format!("eq {} {db}", b.label()),
        Command::Sweep(p) if *p > 0.0 => format!("sweep +{p}"),
        Command::Sweep(p) => format!("sweep {p}"),
        Command::Deck(deck, verb) => {
            use crate::cmd::DeckVerb;
            // The argument spelled by the player's own verb, so the two cannot drift.
            let said = match verb {
                DeckVerb::Load { force: false } => "load".into(),
                DeckVerb::Load { force: true } => "load force".into(),
                DeckVerb::Play => "play".into(),
                DeckVerb::Pause => "pause".into(),
                DeckVerb::Toggle => "toggle".into(),
                DeckVerb::Cue => "cue".into(),
                DeckVerb::Jump(jump) => jump_said(jump),
                DeckVerb::Speed(pct) => format(&Command::Speed(*pct)),
                DeckVerb::Fader(spec) => format(&Command::Vol(*spec)).replacen("vol", "fader", 1),
                DeckVerb::Pfl(to) => format(&Command::Pfl(*to)),
                DeckVerb::Sync(None) => "sync".into(),
                DeckVerb::Sync(Some(true)) => "sync on".into(),
                DeckVerb::Sync(Some(false)) => "sync off".into(),
                DeckVerb::KeyLock(None) => "keylock".into(),
                DeckVerb::KeyLock(Some(true)) => "keylock on".into(),
                DeckVerb::KeyLock(Some(false)) => "keylock off".into(),
                DeckVerb::Trim(db) if *db > 0.0 => format!("trim +{db}"),
                DeckVerb::Trim(db) => format!("trim {db}"),
                DeckVerb::Eq(band, level) => format(&Command::Eq(*band, *level)),
                DeckVerb::Sweep(pct) => format(&Command::Sweep(*pct)),
                DeckVerb::Kill(band) => format!("kill {}", band.label()),
                DeckVerb::Mark(c) => format!("mark {c}"),
                DeckVerb::Ghost(crate::cmd::GhostSpec::Switch(None)) => "ghost".into(),
                DeckVerb::Ghost(crate::cmd::GhostSpec::Switch(Some(true))) => "ghost on".into(),
                DeckVerb::Ghost(crate::cmd::GhostSpec::Switch(Some(false))) => "ghost off".into(),
                DeckVerb::Ghost(crate::cmd::GhostSpec::At(at)) => format!("ghost {at}"),
                DeckVerb::Ghost(crate::cmd::GhostSpec::By(by)) if *by > 0.0 => {
                    format!("ghost +{by}")
                }
                DeckVerb::Ghost(crate::cmd::GhostSpec::By(by)) => format!("ghost {by}"),
                DeckVerb::Ghost(crate::cmd::GhostSpec::Play(Some(true))) => "ghost play".into(),
                DeckVerb::Ghost(crate::cmd::GhostSpec::Play(Some(false))) => "ghost pause".into(),
                DeckVerb::Ghost(crate::cmd::GhostSpec::Play(None)) => "ghost toggle".into(),
                DeckVerb::Ghost(crate::cmd::GhostSpec::Cue) => "ghost cue".into(),
                DeckVerb::Ghost(crate::cmd::GhostSpec::Keep) => "ghost keep".into(),
                DeckVerb::Phrase(bars) => format!("phrase {bars}"),
                DeckVerb::PhraseStart => "phrase start".into(),
                DeckVerb::Downbeat => "downbeat".into(),
                DeckVerb::DelMarks(mask) if *mask == crate::cmd::ALL_BUT_THE_OUT => {
                    "delmarks!".into()
                }
                DeckVerb::DelMarks(mask) => format!(
                    "delmarks {}",
                    (b'a'..=b'z')
                        .filter(|c| mask & (1 << (c - b'a')) != 0)
                        .map(char::from)
                        .collect::<String>()
                ),
                DeckVerb::Runway(n) => format!("runway {n:+}"),
                DeckVerb::Land(None) => "land".into(),
                DeckVerb::Land(Some(mark)) => format!("land {mark}"),
                DeckVerb::Rehearse(None) => "rehearse".into(),
                DeckVerb::Rehearse(Some(true)) => "rehearse on".into(),
                DeckVerb::Rehearse(Some(false)) => "rehearse off".into(),
                DeckVerb::Loop(op) => match op {
                    gmuse_engine::instruction::LoopOp::On => "loop on".into(),
                    gmuse_engine::instruction::LoopOp::Off => "loop off".into(),
                    gmuse_engine::instruction::LoopOp::Toggle => "loop toggle".into(),
                    gmuse_engine::instruction::LoopOp::Range(from, to) => {
                        format!("loop from {from} to {to}")
                    }
                    gmuse_engine::instruction::LoopOp::Bars(n) => format!("loop {n}"),
                    gmuse_engine::instruction::LoopOp::Half => "loop half".into(),
                    gmuse_engine::instruction::LoopOp::Double => "loop double".into(),
                    gmuse_engine::instruction::LoopOp::Move(by) if *by > 0.0 => {
                        format!("loop move +{by}")
                    }
                    gmuse_engine::instruction::LoopOp::Move(by) => format!("loop move {by}"),
                },
            };
            format!("deck {} {said}", deck.label())
        }
        // **As the named deck's, with the target swapped** (#517), so the two cannot drift.
        Command::FocusedDeck(verb) => format(&Command::Deck(crate::audio::deck::DeckId::A, *verb))
            .replacen("deck a ", "deck focused ", 1),
        Command::OtherDeck(verb) => format(&Command::Deck(crate::audio::deck::DeckId::A, *verb))
            .replacen("deck a ", "deck other ", 1),
        Command::OtherOnce => "other".into(),
        Command::PhrasePick => "phrase-pick".into(),
        Command::PhraseKeep(None) => "phrase keep".into(),
        Command::PhraseKeep(Some(bars)) => format!("phrase {bars} keep"),
        Command::Visual(None) => "visual".into(),
        Command::Visual(Some(true)) => "visual on".into(),
        Command::Visual(Some(false)) => "visual off".into(),
        Command::Follow(None) => "follow".into(),
        Command::Follow(Some(crate::cmd::Follow::Page)) => "follow page".into(),
        Command::Follow(Some(crate::cmd::Follow::Scroll)) => "follow scroll".into(),
        Command::Zoom(to) => format!(
            "zoom {}",
            match to {
                crate::cmd::ZoomTo::In => "in",
                crate::cmd::ZoomTo::Out => "out",
                crate::cmd::ZoomTo::Whole => "whole",
                crate::cmd::ZoomTo::Phrase => "phrase",
            }
        ),
        Command::Enter(mode) => mode.label().into(),
        Command::Link(None, None) => "link".into(),
        Command::Link(None, Some(true)) => "link on".into(),
        Command::Link(None, Some(false)) => "link off".into(),
        Command::Link(Some(knob), None) => format!("link {}", knob.label()),
        Command::Link(Some(knob), Some(true)) => format!("link {} on", knob.label()),
        Command::Link(Some(knob), Some(false)) => format!("link {} off", knob.label()),
        Command::Focus(gmuse_engine::instruction::FocusTo::Next) => "focus next".into(),
        Command::Focus(gmuse_engine::instruction::FocusTo::To(focus)) => {
            format!("focus {}", focus.label())
        }
        Command::Record(true) => "record".into(),
        Command::Record(false) => "record stop".into(),
        Command::Pfl(None) => "pfl".into(),
        Command::Pfl(Some(true)) => "pfl on".into(),
        Command::Pfl(Some(false)) => "pfl off".into(),
        Command::KeyLock(None) => "keylock".into(),
        Command::KeyLock(Some(true)) => "keylock on".into(),
        Command::KeyLock(Some(false)) => "keylock off".into(),
        Command::Tempo(Some(t)) => format!("tempo {t}"),
        Command::Tempo(None) => "tempo off".into(),
        Command::Speed(p) if *p > 0.0 => format!("speed +{p}"),
        Command::Speed(p) => format!("speed {p}"),
        Command::Seek(SeekSpec::Absolute(s)) => format!("seek {s}"),
        Command::Seek(SeekSpec::Relative(s)) if *s >= 0.0 => format!("seek +{s}"),
        Command::Seek(SeekSpec::Relative(s)) => format!("seek {s}"),
        Command::Vol(VolSpec::Absolute(v)) => format!("vol {}%", v * 100.0),
        Command::Vol(VolSpec::Relative(v)) if *v >= 0.0 => format!("vol +{}%", v * 100.0),
        Command::Vol(VolSpec::Relative(v)) => format!("vol {}%", v * 100.0),
        Command::Add { target, path } => {
            let verb = match target {
                AddTarget::Library => "add",
                AddTarget::Playlist => "add-playlist",
                AddTarget::Queue => "add-queue",
                AddTarget::QueueNext => "add-queue-next",
                AddTarget::View => "add-view",
            };
            match path {
                Some(p) => format!("{verb} {}", p.display()),
                None => verb.into(),
            }
        }
        Command::Rescan => "rescan".into(),
        Command::Reshuffle => "reshuffle".into(),
        Command::Undo => "undo".into(),
        Command::Redo => "redo".into(),
        Command::Set { key, value } => format!("set {}={}", key.name(), value),
        Command::Toggle(key) => format!("toggle {}", key.name()),
        Command::Bind { ctx, key, cmds } => {
            let keys = keys::format_seq(key);
            let quoted = if key.len() > 1 {
                format!("\"{keys}\"")
            } else {
                keys
            };
            format!("bind {} {} {}", ctx.name(), quoted, one_line(cmds))
        }
        Command::Group { ctx, key, name } => {
            let keys = keys::format_seq(key);
            let quoted = if key.len() > 1 {
                format!("\"{keys}\"")
            } else {
                keys
            };
            format!("group {} {} {}", ctx.name(), quoted, name)
        }
        Command::Unbind { ctx, key } => {
            let keys = keys::format_seq(key);
            let quoted = if key.len() > 1 {
                format!("\"{keys}\"")
            } else {
                keys
            };
            format!("unbind {} {}", ctx.name(), quoted)
        }
        Command::View(v) => format!("view {}", *v as u8),
        Command::InfoWindow => "info-window".into(),
        Command::QueuePanel => "queue-panel".into(),
        Command::QueueNext => "queue-next".into(),
        Command::QueuePrev => "queue-prev".into(),
        Command::ViewNext => "view-next".into(),
        Command::ViewForward => "view-forward".into(),
        Command::ViewBack => "view-back".into(),
        Command::ViewPrev => "view-prev".into(),
        Command::ViewLast => "view-last".into(),
        Command::Rate(spec, what) => {
            let said = match spec {
                RateSpec::Report => "rate".to_string(),
                RateSpec::Clear => "rate none".into(),
                RateSpec::Set(n) => format!("rate {n}"),
            };
            match what {
                RateWhat::Playing => said,
                RateWhat::Here => format!("{said} here"),
            }
        }
        Command::Playlist(spec) => match spec {
            PlaylistSpec::List => "playlist list".into(),
            PlaylistSpec::Open(n) => format!("playlist open {n}"),
            PlaylistSpec::Save(n) => format!("playlist save {n}"),
            PlaylistSpec::New(n) => format!("playlist new {n}"),
            PlaylistSpec::Rule { name, sort: None } => format!("playlist rule {name}"),
            PlaylistSpec::Rule {
                name,
                sort: Some(sort),
            } => format!("playlist rule {name} sort {}", sort.source),
            PlaylistSpec::Drop(n) => format!("playlist drop {n}"),
        },
        Command::Queue(QueueSpec::Save(n)) => format!("queue save {n}"),
        Command::Collect(name) => format!("collect {name}"),
        Command::File(name) => match name {
            Some(name) => format!("file {name}"),
            None => "file".into(),
        },
        Command::Export(path) => format!("export {path}"),
        Command::Split(crate::ui::Axis::Horizontal) => "split".into(),
        Command::Split(crate::ui::Axis::Vertical) => "vsplit".into(),
        Command::Only => "only".into(),
        Command::OtherPane => "other-pane".into(),
        Command::Find(source) => match source {
            crate::ui::picker::Source::Tracks => "find".into(),
            crate::ui::picker::Source::Groups => "find groups".into(),
            crate::ui::picker::Source::Views => "find views".into(),
            crate::ui::picker::Source::Mixes => "find mixes".into(),
            // **Not a `:find` anybody types.** A handed-over set is opened by
            // `:info` finding several, so there is no line that produces one
            // and nothing for this to write back.
            crate::ui::picker::Source::Among(_) => "find".into(),
            // Opened by `:file` with no name, which is the line that writes it back.
            crate::ui::picker::Source::Crates => "file".into(),
            // `set routing` is the line that opens it. A mixer knob has no such line yet, so
            // it writes its name — not a `:find` anybody types, like `Among`.
            crate::ui::picker::Source::Values(crate::cmd::param::Knob::Setting(key)) => {
                format!("set {}", key.name())
            }
            crate::ui::picker::Source::Values(knob) => knob.param().name,
        },
        Command::Freeze(name) => format!("freeze {name}"),
        // Round-trips through `command`, which is what `:bind` shown in the
        // settings view depends on.
        Command::Compose(crate::cmd::ViewTerm::Clear) => "view".into(),
        Command::Compose(crate::cmd::ViewTerm::Drop(n)) => format!("view drop {n}"),
        Command::Compose(crate::cmd::ViewTerm::Compose(op, f, first)) => {
            let sign = if *first {
                ""
            } else {
                match op {
                    crate::model::view::Op::Or => "+",
                    crate::model::view::Op::And => "&",
                    crate::model::view::Op::AndNot => "-",
                }
            };
            format!("view {sign}{}", crate::view::written(f))
        }
        Command::Compose(crate::cmd::ViewTerm::Save(name)) => format!("view save {name}"),
        Command::Compose(crate::cmd::ViewTerm::Levels(l)) => {
            format!("view levels {}", l.written())
        }
        Command::Filter(None) => "filter".into(),
        Command::Filter(Some(f)) => format!("filter {}", f.source),
        Command::Search { pattern, dir } => match dir {
            SearchDir::Forward => format!("search {pattern}"),
            SearchDir::Backward => format!("rsearch {pattern}"),
        },
        Command::NoHighlight => "nohlsearch".into(),
        Command::SearchNext => "search-next".into(),
        Command::SearchPrev => "search-prev".into(),
        Command::Help => "help".into(),
        Command::Step { up, large } => format!(
            "step {}",
            match (up, large) {
                (true, false) => "+",
                (false, false) => "-",
                (true, true) => "++",
                (false, true) => "--",
            }
        ),
        Command::Reset => "reset".into(),
        Command::Nothing => "nothing".into(),
        Command::Kill(None) => "kill".into(),
        Command::Kill(Some(crate::cmd::param::Knob::Eq(b))) => format!("kill {}", b.label()),
        // Only the player's band is ever parsed into one; a deck's kill is a deck verb, and
        // anything else is the field under the cursor.
        Command::Kill(Some(_)) => "kill".into(),
        Command::MarkHere(None) => "mark".into(),
        Command::MarkHere(Some(c)) => format!("mark {c}"),
        Command::RecallHere(None, when) => format!("recall{}", when_said(*when)),
        Command::RecallHere(Some(c), when) => format!("recall {c}{}", when_said(*when)),
        Command::Choose => "choose".into(),
        Command::TypeValue => "type".into(),
        Command::Quit => "quit".into(),
        Command::Midi => "midi".into(),
        Command::QuitAll { force: false } => "qa".into(),
        Command::QuitAll { force: true } => "qa!".into(),
    }
}

#[cfg(test)]
mod tests {
    /// **`speed` is a percentage off the record as cut, and writes itself back** — #405.
    /// Refused past ±16 by name, because `speed 40` is a typo and playing at +16 would
    /// hide it.
    #[test]
    fn speed_is_a_percentage_within_the_pitch_range() {
        use crate::cmd::Command;
        for (line, pct) in [
            ("speed +4", 4.0),
            ("speed 4%", 4.0),
            ("speed -2.5", -2.5),
            ("speed 0", 0.0),
        ] {
            let got = super::command(line).expect(line);
            assert_eq!(got, Command::Speed(pct), "{line}");
            assert_eq!(
                super::command(&super::format(&got)).expect("round trip"),
                got,
                "{line} did not round-trip"
            );
        }
        for bad in ["speed 40", "speed -17", "speed fast", "speed"] {
            assert!(super::command(bad).is_err(), "{bad} was accepted");
        }
    }

    /// **`tempo` is a target in BPM, or off, and writes itself back** — #407.
    #[test]
    fn tempo_is_a_bpm_or_off() {
        use crate::cmd::Command;
        for (line, want) in [
            ("tempo 128", Some(128.0)),
            ("tempo 127.5", Some(127.5)),
            ("tempo off", None),
        ] {
            let got = super::command(line).expect(line);
            assert_eq!(got, Command::Tempo(want), "{line}");
            assert_eq!(
                super::command(&super::format(&got)).expect("round trip"),
                got
            );
        }
        for bad in ["tempo 0", "tempo fast", "tempo", "tempo 128.001"] {
            assert!(super::command(bad).is_err(), "{bad} was accepted");
        }
    }

    /// **`deck` parses, writes itself back, and refuses what it cannot mean** — #416. The
    /// arguments are the player's own verbs' spellings, so each is checked against what that
    /// verb parses to on its own rather than against a value written out here.
    /// **`delmarks` names letters, and refuses what is not one** — nothing named, a range run
    /// backwards, a digit; and `!` is every letter but `o`, the mix out.
    #[test]
    fn delmarks_names_letters_and_refuses_what_is_not_one() {
        for bad in ["delmarks", "delmarks d-a", "delmarks 1", "delmarks a-"] {
            assert!(super::command(bad).is_err(), "{bad} parsed");
        }
        let o = 1u32 << (b'o' - b'a');
        assert_eq!(crate::cmd::ALL_BUT_THE_OUT & o, 0, "! takes the out");
        assert_eq!(crate::cmd::ALL_BUT_THE_OUT.count_ones(), 25);
    }

    #[test]
    fn deck_parses_and_round_trips() {
        use crate::audio::deck::DeckId;
        use crate::cmd::{Command, DeckVerb};
        let player = |line: &str| super::command(line).expect(line);
        let seek = match player("seek -1:05") {
            Command::Seek(s) => s,
            other => panic!("{other:?}"),
        };
        let fader = match player("vol +5%") {
            Command::Vol(v) => v,
            other => panic!("{other:?}"),
        };
        for (line, want) in [
            (
                "deck a load",
                Command::Deck(DeckId::A, DeckVerb::Load { force: false }),
            ),
            (
                "deck B load force",
                Command::Deck(DeckId::B, DeckVerb::Load { force: true }),
            ),
            ("deck a play", Command::Deck(DeckId::A, DeckVerb::Play)),
            (
                "deck a runway +1",
                Command::Deck(DeckId::A, DeckVerb::Runway(1)),
            ),
            (
                "deck b runway -2",
                Command::Deck(DeckId::B, DeckVerb::Runway(-2)),
            ),
            (
                "deck b land",
                Command::Deck(DeckId::B, DeckVerb::Land(None)),
            ),
            (
                "deck b land d",
                Command::Deck(DeckId::B, DeckVerb::Land(Some('d'))),
            ),
            ("deck b pause", Command::Deck(DeckId::B, DeckVerb::Pause)),
            ("deck a toggle", Command::Deck(DeckId::A, DeckVerb::Toggle)),
            ("deck b cue", Command::Deck(DeckId::B, DeckVerb::Cue)),
            (
                "deck a seek -1:05",
                Command::Deck(
                    DeckId::A,
                    DeckVerb::jump(gmuse_engine::instruction::To::Time(seek_to(seek))),
                ),
            ),
            (
                "deck a speed -2.5",
                Command::Deck(DeckId::A, DeckVerb::Speed(-2.5)),
            ),
            (
                "deck b fader +5%",
                Command::Deck(DeckId::B, DeckVerb::Fader(fader)),
            ),
            ("deck b pfl", Command::Deck(DeckId::B, DeckVerb::Pfl(None))),
            (
                "deck a keylock on",
                Command::Deck(DeckId::A, DeckVerb::KeyLock(Some(true))),
            ),
            // **Motions and the phrase** (#518): a unit and steps, forward when unsigned.
            (
                "deck a move bar +4",
                Command::Deck(
                    DeckId::A,
                    DeckVerb::jump(gmuse_engine::instruction::To::By(
                        gmuse_engine::instruction::Unit::Bar,
                        4.0,
                    )),
                ),
            ),
            (
                "deck focused move beat -1",
                Command::FocusedDeck(DeckVerb::jump(gmuse_engine::instruction::To::By(
                    gmuse_engine::instruction::Unit::Beat,
                    -1.0,
                ))),
            ),
            (
                "deck b move phrase",
                Command::Deck(
                    DeckId::B,
                    DeckVerb::jump(gmuse_engine::instruction::To::By(
                        gmuse_engine::instruction::Unit::Phrase,
                        1.0,
                    )),
                ),
            ),
            (
                "deck a phrase 16",
                Command::Deck(DeckId::A, DeckVerb::Phrase(16)),
            ),
            ("phrase 32", Command::FocusedDeck(DeckVerb::Phrase(32))),
            ("phrase start", Command::FocusedDeck(DeckVerb::PhraseStart)),
            ("downbeat", Command::FocusedDeck(DeckVerb::Downbeat)),
            (
                "delmarks d",
                Command::FocusedDeck(DeckVerb::DelMarks(1 << 3)),
            ),
            (
                "delmarks a-c x",
                Command::FocusedDeck(DeckVerb::DelMarks(0b111 | 1 << 23)),
            ),
            (
                "delmarks!",
                Command::FocusedDeck(DeckVerb::DelMarks(crate::cmd::ALL_BUT_THE_OUT)),
            ),
            (
                "deck b delmarks o",
                Command::Deck(DeckId::B, DeckVerb::DelMarks(1 << 14)),
            ),
            (
                "deck a downbeat",
                Command::Deck(DeckId::A, DeckVerb::Downbeat),
            ),
            (
                "deck b phrase start",
                Command::Deck(DeckId::B, DeckVerb::PhraseStart),
            ),
            // **The jumplist and hot cues as motions** (#520).
            (
                "deck a back",
                Command::Deck(
                    DeckId::A,
                    DeckVerb::jump(gmuse_engine::instruction::To::Back),
                ),
            ),
            // **When, said after any motion** (#226).
            (
                "deck a recall b next bar",
                Command::Deck(
                    DeckId::A,
                    DeckVerb::Jump(gmuse_engine::instruction::Jump {
                        to: gmuse_engine::instruction::To::Mark('b'),
                        when: gmuse_engine::instruction::When::Next(
                            gmuse_engine::instruction::Unit::Bar,
                        ),
                    }),
                ),
            ),
            (
                "deck b go bar 33 next phrase",
                Command::Deck(
                    DeckId::B,
                    DeckVerb::Jump(gmuse_engine::instruction::Jump {
                        to: gmuse_engine::instruction::To::Address(
                            gmuse_engine::instruction::Address::Bar(33),
                        ),
                        when: gmuse_engine::instruction::When::Next(
                            gmuse_engine::instruction::Unit::Phrase,
                        ),
                    }),
                ),
            ),
            (
                "deck a jump -8 now",
                Command::Deck(
                    DeckId::A,
                    DeckVerb::Jump(gmuse_engine::instruction::Jump {
                        to: gmuse_engine::instruction::To::Beats(-8.0),
                        when: gmuse_engine::instruction::When::Now,
                    }),
                ),
            ),
            (
                "deck focused older",
                Command::FocusedDeck(DeckVerb::jump(gmuse_engine::instruction::To::Older)),
            ),
            (
                "deck b go next-mark",
                Command::Deck(
                    DeckId::B,
                    DeckVerb::jump(gmuse_engine::instruction::To::Address(
                        gmuse_engine::instruction::Address::NextMark,
                    )),
                ),
            ),
            // **Bar addresses** (#519).
            (
                "deck a go bar 33",
                Command::Deck(
                    DeckId::A,
                    DeckVerb::jump(gmuse_engine::instruction::To::Address(
                        gmuse_engine::instruction::Address::Bar(33),
                    )),
                ),
            ),
            (
                "deck focused go last",
                Command::FocusedDeck(DeckVerb::jump(gmuse_engine::instruction::To::Address(
                    gmuse_engine::instruction::Address::Last,
                ))),
            ),
            (
                "deck b go start",
                Command::Deck(
                    DeckId::B,
                    DeckVerb::jump(gmuse_engine::instruction::To::Address(
                        gmuse_engine::instruction::Address::BarStart,
                    )),
                ),
            ),
            // **The other deck, once** (#523).
            ("deck other toggle", Command::OtherDeck(DeckVerb::Toggle)),
            ("other", Command::OtherOnce),
            // **The focused deck** (#517): any deck verb, the target left to the engine.
            (
                "deck focused toggle",
                Command::FocusedDeck(DeckVerb::Toggle),
            ),
            (
                "deck focused jump -4",
                Command::FocusedDeck(DeckVerb::jump(gmuse_engine::instruction::To::Beats(-4.0))),
            ),
            (
                "deck focused ghost cue",
                Command::FocusedDeck(DeckVerb::Ghost(crate::cmd::GhostSpec::Cue)),
            ),
            // **The ghost** (#514): a switch, a time, or signed steps — `8` is a time and `+8`
            // a move, so the sign is what decides.
            (
                "deck a ghost",
                Command::Deck(
                    DeckId::A,
                    DeckVerb::Ghost(crate::cmd::GhostSpec::Switch(None)),
                ),
            ),
            (
                "deck b ghost off",
                Command::Deck(
                    DeckId::B,
                    DeckVerb::Ghost(crate::cmd::GhostSpec::Switch(Some(false))),
                ),
            ),
            (
                "deck a ghost 5:20",
                Command::Deck(DeckId::A, DeckVerb::Ghost(crate::cmd::GhostSpec::At(320.0))),
            ),
            (
                "deck a ghost 8",
                Command::Deck(DeckId::A, DeckVerb::Ghost(crate::cmd::GhostSpec::At(8.0))),
            ),
            (
                "deck a ghost +8",
                Command::Deck(DeckId::A, DeckVerb::Ghost(crate::cmd::GhostSpec::By(8.0))),
            ),
            (
                "deck b ghost -32",
                Command::Deck(DeckId::B, DeckVerb::Ghost(crate::cmd::GhostSpec::By(-32.0))),
            ),
            (
                "deck a ghost toggle",
                Command::Deck(
                    DeckId::A,
                    DeckVerb::Ghost(crate::cmd::GhostSpec::Play(None)),
                ),
            ),
            (
                "deck a ghost pause",
                Command::Deck(
                    DeckId::A,
                    DeckVerb::Ghost(crate::cmd::GhostSpec::Play(Some(false))),
                ),
            ),
            (
                "deck b ghost cue",
                Command::Deck(DeckId::B, DeckVerb::Ghost(crate::cmd::GhostSpec::Cue)),
            ),
            (
                "deck a pfl on",
                Command::Deck(DeckId::A, DeckVerb::Pfl(Some(true))),
            ),
            (
                "deck b sync",
                Command::Deck(DeckId::B, DeckVerb::Sync(None)),
            ),
            (
                "deck a sync off",
                Command::Deck(DeckId::A, DeckVerb::Sync(Some(false))),
            ),
            (
                "deck b jump -8",
                Command::Deck(
                    DeckId::B,
                    DeckVerb::jump(gmuse_engine::instruction::To::Beats(-8.0)),
                ),
            ),
            (
                "deck a jump +4",
                Command::Deck(
                    DeckId::A,
                    DeckVerb::jump(gmuse_engine::instruction::To::Beats(4.0)),
                ),
            ),
            (
                "deck a trim -3.5",
                Command::Deck(DeckId::A, DeckVerb::Trim(-3.5)),
            ),
            (
                "deck b trim +2",
                Command::Deck(DeckId::B, DeckVerb::Trim(2.0)),
            ),
            (
                "deck b eq low kill",
                Command::Deck(
                    DeckId::B,
                    DeckVerb::Eq(Some(crate::audio::Band::Low), crate::cmd::EqLevel::Kill),
                ),
            ),
            (
                "deck a sweep -40",
                Command::Deck(DeckId::A, DeckVerb::Sweep(-40.0)),
            ),
            (
                "deck a kill low",
                Command::Deck(DeckId::A, DeckVerb::Kill(crate::audio::Band::Low)),
            ),
        ] {
            let got = super::command(line).expect(line);
            assert_eq!(got, want, "{line}");
            assert_eq!(
                super::command(&super::format(&got)).expect("round trip"),
                got,
                "{line} wrote itself as {:?}",
                super::format(&got)
            );
        }
        for bad in [
            "deck",
            "deck c play",
            "deck a",
            "deck a scratch",
            "deck a kill",
            "deck a kill bass-ish",
            "deck a play now",
            "deck a pause now",
            "deck a toggle now",
            "deck a cue here",
            "deck a load quickly",
            "deck a speed +20",
            "deck a seek",
            "deck a pfl maybe",
            "deck a ghost maybe",
            "deck focused",
            "deck focused fly",
            "deck a move",
            "deck a move furlong 2",
            "deck a move bar 0",
            "deck a move bar 2 3",
            "deck a phrase 0",
            "deck a phrase 65",
            "phrase eight",
            "deck a go",
            "deck a go somewhere",
            "deck a go bar",
            "deck a go bar x",
            "deck a go first last",
            "deck a back later",
            // **A `when` is a jump's** (#226), and its unit one of the three.
            "deck a play now",
            "deck a recall b next century",
            "deck a older still",
            "other deck",
            "deck other",
            "deck a ghost +",
            "deck a ghost -0",
        ] {
            assert!(super::command(bad).is_err(), "{bad} was accepted");
        }
    }

    /// **`link` parses to a knob and a switch, and writes itself back** — #677. `link` alone
    /// is the knob under the cursor; `link on` and `link off`, every knob.
    #[test]
    fn link_parses_and_round_trips() {
        use crate::audio::mixing::Linked;
        for (line, want) in [
            ("link", Command::Link(None, None)),
            ("link on", Command::Link(None, Some(true))),
            ("link off", Command::Link(None, Some(false))),
            ("link low", Command::Link(Some(Linked::Low), None)),
            ("link bass on", Command::Link(Some(Linked::Low), Some(true))),
            (
                "link high off",
                Command::Link(Some(Linked::High), Some(false)),
            ),
            ("link sweep", Command::Link(Some(Linked::Filter), None)),
            ("link fader", Command::Link(Some(Linked::Fader), None)),
        ] {
            let got = super::command(line).unwrap_or_else(|e| panic!("{line}: {e:?}"));
            assert_eq!(got, want, "{line}");
            assert_eq!(
                super::command(&super::format(&got)).expect("round trip"),
                got,
                "{}",
                super::format(&got)
            );
        }
        for bad in [
            "link trim",
            "link low maybe",
            "link low on now",
            "link off low",
        ] {
            assert!(super::command(bad).is_err(), "{bad} was accepted");
        }
    }

    /// **`focus` parses to a target or the next, and writes itself back** — #516.
    #[test]
    fn focus_parses_and_round_trips() {
        use crate::audio::mixing::Focus;
        use gmuse_engine::instruction::FocusTo;
        for (line, want) in [
            ("focus", FocusTo::Next),
            ("focus next", FocusTo::Next),
            ("focus a", FocusTo::To(Focus::A)),
            ("focus B", FocusTo::To(Focus::B)),
            ("focus b ghost", FocusTo::To(Focus::BGhost)),
        ] {
            let got = super::command(line).unwrap_or_else(|e| panic!("{line}: {e:?}"));
            assert_eq!(got, Command::Focus(want), "{line}");
            assert_eq!(
                super::command(&super::format(&got)).expect("round trip"),
                got,
                "{}",
                super::format(&got)
            );
        }
        for bad in ["focus c", "focus a ghostly", "focus ghost"] {
            assert!(super::command(bad).is_err(), "{bad} was accepted");
        }
    }

    /// **`eq` and `sweep` parse, refuse what is out of range, and write themselves back** —
    /// #409.
    #[test]
    fn eq_and_sweep_parse_and_round_trip() {
        use crate::audio::Band;
        use crate::cmd::{Command, EqLevel};
        for (line, want) in [
            ("eq low kill", Command::Eq(Some(Band::Low), EqLevel::Kill)),
            ("eq mid -6", Command::Eq(Some(Band::Mid), EqLevel::Db(-6.0))),
            (
                "eq high +3",
                Command::Eq(Some(Band::High), EqLevel::Db(3.0)),
            ),
            ("eq bass 0", Command::Eq(Some(Band::Low), EqLevel::Db(0.0))),
            ("eq flat", Command::Eq(None, EqLevel::Db(0.0))),
            ("eq all kill", Command::Eq(None, EqLevel::Kill)),
            ("sweep -40", Command::Sweep(-40.0)),
            ("sweep +25%", Command::Sweep(25.0)),
            ("sweep off", Command::Sweep(0.0)),
            ("record", Command::Record(true)),
            ("record stop", Command::Record(false)),
            ("pfl", Command::Pfl(None)),
            ("pfl on", Command::Pfl(Some(true))),
            ("pfl off", Command::Pfl(Some(false))),
            ("keylock", Command::KeyLock(None)),
            ("keylock on", Command::KeyLock(Some(true))),
            ("keylock off", Command::KeyLock(Some(false))),
            (
                "set routing=split",
                Command::Set {
                    key: SettingKey::Routing,
                    value: SettingValue::Routing(crate::audio::Routing::Split),
                },
            ),
            (
                "set cue_mix=25",
                Command::Set {
                    key: SettingKey::CueMix,
                    value: SettingValue::Percent(25),
                },
            ),
        ] {
            let got = super::command(line).expect(line);
            assert_eq!(got, want, "{line}");
            assert_eq!(
                super::command(&super::format(&got)).expect("round trip"),
                got,
                "{line}"
            );
        }
        for bad in [
            "eq low",
            "eq sub -6",
            "eq low +12",
            "eq low loud",
            "sweep 150",
            "sweep wide",
            "pfl maybe",
            "record /tmp/x.wav",
            "set routing=quad",
            "set cue_mix=101",
            "eq",
        ] {
            assert!(super::command(bad).is_err(), "{bad} was accepted");
        }
    }

    /// **`genre@1` parses and writes itself back** — #79's spelling, and the
    /// round trip `:view levels` rests on.
    #[test]
    fn a_level_may_name_a_depth_in_the_hierarchy() {
        let parsed = |s: &str| match super::compose_term(s) {
            Ok(crate::cmd::ViewTerm::Levels(l)) => Ok(l),
            Ok(other) => panic!("not a levels term: {other:?}"),
            Err(e) => Err(e),
        };

        let both = parsed("levels genre@1,genre@2").expect("it parses");
        assert_eq!(both.written(), "genre@1,genre@2", "it did not write back");
        assert!(both.outer_is_multi(), "a facet level is still multi-valued");

        assert_eq!(
            parsed("levels genre,album").expect("plain").written(),
            "genre,album",
            "a level with no depth is unchanged"
        );

        // **A depth on text with no hierarchy is refused at the parse**, not
        // silently ignored: nothing in the model climbs a title.
        assert!(parsed("levels title@2,album").is_err());
        // And a level number has to be one or more — `@0` names nothing.
        assert!(parsed("levels genre@0,album").is_err());

        // **On a number, `@` is a band width** (#138), and it writes back too.
        let banded = parsed("levels bpm@4,album").expect("a tempo band parses");
        assert_eq!(banded.written(), "bpm@4,album");
        assert!(parsed("levels year@10,album").is_ok(), "a decade");
        assert!(parsed("levels bpm@0,album").is_err(), "a band of nothing");
    }

    /// **The flag and the `:` line are one parser** — #182.
    ///
    /// `shelf tree --levels` exists so a level has a reading outside the thing
    /// being read. That is only worth having if the flag understands exactly
    /// what `:view levels` understands, and the way to guarantee it is for
    /// there to be one function rather than two that agree today.
    #[test]
    fn the_tree_flag_reads_levels_the_way_the_colon_line_does() {
        // What `shelf tree` with no flag gives: the browser's own default, so
        // the command with nothing said draws the tree as it is drawn.
        assert_eq!(
            super::levels_spec("").expect("empty is the default"),
            crate::shelf::Levels::default(),
        );

        // A depth survives the flag, which is the case the issue is about.
        assert_eq!(
            super::levels_spec("genre@1,album")
                .expect("a depth parses")
                .written(),
            "genre@1,album",
        );

        // And the flag refuses what the line refuses, rather than falling back
        // to the default and drawing a tree nobody asked for.
        assert!(super::levels_spec("title@2,album").is_err());
        assert!(super::levels_spec("nosuchfield,album").is_err());

        // `flat` parses — it is a real `Levels` — and `pair()` is `None`,
        // which is what the command turns into "that is `shelf query`"
        // rather than a tree of one level.
        assert!(
            super::levels_spec("flat")
                .expect("flat parses")
                .pair()
                .is_none()
        );
    }

    use super::*;

    /// **A deck's loop on the line** — #574: from and to as times, `on`, `off`, `toggle` (and
    /// bare, which is toggle), each reading back as itself; anything else refused.
    #[test]
    fn a_decks_loop_is_said_on_the_line() {
        use crate::audio::deck::DeckId;
        use crate::cmd::DeckVerb;
        use gmuse_engine::instruction::LoopOp;
        assert_eq!(
            command("deck a loop from 1:04 to 72.5").unwrap(),
            Command::Deck(DeckId::A, DeckVerb::Loop(LoopOp::Range(64.0, 72.5)))
        );
        for (line, op) in [
            ("deck focused loop on", LoopOp::On),
            ("deck focused loop off", LoopOp::Off),
            ("deck focused loop toggle", LoopOp::Toggle),
            ("deck focused loop", LoopOp::Toggle),
        ] {
            assert_eq!(
                command(line).unwrap(),
                Command::FocusedDeck(DeckVerb::Loop(op)),
                "{line}"
            );
        }
        assert_eq!(
            command("deck a loop move -2").unwrap(),
            Command::Deck(DeckId::A, DeckVerb::Loop(LoopOp::Move(-2.0)))
        );
        assert!(
            command("deck a loop move 0").is_err(),
            "a move of nothing was taken"
        );
        for line in [
            "deck a loop on",
            "deck b loop from 64 to 72.5",
            "deck a loop half",
            "deck a loop double",
            "deck a loop move +1",
        ] {
            assert_eq!(
                format(&command(line).unwrap()),
                line,
                "{line} does not read back"
            );
        }
        for bad in [
            "deck a loop sideways",
            "deck a loop from 1:04",
            "deck a loop from x to 2",
        ] {
            assert!(command(bad).is_err(), "{bad} was taken");
        }
    }

    /// **`phrase keep` writes; `phrase 16` does not** — #538. A trailing `keep` is the one
    /// that writes, with the number before it set first; without it the line is the deck's
    /// verb, as it was. A bad number before `keep` is refused as one after `phrase` is.
    #[test]
    fn phrase_keep_is_the_one_that_writes() {
        assert_eq!(command("phrase keep").unwrap(), Command::PhraseKeep(None));
        assert_eq!(
            command("phrase 16 keep").unwrap(),
            Command::PhraseKeep(Some(16))
        );
        assert_eq!(
            command("phrase 16").unwrap(),
            Command::FocusedDeck(crate::cmd::DeckVerb::Phrase(16))
        );
        assert!(
            command("phrase 0 keep").is_err(),
            "a phrase of nothing was kept"
        );
        assert!(command("phrase lots keep").is_err());
        for line in ["phrase keep", "phrase 16 keep"] {
            let parsed = command(line).unwrap();
            assert_eq!(format(&parsed), line, "{line} does not read back as itself");
        }
    }
    use ratatui::crossterm::event::KeyCode;

    /// **`dj` and `listen` are the mode, and write themselves back** — #453.
    #[test]
    fn dj_and_listen_are_the_mode() {
        for (line, mode) in [
            ("dj", crate::audio::Mode::Dj),
            ("listen", crate::audio::Mode::Listen),
        ] {
            let got = command(line).expect(line);
            assert_eq!(got, Command::Enter(mode));
            assert_eq!(format(&got), line);
        }
    }

    #[test]
    fn blank_lines_and_comments_are_not_errors() {
        assert_eq!(line("").unwrap(), None);
        assert_eq!(line("   ").unwrap(), None);
        assert_eq!(line("# a comment").unwrap(), None);
        assert_eq!(line("  # indented").unwrap(), None);
    }

    #[test]
    fn short_aliases_and_canonical_names_agree() {
        for (short, long) in [
            ("play", "play"),
            ("pause", "pause"),
            ("cue", "cue"),
            ("next", "next"),
            ("prev", "prev"),
            ("q", "quit"),
        ] {
            assert_eq!(command(short).unwrap(), command(long).unwrap(), "{short}");
        }
    }

    #[test]
    fn seek_accepts_clock_times_and_signs() {
        assert_eq!(
            command("seek 90").unwrap(),
            Command::Seek(SeekSpec::Absolute(90.0))
        );
        assert_eq!(
            command("seek 1:30").unwrap(),
            Command::Seek(SeekSpec::Absolute(90.0))
        );
        assert_eq!(
            command("seek 1:02:03").unwrap(),
            Command::Seek(SeekSpec::Absolute(3723.0))
        );
        assert_eq!(
            command("seek +10").unwrap(),
            Command::Seek(SeekSpec::Relative(10.0))
        );
        assert_eq!(
            command("seek -10").unwrap(),
            Command::Seek(SeekSpec::Relative(-10.0))
        );
        assert_eq!(
            command("seek -1:05").unwrap(),
            Command::Seek(SeekSpec::Relative(-65.0))
        );
        // A signed zero stays relative, so it is a no-op rather than a rewind.
        assert_eq!(
            command("seek +0").unwrap(),
            Command::Seek(SeekSpec::Relative(0.0))
        );
        assert!(command("seek").is_err());
        assert!(command("seek soon").is_err());
    }

    #[test]
    fn replaygain_mode_parses() {
        use crate::cmd::ReplayGainMode;
        for (text, want) in [
            ("off", ReplayGainMode::Off),
            ("track", ReplayGainMode::Track),
            ("album", ReplayGainMode::Album),
            ("auto", ReplayGainMode::Auto),
        ] {
            assert_eq!(
                command(&format!("set replaygain={text}")).unwrap(),
                Command::Set {
                    key: SettingKey::ReplayGain,
                    value: SettingValue::ReplayGain(want),
                }
            );
        }
        assert!(command("set replaygain=loud").is_err());
    }

    /// A rating is 1 to 5 or `none` — the command language has no zero, just
    /// as the filter language has none.
    #[test]
    fn rate_takes_one_to_five_or_none() {
        assert_eq!(
            command("rate").unwrap(),
            Command::Rate(RateSpec::Report, RateWhat::Playing)
        );
        assert_eq!(
            command("freeze crate").unwrap(),
            Command::Freeze("crate".into())
        );
        assert_eq!(
            command("rate none").unwrap(),
            Command::Rate(RateSpec::Clear, RateWhat::Playing)
        );
        assert_eq!(
            command("rate 1").unwrap(),
            Command::Rate(RateSpec::Set(1), RateWhat::Playing)
        );
        assert_eq!(
            command("rate 5").unwrap(),
            Command::Rate(RateSpec::Set(5), RateWhat::Playing)
        );
        // `here` follows whatever came before it, and is a word rather than a suffix (#324).
        assert_eq!(
            command("rate 4 here").unwrap(),
            Command::Rate(RateSpec::Set(4), RateWhat::Here)
        );
        assert_eq!(
            command("rate none here").unwrap(),
            Command::Rate(RateSpec::Clear, RateWhat::Here)
        );
        assert_eq!(
            command("rate here").unwrap(),
            Command::Rate(RateSpec::Report, RateWhat::Here)
        );
        assert!(
            command("rate 4here").is_err(),
            "glued on, it is not the word"
        );

        // Zero is refused, and the message says what to write instead.
        let e = command("rate 0").unwrap_err().to_string();
        assert!(e.contains("rate none"), "{e}");

        assert!(command("rate 6").is_err());
        assert!(command("rate -1").is_err());
        assert!(command("rate lots").is_err());
    }

    #[test]
    fn volume_is_a_percentage() {
        assert_eq!(
            command("vol 50").unwrap(),
            Command::Vol(VolSpec::Absolute(0.5))
        );
        assert_eq!(
            command("vol 50%").unwrap(),
            Command::Vol(VolSpec::Absolute(0.5))
        );
        assert_eq!(
            command("vol +10%").unwrap(),
            Command::Vol(VolSpec::Relative(0.1))
        );
        assert_eq!(
            command("vol -5").unwrap(),
            Command::Vol(VolSpec::Relative(-0.05))
        );
        assert!(command("vol loud").is_err());
    }

    #[test]
    fn settings_are_typed_per_key() {
        assert_eq!(
            command("set shuffle=true").unwrap(),
            Command::Set {
                key: SettingKey::Shuffle,
                value: SettingValue::Bool(true)
            }
        );
        assert_eq!(
            command("set scope=album").unwrap(),
            Command::Set {
                key: SettingKey::Scope,
                value: SettingValue::Scope(Scope::Inner)
            }
        );
        assert_eq!(
            command("set resample_quality=high").unwrap(),
            Command::Set {
                key: SettingKey::ResampleQuality,
                value: SettingValue::Quality(Quality::High)
            }
        );
        assert_eq!(
            command("set on_device_gone=continue").unwrap(),
            Command::Set {
                key: SettingKey::OnDeviceGone,
                value: SettingValue::OnDeviceGone(crate::audio::OnDeviceGone::Continue)
            }
        );
        // A boolean value for an enum key is an error, not a silent default.
        assert!(command("set scope=true").is_err());
        assert!(command("set on_device_gone=true").is_err());
        assert!(command("set shuffle=maybe").is_err());
        assert!(command("set nosuchthing=1").is_err());
        // A key alone is a question, not an error: it opens a picker on its values (#422).
        assert_eq!(
            command("set shuffle").unwrap(),
            Command::Find(crate::ui::picker::Source::Values(
                crate::cmd::param::Knob::Setting(SettingKey::Shuffle)
            ))
        );
        assert!(command("set nosuchthing").is_err());
    }

    #[test]
    fn bind_nests_a_whole_command() {
        let got = command("bind common ^n next").unwrap();
        assert_eq!(
            got,
            Command::Bind {
                ctx: Context::Common,
                key: vec![keys::Key::ctrl(KeyCode::Char('n'))],
                cmds: vec![Command::Next],
            }
        );

        // Including one with arguments of its own.
        let got = command("bind library J seek +30").unwrap();
        let Command::Bind { cmds, .. } = got else {
            panic!("not a bind")
        };
        assert_eq!(cmds, vec![Command::Seek(SeekSpec::Relative(30.0))]);
    }

    #[test]
    fn bind_reports_what_is_missing() {
        assert!(matches!(
            command("bind common ^n"),
            Err(ParseError::Missing { cmd: "bind", .. })
        ));
        assert!(command("bind nosuchview j play").is_err());
        assert!(command("bind common notakey play").is_err());
    }

    /// §9's M6 criterion: a rebinding must survive a trip through the rc file.
    #[test]
    fn every_command_round_trips_through_text() {
        // Built from `Fold::ALL` rather than listed, so a new fold form is
        // covered the moment it exists.
        let mut samples: Vec<Command> = Fold::ALL.iter().copied().map(Command::Fold).collect();
        samples.extend(Place::ALL.iter().copied().map(Command::Place));
        samples.extend(crate::cmd::Mode::ALL.iter().copied().map(Command::Mode));
        samples.push(Command::SeekPercent);
        samples.extend(Motion::ALL.iter().copied().map(Command::Go));
        samples.push(Command::Playing);
        // #323's two forms, the order being the one that can be lost on the way back.
        samples.extend([
            Command::Playlist(PlaylistSpec::Rule {
                name: "late night".into(),
                sort: Some(crate::query::sort::Sort::parse("-rating, artist").unwrap()),
            }),
            Command::Playlist(PlaylistSpec::Rule {
                name: "best".into(),
                sort: None,
            }),
            Command::Playlist(PlaylistSpec::Drop("best".into())),
        ]);
        // #324: `here` names the cursor, and must survive the way back.
        samples.extend([
            Command::Rate(RateSpec::Set(4), RateWhat::Here),
            Command::Rate(RateSpec::Clear, RateWhat::Here),
            Command::Rate(RateSpec::Report, RateWhat::Here),
        ]);
        samples.extend(vec![
            Command::Up,
            Command::Down,
            Command::PageUp,
            Command::PageDown,
            Command::HalfPageUp,
            Command::HalfPageDown,
            Command::Top,
            Command::Bottom,
            Command::Activate,
            Command::Descend,
            Command::Remove,
            Command::PaneNext,
            Command::PaneLeft,
            Command::PaneRight,
            Command::In {
                pane: PaneTarget::Tree,
                cmd: Box::new(Command::Down),
            },
            Command::Play,
            Command::Pause,
            Command::Cue,
            Command::Next,
            Command::Prev,
            Command::Seek(SeekSpec::Absolute(90.0)),
            Command::Seek(SeekSpec::Relative(10.0)),
            Command::Seek(SeekSpec::Relative(-10.0)),
            Command::Vol(VolSpec::Absolute(0.5)),
            Command::Vol(VolSpec::Relative(0.1)),
            Command::Vol(VolSpec::Relative(-0.05)),
            Command::Add {
                target: AddTarget::Library,
                path: Some(PathBuf::from("/m")),
            },
            Command::Add {
                target: AddTarget::Playlist,
                path: None,
            },
            Command::Add {
                target: AddTarget::Queue,
                path: None,
            },
            Command::Rescan,
            Command::Reshuffle,
            Command::Queue(QueueSpec::Save("party keepers".into())),
            Command::Set {
                key: SettingKey::Shuffle,
                value: SettingValue::Bool(true),
            },
            Command::Set {
                key: SettingKey::Scope,
                value: SettingValue::Scope(Scope::Outer),
            },
            Command::Set {
                key: SettingKey::ResampleQuality,
                value: SettingValue::Quality(Quality::Fast),
            },
            Command::Toggle(SettingKey::Repeat),
            Command::Bind {
                ctx: Context::Library,
                key: vec![keys::Key::ctrl(KeyCode::Char('n'))],
                cmds: vec![Command::Next],
            },
            Command::Bind {
                ctx: Context::Common,
                key: vec![keys::Key::new(KeyCode::F(5))],
                cmds: vec![Command::Seek(SeekSpec::Relative(30.0))],
            },
            Command::Unbind {
                ctx: Context::Queue,
                key: vec![keys::Key::new(KeyCode::Char(' '))],
            },
            Command::Group {
                ctx: Context::Common,
                key: vec![keys::LEADER, keys::Key::new(KeyCode::Char('f'))],
                name: "find".into(),
            },
            Command::View(ViewId::Guide),
            Command::Search {
                pattern: "burial".into(),
                dir: SearchDir::Forward,
            },
            Command::Search {
                pattern: "burial".into(),
                dir: SearchDir::Backward,
            },
            Command::SearchNext,
            Command::NoHighlight,
            Command::SearchPrev,
            Command::Quit,
        ]);

        for cmd in samples {
            let text = format(&cmd);
            let back = command(&text)
                .unwrap_or_else(|e| panic!("{cmd:?} formatted as {text:?} and failed: {e}"));
            assert_eq!(back, cmd, "{text:?} did not round trip");
        }
    }

    /// The vocabulary table and the parser must not drift. Scanning the source
    /// is blunt, but it is the only way to catch a verb added to the match and
    /// forgotten in `VERBS`, which would silently make it uncompletable.
    #[test]
    fn the_verb_table_matches_the_parser() {
        let src = include_str!("parse.rs");
        let body = &src[src.find("pub fn command(").unwrap()..src.find("fn split_word(").unwrap()];

        let mut found: Vec<String> = Vec::new();
        for line in body.lines() {
            let trimmed = line.trim_start();
            if !trimmed.starts_with('"') || !line.contains("=>") {
                continue;
            }
            let head = &trimmed[..trimmed.find("=>").unwrap()];
            for part in head.split('|') {
                let part = part.trim().trim_matches('"');
                if !part.is_empty()
                    && part
                        .chars()
                        .all(|c| c.is_ascii_lowercase() || c == '-' || c.is_ascii_digit())
                {
                    found.push(part.to_string());
                }
            }
        }
        found.sort();
        found.dedup();

        let mut listed: Vec<String> = VERBS.iter().map(|s| s.to_string()).collect();
        listed.sort();

        let missing: Vec<&String> = found.iter().filter(|v| !listed.contains(v)).collect();
        let extra: Vec<&String> = listed.iter().filter(|v| !found.contains(v)).collect();
        assert!(
            missing.is_empty(),
            "in the parser but not VERBS: {missing:?}"
        );
        assert!(extra.is_empty(), "in VERBS but not the parser: {extra:?}");
    }

    /// And every listed verb must actually parse, with an argument where one
    /// is required.
    #[test]
    fn every_listed_verb_parses() {
        for verb in VERBS {
            let line = match *verb {
                "seek" => "seek +10".to_string(),
                "speed" => "speed +4".to_string(),
                "tempo" => "tempo 128".to_string(),
                "eq" => "eq low kill".to_string(),
                "sweep" => "sweep -40".to_string(),
                "vol" | "volume" => "vol 50".to_string(),
                "set" => "set shuffle=true".to_string(),
                "toggle" => "toggle shuffle".to_string(),
                "bind" => "bind common x quit".to_string(),
                "unbind" => "unbind common x".to_string(),
                "group" => "group common \"<leader> f\" find".to_string(),
                "view" => "view 1".to_string(),
                "collect" => "collect Dance".to_string(),
                "freeze" => "freeze Dance".to_string(),
                "find" => "find groups".to_string(),
                "export" => "export /tmp/x.m3u8".to_string(),
                "playlist" => "playlist open fresh".to_string(),
                "queue" => "queue save keepers".to_string(),
                "filter" => "filter year>2000".to_string(),
                "rate" => "rate 4".to_string(),
                "fold" => "fold toggle".to_string(),
                "place" => "place centre".to_string(),
                "mode" => "mode transport".to_string(),
                "go" => "go parent".to_string(),
                "in" => "in tree down".to_string(),
                "deck" => "deck a play".to_string(),
                "step" => "step +".to_string(),
                "kill" => "kill low".to_string(),
                "delmarks" => "delmarks d".to_string(),
                "search" | "rsearch" => format!("{verb} text"),
                other => other.to_string(),
            };
            command(&line).unwrap_or_else(|e| panic!("{verb:?} does not parse: {e}"));
        }
    }

    #[test]
    fn playlist_takes_subcommands() {
        assert_eq!(
            command("playlist open fresh").unwrap(),
            Command::Playlist(PlaylistSpec::Open("fresh".into()))
        );
        assert_eq!(
            command("playlist save late night").unwrap(),
            Command::Playlist(PlaylistSpec::Save("late night".into())),
            "a name keeps its spaces"
        );
        assert_eq!(
            command("playlist list").unwrap(),
            Command::Playlist(PlaylistSpec::List)
        );
        // A bare `:playlist` is the listing — the useful thing to do with no
        // argument, rather than an error.
        assert_eq!(
            command("playlist").unwrap(),
            Command::Playlist(PlaylistSpec::List)
        );
    }

    /// `:playlist rule` keeps the composed view as a rule (#323). A name may
    /// have spaces, so the order is introduced by the word `sort` rather than
    /// by position.
    #[test]
    fn playlist_rule_takes_a_name_and_an_optional_order() {
        let sort = |s: &str| Some(crate::query::sort::Sort::parse(s).unwrap());
        assert_eq!(
            command("playlist rule late night sort -rating, artist").unwrap(),
            Command::Playlist(PlaylistSpec::Rule {
                name: "late night".into(),
                sort: sort("-rating, artist"),
            })
        );
        assert_eq!(
            command("playlist rule best").unwrap(),
            Command::Playlist(PlaylistSpec::Rule {
                name: "best".into(),
                sort: None,
            })
        );
        // The last ` sort ` is the one, so a name containing the word survives.
        assert_eq!(
            command("playlist rule sort of good sort title").unwrap(),
            Command::Playlist(PlaylistSpec::Rule {
                name: "sort of good".into(),
                sort: sort("title"),
            })
        );
        assert_eq!(
            command("playlist drop best").unwrap(),
            Command::Playlist(PlaylistSpec::Drop("best".into()))
        );
        assert!(command("playlist rule").is_err(), "a rule needs a name");
        assert!(
            command("playlist rule best sort ").is_err(),
            "an empty order"
        );
        assert!(
            command("playlist rule best sort -no_such_field").is_err(),
            "an order is parsed here, at the boundary"
        );
    }

    /// A bare name was the spelling for a day (#15). Keeping it would mean a
    /// playlist called `save` could never be opened, so it is rejected — and
    /// the error names the replacement.
    #[test]
    fn a_bare_playlist_name_is_rejected_by_name() {
        let e = command("playlist fresh").unwrap_err();
        assert!(e.to_string().contains("open"), "{e}");
        assert!(
            matches!(command("playlist open"), Err(ParseError::Missing { .. })),
            "open needs a name"
        );
        assert!(matches!(
            command("playlist save"),
            Err(ParseError::Missing { .. })
        ));
    }

    #[test]
    fn unknown_commands_say_so() {
        assert_eq!(
            command("frobnicate").unwrap_err(),
            ParseError::UnknownCommand("frobnicate".into())
        );
    }
}
