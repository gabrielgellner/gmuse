//! **What each picker offers** — #421, `ui-direction.md` step 3.
//!
//! One function per source, out of `refresh_picker`'s one long match, so a picker is added
//! beside the others rather than inside the function that ranks them. Each row says what
//! choosing it runs, so nothing here decides what happens on `enter`.

use crate::cmd::{Command, ViewId, ViewTerm};
use crate::model::rows::Listing;
use crate::ui::picker::{Candidate, Chosen, Source};

use super::{Context, Ui, View, about_row, bind, crates};

/// The rows `source` offers, before the needle ranks them. `predicate` is the filter half
/// of the input, already split off; `needle` is the rest.
pub(super) fn candidates(
    ui: &Ui,
    ctx: &Context<'_>,
    source: Source,
    predicate: Option<&str>,
    needle: &str,
) -> Vec<Candidate> {
    match source {
        // Ranked by the caller and never re-sourced (#130); here so adding a source is a
        // compile error rather than an empty list.
        Source::Among(_) => unreachable!("a handed-over set is ranked, not sourced"),
        Source::Tracks => tracks(ui, ctx, predicate),
        Source::Groups => groups(ui),
        Source::Views => views(ui),
        Source::Crates => file_in(ui, needle),
        Source::Values(knob) => values(ui, ctx, knob),
        Source::Mixes => mixes(ui, ctx, predicate),
    }
}

/// **What a knob can be, opened on what it is** — #422. Each row is the knob's own command
/// for that value, so picking `split` is `:set routing=split`.
fn values(ui: &Ui, ctx: &Context<'_>, knob: crate::cmd::param::Knob) -> Vec<Candidate> {
    use crate::cmd::param::Reading;
    let now = super::reading::now(ui, ctx, knob);
    knob.choices()
        .into_iter()
        .map(|(label, cmd)| {
            let here = match &now {
                Some(Reading::Choice(word)) => *word == label,
                Some(Reading::Switch(on)) => (label == "on") == *on,
                _ => false,
            };
            Candidate::runs(label, cmd).current(here)
        })
        .collect()
}

fn tracks(ui: &Ui, ctx: &Context<'_>, predicate: Option<&str>) -> Vec<Candidate> {
    let rows: &dyn Listing = ctx.library;
    matching(ui, ctx, predicate)
        .into_iter()
        .filter_map(|id| {
            let row = Listing::listed(rows, id)?;
            // **The rendered row, not the raw fields** — what you see is what you match,
            // the rule the completion menu follows.
            Some(Candidate::new(
                ui.track_line
                    .render_about(&row.listed(), about_row(&ui.listened, rows, id)),
                Chosen::Track(id),
            ))
        })
        .collect()
}

/// **The deck to mix with, what it sounds like, and where a pick goes** — #488, or why there
/// is nothing to mix with, said as the picker opens.
pub(super) fn mixing_with(
    ctx: &Context<'_>,
) -> Result<(crate::ui::mixes::Pair, crate::ui::mixes::Heard, bool), String> {
    use crate::ui::mixes;
    let mixing = ctx
        .player
        .and_then(|p| p.mixing())
        .ok_or("no decks here to mix with")?;
    let pair = mixes::pair(&mixing)?;
    let deck = &mixing.decks[pair.playing.index()];
    let recording = deck.recording.ok_or("no deck has a track to mix with")?;
    let rows: &dyn Listing = ctx.library;
    let copy = *rows
        .copies_of(&[recording])
        .get(&recording)
        .ok_or("the playing track is not in this library")?;
    let (key, bpm) = key_and_tempo(rows, copy);
    let deck_name = pair.playing.label();
    let key = key.ok_or(format!("deck {deck_name}'s track has no key"))?;
    let bpm = bpm
        .or(deck.grid.map(|g| g.bpm()))
        .ok_or(format!("deck {deck_name}'s track has no tempo"))?;
    let heard = mixes::Heard::of(key, bpm, deck.rate, deck.keylock);
    Ok((pair, heard, mixing.decks[pair.free.index()].keylock))
}

