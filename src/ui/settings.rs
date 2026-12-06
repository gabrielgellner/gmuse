//! **View 5: every setting, as a field** — #423, `ui-direction.md` step 5.
//!
//! There was no settings view: a setting was something you knew the name of and typed after
//! `:set`, and nothing on screen said what any of them was set to. This lists every one,
//! with its value and what it does, and edits the one under the cursor with the keys every
//! field will share — `=`/`-` nudge, `+`/`_` jump, `x` resets, `K` picks, `enter` types —
//! each of which is a command from [`cmd::param`](crate::cmd::param), so it is the line's
//! own `:set`.
//!
//! **The first view written as a module of its own**, rather than inside `ui/mod.rs`. Not a
//! `Page` trait: the mixer (#424) is the second, and what they share is three functions
//! that `ui::field_here` and the cursor matches call by view — see there.

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use crate::cmd::SettingKey;
use crate::cmd::param::{Knob, Reading, written_reading};

use super::{Context, Ui, pane_block, reading, theme};

/// **In the order a person looks for them**: what plays next, then how it sounds, then how
/// the view draws. Not `SettingKey::ALL`'s order, which is the order they were added.
pub(super) const KNOBS: &[(SettingKey, &str)] = &[
    (SettingKey::Shuffle, "playing"),
    (SettingKey::Repeat, "playing"),
    (SettingKey::RepeatCurrent, "playing"),
    (SettingKey::Scope, "playing"),
    (SettingKey::Continue, "playing"),
    (SettingKey::PrevRestartsAfter, "playing"),
    (SettingKey::ReplayGain, "sound"),
    (SettingKey::ResampleQuality, "sound"),
    (SettingKey::Routing, "sound"),
    (SettingKey::CueMix, "sound"),
    (SettingKey::SyncBars, "sound"),
    (SettingKey::SyncOnLoad, "sound"),
    (SettingKey::OnDeviceGone, "sound"),
    (SettingKey::AlbumHeaders, "view"),
    (SettingKey::RelativeNumbers, "view"),
    (SettingKey::SmartArtistSort, "view"),
    (SettingKey::WhichKeyDelay, "view"),
];

/// The field under the cursor.
pub(super) fn knob_at(selected: usize) -> Option<Knob> {
    KNOBS.get(selected).map(|(key, _)| Knob::Setting(*key))
}

pub(super) fn draw(frame: &mut Frame, area: Rect, ui: &Ui, ctx: &Context<'_>, focused: bool) {
    let theme = &ui.theme;
    let inner_height = usize::from(area.height.saturating_sub(2));
    let inner_width = usize::from(area.width.saturating_sub(2));
    let selected = ui.settings_sel.min(KNOBS.len() - 1);

    let name_width = KNOBS.iter().map(|(k, _)| k.name().len()).max().unwrap_or(0);
    const VALUE_WIDTH: usize = 10;
    let text = theme.get(theme::Role::StatusText);
    let dim = theme.get(theme::Role::StatusDim);

    // **A heading for each group, dim, above its settings** — the rows a cursor visits are
    // the settings; the headings only say where one group ends.
    let mut lines: Vec<Line> = Vec::new();
    let mut cursor_line = 0;
    let mut group = "";
    for (at, (key, in_group)) in KNOBS.iter().enumerate() {
        if *in_group != group {
            if !lines.is_empty() {
                lines.push(Line::from(""));
            }
            lines.push(Line::from(Span::styled(format!("  {in_group}"), dim)));
            group = in_group;
        }
        if at == selected {
            cursor_line = lines.len();
        }
        let knob = Knob::Setting(*key);
        let param = knob.param();
        let now = reading::now(ui, ctx, knob);
        // **A value left at its default is dim**, vimtracker's rule: what you changed is
        // what stands out. Unknown — the resampler's quality is fixed when a stream opens
        // and nothing reports it — is a dash, not a guess.
        // **Being typed into** (#466): what has been typed so far, and a cursor, with no unit.
        let typing = ui
            .typing
            .as_ref()
            .filter(|(k, _)| at == selected && *k == knob)
            .map(|(_, text)| format!("{text}_"));
        let (value, at_default) = match (&typing, &now) {
            (Some(text), _) => (text.clone(), false),
            (None, Some(r)) => (written_reading(r), param.default.as_ref() == Some(r)),
            (None, None) => ("—".to_string(), true),
        };
        let unit = match (&param.kind, &now) {
            _ if typing.is_some() => "",
            (crate::cmd::param::Kind::Number(range), Some(Reading::Number(_))) => range.unit,
            _ => "",
        };
        let here = at == selected;
        let row = match (here, focused) {
            (true, true) => theme.get(theme::Role::SelectionFocused),
            (true, false) => theme.get(theme::Role::SelectionUnfocused),
            _ => text,
        };
        let quiet = if here { row } else { dim };
        let meaning_width = inner_width.saturating_sub(4 + name_width + 2 + VALUE_WIDTH + 2);
        lines.push(Line::from(vec![
            Span::styled(format!("    {:<name_width$}  ", key.name()), row),
            Span::styled(
                format!("{:<VALUE_WIDTH$}", format!("{value}{unit}")),
                if at_default { quiet } else { row },
            ),
            Span::styled("  ", row),
            Span::styled(
                format!(
                    "{:<meaning_width$}",
                    super::clip(param.meaning, meaning_width)
                ),
                quiet,
            ),
        ]));
    }
    let top = ui
        .settings_scroll
        .window(cursor_line, lines.len(), inner_height);
    let shown: Vec<Line> = lines.into_iter().skip(top).take(inner_height).collect();

    frame.render_widget(
        Paragraph::new(shown).block(pane_block(theme, "settings", focused)),
        area,
    );
}
