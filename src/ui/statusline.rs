//! The tab strip and the status line.
//!
//! The format-string language of DESIGN §7 replaces the fixed layout here in
//! M8; until then this is hand-built.

use std::time::Duration;

use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use super::theme::{Role, Theme};
use super::{Context, Prompt, Ui, View, list::fmt_duration};
use crate::audio::State;

pub fn tabs(theme: &Theme, current: View) -> Paragraph<'static> {
    let mut spans = Vec::new();
    // `View::ALL`, not a second list — and numbered from the view's own id
    // rather than its position, because that id is what `3gt` and `:view 3`
    // mean. A positional number silently disagreed the moment a view was
    // added anywhere but the end.
    for view in View::ALL {
        let label = format!(" {}:{} ", *view as u8, view.title());
        spans.push(Span::styled(
            label,
            theme.get(if *view == current {
                Role::TabActive
            } else {
                Role::TabInactive
            }),
        ));
    }
    Paragraph::new(Line::from(spans))
}

/// **How hard the audio is working, at the right of the tab row** — #486, vimtracker's
/// system readout: the callback's share of its deadline, and — only once there are any —
/// callbacks that ran late and underruns, in the colour that says something went wrong.
pub fn system(theme: &Theme, load: crate::audio::Load) -> Line<'static> {
    let mut spans = vec![Span::styled(
        format!("CPU {:>2.0}% ", load.cpu),
        theme.get(Role::StatusDim),
    )];
    let trouble = theme.get(Role::StatusUnderrun);
    if load.late > 0 {
        spans.push(Span::styled(format!(" late {} ", load.late), trouble));
    }
    if load.underruns > 0 {
        spans.push(Span::styled(
            format!(" underruns {} ", load.underruns),
            trouble,
        ));
    }
    Line::from(spans).alignment(ratatui::layout::Alignment::Right)
}

/// **The second row: what was just said, or nothing** — #425, vimtracker's message line.
/// The `:` line takes this row when it is open, as vim's command line does.
pub fn message<'a>(ui: &'a Ui) -> Paragraph<'a> {
    Paragraph::new(Line::from(Span::styled(
        ui.status.as_str(),
        ui.theme.get(Role::StatusNotice),
    )))
}

/// The `:` or `/` line being typed.
pub fn prompt_line<'a>(theme: &Theme, prompt: &'a Prompt) -> Paragraph<'a> {
    Paragraph::new(Line::from(vec![
        Span::styled(prompt.sigil().to_string(), theme.get(Role::PromptSigil)),
        Span::raw(prompt.buffer.as_str()),
    ]))
}