/// A row's key, read from any of its spellings, and its tempo in beats a minute.
fn key_and_tempo(
    rows: &dyn Listing,
    id: crate::model::rows::CopyId,
) -> (Option<crate::model::key::Key>, Option<f64>) {
    let Some(slip) = Listing::listed(rows, id) else {
        return (None, None);
    };
    let key = slip
        .listed()
        .on(crate::model::id::Id::of_key(crate::model::facet::KEY))
        .first()
        .and_then(|k| crate::model::key::Key::parse(k));
    let bpm = slip.bpm.map(|b| f64::from(b.hundredths()) / 100.0);
    (key, bpm)
}

/// **The tracks that mix with the playing deck** — #488: each one's key as it would sound on the
/// free deck, the speed it would need, best first — the same key, its relative, a fifth — and
/// the nearest tempo first within each. The filter half narrows them, `genre=house`.
fn mixes(ui: &Ui, ctx: &Context<'_>, predicate: Option<&str>) -> Vec<Candidate> {
    let Ok((pair, heard, locked)) = mixing_with(ctx) else {
        return Vec::new();
    };
    let rows: &dyn Listing = ctx.library;
    let playing = ctx
        .player
        .and_then(|p| p.mixing())
        .and_then(|m| m.decks[pair.playing.index()].recording);
    let mut found: Vec<(crate::ui::mixes::Fit, Candidate)> = matching(ui, ctx, predicate)
        .into_iter()
        .filter(|id| playing.is_none() || Listing::recording_of(rows, *id) != playing)
        .filter_map(|id| {
            let (Some(key), Some(bpm)) = key_and_tempo(rows, id) else {
                return None;
            };
            let fit = crate::ui::mixes::fits(heard, key, bpm, locked)?;
            let row = Listing::listed(rows, id)?;
            let candidate = Candidate::new(
                ui.track_line
                    .render_about(&row.listed(), about_row(&ui.listened, rows, id)),
                Chosen::Load(id, pair.free),
            )
            .detail(format!(
                "{} {} · {bpm:.1} {}",
                fit.key.written(),
                fit.key.camelot(),
                crate::ui::mixes::percent(fit.speed)
            ))
            .category(fit.relation.word());
            Some((fit, candidate))
        })
        .collect();
    found.sort_by(|(a, _), (b, _)| {
        a.relation
            .cmp(&b.relation)
            .then((a.speed - 1.0).abs().total_cmp(&(b.speed - 1.0).abs()))
    });
    found.into_iter().map(|(_, c)| c).collect()
}

/// **The rows the filter half keeps**, or every row with none.
fn matching(
    ui: &Ui,
    ctx: &Context<'_>,
    predicate: Option<&str>,
) -> Vec<crate::model::rows::CopyId> {
    let rows: &dyn Listing = ctx.library;
    // **The predicate narrows before the needle ranks**, which is what makes the two
    // halves compose rather than compete.
    predicate
        .and_then(|src| crate::query::filter::Filter::parse(src).ok())
        .map(|f| {
            let env = crate::query::filter::Env {
                listened: Some(&*ui.listened),
                named: None,
                now: crate::history::now(),
            };
            let compiled = f.compile(env);
            Listing::rows(rows)
                .into_iter()
                // `Listing::subject` is gone (#261): a slip is owned and the subject
                // borrows it, which is what lets a filter run over a remote library.
                .filter(|id| {
                    Listing::listed(rows, *id).is_some_and(|slip| {
                        compiled(&crate::model::rows::Subject {
                            row: slip.listed(),
                            locator: None,
                            recording: Listing::recording_of(rows, *id),
                        })
                    })
                })
                .collect::<Vec<_>>()
        })
        .unwrap_or_else(|| Listing::rows(rows))
}

/// **Two kinds, kept apart rather than merged** (#119). "Is this a list somebody made or
/// a rule that recomputes" is what you most need to know before choosing one, so it is the
/// category, and the collections come before the saved views rather than among them.
fn groups(ui: &Ui) -> Vec<Candidate> {
    let shown = |what: crate::view::What| {
        Command::Compose(ViewTerm::Compose(
            crate::model::view::Op::Or,
            Box::new(what),
            true,
        ))
    };
    let mut collections: Vec<Candidate> = ui
        .listened
        .collections
        .values()
        .map(|c| {
            Candidate::runs(
                c.name.clone(),
                shown(crate::view::What::Collection(c.name.clone())),
            )
            .detail(if c.ordered { "ordered" } else { "" })
            .category("collection")
        })
        .collect();
    collections.sort_by(|a, b| a.label.cmp(&b.label));
    let mut saved: Vec<Candidate> = ui
        .listened
        .views
        .values()
        .map(|v| {
            Candidate::runs(
                v.name.clone(),
                shown(crate::view::What::Saved(v.name.clone())),
            )
            .detail(v.source.to_string())
            .category("saved view")
        })
        .collect();
    saved.sort_by(|a, b| a.label.cmp(&b.label));
    collections.extend(saved);
    collections
}

/// **In the order the numbers are in**, because the tab strip is numbered and a picker
/// that reordered them would be teaching a second layout of the same things.
///
/// `6` is absent: it *is* a picker (the groups one), and a row that opens another picker is
/// a corridor rather than a choice. `4` is absent because the queue stopped being a place
/// you go — `gq` puts it beside what you are doing (#284).
fn views(ui: &Ui) -> Vec<Candidate> {
    [
        (ViewId::Library, "grouped"),
        (ViewId::Sorted, "one row a track"),
        (ViewId::Playlist, ""),
        (ViewId::Mixer, "the player and the decks"),
        (ViewId::Settings, "every setting"),
        (ViewId::Guide, "how to do things"),
        (ViewId::Info, "what the library says"),
    ]
    .into_iter()
    .map(|(id, about)| {
        // **The key first, read from the table** — #420. A view's key is what the picker
        // is teaching; `view 1` is only the fallback for a view a person has unbound.
        let key = bind::key_for(
            &ui.bindings,
            crate::cmd::Context::Common,
            &[Command::View(id)],
        )
        .unwrap_or_else(|| format!("view {}", id as u8));
        let detail = if about.is_empty() {
            key
        } else {
            format!("{key} · {about}")
        };
        // **Where you are is marked.** Views 1 and 2 are one view drawn two ways, so the
        // drawing decides which of the two is current.
        let here = View::from_id(id) == ui.view()
            && match id {
                ViewId::Library => !ui.levels().is_flat(),
                ViewId::Sorted => ui.levels().is_flat(),
                _ => true,
            };
        Candidate::runs(
            match id {
                // The two drawings of view 1 need telling apart, and the strip cannot do
                // it: it has one tab for both.
                ViewId::Sorted => "library, flat".to_string(),
                _ => View::from_id(id).title().to_string(),
            },
            Command::View(id),
        )
        .numbered(id as usize)
        .detail(detail)
        .current(here)
    })
    .collect()
}

fn file_in(ui: &Ui, needle: &str) -> Vec<Candidate> {
    let known = crates(ui);
    let mut out: Vec<Candidate> = known
        .iter()
        .map(|(name, n)| {
            Candidate::runs(name.clone(), Command::File(Some(name.clone())))
                .detail(n.to_string())
                .category("crate")
        })
        .collect();
    // **A name nobody has used is a crate to make.** Offered last so the fuzzy ranking
    // above it still finds the one you meant when you typed half of it.
    let typed = needle.trim();
    if !typed.is_empty() && !known.iter().any(|(name, _)| name == typed) {
        out.push(
            Candidate::runs(typed.to_string(), Command::File(Some(typed.to_string())))
                .category("new crate"),
        );
    }
    out
}