/// The now-playing line: what is playing, where in it we are, and the modes
/// that decide what plays next.
pub fn status<'a>(ui: &'a Ui, ctx: &Context<'_>) -> Paragraph<'a> {
    let mut spans = Vec::new();

    let theme = &ui.theme;
    // **First, and always** — #425, transport-keymap-spec D-16. #33 called a mode you
    // cannot see non-negotiable; it was `-- TRANSPORT --` in transport mode and nothing in
    // normal mode, as vim draws it. A badge in both, as vimtracker's is, means the mode
    // is always one glance in the same place rather than the absence of a word.
    let (badge, role) = match ui.mode {
        crate::cmd::Mode::Normal => (" NORMAL ".to_string(), Role::BadgeNormal),
        // **Deck mode names the deck its keys move** (#517, deck-navigation N-7).
        crate::cmd::Mode::Transport if ui.context() == crate::cmd::Context::Deck => {
            let focus = ctx.player.and_then(|p| p.mixing()).map(|m| m.focus);
            // **`o` waiting says which deck the next key goes to** (#523, O-1): the other.
            let badge = match focus {
                // **Visual mode names itself** (#537), as vim's `-- VISUAL --` does.
                Some(f) if ui.visual.is_some() => format!(" VISUAL {} ", f.label()),
                Some(f) if ui.other_once => format!(
                    " DECK {} once ",
                    crate::audio::deck::DeckId::ALL[1 - f.deck().index()].label()
                ),
                Some(f) => format!(" DECK {} ", f.label()),
                None => " DECK a ".into(),
            };
            (badge, Role::BadgeTransport)
        }
        crate::cmd::Mode::Transport => (" TRANSPORT ".to_string(), Role::BadgeTransport),
    };
    spans.push(Span::styled(badge, theme.get(role)));
    spans.push(Span::raw(" "));
    // **Mixing says so, beside it** — #453. And what is playing is the decks, not the
    // player, which is paused on whatever it handed over.
    // (A notice no longer hides what is playing — #425. It is the second row's now.)
    if ui.live == crate::audio::Mode::Dj {
        // **And which target the deck keys move** (#516, deck-navigation N-7), on the badge
        // that says mixing, so it is in the same glance.
        let mixing = ctx.player.and_then(|p| p.mixing());
        let badge = match &mixing {
            // **And `⟳` while the focused target loops** (#576, `loops.md` §6) — the deck, or
            // its ghost round its own loop (#578).
            Some(m)
                if {
                    let d = &m.decks[m.focus.deck().index()];
                    let looped = if m.focus.ghost() {
                        d.ghost_loop
                    } else {
                        d.looped
                    };
                    looped.is_some_and(|l| l.on)
                } =>
            {
                format!(" DJ {} ⟳ ", m.focus.label())
            }
            Some(m) => format!(" DJ {} ", m.focus.label()),
            None => " DJ ".into(),
        };
        spans.push(Span::styled(badge, theme.get(Role::BadgeDj)));
        spans.push(Span::raw(" "));
        // **Rehearsing says so, and which deck is out of the room** (#532): a fader that moves
        // nothing in the room must not be mistaken for one that does.
        if let Some(m) = &mixing
            && let Some(held) = m.decks.iter().position(|d| d.held)
        {
            spans.push(Span::styled(
                format!(
                    " REHEARSE · {} out ",
                    crate::audio::deck::DeckId::ALL[held].label()
                ),
                theme.get(Role::BadgeTransport),
            ));
            spans.push(Span::raw(" "));
        }
        if let Some(mixing) = mixing {
            for (deck, d) in crate::audio::deck::DeckId::ALL.iter().zip(mixing.decks) {
                let clock = match (d.at, d.length) {
                    (Some(at), Some(length)) => format!(
                        "{} / {}",
                        fmt_duration(Duration::from_secs_f64(at.max(0.0))),
                        fmt_duration(Duration::from_secs_f64(length))
                    ),
                    _ => "empty".into(),
                };
                spans.push(Span::styled(
                    format!("{} {} ", deck.label(), if d.playing { "▶" } else { "⏸" }),
                    theme.get(Role::StatusPlaying),
                ));
                spans.push(Span::styled(
                    format!("{clock}   "),
                    theme.get(Role::StatusDim),
                ));
            }
        }
    } else if let Some(id) = ui.playback.current
        && let Some(track) = {
            let files: &dyn crate::model::rows::Listing = ctx.library;
            files.listed(id)
        }
    {
        let state = ctx.player.map(|p| p.state()).unwrap_or(State::Stopped);
        spans.push(Span::styled(
            match state {
                State::Playing => "▶ ",
                State::Paused => "⏸ ",
                State::Stopped => "■ ",
            },
            theme.get(Role::StatusPlaying),
        ));
        spans.push(Span::styled(
            ui.now_playing.render_about(
                &track.listed(),
                super::about_row(&ui.listened, ctx.library, id),
            ),
            theme.get(Role::StatusText),
        ));
        let position = ctx.player.map(|p| p.position()).unwrap_or(Duration::ZERO);
        spans.push(Span::styled(
            format!(
                "  {} / {}",
                fmt_duration(position),
                fmt_duration(std::time::Duration::from_millis(track.duration_ms))
            ),
            theme.get(Role::StatusDim),
        ));
    } else {
        spans.push(Span::styled(
            format!(
                "{} tracks  {} artists  {} albums",
                ui.library.len(),
                ui.library.artist_count(),
                ui.library.album_count()
            ),
            theme.get(Role::StatusText),
        ));
    }

    spans.push(Span::raw("   "));
    spans.push(Span::styled(modes(ui, ctx), theme.get(Role::StatusModes)));

    // Keys typed so far, as vim's showcmd. Derived from state, so a completed
    // chord leaves nothing behind.
    if let Some(pending) = ui.pending_label() {
        spans.push(Span::styled(
            format!("  {pending}"),
            theme.get(Role::PromptSigil),
        ));
    }

    // **Before the underruns, because it explains the rest of the screen** —
    // #264. Everything a lost engine touches fails quietly and separately: rows
    // it has not cached draw as `<missing>`, `gp` has no target, and a rating
    // lands on whatever was playing when the connection dropped. Each reads as
    // its own bug. This is the one span that says they are all the same bug, and
    // that nothing on screen is current.
    if ctx.player.is_some_and(|p| p.engine_gone()) {
        spans.push(Span::styled(
            "  [engine gone — :q and restart]",
            theme.get(Role::StatusEngineGone),
        ));
    }

    // Ring starvation is the difference between "the OS hiccuped" and "we did
    // not feed the device fast enough". It costs one span and it is the only
    // way to tell those apart after the fact.
    let underruns = ctx.player.map(|p| p.underruns()).unwrap_or(0);
    if underruns > 0 {
        spans.push(Span::styled(
            format!("  [underruns {underruns}]"),
            theme.get(Role::StatusUnderrun),
        ));
    }

    Paragraph::new(Line::from(spans))
}

/// Mode indicators, in the order cmus shows them. Only what is on appears, so
/// the common case stays quiet.
pub(super) fn modes(ui: &Ui, ctx: &Context<'_>) -> String {
    let mut out = Vec::new();
    // What the view is comes first: without it, "half my music is missing" is
    // a puzzle rather than a glance.
    if !ui.composed.is_empty() {
        out.push(format!("[{}]", ui.composed.label()));
    }
    // **The dimension, not the depth** — #234. `Inner` is "album" when grouped
    // by artist and album, and "year" when grouped by genre and year; a status
    // line saying `[inner]` would be honest and useless.
    out.push(format!(
        "[{}]",
        gmuse_library::next::scope_named(ui.playback.scope, ui.levels())
    ));
    // **The recorder, since the mixer no longer has a row for it** — #465.
    if ctx
        .player
        .and_then(|p| p.mixing())
        .is_some_and(|m| m.recording)
    {
        out.push("[● rec]".into());
    }
    if ui.playback.shuffle {
        out.push("[shuffle]".into());
    }
    if ui.playback.repeat {
        out.push("[repeat]".into());
    }
    if ui.playback.repeat_current {
        out.push("[repeat-1]".into());
    }
    // **Shown while it runs, and it says which kind** — #228. A preview that
    // latched instead of being held is the behaviour change the spec asks to be
    // visible: the terminal cannot report key release, so the key that started
    // it is the key that ends it.
    if ui.previewing {
        out.push(
            if ui.hold_capable {
                "[preview]"
            } else {
                "[preview latched]"
            }
            .into(),
        );
    }
    // **Read when drawn** — #366. The engine answers a step a moment after it is
    // sent, so a number taken at the keypress is the level before it.
    if ui.volume_hint
        && let Some(p) = ctx.player
    {
        out.push(format!("[vol {:.0}%]", p.volume() * 100.0));
    }
    out.join(" ")
}
