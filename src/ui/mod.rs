//! The terminal UI — DESIGN §8 `ui/`.
//!
//! M4 scope: views 1–5, navigation, `Tab`, `Space`. Read-only; nothing here
//! starts playback, which is M5's job.

/// **Fold state lives in the library now** — #261.
///
/// It travels with a `query.tree` request (`tree-over-the-wire.md` §2), so the librarian has
/// to be able to read it. Re-exported here because it was `ui::fold` for its whole life and a
/// path is not worth churning.
pub use gmuse_library::fold;
mod align;
pub mod graphics;
pub mod holding;
pub mod holding_remote;
pub mod list;
mod meter;
mod mixer;
mod mixes;
pub mod picker;
mod reading;
pub mod remote_transport;
mod settings;
mod sources;
pub mod statusline;
pub mod theme;
pub mod transport;
pub mod tree;
mod waveform;

use std::io;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use ratatui::crossterm::event::{self, Event, KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, List, ListItem, ListState, Paragraph};
use ratatui::{Frame, Terminal};

use crate::audio::PlayerHandle;
use crate::cmd::bind::{self, Bindings};
use crate::cmd::keys::Key;
use crate::cmd::{
    AddTarget, Command, Fold, Motion, SearchDir, SeekSpec, SettingKey, SettingValue, ViewId,
    VolSpec, parse,
};
use crate::model::entity::Encoding;
use crate::model::id::Id;
use crate::model::rows::CopyId;
use crate::model::rows::Listing;
use crate::model::spine::Recording;
use crate::next::{self, ActiveSource, Playback, Source};
use crate::playlist::{Playlist, Queue};
use tree::{Pane, TreeState};

/// The genuinely different **sets** — which is all a view can be now (#97).
///
/// §9 found two axes conflated, and two of these were not views at all:
///
/// - **`Sorted` was `Tree` drawn flat.** One set, two drawings, and `levels`
///   is what says which — so it was a value wearing a tab. `2` still works and
///   now means `levels: flat`.
/// - **`Filters` was a picker wearing a tab.** `<leader>fg` ranks over the
///   whole set instead of listing one you have to scroll (#54, #119), and `6`
///   opens it.
///
/// What is left is things that hold genuinely different rows, plus a guide
/// that holds none. Splits are what `g<Tab>` does not cover, and are not
/// built.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum View {
    Tree = 1,
    Playlist = 3,
    /// **Not a numbered view** (#284) — it is what `gq` puts beside you — so it sits past
    /// the digits, and 4 is the mixer's.
    Queue = 10,
    // 5 was the file browser. It is gone rather than renumbered: gmuse
    // navigates the library, and a filesystem view leaks the file-based model
    // back into a library-first player.
    /// Prose: how to do the things, as against which key does what — plus the
    /// generated index of every binding, which is what view 7 used to be (#47).
    /// **Every setting, as a field** — #423, the first view written as a page of its own
    /// (`ui/settings.rs`).
    Settings = 5,
    /// **The player and both decks, as strips** — #424, `ui/mixer.rs`.
    Mixer = 4,
    Guide = 7,
    /// What the library says about one thing, and who said it — #126.
    ///
    /// A view rather than an overlay because it needs the room and it will
    /// hold a navigation stack (#127); `Guide` is the precedent for a content
    /// view with its own scroll. Anyone who wants the list beside it has
    /// `^w v`.
    Info = 8,
}

impl View {
    pub fn title(self) -> &'static str {
        match self {
            View::Tree => "library",
            View::Playlist => "playlist",
            View::Queue => "queue",
            View::Guide => "guide",
            View::Info => "info",
            View::Settings => "settings",
            View::Mixer => "mixer",
        }
    }

    pub fn from_id(id: ViewId) -> Self {
        match id {
            ViewId::Library => View::Tree,
            // `2` and `6` name a value and a picker; the library view is
            // where both land.
            ViewId::Sorted => View::Tree,
            ViewId::Playlist => View::Playlist,
            ViewId::Filters => View::Tree,
            ViewId::Guide => View::Guide,
            ViewId::Info => View::Info,
            ViewId::Settings => View::Settings,
            ViewId::Mixer => View::Mixer,
        }
    }

    /// The binding context this view looks up keys in.
    /// The next view in the tab strip, wrapping.
    pub fn next(self) -> Self {
        let all = Self::ALL;
        let i = all.iter().position(|v| *v == self).unwrap_or(0);
        all[(i + 1) % all.len()]
    }

    pub fn prev(self) -> Self {
        let all = Self::ALL;
        let i = all.iter().position(|v| *v == self).unwrap_or(0);
        all[(i + all.len() - 1) % all.len()]
    }

    /// `n` views forward, wrapping — the repeat `]b` takes (#272).
    ///
    /// `n % len` before the add rather than after, so a count typed by
    /// accident (`999]b`, or a held digit) cannot overflow the index. Written
    /// as arithmetic rather than `next()` called `n` times for the same
    /// reason: no loop, so there is nothing for a large count to spin on.
    pub fn forward(self, n: usize) -> Self {
        let all = Self::ALL;
        let i = all.iter().position(|v| *v == self).unwrap_or(0);
        all[(i + n % all.len()) % all.len()]
    }

    /// `n` views back, wrapping. The `+ len` is what keeps the subtraction on
    /// `usize`, exactly as [`View::prev`] does it.
    pub fn back(self, n: usize) -> Self {
        let all = Self::ALL;
        let i = all.iter().position(|v| *v == self).unwrap_or(0);
        all[(i + all.len() - n % all.len()) % all.len()]
    }

    /// The views a tab strip lists and `gt` steps through.
    ///
    /// **`Queue` is deliberately absent** — #284. It is still a `View`, because
    /// a window has to be showing *something*, but it is not a place you go: it
    /// is what `gq` puts beside what you are doing, the way `<leader>K` does the
    /// panel. A tab for it was the second placement of one set of rows, which is
    /// what §1's test removed `Sorted` and `Filters` for.
    pub const ALL: &'static [View] = &[
        View::Tree,
        View::Playlist,
        View::Mixer,
        View::Settings,
        View::Guide,
        View::Info,
    ];

    pub fn context(self) -> crate::cmd::Context {
        use crate::cmd::Context as C;
        match self {
            View::Tree => C::Library,
            View::Playlist => C::Playlist,
            View::Queue => C::Queue,
            View::Guide => C::Guide,
            View::Info => C::Info,
            View::Settings => C::Settings,
            View::Mixer => C::Mixer,
        }
    }
}

/// Which way a split divides the body.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Axis {
    /// Side by side — vim's `:vsplit`, and the one you want for "dig here,
    /// collect there" on a wide terminal.
    Vertical,
    /// One above the other — vim's `:split`.
    Horizontal,
}

/// One window's own projection — what it shows, and how (#275).
///
/// **The state that used to be `Ui`'s and is a pane's.** `ui.view()` was "the
/// focused pane", which is what made splits cost nothing: every match in this
/// file went to the right place without knowing a split existed. The price was
/// that two panes could not differ in anything but which view they were on, so
/// "the tree on the left, the same tree flat on the right" was unsayable —
/// `levels` was one field for both.
///
/// `previous` is here for the same reason: `g<Tab>` means "back to what *this*
/// pane was showing", and one shared field would hand it the other pane's
/// history.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Window {
    pub view: View,
    /// How the tree is grouped, when this pane is showing it.
    pub levels: crate::shelf::Levels,
    /// What `g<Tab>` returns to, in this pane.
    pub previous: View,
}

/// The windows the body is divided into, and which one has the keys.
///
/// **`Window`, not `Pane`** — `tree::Pane` is already a name here, and it means
/// something else: which *half of one view* has the keys, the list or the
/// tracks. vim calls the things a body divides into windows, so this does too,
/// and the two ideas keep their own words (`domain-model.md` §8).
///
/// **One or two, enforced by construction**: there is no `push`. `^w s`/`^w v`
/// go to two, `^w o` back to one, and that is what the keymap offers — going to
/// _n_ would mean deciding how `^w w` cycles and how splits nest, which is a
/// keymap question and not this one. It is also why `body_height` is one number
/// for every pane.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Windows {
    /// Always one or two. Private, so nothing can make it three.
    windows: Vec<Window>,
    /// Index into `panes`, always in range.
    focused: usize,
    /// Which way the body divides. Meaningless with one pane, and kept rather
    /// than cleared so `^w o` then `^w s` splits the way you split last.
    axis: Axis,
    /// Rows for the **second** window, when it should not be half the body.
    ///
    /// `None` is an even split, which is what `^w s` and `^w v` mean. `Some` is
    /// what `gq` means: a glance at the programme is vim's `:copen`, ten lines
    /// rather than half the screen, and before #284 that was the one thing the
    /// bespoke bottom panel could do that a window could not.
    size: Option<u16>,
}

impl Windows {
    pub fn new(view: View, levels: crate::shelf::Levels) -> Self {
        Self {
            windows: vec![Window {
                view,
                levels,
                previous: view,
            }],
            focused: 0,
            axis: Axis::Vertical,
            size: None,
        }
    }

    /// The pane the keys go to. **This is what `ui.view()` used to be.**
    pub fn focused(&self) -> &Window {
        &self.windows[self.focused]
    }

    pub fn focused_mut(&mut self) -> &mut Window {
        &mut self.windows[self.focused]
    }

    /// Every pane, in layout order — the focused one is not necessarily first.
    pub fn all(&self) -> &[Window] {
        &self.windows
    }

    /// How many windows there are: one or two.
    ///
    /// **`count`, not `len`** — clippy asks anything with a `len` for an
    /// `is_empty`, and this can never be empty, so the pair would be a method
    /// that always answers `false`. The name says a quantity rather than a
    /// length, which is what it is.
    pub fn count(&self) -> usize {
        self.windows.len()
    }

    pub fn is_split(&self) -> bool {
        self.windows.len() > 1
    }

    pub fn axis(&self) -> Axis {
        self.axis
    }

    /// The grouping the **shared** library projection has to be built for.
    ///
    /// **Not the focused window's**, which is what it was and what made this
    /// wrong: the projection carries the tree, one per `Ui`, and a flat window
    /// asks for no grouping at all. So focusing the flat half of a
    /// grouped-beside-flat split rebuilt the projection ungrouped and left the
    /// *other* window drawing a tree with nothing to group by — a split that
    /// worked or broke depending on which side your keys were in.
    ///
    /// The rule is the first window that actually wants a grouping. Flat windows
    /// read `sorted()` and are unaffected, so grouped-beside-flat is correct in
    /// either focus order.
    ///
    /// **Two windows grouped *differently* still share the first one's terms**,
    /// because there is one projection to build. That wants a projection per
    /// window and is deferred to #279.
    pub fn grouping(&self) -> crate::shelf::Levels {
        self.windows
            .iter()
            .find(|w| w.view == View::Tree && !w.levels.is_flat())
            .map(|w| w.levels)
            .unwrap_or_else(|| self.focused().levels)
    }

    /// Whether this pane has the keys, which is what draws its border lit.
    pub fn has_focus(&self, index: usize) -> bool {
        index == self.focused
    }

    /// The window that does **not** have the keys, if there is one.
    pub fn unfocused_mut(&mut self) -> Option<&mut Window> {
        if !self.is_split() {
            return None;
        }
        let other = (self.focused + 1) % self.windows.len();
        self.windows.get_mut(other)
    }

    /// Move the keys to the first window this describes. False when none does,
    /// and then the focus has not moved.
    pub fn focus_where(&mut self, which: impl FnMut(&Window) -> bool) -> bool {
        match self.windows.iter().position(which) {
            Some(i) => {
                self.focused = i;
                true
            }
            None => false,
        }
    }

    /// How tall or wide each window is, in the order `all()` gives them.
    ///
    /// **Even unless the split asked for a size**, because `^w s` and `^w v`
    /// mean halves. A sized split gives the second window what it asked for and
    /// the first what is left, so the one you are working in keeps the room.
    /// `extent` is the body's height or width, whichever the axis divides.
    ///
    /// **The half cap lives here because only a frame knows the extent.** The
    /// command that asks for a size is run on a keystroke, and `body_height` is
    /// a `Cell` set by `draw` — zero before the first one, which sized the
    /// queue window to nothing the first time it was asked for.
    pub fn constraints(&self, extent: u16) -> Vec<Constraint> {
        match (self.is_split(), self.size) {
            (false, _) => vec![Constraint::Min(1)],
            (true, None) => vec![Constraint::Percentage(50), Constraint::Percentage(50)],
            (true, Some(rows)) => {
                vec![Constraint::Min(1), Constraint::Length(rows.min(extent / 2))]
            }
        }
    }

    /// Divide, putting `other` in the new pane. Refuses when already split.
    pub fn split(&mut self, axis: Axis, other: Window) -> bool {
        self.split_sized(axis, other, None)
    }

    /// As [`Windows::split`], with a height for the new window — `gq`'s glance.
    pub fn split_sized(&mut self, axis: Axis, other: Window, size: Option<u16>) -> bool {
        if self.is_split() {
            return false;
        }
        self.axis = axis;
        self.size = size;
        self.windows.push(other);
        true
    }

    /// Back to one pane: the focused one, wherever it was on screen.
    pub fn only(&mut self) -> bool {
        if !self.is_split() {
            return false;
        }
        let keep = self.windows[self.focused];
        self.windows = vec![keep];
        self.focused = 0;
        self.size = None;
        true
    }

    /// Move the keys to the next pane. **The panes stay where they are** — only
    /// which one is lit changes. The old model swapped the two views instead,
    /// because the focused one was always drawn first; that made `^w w` shuffle
    /// the screen rather than move the cursor, which is not what it does in vim.
    pub fn other(&mut self) -> bool {
        if !self.is_split() {
            return false;
        }
        self.focused = (self.focused + 1) % self.windows.len();
        true
    }
}

/// What the open prompt line is collecting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PromptKind {
    Command,
    Search(SearchDir),
}

#[derive(Debug, Clone)]
pub struct Prompt {
    pub kind: PromptKind,
    pub buffer: String,
    /// The completion menu: `None` when closed, `Some(vec![])` when open with
    /// nothing matching.
    ///
    /// An `Option` rather than a `Vec` whose emptiness means "closed", because
    /// those are different states: typing past the last match should leave the
    /// menu up saying so, not silently dismiss it and look like the keystroke
    /// was swallowed.
    pub menu: Option<Vec<String>>,
    /// Which candidate the menu is on. Meaningless when the menu is closed or
    /// empty; there is otherwise always a selection, because `C-y` acts on one
    /// whether or not it has been moved — so the menu has to show which.
    pub selected: usize,
}

impl Prompt {
    /// The candidates on show. Empty covers both "closed" and "nothing
    /// matches" — the distinction only matters to the renderer.
    pub fn candidates(&self) -> &[String] {
        self.menu.as_deref().unwrap_or_default()
    }

    /// Move the menu selection by one, wrapping.
    fn step(&mut self, forward: bool) {
        let n = self.candidates().len();
        if n == 0 {
            return;
        }
        self.selected = if forward {
            (self.selected + 1) % n
        } else {
            (self.selected + n - 1) % n
        };
    }

    /// Replace the word under construction with `candidate`, leaving a
    /// trailing space so the next word can be typed straight away.
    fn accept(&mut self, candidate: &str) {
        let last = self
            .buffer
            .rsplit(char::is_whitespace)
            .next()
            .unwrap_or("")
            .to_string();
        // `set key=value` completes the value half, which is inside the word
        // rather than after a space — so the tail to replace is what follows
        // the `=`, not the whole word.
        let keep = match last.rsplit_once('=') {
            Some((head, _)) => self.buffer.len() - last.len() + head.len() + 1,
            None => self.buffer.len() - last.len(),
        };
        self.buffer.truncate(keep);
        self.buffer.push_str(candidate);
        self.buffer.push(' ');
        self.dismiss();
    }

    /// Close the menu, leaving the line alone.
    fn dismiss(&mut self) {
        self.menu = None;
        self.selected = 0;
    }

    pub fn sigil(&self) -> char {
        match self.kind {
            PromptKind::Command => ':',
            PromptKind::Search(SearchDir::Forward) => '/',
            PromptKind::Search(SearchDir::Backward) => '?',
        }
    }
}

/// Which playlist view 3 has open.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Open {
    /// A rule (#15). Editing is refused — an exception list bolted onto a rule
    /// is how these become unexplainable — and `:freeze` is the way out.
    Rule(String),
    /// A saved `.m3u8` (#22). Edits are written straight through.
    Saved(String),
}

impl Open {
    pub fn name(&self) -> &str {
        match self {
            Open::Rule(n) | Open::Saved(n) => n,
        }
    }

    pub fn is_rule(&self) -> bool {
        matches!(self, Open::Rule(_))
    }
}

/// One row of view 3's left pane.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlaylistRow {
    pub name: String,
    /// A track count, or the rule for a smart one — the same thing view 6
    /// shows for a catalog, and for the same reason: a name alone does not say
    /// what you are about to open.
    pub detail: String,
    /// Defined by a rule rather than saved as a file.
    pub rule: bool,
}

/// Everything the UI draws and navigates.
/// What [`Ui::grouped`] is keyed by: the pane, the list's shape, and whether dividers are on.
///
/// The pane's title discriminates, because several panes draw track lists from different
/// lists in one frame and a shared cache keyed only by length would hand one another's rows.
pub type GroupedKey = (String, usize, Option<CopyId>, Option<CopyId>, bool);

pub struct Ui {
    /// The windows, and which one has the keys — **what `view`, `levels`,
    /// `split` and `previous_view` became** (#275).
    pub windows: Windows,
    pub tree: TreeState,
    pub sorted: usize,
    pub playlist_sel: usize,
    pub queue_sel: usize,
    pub status: String,
    /// Views 3 and 4 live here rather than in the application, because the UI
    /// is what mutates them.
    pub playlist: Playlist,
    pub queue: Queue,
    pub playback: Playback,
    /// Shown briefly after a volume change, so the level is visible without a
    /// permanent indicator taking up room.
    ///
    /// **Whether to show it, not what it was** — #366. This held `p.volume()` read
    /// straight after the change was sent, which for an attached view is before the
    /// engine has said anything: the number was frozen at the old level. The status
    /// line reads the transport when it draws, so the label follows the engine.
    pub volume_hint: bool,
    /// **Whether a cue preview is running** — #228.
    ///
    /// The view's, not the engine's: the engine is simply playing, and knows
    /// nothing about why. Which is the point of §8 — `KeyPhase` never crosses
    /// the wire, so the engine never learns what terminal anyone is using.
    pub previewing: bool,
    /// **Whether this terminal can report key release** — #228, D-20.
    ///
    /// Decided once, at startup, by `supports_keyboard_enhancement`. kitty,
    /// WezTerm, Ghostty and foot can; Terminal.app cannot. When it cannot, a
    /// momentary verb latches instead of being held, and the status line says
    /// so — the spec asks for that so the change in behaviour is visible rather
    /// than mysterious.
    pub hold_capable: bool,
    pub bindings: Bindings,
    /// What `<leader>` stands for. Substituted when a binding is inserted, so
    /// the lookup path never has to know about it.
    pub leader: crate::cmd::keys::Key,
    /// The `:` or `/` line, when one is open.
    pub prompt: Option<Prompt>,
    /// The keys-that-work-here popup, when it is up. Dismissed by any key.
    pub help: Option<Vec<String>>,
    /// Per-list edit history, for `u` and `^r`.
    pub undo: crate::undo::Undo,
    /// vim's unnamed register, holding whole tracks.
    ///
    /// On the `Ui` rather than on a playlist, because vim's registers are
    /// **global**: that is what makes `yy` here, open another playlist, `p`
    /// there work at all, and it is the whole reason this is worth having over
    /// a nudge key.
    ///
    /// One register, unnamed. vim has named and numbered ones too; whether
    /// they earn their surface when the "text" is tracks is a question best
    /// answered by missing them.
    pub register: Vec<CopyId>,
    /// The last search, for `n` and `N`.
    pub last_search: Option<(String, SearchDir)>,
    /// What is highlighted: the pattern in force, from `/` or the last search.
    /// Cleared by `Esc`, as vim's `nohlsearch` does.
    pub highlight: Option<crate::text::Needle>,
    /// Where the cursor was when a `/` prompt opened.
    ///
    /// vim's incsearch is a **preview**: it moves the view while you type and
    /// puts you back if you cancel. Only `Enter` commits. Without this an
    /// abandoned search is an unintentional jump.
    search_origin: Option<usize>,
    /// The rows a search runs over, and their folded text — #131.
    ///
    /// **A pure function of the shelf**, because `all_rows` ignores the folds
    /// by definition. So it is built once and dropped when the shelf is —
    /// `refresh_library`, the door every other projection goes through (#84).
    ///
    /// Without it, `incsearch` rebuilt 7,178 rows and folded 6,485 haystacks
    /// on every keystroke: 8.6ms a letter, where searching the visible rows
    /// had been free.
    /// The folds in force when the search began — #131.
    ///
    /// A full-library search opens the way to what it finds, so abandoning one
    /// has to put them back: otherwise `/` is a way to unfold the library by
    /// accident and `<Esc>` a way to find out afterwards.
    search_folds: Option<crate::ui::fold::Expansion<crate::shelf::SortKey>>,
    /// Keys typed so far that have not resolved to a binding, and the count
    /// prefix in front of them.
    /// Which keymap the keyboard is in (#33). Not persisted across a restart —
    /// see the Decision Log.
    pub mode: crate::cmd::Mode,
    pub pending: Vec<Key>,
    /// When the chord in `pending` began — **not** when its last key arrived.
    ///
    /// which-key charges its delay once per chord rather than once per key
    /// (`view.lua:99`: an already-open popup redraws with no delay at all), and
    /// keeping the *first* key's instant is what implements that: the elapsed
    /// time only grows, so once the popup is up, going deeper cannot take it
    /// away again.
    pending_since: Option<Instant>,
    /// How far the popup in the bottom slot is scrolled, in laid-out rows.
    ///
    /// One field for both tenants — `<leader>?` and the prefix panel — because
    /// they are one slot and only ever one of them is up. Reset wherever the
    /// content changes, so a fresh popup always opens at its top.
    help_scroll: usize,
    /// The popup's visible rows and its full height as of the last frame, so
    /// `^d` can move by half a screen of *this* popup and stop at its end.
    /// A `Cell` for the same reason `body_height` is one: only `draw` knows.
    help_view: std::cell::Cell<(usize, usize)>,
    /// How long a prefix must be held before its popup is drawn. Zero shows it
    /// on the next frame, which is what this did before it was configurable.
    pub which_key_delay: Duration,
    /// **How far in `prev` restarts rather than going back** — #391. Read here only when the
    /// player is in this process; an attached engine was sent the setting and decides itself.
    pub prev_restarts_after: Duration,
    /// When `prev` last restarted a track in this process — the engine's `Held::restarted`,
    /// for the same reason: a seek lands on the decoder thread, so the position reads stale
    /// for a moment after one.
    prev_restarted: Option<Instant>,
    /// **The tempo every track is brought to, in process** — #407. An attached engine
    /// holds its own; this is for a player in this process, where the view decides.
    pub tempo: Option<f64>,
    /// **A splice the decoder let go of, to offer again** — #388, `splice_next`.
    withdrawn: Option<CopyId>,
    pub count: Option<usize>,
    /// The view before the current one, for `g<Tab>`.
    /// Show a relative-distance gutter beside list rows.
    pub relative_numbers: bool,
    /// Session log. Disabled unless `--log` was given.
    pub audit: crate::audit::Audit,
    /// Where to write "where I was". `None` disables resumption entirely.
    pub session_path: Option<PathBuf>,
    /// Where the library is asked and told. Owns the log and the fold; this
    /// thread only ever sends to it and reads what it published.
    ///
    /// Ratings and plays are facts about a **recording**, not a file, so a
    /// renumber cannot strand them (#81).
    /// **The public side of the counter** — #261.
    ///
    /// `Enquiries`, not `Desk`: a view cannot name `programme` or `compact`, so the
    /// single owner #257 gives each question stays single by the type rather than by
    /// nobody having called it yet.
    pub desk: crate::librarian::Enquiries,
    /// The fold, refreshed after every fact. Held so the UI answers a rating
    /// immediately; what makes it durable is the record appended beside it.
    /// **What the library has heard** — #261.
    ///
    /// A [`Heard`](crate::projection::heard::Heard), not the whole `Catalogue`: the nine
    /// `Listened` questions and the three maps this view reads directly, and none of the
    /// recordings, encodings, bindings, artist names, measurements or release groups that made
    /// up the rest of a fold the engine already has.
    pub listened: std::sync::Arc<crate::projection::heard::Heard>,
    /// Where the log lives. `None` disables recording entirely.
    pub data_dir: Option<PathBuf>,
    /// The current track has already been counted, so a long listen does not
    /// count twice. Cleared whenever a different track becomes audible.
    counted_current: bool,
    /// **What the engine last said it was playing** — #219.
    ///
    /// Remembered rather than recomputed so that following it costs one
    /// comparison a tick. Resolving a recording to the row that draws it is a
    /// walk of the library, and the engine naming something this device has no
    /// row for would otherwise repeat that walk five times a second for as long
    /// as it played.
    ///
    /// Meaningless when playback is in this process, where nothing says it.
    followed: Option<Id<Recording>>,
    /// **Where a fact goes when this view cannot append it** — #236, I15.
    ///
    /// The second of two doors, tried in order by [`record`]: the desk's appender
    /// first, this next. `None` in the ordinary case, where the desk *is* the
    /// appender and there is no engine to ask.
    ///
    /// A *separate* connection from the one `Remote` holds, and not an oversight:
    /// a `Client` has one `Receiver<Event>`, so two readers of one client would
    /// steal each other's events. Transport and library are two subscriptions, so
    /// they get two sockets, which the engine is built to serve.
    pub engine: Option<std::sync::Arc<gmuse_client::Client>>,
    /// **The library, when it is somewhere else** — #261.
    ///
    /// One handle, cheap to clone, read through two seams: `Holding` for the tree and the flat
    /// list, `Listing` for what a row says. `None` for a detached view, which *is* the
    /// librarian (§4.4) and folds its own.
    pub reader: Option<crate::ui::holding_remote::Remote>,
    /// **Whether playback is in this process, and therefore whether this counts plays.**
    ///
    /// The engine counts its own now (#257), so an attached view doing it too would count
    /// every track twice. `--no-attach` has no engine to do it and this is still the only
    /// thing watching the playhead.
    ///
    /// **Defaults to `false`, and the direction is the point.** A forgotten wiring
    /// under-counts, which is a missing play; the other default double-counts, which is a
    /// wrong one — and a play count is the thing in this library that cannot be rebuilt.
    ///
    /// Not derived from `ctx.gapless`, which is `Some` only with a real audio device: that
    /// would put the once-only guard back out of reach of a test, which is the hole
    /// `record_play_if_earned` was split in two to close.
    pub plays_here: bool,
    /// **The queue as the engine last confirmed it** — #233, §7.7.
    ///
    /// `ui.queue` is the working copy a person edits; this is what the engine
    /// agreed to. The difference between them is an unsent edit, which is how
    /// [`push_the_queue`] knows there is one without every gesture having to
    /// remember to say so.
    ///
    /// Empty, at version 0, when playback is in this process — there is nothing to
    /// mirror.
    queue_mirror: Vec<CopyId>,
    /// **The page's tokens, beside its rows** — #271. An edit names what it touched
    /// by token, so the engine touches that entry wherever the programme has moved it;
    /// the mirror's index would name whatever is there now. Parallel to `queue`.
    queue_tokens: Vec<u64>,
    /// Which of the page's rows a person queued, parallel to `queue`.
    queue_by_hand: Vec<bool>,
    /// The version [`push_the_queue`] computes an edit against. Zero means "not
    /// read yet", which is why a push waits for the first `queue.get`.
    queue_version: u64,
    /// **The engine moved on to another track, so the page the mirror holds is anchored
    /// at one that has finished.**
    ///
    /// `queue.get` pages from what is sounding, and a track ending moves that anchor
    /// without moving the programme's version — so no `queue` event says so, and the
    /// mirror kept naming the track that had just finished as what would play next.
    /// Set by [`follow_the_engine`], taken by the read that follows the push, so the
    /// order §8.8 asks for (out before in) still holds.
    queue_anchor_moved: bool,
    /// A restored track has been loaded but its seek has not landed yet.
    ///
    /// Loading emits `Loaded`, which is a save point — and at that instant the
    /// position is still 0, because the decoder has not processed the seek
    /// that follows. Saving there would overwrite the very position being
    /// resumed, losing it to any crash before the next save.
    resuming: bool,
    /// Underruns already logged, so only new ones are recorded.
    seen_underruns: u32,
    /// The track handed to the player for a gapless splice, held until the
    /// playhead reaches it. It is not `playback.current` yet — the listener is
    /// still hearing the track before it — but the pool has already moved on,
    /// so this is where the answer lives in between.
    pending_next: Option<CopyId>,
    /// Which guide is open, and how far down it we are.
    pub guide_sel: usize,
    pub guide_scroll: usize,
    /// The last drawn guide's line count and visible height.
    ///
    /// A `Cell` because only `draw` can know them — they depend on the pane's
    /// width, which nothing outside a frame has. Guessing instead was worse
    /// than it looked: an over-estimate let `G` reach the end but left the
    /// cursor tens of rows past anything visible, so `k` did nothing until it
    /// had walked back through them.
    pub guide_view: std::cell::Cell<(usize, usize)>,
    /// The height of the body area as of the last frame, borders excluded.
    ///
    /// **Every split in this UI is side by side**, so a pane is exactly as
    /// tall as the body — which makes this one number right for all of them,
    /// including the three panes that draw as a `Paragraph` and have no
    /// `Scroll` to record a height on: the playlist list, the scope view, and
    /// the guide body.
    ///
    /// A `Cell` for the same reason `guide_view` is one: only `draw` knows it.
    body_height: std::cell::Cell<usize>,
    /// How far each list is scrolled. One per list rather than one shared:
    /// switching views must not scroll the view you came from.
    pub tree_scroll: Scroll,
    pub sorted_scroll: Scroll,
    pub playlist_scroll: Scroll,
    pub queue_scroll: Scroll,
    pub guides_scroll: Scroll,
    /// Which half of view 7 has focus: the list of guides, or the guide.
    pub guide_pane: Pane,
    /// Cursor in view 3's left pane, the list of playlists.
    pub playlists_sel: usize,
    /// Which half of view 3 has focus: the set, or the open one.
    ///
    /// `Pane::Tree` is the list of playlists and `Pane::Tracks` its contents,
    /// named for view 1's panes because they are the same idea — pick on the
    /// left, see it on the right — and `tab`, `pane-left` and `in <pane>` all
    /// work here for free.
    pub playlist_pane: Pane,
    /// What view 7 shows, rebuilt when it is entered or when a playlist is
    /// written.
    ///
    /// Cached rather than derived per frame: counting a saved playlist's
    /// tracks means reading the file, and doing that on every redraw would be
    /// I/O at the UI tick rate.
    pub playlist_rows: Vec<PlaylistRow>,
    pub theme: theme::Theme,
    /// How the now-playing description is written. Parsed at config load; the
    /// status line only renders it.
    pub now_playing: crate::query::format::Template,
    /// The transport panel's headline (#34).
    pub transport_line: crate::query::format::Template,
    /// How a track row is written in the library tree.
    ///
    /// Its own template because a track sits beside an artist row there and
    /// has to read differently — the same reason a file explorer icons files
    /// apart from folders.
    pub track_line: crate::query::format::Template,
    /// The library projection. Owned rather than borrowed, because changing
    /// the active catalogs — or `smart_artist_sort` — rebuilds it.
    /// **What the view holds a library for** — #261.
    ///
    /// `Holding`, not `Shelf`: the tree, the flat ordering and the counts, and no projection
    /// the view could reach past them into. One implementation today; a socket is the other.
    pub library: Box<dyn crate::browse::Holding>,
    // **`catalogs` lived here and is gone** (#119). What is selected is the
    // stack, and a saved view is one term in it.
    /// Smart playlists, from the config (§7, issue #15).
    pub playlists: crate::smart::SmartPlaylists,
    /// What drawing the info panel cost this frame — #291.
    ///
    /// Separate from `page_cost` so a slow frame says whether the time went on
    /// *building* the page or on *drawing* it. The log's first answer was 130 ms
    /// frames with no page build at all, which ruled out the build and left no
    /// candidate — so the instrument got finer rather than the guesses.
    pub panel_cost: std::cell::Cell<Option<Duration>>,
    /// What building the info page cost, when it was built this frame — #291.
    ///
    /// Taken by the slow-frame line, so a `Some` means "this frame paid for it"
    /// and a reader can tell a slow draw from a slow page.
    pub page_cost: std::cell::Cell<Option<Duration>>,
    /// How many times the open rule has been answered — #326.
    ///
    /// An answer is ~0.5 s through the socket and runs on the draw thread, so the number
    /// of them per change is a cost a person sees: a rating once paid three, and Enter
    /// pressed during them was taken as a new command.
    pub rule_answers: u64,
    /// Where the cursor was when the focus was last resolved — #285.
    ///
    /// **`track_focus` ran on every key**, not on every *movement*: pressing
    /// anything at all with the panel open re-asked the library what the row
    /// under the cursor was about, which is ~1.2 ms at library scale. Most keys
    /// move no cursor — transport, folds, a half-typed chord, a mode change —
    /// and paid it anyway.
    ///
    /// Dropped by `refresh_library` along with the `About` cache, because a
    /// refold can put a different row under the same index.
    focus_at: std::cell::Cell<Option<(View, usize)>>,
    /// How many times a projection has been walked to a focus — #281.
    ///
    /// **A counter, because the rule is about how often work happens and not
    /// about where the cursor lands.** Relocating to a focus that came *from*
    /// the cursor walks to where the cursor already is, so it is behaviourally
    /// identity: no assertion about a position can tell "it did not relocate"
    /// from "it relocated to here". What differs is the 1.3 ms
    /// (`just bench-reveal`), and this is what makes that observable.
    ///
    /// Found by sabotage: wiring `relocate_to` into `track_focus` — the one
    /// thing the measurement forbids — left both tests green (§13, 2026-09-24).
    pub relocations: std::cell::Cell<u64>,
    /// The fuzzy picker, while it is open (#54).
    pub picker: Option<crate::ui::picker::Picker>,
    /// The path the info panel has taken — #126, made a stack by #127.
    ///
    /// The **last is what is on screen**, and the rest is how the reader got
    /// there. Empty is "nothing chosen yet", which is what `gt` into the view
    /// finds before anything has been looked up.
    ///
    /// **A jump list, not a tree.** You can arrive at an artist from a
    /// recording, from a release group or from a concept, and there is no
    /// parent to climb to — so this remembers the route rather than a
    /// position, which is why `^o` spells it and `h` does not.
    pub focus: Vec<crate::model::focus::Focus>,
    pub info_sel: usize,
    pub info_scroll: Scroll,
    /// View 5's cursor, over [`settings::KNOBS`] — #423.
    pub settings_sel: usize,
    pub settings_scroll: Scroll,
    /// View 4's cursor, over [`mixer::fields`] — #424.
    pub mixer_sel: usize,
    /// **Whether the meters are asked for** — #426: while the mixer is on screen, and not
    /// otherwise, because they are twenty events a second.
    pub metering: bool,
    /// **The meters as they move** — #426: the fall, the hold and the average, a frame at a
    /// time, from the windows the engine sends.
    pub meter_board: meter::Meterboard,
    /// **What each deck holds, named** — #464: the recording and the line its strip draws,
    /// looked up once when the deck's track changes rather than every frame.
    pub deck_names: [Option<(crate::audio::deck::Recording, String)>; 2],
    /// **A value being typed into a field, in place** — #466, vimtracker's Insert on a
    /// field: the knob, and what has been typed so far.
    pub typing: Option<(crate::cmd::param::Knob, String)>,
    /// **`m` or `'` pressed, waiting for its letter** — #467, as vim's are.
    pub awaiting: Option<Awaiting>,
    /// **Listening or mixing, as last heard** — #453: which strips the mixer draws and its
    /// cursor walks. Kept here because the cursor is moved where there is no player to ask.
    pub live: crate::audio::Mode,
    /// When the meters last moved on, so each frame moves them by the time it took.
    pub meter_at: Option<Instant>,
    /// **Whether this terminal draws images** — #426, asked once at start. Off, a waveform is
    /// drawn in text; and off in every test, whose terminal is a buffer.
    pub graphics: bool,
    /// **The images a draw asked for, and what the terminal already has** — sent between
    /// frames, by the loop that owns the terminal.
    pub pictures: std::cell::RefCell<graphics::Pictures>,
    /// The page last built, and what it was built for — #128.
    ///
    /// **A frame redraws every 200ms whether or not anything moved**, and
    /// building the page is a filter over every record once the fact log is
    /// open: 8.8ms a frame for a screen that is not changing.
    ///
    /// What makes a cache safe here is that the page is a pure function of
    /// `(focus, history, the library)`. The first two are the key, so they
    /// cannot go stale; the third changes only on a refold, and
    /// `refresh_library` clears this — the one place, and the same door every
    /// other projection goes through (#84).
    pub about: std::cell::RefCell<
        Option<(
            crate::model::focus::Focus,
            bool,
            std::rc::Rc<crate::model::about::About>,
        )>,
    >,
    /// **The album-divided screen rows, kept between frames** — #295.
    ///
    /// Grouping a list by album has to read **every** row to find the boundaries, and
    /// `draw_track_list` did that on every frame: #261 windowed what the list *formats* and
    /// left what it *groups* whole. In view 2 — `Levels::Flat`, one row a track — that is the
    /// library, and it cost **659-743ms a keystroke** measured on 7,289 rows against 12.4µs
    /// for the same frame with `album_headers` off.
    ///
    /// **And it could not hit the row cache it was filling.** `warm` asks only for what is
    /// not held, but `KEEP` is 500 and `keep` *clears* rather than evicting when a chunk
    /// would overflow it — so naming 7,289 rows in chunks of 200 wipes the cache every third
    /// chunk and guarantees its own miss next frame, taking the tree's and the panel's rows
    /// with it. That is the thrash `draw_track_list`'s comment noticed and attributed to the
    /// per-row path it had already replaced.
    ///
    /// The key is `(pane, how many, first, last, headers on)`: enough to tell one pane's list
    /// from another's and to notice a toggle, while `refresh_library` clears this on a refold
    /// through the same door as [`Ui::about`] — so nothing here can outlive the names it drew.
    pub grouped: std::cell::RefCell<Option<(GroupedKey, std::rc::Rc<Vec<list::Row>>)>>,
    /// Sections the reader has folded away, by title.
    ///
    /// **Keyed by title rather than by position**, so a fold survives
    /// following a link (#127): "I never want to see the fact log" is a
    /// standing preference, not a fact about the page you happened to be on.
    pub info_folded: std::collections::BTreeSet<String>,
    /// What went wrong resolving the composed view, if anything.
    ///
    /// Set by every fold, so a caller that has something better to say than
    /// "0 tracks" can say it. Cleared when the fold is clean, or a stale
    /// complaint would outlive the view it was about.
    pub view_problem: Option<String>,
    /// Why the loop should hand control back, if it should.
    ///
    /// Taken by [`run`] at the top of each pass rather than acted on where it
    /// is set, so a command finishes — notifications, audit lines, the redraw
    /// it asked for — before the librarian is rebuilt underneath it.
    pub stop: Option<Stop>,
    /// What view 3 is showing, if anything.
    ///
    /// The *name*, not the tracks — those live in `playlist` like any other
    /// list. One enum rather than two mutually exclusive `Option`s, because
    /// a rule and a file cannot both be open and a pair of them could say so.
    pub open: Option<Open>,
    /// A transient narrowing on top of the active catalogs. Anonymous and
    /// not saved — a named, persistent one is a catalog (§7).
    /// **The composed view** — one verb and three operators (#94).
    ///
    /// This was `filter: Option<Filter>` beside `catalogs`, which is the shape
    /// #28 found a missing cell in: catalogs unioned because they were
    /// catalogs and the filter intersected because it was a filter, so a
    /// persistent *narrowing* had nowhere to live. There is no grid; there is
    /// a stack of terms, each carrying its own operator.
    pub composed: crate::view::Stack,
    /// Keep playing past the end of the current album/artist pool. Kept here
    /// because it is a setting the user toggles, not a property of a track.
    pub continue_playing: bool,
    /// Divide track lists by album. cmus does; the alternative is one
    /// undifferentiated column.
    pub album_headers: bool,
    pub smart_artist_sort: bool,
    /// Which loudness tag to follow. Harmless when files are untagged: the
    /// gain is then 1.0 and nothing changes.
    pub replaygain: crate::cmd::ReplayGainMode,
    /// When the transient `status` message should stop being shown. Without
    /// this a one-off notice sits in the status line for the rest of the
    /// session, hiding what is actually playing.
    status_until: Option<Instant>,
    /// **Which row view 2's cursor is on, by identity** — #261.
    ///
    /// `sorted` is the index and this is what it means. A rebuild used to put the cursor back
    /// by reading the old index out of the flat ordering and searching the new one for it,
    /// which forced that ordering into existence — ~0.8 s of paging for the whole library, on
    /// every rating and every counted play, to move a cursor nobody was looking at. The tree
    /// already keeps its cursor as a mark for the same reason; this is that answer for the
    /// other pane.
    sorted_mark: Option<CopyId>,
    quit: bool,
}

impl Ui {
    pub fn new(library: Box<dyn crate::browse::Holding>) -> Self {
        let mut ui = Self::bare(library);
        // Resolve the placeholder the defaults were written with, so the
        // shipped `<leader> ?` works before any config is read.
        ui.set_leader(crate::config::default_leader());
        ui
    }

    fn bare(library: Box<dyn crate::browse::Holding>) -> Self {
        Self {
            stop: None,
            panel_cost: std::cell::Cell::new(None),
            page_cost: std::cell::Cell::new(None),
            rule_answers: 0,
            focus_at: std::cell::Cell::new(None),
            relocations: std::cell::Cell::new(0),
            picker: None,
            focus: Vec::new(),
            info_sel: 0,
            info_scroll: Scroll::default(),
            settings_sel: 0,
            settings_scroll: Scroll::default(),
            mixer_sel: 0,
            metering: false,
            meter_board: meter::Meterboard::default(),
            live: crate::audio::Mode::Listen,
            deck_names: [None, None],
            typing: None,
            awaiting: None,
            meter_at: None,
            graphics: false,
            pictures: std::cell::RefCell::default(),
            // **The fact log starts folded** (#128). Eleven facts is fine
            // and eleven hundred is not, and what a reader opened the panel
            // for is almost never the log. One keystroke opens it.
            about: std::cell::RefCell::new(None),
            grouped: std::cell::RefCell::new(None),
            info_folded: [crate::model::about::FACTS.to_string()]
                .into_iter()
                .collect(),
            view_problem: None,
            windows: Windows::new(View::Tree, crate::shelf::Levels::default()),
            tree: TreeState::default(),
            tree_scroll: Scroll::default(),
            sorted_scroll: Scroll::default(),
            playlist_scroll: Scroll::default(),
            queue_scroll: Scroll::default(),
            guides_scroll: Scroll::default(),
            sorted: 0,
            playlist_sel: 0,
            queue_sel: 0,
            status: String::new(),
            playlist: Playlist::new(),
            playlists: crate::smart::SmartPlaylists::default(),
            open: None,
            queue: Queue::new(),
            playback: Playback::default(),
            volume_hint: false,
            bindings: bind::defaults(),
            leader: crate::config::default_leader(),
            help: None,
            prompt: None,
            undo: crate::undo::Undo::default(),
            register: Vec::new(),
            last_search: None,
            highlight: None,
            search_origin: None,
            search_folds: None,
            mode: crate::cmd::Mode::default(),
            pending: Vec::new(),
            pending_since: None,
            help_scroll: 0,
            help_view: std::cell::Cell::new((0, 0)),
            which_key_delay: Duration::from_millis(DEFAULT_WHICH_KEY_DELAY_MS),
            prev_restarts_after: crate::audio::PREV_RESTARTS_AFTER,
            prev_restarted: None,
            tempo: None,
            withdrawn: None,
            count: None,
            relative_numbers: false,
            pending_next: None,
            session_path: None,
            desk: crate::librarian::Desk::detached(crate::model::id::Id::derived(b"unconfigured"))
                .into_enquiries(),
            listened: std::sync::Arc::default(),
            data_dir: None,
            counted_current: false,
            plays_here: false,
            followed: None,
            engine: None,
            reader: None,
            queue_mirror: Vec::new(),
            queue_tokens: Vec::new(),
            queue_by_hand: Vec::new(),
            sorted_mark: None,
            queue_version: 0,
            queue_anchor_moved: false,
            resuming: false,
            audit: crate::audit::Audit::disabled(),
            seen_underruns: 0,
            playlists_sel: 0,
            playlist_pane: Pane::Tree,
            playlist_rows: Vec::new(),
            guide_sel: 0,
            guide_scroll: 0,
            guide_view: std::cell::Cell::new((0, 0)),
            body_height: std::cell::Cell::new(0),
            guide_pane: Pane::Tree,
            theme: theme::Theme::default(),
            now_playing: crate::query::format::Template::default(),
            transport_line: crate::query::format::Template::transport_default(),
            // **The track number is grouped, so a single does not pay for a
            // column it has no value for.** A field with no value renders
            // nothing, but its separator is literal text and stays — so a
            // track with a number read `20  After Dark` and one without read
            // `  Trilogy`, two spellings of the same row. `[...]` drops the
            // literal with the field, which is what grouping is for.
            track_line: crate::query::format::Template::parse(
                "[{track:2}  ]{display_title}  {duration}[  {stars}]",
            )
            .expect("a literal template"),
            library,
            composed: crate::view::Stack::default(),
            continue_playing: true,
            album_headers: true,
            smart_artist_sort: true,
            replaygain: crate::cmd::ReplayGainMode::default(),
            status_until: None,
            previewing: false,
            // **Assumed absent until somebody proves otherwise.** `Ui::new` has
            // no terminal to ask; `run_tui` probes and sets it. Defaulting to
            // `false` means the worst case is a notice a capable terminal did
            // not need, rather than a hold that silently does nothing.
            hold_capable: false,
            quit: false,
        }
    }

    /// What completion can offer, from the running application.
    /// History, the clock, and the shuffle seed, for the sort language.
    pub fn sort_env(&self) -> crate::query::sort::SortEnv<'_> {
        crate::query::sort::SortEnv {
            env: crate::query::filter::Env {
                listened: Some(&*self.listened),
                named: None,
                now: crate::history::now(),
            },
            smart_artist_sort: self.smart_artist_sort,
            // Shared with shuffle, so `sort = "random"` gives a new order on
            // the same occasions a shuffled pool does.
            seed: self.playback.rng_state,
        }
    }

    /// Set the leader, re-keying every binding written with `<leader>`.
    ///
    /// The defaults are built by `bind::defaults()`, which cannot know the
    /// leader, so the placeholder survives into the table and is resolved
    /// here. Called once at startup and again if the config names one — a
    /// binding added later goes through `execute`, which resolves as it
    /// inserts.
    pub fn set_leader(&mut self, leader: crate::cmd::keys::Key) {
        self.leader = leader;
        let unresolved: Vec<(crate::cmd::Context, crate::cmd::keys::Seq)> = self
            .bindings
            .keys()
            .filter(|(_, seq)| seq.contains(&crate::cmd::keys::LEADER))
            .cloned()
            .collect();
        for key in unresolved {
            if let Some(cmd) = self.bindings.remove(&key) {
                let resolved = crate::cmd::keys::resolve_leader(&key.1, leader);
                self.bindings.insert((key.0, resolved), cmd);
            }
        }
    }

    pub fn completion_world(&self) -> crate::cmd::complete::World {
        crate::cmd::complete::World {
            // Completion over saved views, which is what `saved="…"` takes.
            catalogs: saved_views(self).into_iter().map(|(n, _)| n).collect(),
            crates: crates(self).into_iter().map(|(n, _)| n).collect(),
            playlists: known_playlists(self),
            bound: bind::sorted(&self.bindings)
                .into_iter()
                .map(|(ctx, key, _)| (ctx, key))
                .collect(),
            numbers: vec![
                (
                    SettingKey::WhichKeyDelay,
                    self.which_key_delay.as_millis().to_string(),
                ),
                (
                    SettingKey::PrevRestartsAfter,
                    self.prev_restarts_after.as_millis().to_string(),
                ),
            ],
        }
    }

    /// The keys typed so far, for the status line — vim's `showcmd`.
    ///
    /// Derived rather than stored. An earlier version wrote this into
    /// `status`, which meant a completed chord left its own indicator behind
    /// for ever and hid the now-playing line.
    pub fn pending_label(&self) -> Option<String> {
        if self.pending.is_empty() && self.count.is_none() {
            return None;
        }
        let keys = crate::cmd::keys::format_seq(&self.pending);
        Some(match self.count {
            Some(n) => format!("{n}{keys}"),
            None => keys,
        })
    }

    /// Show a message for a few seconds, then get out of the way.
    /// **The queue version this view last agreed with the engine on** — #233.
    ///
    /// A reader rather than a public field: the version and the mirror move
    /// together, and a caller that could set one without the other would have a
    /// view that thinks it is up to date and is not.
    /// Whether the loop has been asked to stop — for a test driving `:q` or `:qa`.
    ///
    /// A reader rather than a public field: the flag is the loop's, and a caller that could
    /// set it could stop the program from anywhere.
    pub fn quitting(&self) -> bool {
        self.quit
    }

    /// What the focused pane is showing. **Was the `view` field** (#275).
    pub fn view(&self) -> View {
        self.windows.focused().view
    }

    /// How the focused pane groups the tree. **Was the `levels` field.**
    pub fn levels(&self) -> crate::shelf::Levels {
        self.windows.focused().levels
    }

    /// Point the focused pane at a view, with no history — `switch_view` is the
    /// one that remembers where you were, because only a movement a person made
    /// should be somewhere `g<Tab>` returns to.
    pub fn set_view(&mut self, view: View) {
        self.windows.focused_mut().view = view;
    }

    pub fn set_levels(&mut self, levels: crate::shelf::Levels) {
        self.windows.focused_mut().levels = levels;
    }

    pub fn queue_version(&self) -> u64 {
        self.queue_version
    }

    pub fn notify(&mut self, message: impl Into<String>) {
        self.status = message.into();
        self.status_until = Some(Instant::now() + Duration::from_secs(4));
    }

    /// A notice that stays until something replaces it.
    ///
    /// **For a condition rather than an event** — #227. `notify` expires after
    /// four seconds, which is right for "queued 3 tracks" and wrong for "your
    /// config has a broken binding": that is true for the whole session, and at
    /// startup those four seconds are spent behind the other notices a launch
    /// fires. `expire_status` already treats `status_until: None` as forever,
    /// so this is the mechanism that was there, named.
    pub fn warn(&mut self, message: impl Into<String>) {
        self.status = message.into();
        self.status_until = None;
    }

    /// How long the loop may wait for a keystroke.
    ///
    /// The ordinary tick, unless a prefix is part-way through its delay — in
    /// which case only what is left of it, so the popup appears when it is due
    /// rather than when the tick next comes round.
    fn tick(&self, now: Instant) -> Duration {
        // **A thirtieth of a second while meters are drawn** — #426. At five frames a second
        // a meter is a slideshow; everywhere else the position display is all that moves.
        let tick = if self.metering {
            Duration::from_millis(33)
        } else {
            Duration::from_millis(200)
        };
        if self.pending.is_empty() {
            return tick;
        }
        // Once it is due there is nothing left to wait for, so fall back to the
        // ordinary tick. Returning the remaining zero would spin the loop for
        // as long as the popup stayed up.
        let Some(started) = self.pending_since else {
            return tick;
        };
        match self
            .which_key_delay
            .checked_sub(now.saturating_duration_since(started))
        {
            Some(left) if !left.is_zero() => left.min(tick),
            _ => tick,
        }
    }

    /// The keymap a key is looked up in: the mode's when there is one,
    /// otherwise the view's.
    ///
    /// A mode outranks a view because it is the coarser statement — "these
    /// keys mean playback" is true whichever list you happen to be looking at.
    pub fn context(&self) -> crate::cmd::Context {
        match self.mode {
            crate::cmd::Mode::Normal => self.view().context(),
            crate::cmd::Mode::Transport => crate::cmd::Context::Transport,
        }
    }

    fn expire_status(&mut self) {
        if let Some(until) = self.status_until
            && Instant::now() >= until
        {
            self.status.clear();
            self.status_until = None;
            self.volume_hint = false;
        }
    }

    /// The track the cursor is on in the current view, if any.
    pub fn selected_track(&self, _ctx: &Context<'_>) -> Option<CopyId> {
        match self.view() {
            // The row itself when it is a track, and otherwise the first
            // track underneath — so `x` on a closed album plays it from the
            // top rather than doing nothing.
            View::Tree if self.levels().is_flat() => {
                self.library.sorted().get(self.sorted).copied()
            }
            View::Tree => self
                .tree
                .selected_track(&self.library)
                .or_else(|| self.tree.tracks_for(&self.library).first().copied()),
            View::Playlist => self.playlist.entries().get(self.playlist_sel).copied(),
            View::Queue => self.queue.entries().nth(self.queue_sel).copied(),
            // None of them draws a list of tracks, so none has one under a
            // cursor. The info panel's own rows are links, not tracks.
            View::Guide | View::Info | View::Settings | View::Mixer => None,
        }
    }

    /// The track the cursor is **on** — never one standing in for a group.
    ///
    /// [`Self::selected_track`] answers a closed album with its first track, which
    /// is right for "play this" and wrong for anything that writes about one track:
    /// a rating on an album row would land on track one and say so in a title you
    /// did not choose (#324).
    pub fn track_under_cursor(&self) -> Option<CopyId> {
        match self.view() {
            View::Tree if !self.levels().is_flat() => self.tree.selected_track(&self.library),
            _ => self.selected_track_any(),
        }
    }

    /// [`Self::selected_track`] without its context, for the views that draw
    /// tracks only — where the row is the track and there is nothing to fall back
    /// from.
    fn selected_track_any(&self) -> Option<CopyId> {
        match self.view() {
            View::Tree => self.library.sorted().get(self.sorted).copied(),
            View::Playlist => self.playlist.entries().get(self.playlist_sel).copied(),
            View::Queue => self.queue.entries().nth(self.queue_sel).copied(),
            View::Guide | View::Info | View::Settings | View::Mixer => None,
        }
    }
}

/// What the UI needs to render. Borrowed, never owned — the library is the
/// application's, not the UI's.
pub struct Context<'a> {
    /// What the library knows, assembled and ready to draw.
    ///
    /// The direction of travel (#77): a read asks this and gets back a `Row`
    /// with no path in it. `store` is what has not moved yet, and the two are
    /// built from one scan so they cannot disagree.
    pub library: &'a dyn crate::model::rows::Listing,
    /// `None` in tests, which have no audio device.
    ///
    /// **A seam, not the handle** — #219. The TUI is becoming a client and the
    /// call sites should not know whether playback is in this process; `dyn
    /// Transport` is what makes the eventual swap a rename rather than a hunt
    /// through fourteen thousand lines. `PlayerHandle` implements it today.
    ///
    /// One path still reaches past this: the decoder's `NeedNext` is answered
    /// from `ui.queue`, and that responsibility moves to the engine in #232
    /// rather than through here.
    pub player: Option<&'a dyn crate::ui::transport::Transport>,
    /// **The one path that still needs the handle itself** — and it is leaving.
    ///
    /// The decoder's `NeedNext` arrives with a deadline and is answered from
    /// `ui.queue` and `ui.playback.scope` — state §6 assigns to the control
    /// thread. A detached view cannot answer a deadline, so #232 moves the
    /// selection into the engine and this field goes with it. It is named
    /// separately rather than widening `Transport`, so that what is temporary
    /// looks temporary.
    pub gapless: Option<&'a PlayerHandle>,
}

/// which-key's own default is 200ms; this is the value the config that
/// prompted the setting uses, and a prefix held on purpose outlasts it easily.
const DEFAULT_WHICH_KEY_DELAY_MS: u64 = 300;

/// Whether a prefix has been held long enough for its popup to be drawn.
///
/// A pure function of the three things that decide it, so the rule is testable
/// without a clock — the same separation `record_play_if_earned` makes, and for
/// the same reason.
///
/// A zero delay is due immediately, so turning the wait off restores exactly
/// the behaviour this replaced rather than approximating it.
fn which_key_due(since: Option<Instant>, now: Instant, delay: Duration) -> bool {
    match since {
        Some(started) => now.saturating_duration_since(started) >= delay,
        None => false,
    }
}

/// Run the event loop until the user quits.
/// Why the loop stopped.
///
/// **The loop returns a reason rather than only ever stopping** (#120). The
/// librarian is owned by `main` and lent to the loop for its whole life, so
/// nothing inside could refold it — the borrow outlives every command. Two
/// things were stuck behind that: `Command::Rescan` was a stub, and a fact the
/// UI wrote was invisible to any reader that goes through `Listing`, because
/// the librarian's fold was as old as startup.
///
/// Handing back a reason is the whole mechanism. `main` drops the borrow,
/// rebuilds, and calls again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stop {
    /// The user asked to leave.
    Quit,
    /// The librarian is out of date and the loop wants it rebuilt.
    ///
    /// **Not the same as a rescan.** This refolds the *log* — what has been
    /// decided — and leaves the disk alone, which is the common case and the
    /// cheap one: `:collect` writes facts, and everything reading through the
    /// seam has to see them.
    Refold,
    /// The disk is out of date: walk the roots again, then refold.
    Rescan,
    /// `:edit` — hand the composed query to `$EDITOR` (#99).
    ///
    /// **The same reason `Refold` returns rather than acting in place.** The
    /// draw loop owns the terminal, and a subprocess that wants it has to be
    /// run where the loop is not. `main` restores the screen, edits, and comes
    /// back through the refresh every stop already goes through.
    Edit,
}

/// A frame slower than this earns a line in the log — #291.
///
/// The tick is 200 ms, so 8 ms is where a frame stops being free at that rate.
/// Chosen to be **noisy enough to be useful**: a threshold nobody trips teaches
/// nothing.
const SLOW_FRAME: Duration = Duration::from_millis(8);

/// How many keys one turn of the loop will take before it draws again.
///
/// A bound rather than "until the queue is empty", so a key held down cannot
/// starve the frame: at sixty the screen still refreshes twice a second under a
/// stream nothing could keep up with anyway.
const MOST_KEYS_AT_ONCE: usize = 60;

/// **Every key that has already arrived, then one draw** — #290.
///
/// The loop took *one* key per turn and drew after it, so spamming `j` asked for
/// thirty full redraws a second. In the tree that is invisible: moving the cursor
/// changes two lines, and the terminal is sent two lines. With the info panel
/// open every keystroke changes the panel's whole content — half the screen —
/// and the cursor visibly falls behind the keyboard, because the draws are
/// queued behind each other and the input behind them.
///
/// Draining first is what every TUI does and what makes a held key feel like a
/// held key: the keys that are already in the queue are applied, and the frame
/// that gets drawn is the one you would have ended on anyway. The frames in
/// between are work nobody sees.
///
/// **`poll` and `read` are parameters** so this is testable. Crossterm's queue
/// is global and cannot be scripted; the loop's input path had no test at all
/// before, which is why this is a function rather than four more lines in `run`.
fn drain_input<P, R>(
    ui: &mut Ui,
    ctx: &Context<'_>,
    mut poll: P,
    mut read: R,
    first_wait: Duration,
) -> io::Result<()>
where
    P: FnMut(Duration) -> io::Result<bool>,
    R: FnMut() -> io::Result<Event>,
{
    if !poll(first_wait)? {
        return Ok(());
    }
    for _ in 0..MOST_KEYS_AT_ONCE {
        if let Event::Key(key) = read()? {
            // **A release reaches only a momentary binding** — #228.
            //
            // `is_press()` stays the door every other key comes through, so no
            // existing binding sees an event it did not see before — a release
            // arriving at a keymap written for presses would fire everything
            // twice, on exactly the path every keystroke crosses.
            //
            // Releases only arrive at all once the enhancement flags are pushed,
            // which `run_tui` does when the terminal reports it can; on a
            // terminal that cannot, this arm is simply never taken and the latch
            // in `transport::momentary` carries the verb instead.
            if key.is_press() {
                handle_key(key, ui, ctx);
            } else if key.kind == ratatui::crossterm::event::KeyEventKind::Release {
                released(key, ui, ctx);
            }
        }
        // **Stop at anything that wants the screen.** A quit, a rescan, or a
        // prompt opening are all moments the next key should be read *after* a
        // frame — draining past them would apply keys to a state the person
        // never saw.
        if ui.quit || ui.stop.is_some() || ui.prompt.is_some() || ui.picker.is_some() {
            break;
        }
        if !poll(Duration::ZERO)? {
            break;
        }
    }
    Ok(())
}

pub fn run<B>(terminal: &mut Terminal<B>, ui: &mut Ui, ctx: &Context<'_>) -> io::Result<Stop>
where
    // **And written to directly**, for the images a frame placed (#426): they go to the
    // terminal beside the frame rather than through ratatui's buffer, which holds only text.
    B: ratatui::backend::Backend<Error = io::Error> + io::Write,
{
    while !ui.quit {
        if let Some(why) = ui.stop.take() {
            return Ok(why);
        }
        // **What a slow frame was doing** — #291, switched on by `--log`.
        //
        // Three fixes for one reported lag were found by measuring in a harness,
        // and each came back "better, still laggy", because a synthetic fixture
        // is a hypothesis about the data and the real library kept holding
        // something the fixture did not. §13 says measure inside the running
        // player; this is the instrument for doing that.
        //
        // Only frames over the threshold, so a quiet session writes nothing.
        let began = Instant::now();
        terminal.draw(|frame| draw(frame, ui, ctx))?;
        // **The images the frame placed, sent if the terminal has not got them** — #426. The
        // placeholders are already on screen; the terminal fills them in when the image lands.
        if ui.graphics && ui.pictures.borrow().pending() {
            ui.pictures.borrow_mut().send(terminal.backend_mut())?;
        }
        let drew = began.elapsed();
        let page = ui.page_cost.take();
        if drew >= SLOW_FRAME {
            let panel = ui.windows.all().iter().any(|w| w.view == View::Info);
            ui.audit.line(
                "slow",
                &format!(
                    "draw {drew:.1?} — {} rows, {} window(s){}{}{}",
                    ui.tree.total(&ui.library),
                    ui.windows.count(),
                    if panel { ", info" } else { "" },
                    page.map_or(String::new(), |d| format!(", page {d:.1?}")),
                    ui.panel_cost
                        .take()
                        .map_or(String::new(), |d| format!(", panel {d:.1?}")),
                ),
            );
        }
        // Poll rather than block: the position display has to tick even when
        // nobody is pressing anything.
        //
        // While a prefix is waiting to be revealed, poll only for what is left
        // of its delay. Otherwise the popup appears whenever the 200ms tick
        // next comes round, which is a different moment depending on where in
        // the cycle the key landed — a 300ms delay showing at anywhere up to
        // 500ms, and visibly inconsistent between presses.
        drain_input(ui, ctx, event::poll, event::read, ui.tick(Instant::now()))?;
        drain_player_events(ui, ctx);
        drain_notices(ui, ctx);
        keep_up(ui, ctx);
        follow_the_meters(ui, ctx);
        note_play_progress(ui, ctx);
        audit_underruns(ui, ctx);
        note_finished_scans(ui);
        ui.expire_status();
    }
    Ok(Stop::Quit)
}

/// **Ask for the meters while the mixer is on screen, and stop when it is not** — #426.
pub fn follow_the_meters(ui: &mut Ui, ctx: &Context<'_>) {
    // **The mode, once a frame** (#453), before anything draws or moves the mixer's cursor.
    if let Some(mixing) = ctx.player.and_then(|p| p.mixing()) {
        if mixing.mode != ui.live {
            ui.mixer_sel = 0;
        }
        ui.live = mixing.mode;
        // **And what each deck holds, by name** (#464), asked of the library only when the
        // recording changes — over a socket a lookup is a round trip.
        for (i, deck) in mixing.decks.iter().enumerate() {
            let had = ui.deck_names[i].as_ref().map(|(r, _)| *r);
            if deck.recording != had {
                ui.deck_names[i] = deck
                    .recording
                    .map(|r| (r, deck_name(ctx, r).unwrap_or_default()));
            }
        }
    }
    let want = ui.view() == View::Mixer;
    if want != ui.metering {
        if let Some(p) = ctx.player {
            p.want_meters(want);
        }
        ui.metering = want;
        ui.meter_at = None;
    }
    // **Moved on by the time the frame took** — read here, once a frame, and never in the
    // draw: in a player that is its own, reading is what starts the next window.
    if ui.metering
        && let Some(read) = ctx.player.and_then(|p| p.meters())
    {
        let now = Instant::now();
        let elapsed = ui.meter_at.map_or(Duration::ZERO, |at| now - at);
        ui.meter_board.update(&read, elapsed);
        ui.meter_at = Some(now);
    }
}

/// **A deck's track as one line** — #464: `Title — Artist · Am 8A`, from the library this
/// view reads, with the key in its spelling and on the Camelot wheel DJ software uses.
pub(crate) fn deck_name(
    ctx: &Context<'_>,
    recording: crate::audio::deck::Recording,
) -> Option<String> {
    let rows: &dyn crate::model::rows::Listing = ctx.library;
    let copy = *rows.copies_of(&[recording]).get(&recording)?;
    let slip = rows.listed(copy)?;
    let listed = slip.listed();
    let key = listed
        .on(crate::model::id::Id::of_key(crate::model::facet::KEY))
        .first()
        .map(String::as_str);
    Some(named(listed.title, listed.artist, key))
}

/// The line itself, from its parts — a key the library holds in any of its spellings is
/// said one way, and one that does not parse is left out rather than guessed at.
fn named(title: &str, artist: Option<&str>, key: Option<&str>) -> String {
    let mut said = title.to_string();
    if let Some(artist) = artist {
        said.push_str(&format!(" — {artist}"));
    }
    if let Some(key) = key.and_then(crate::model::key::Key::parse) {
        said.push_str(&format!(" · {} {}", key.written(), key.camelot()));
    }
    said
}

/// **What a tick does to stay in step with an engine**, in the order that makes it safe.
///
/// `pub` so a test can drive one tick of it against a real engine without a terminal:
/// the claim that a view re-reads its page when the engine moves on is a claim about
/// this sequence, and nothing shorter than the sequence can check it.
pub fn keep_up(ui: &mut Ui, ctx: &Context<'_>) {
    follow_the_engine(ui, ctx);
    // **Out before in.** A local edit is offered first, then the engine's
    // answer is taken — so `read_the_queue` never discards an edit nobody had
    // seen, and a refusal is reported by the push that caused it.
    push_the_queue(ui, ctx);
    follow_the_engine_topics(ui, ctx);
}

/// **Read the log again when the engine says there is more of it** — #236, §8.7.
///
/// An attached view holds a reading desk (#219): the engine appends and this view
/// folds. Which means its fold goes stale the moment anybody writes — including
/// this view itself, whose ratings now travel through [`propose`] and come back
/// the same way as another client's.
///
/// **Coalesced, because a change can arrive several times.** A scan publishes on
/// start and again with its result, and `Event::coalesce` already joins what the
/// engine queued; draining the rest here means one re-read per batch rather than
/// one per event. On the live library a re-read is ~0.17s to parse and ~0.15s to
/// fold, so the difference between one and five is the difference between a beat
/// and a pause.
///
/// **`Stop::Refold` is the door**, not a refresh in place. The shelf is a
/// projection of the librarian and `main` owns the borrow, which is the whole
/// reason the loop hands back a reason rather than acting (#120).
fn follow_the_engine_topics(ui: &mut Ui, ctx: &Context<'_>) {
    let Some(client) = ui.engine.clone() else {
        return;
    };
    let mut library = 0;
    let mut scope = None;
    let mut queue_moved = false;
    // `try_iter`, not `for`: the channel stays open for the program's life, so
    // iterating it would block the draw loop here.
    //
    // **One drain for both topics.** Two functions each reading this channel would
    // steal each other's events — the same hazard that makes the library and the
    // transport hold separate *connections*.
    for event in client.events().try_iter() {
        match event.topic {
            gmuse_proto::Topic::Library => {
                library += 1;
                scope = event.body["scope"].as_str().map(str::to_string).or(scope);
            }
            // **Coalesced to one read.** The payload carries the version and the
            // modes; `queue.get` brings the entries, so several events in a tick
            // are one round trip.
            gmuse_proto::Topic::Queue => queue_moved = true,
            _ => {}
        }
    }

    // **Or once, because nothing has been read yet.** A `queue` event fires when
    // the version *changes*, so a view that attached to a settled engine would
    // never hear one and would never learn the queue. Self-healing rather than
    // ordered against the subscription in `main`.
    // **Or because what is sounding moved**, which no `queue` event announces: the
    // programme's version is the same list at the same version, paged from a different
    // place.
    let anchor_moved = std::mem::take(&mut ui.queue_anchor_moved);
    if queue_moved || anchor_moved || ui.queue_version == 0 {
        read_the_queue(ui, ctx);
    }

    if library == 0 {
        return;
    }
    ui.audit.line(
        "library",
        &format!(
            "{library} change(s) from the engine, scope {}",
            scope.as_deref().unwrap_or("unsaid")
        ),
    );
    ui.desk.reread();
    // Waited on, for the same reason the local path waits: a rating that has been
    // taken must be on screen, and a rating that has not been recorded must not
    // be. The cost is the re-read, on the librarian thread, and this is the only
    // place a view pays it.
    ui.desk.settled();
    refresh_listened(ui);
    ui.stop = Some(Stop::Refold);
}

/// **Take the engine's queue as this view's** — #233, §6, §7.7.
///
/// The queue is control state and the engine owns it: it is what `NeedNext` is
/// answered from, so a view holding a second copy would draw a list nobody plays
/// from. This replaces the working copy wholesale rather than merging, which is
/// what a mirror means — and `push_the_queue` runs first in the tick, so there is
/// never an unoffered edit here to lose.
///
/// **The modes come with it.** A list plus `shuffle` plus `repeat` is the answer to
/// "what plays next"; drawing the list while owning the modes would draw a queue
/// that does not describe what will happen.
pub fn read_the_queue(ui: &mut Ui, ctx: &Context<'_>) {
    let Some(client) = ui.engine.clone() else {
        return;
    };
    let answer = match client.call_within(
        gmuse_proto::request::method::QUEUE_GET,
        None,
        std::time::Duration::from_secs(2),
    ) {
        Ok(answer) => answer,
        Err(e) => {
            ui.audit.line("queue", &format!("could not read: {e}"));
            return;
        }
    };

    // **The page begins with the track that is sounding, and that row is not "up next".**
    //
    // `queue.get` anchors at what is playing — `[the track playing, then what follows it…]`,
    // `playback-programme.md` §2 — which is right for a caller paging the programme and
    // wrong for this mirror, which is the list of what *follows*. Kept as it was, the pane's
    // first row and the transport panel's `next` line both named the track already playing;
    // and a `queue.set` computed from it put that track at the head of the new programme, so
    // every edit made the engine play the current track again when it ended.
    //
    // **`anchored`, not a comparison of recordings.** A programme can hold one recording
    // twice, and a page from the head — a token the programme no longer holds — starts at
    // `0` just as an anchored one does; the reply says which, and only it can.
    let sounding_first = answer["anchored"].as_bool().unwrap_or(false);
    // The engine's queue names recordings; the pane draws copies. Named first, then asked
    // about once (#261).
    let queued: Vec<Option<Id<Recording>>> = answer["entries"]
        .as_array()
        .into_iter()
        .flatten()
        .skip(usize::from(sounding_first))
        .map(|name| {
            name.as_str()
                .and_then(|s| s.parse::<uuid::Uuid>().ok())
                .map(Id::from_uuid)
        })
        .collect();
    let here = holdings_here(ctx, &queued.iter().flatten().copied().collect::<Vec<_>>());
    let tokens: Vec<u64> = answer["tokens"]
        .as_array()
        .into_iter()
        .flatten()
        .skip(usize::from(sounding_first))
        .filter_map(|v| v.as_u64())
        .collect();
    let by_hand: Vec<bool> = answer["by_hand"]
        .as_array()
        .into_iter()
        .flatten()
        .skip(usize::from(sounding_first))
        .map(|v| v.as_bool().unwrap_or(false))
        .collect();
    let mut entries = Vec::new();
    let mut kept_tokens = Vec::new();
    let mut kept_by_hand = Vec::new();
    let mut absent = 0;
    for (i, name) in queued.into_iter().enumerate() {
        let found = name.and_then(|r| here.get(&r).copied());
        match found {
            // **Its token and mark go with it** — #271 — or an edit at index n would
            // name the entry at n + 1 once a row with no copy here was left out.
            Some(id) => {
                entries.push(id);
                kept_tokens.push(tokens.get(i).copied().unwrap_or(0));
                kept_by_hand.push(by_hand.get(i).copied().unwrap_or(false));
            }
            // **Counted, not dropped in silence.** The engine can queue a recording
            // this device holds no copy of, and a pane shorter than the engine's
            // queue is one whose indices do not line up with it.
            None => absent += 1,
        }
    }
    if absent > 0 {
        ui.audit.line(
            "queue",
            &format!("{absent} queued recording(s) have no copy here"),
        );
    }

    // **Always the engine's.** This used to keep a queue `restore_session` had put back
    // when the engine had none, and offer it on the next push. Nothing restores a queue
    // since #321 — a queue is for now — so the mirror is simply what the engine says.
    ui.queue.clear();
    for id in &entries {
        ui.queue.push_back(*id);
    }
    ui.queue_mirror = entries;
    ui.queue_tokens = kept_tokens;
    ui.queue_by_hand = kept_by_hand;
    ui.queue_sel = ui.queue_sel.min(ui.queue.len().saturating_sub(1));
    ui.queue_version = answer["version"].as_u64().unwrap_or(ui.queue_version);

    if let Some(label) = answer["scope"].as_str()
        && let Some(mode) = crate::next::Scope::parse(label)
    {
        ui.playback.scope = mode;
    }
    if let Some(on) = answer["shuffle"].as_bool() {
        ui.playback.shuffle = on;
    }
    if let Some(on) = answer["repeat"].as_bool() {
        ui.playback.repeat = on;
    }
    if let Some(on) = answer["repeat_current"].as_bool() {
        ui.playback.repeat_current = on;
    }
}

/// **Offer an edit of the queue, computed against the version it was read at** —
/// #233, §7.7, §8.8.
///
/// One place rather than at each gesture. `ui.queue` is edited by put, delete, undo,
/// enqueue and playing from the queue pane, and pushing at every one of those is
/// five call sites to keep in step — plus the sixth somebody adds later. Comparing
/// against the mirror catches all of them, including that sixth.
///
/// **Optimistic, which §8.8 says is right for a queue.** Two views reordering at
/// once *is* a lost update, so the version the edit was computed against goes with
/// it, and a stale one is refused rather than silently winning.
///
/// **And a `queue.set` replaces the whole programme with this page** — #271 — which is
/// why, attached, no gesture edits the mirror any more: `e`, `E`, `p`, `P`, `dd` and
/// `:clear-queue` name what they touch by token and read the page back. Until #321 one
/// edit still arrived here from an attached view: the queue restored at launch onto an
/// engine that had none. Nothing restores a queue now.
pub fn push_the_queue(ui: &mut Ui, ctx: &Context<'_>) {
    let Some(client) = ui.engine.clone() else {
        return;
    };
    // Nothing read yet, so there is no version to compute against — and nothing
    // that could have been edited either.
    if ui.queue_version == 0 {
        return;
    }
    let now: Vec<CopyId> = ui.queue.entries().copied().collect();
    if now == ui.queue_mirror {
        return;
    }

    let recordings: Vec<String> = now
        .iter()
        .filter_map(|id| recording_of(ctx, *id))
        .map(|r| r.to_string())
        .collect();
    if recordings.len() != now.len() {
        // A row with no recording cannot be named on the wire (I17), so the edit
        // cannot be expressed at all. Said, and the mirror put back, rather than
        // sending the part of it that happens to be nameable.
        ui.notify("that queue holds a row the library cannot name, so it was not sent");
        ui.queue.clear();
        for id in &ui.queue_mirror.clone() {
            ui.queue.push_back(*id);
        }
        return;
    }

    match client.call_within(
        gmuse_proto::request::method::QUEUE_SET,
        Some(serde_json::json!({
            "recordings": recordings,
            "base_version": ui.queue_version,
        })),
        std::time::Duration::from_secs(2),
    ) {
        Ok(answer) => {
            ui.queue_version = answer["version"].as_u64().unwrap_or(ui.queue_version);
            ui.queue_mirror = now;
        }
        Err(e) => {
            // **A stale version is somebody else's edit, not a failure.** Re-read
            // and say so: the alternative is this view's copy quietly winning,
            // which is the lost update the version exists to prevent.
            let stale = e
                .rpc()
                .is_some_and(|r| r.code == gmuse_proto::error::code::STALE_VERSION);
            ui.notify(if stale {
                "the queue moved under that edit — showing the engine's".to_string()
            } else {
                format!("the queue edit did not land: {e}")
            });
            ui.audit.line("queue", &format!("refused: {e}"));
            read_the_queue(ui, ctx);
        }
    }
}

/// **Adopt what the engine says is playing** — #219, §7.8.
///
/// An attached view does not choose every track. The engine splices the next one
/// on a gapless join (#232) and another view's keypress is just as real, so
/// `current` is *followed* here rather than owned.
///
/// Nothing happens in process: `Transport::playing` is `None` there, because in
/// process this view did the choosing and already knows the answer.
fn follow_the_engine(ui: &mut Ui, ctx: &Context<'_>) {
    let Some(player) = ctx.player else { return };
    if !player.outlives_this_view() {
        return;
    }
    let said = player.playing();
    if said == ui.followed {
        return;
    }
    ui.followed = said;
    // The mirror is a page anchored at what is sounding, and that just moved.
    ui.queue_anchor_moved = true;

    let rows: &dyn Listing = ctx.library;
    // A walk, and it runs once per track change rather than once per tick,
    // which is what `followed` is for. The cheap direction — a row to its
    // recording — is the one the comparison above would need, and it is not the
    // one being asked here.
    let adopted = said.and_then(|r| {
        rows.rows()
            .into_iter()
            .find(|&id| rows.recording_of(id) == Some(r))
    });
    // **`None` is adopted too.** The engine having stopped is news, and keeping
    // the last track drawn as current is exactly how a view comes to show
    // something playing that is not.
    ui.playback.current = adopted;
    // Which copy sounded is the engine's answer and it does not publish one, so
    // this view does not claim to know. A play naming an encoding is what that
    // field is for, and an attached view does not record plays yet.
    ui.playback.playing = None;
    ui.counted_current = false;
    if let Some(id) = adopted
        && let Some(listed) = rows.listed(id)
    {
        ui.audit
            .line("engine", &format!("now playing {}", listed.title));
    }
}

/// Count a play once enough of the track has actually been heard.
///
/// Polled from the render loop rather than triggered by an event, because the
/// interesting moment — half the track — is not an event the player has. The
/// same reason the underrun count is polled.
fn note_play_progress(ui: &mut Ui, ctx: &Context<'_>) {
    let Some(player) = ctx.player else {
        return;
    };
    record_play_if_earned(ui, ctx, player.position());
}

/// The decision, separated from where the position comes from — otherwise the
/// once-only guard is only reachable with a real audio device, which is to say
/// untestable. An earlier version had exactly that hole.
///
/// **Only when playback is in this process** — see [`Ui::plays_here`]. The engine counts its
/// own plays now (#257), so an attached view doing it too would count every track twice.
///
/// It is the same rule either way — `counts_as_played` is one function in `gmuse-programme` —
/// and only the plumbing differs, because the two contexts genuinely have different state:
/// here the length comes from a fold this process holds, there from the cue.
fn record_play_if_earned(ui: &mut Ui, ctx: &Context<'_>, position: Duration) {
    if !ui.plays_here || ui.counted_current || ui.data_dir.is_none() {
        return;
    }
    let Some(id) = ui.playback.current else {
        return;
    };
    let Some(recording) = recording_of(ctx, id) else {
        // Nothing stable to hang a play on. Better to count nothing than to
        // count it against a path, which is the failure #81 exists to end.
        ui.audit.line("played", "unidentified file, not counted");
        return;
    };
    // **How long it is comes from the library**, not from the file in front of
    // us (#77). It is the same number today, and it stops being the same
    // number the moment a second machine holds a longer copy of a rip that was
    // cut short here — at which point "did I hear enough of it" should be
    // asked of the song rather than of this device's copy.
    let Some(row) = ctx.library.row(recording) else {
        return;
    };
    if !crate::history::counts_as_played(position, row.length) {
        return;
    }
    ui.counted_current = true;
    // Milliseconds: this is a clock stamp, not a fact's date.
    let now = crate::history::now_ms();
    // **The copy that played, not the one that would have been chosen** — a
    // play is evidence about what was heard. These agree until a pin or a
    // device's reach makes them differ, and the whole reason a play names an
    // encoding is to answer which of several copies it was.
    let encoding = ui.playback.playing;
    let recorded = record(ui, now, move |log| log.play_maybe(now, recording, encoding));
    let plays = ui.listened.plays.get(&recording).copied().unwrap_or(0);
    ui.audit
        .line("played", &format!("{} (play {plays})", row.title));
    // A rule mentioning `play_count` or `last_played` now answers differently.
    if recorded == Recorded::Here {
        refresh_smart(ui, ctx);
    }
}

/// Rate the track being heard, or — with nothing playing — the one under the
/// cursor. Rating is something you do to a song you are listening to, and
/// falling back to the selection is what makes it work while browsing too.
fn rate(ui: &mut Ui, ctx: &Context<'_>, spec: crate::cmd::RateSpec, what: crate::cmd::RateWhat) {
    use crate::cmd::{RateSpec, RateWhat};

    // **The cursor's track is the one it is on**, never an album's first track
    // standing in for the album (#324) — in both spellings, because `:rate 4` with
    // nothing playing reaches the cursor too and had the same trap.
    let under_cursor = ui.track_under_cursor();
    let target = match what {
        RateWhat::Playing => ui.playback.current.or(under_cursor),
        RateWhat::Here => under_cursor,
    };
    let Some(id) = target else {
        let on_a_group = matches!(ui.view(), View::Tree) && ui.selected_track(ctx).is_some();
        ui.notify(if on_a_group {
            "the cursor is on a group, not a track — open it and rate one track"
        } else {
            "nothing to rate"
        });
        return;
    };
    // **Read through the library, not the store** (#77). A rating is a fact
    // about a recording at both ends now: the row that says what is being
    // rated comes from the same place the rating goes, so the two cannot
    // describe different things.
    // Through the model's binding: the scanner's own answer is minted from
    // the tags and does not know about a relink, so rating a file that had
    // been pointed at another recording rated the one it used to be.
    let Some(recording) = recording_of(ctx, id) else {
        ui.notify("this file has no identity to rate — it cannot be read as audio");
        return;
    };
    let Some(row) = ctx.library.row(recording) else {
        return;
    };
    let title = format!("{} — {}", row.file_under, row.title);

    if spec == RateSpec::Report {
        let current = match ui.listened.ratings.get(&recording).copied() {
            Some(n) => format!("{n}/5"),
            None => "unrated".into(),
        };
        ui.notify(format!("{title}: {current}"));
        return;
    }

    if ui.data_dir.is_none() {
        ui.notify("ratings need somewhere to record them");
        return;
    }
    // `note_rating` takes zero as "clear", which is the storage-level spelling
    // of `RateSpec::Clear`; the command language does not have a zero.
    let stars = match spec {
        RateSpec::Set(n) => n,
        _ => 0,
    };
    let now = crate::history::now_ms();
    let recorded = record(ui, now, move |log| {
        log.rate(now, recording, (stars > 0).then_some(stars));
    });

    let said = match spec {
        RateSpec::Set(n) => format!("{n}/5"),
        _ => "unrated".into(),
    };
    ui.audit.line("rated", &format!("{said} {title}"));
    ui.notify(format!("{title}: {said}"));
    // A rule mentioning `rating` now answers differently — once it is in the fold, which
    // for an attached view is when the engine's event says so (#326).
    if recorded == Recorded::Here {
        refresh_smart(ui, ctx);
    }
}

/// Write the history if anything changed. Failures are logged, never shown:
/// the atomic write means the previous file survives, and a full disk should
/// not interrupt listening.
/// Append one event, and treat the in-memory state as saved once it lands.
///
/// Written immediately rather than at exit: a rating is worth more than a play
/// count, and losing one to a crash would be worse than the cost of an open.
pub fn record(
    ui: &mut Ui,
    _now: i64,
    say: impl FnOnce(&mut crate::model::instance::Instance) + Send + 'static,
) -> Recorded {
    if ui.data_dir.is_none() {
        return Recorded::Not;
    }
    // **Two doors, asked in order** — #219, #236, I15, §4.4.
    //
    // The desk's appender first. A view attached to an engine has none: §4.4 makes
    // the librarian the process's single appender, and `Desk::appender` returning
    // an `Option` is what makes that unavoidable rather than remembered.
    //
    // Then the socket, where the engine appends on this view's behalf. What
    // crosses is the *facts* — see [`propose`], which is where the closure stops
    // being a closure.
    let Some(appender) = ui.desk.appender() else {
        propose(ui, say);
        return Recorded::Elsewhere;
    };
    appender.say(say);
    // Waits, because the screen must show the rating it just took and a
    // rating that has not been recorded yet must not appear.
    //
    // The cost is a whole fold. An advance that is caught up is one
    // comparison, but this one never is — it just appended. What shrinks the
    // wait is applying the fact to the projection rather than refolding the
    // gap, which `projection/mod.rs` explains is a second implementation of
    // the fold's semantics rather than a slice of it.
    ui.desk.settled();
    refresh_listened(ui);
    Recorded::Here
}

/// **Where a [`record`] landed**, which decides who refreshes what it changed — #326.
///
/// `Here` is in this view's fold already, so the caller redraws from it. `Elsewhere` went
/// to the engine, and what the screen shows waits for the `library` event that says it
/// landed — `follow_the_engine_topics` refolds on that, once. Refreshing straight after a
/// proposal answered the open rule against a fold that did not have the change yet, and
/// a rating paid that ~0.5 s answer three times over before the screen could redraw.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Recorded {
    Here,
    Elsewhere,
    /// Nowhere to put it: no data directory, which a caller has already refused.
    Not,
}

/// Refold to show what was just written, if it was written here — #326.
///
/// An attached view's write comes back as a `library` event, which refolds anyway.
fn refold_once_recorded(ui: &mut Ui, recorded: Recorded) {
    if recorded == Recorded::Here {
        ui.stop = Some(Stop::Refold);
    }
}

/// **Ask the engine to append what this view would have** — #236, I15.
///
/// ## How a closure becomes a message
///
/// `record` takes `impl FnOnce(&mut Instance)`, which cannot cross a socket. But
/// every one of those closures is a *pure producer*: each calls `Instance`
/// methods that are one `append` each and read nothing back. So running it
/// against a throwaway `Instance` and taking what it appended yields exactly the
/// facts it would have written — which is why none of the ten call sites had to
/// change, and why this is one function rather than ten wire methods.
///
/// That property is load-bearing rather than lucky, and
/// `the_closures_record_takes_only_ever_append` is what keeps it true: a closure
/// that started *reading* the log would silently propose the wrong thing here.
///
/// ## No stamp crosses
///
/// The scratch instance stamps what it mints and those stamps are dropped. A
/// stamp says which device said something and in what order, and one machine's
/// log has one device id — a client minting its own would be the contradiction
/// #219 took the appender away from a view to avoid. The engine stamps with its
/// own clock when it appends.
///
/// ## It waits, briefly
///
/// §7.4 says a result means *accepted*, not executed, so the wait is for the
/// engine to take the facts and not for them to land. It is bounded because this
/// is the draw thread: a wedged engine must not freeze the screen.
fn propose(ui: &mut Ui, say: impl FnOnce(&mut crate::model::instance::Instance)) {
    let Some(client) = ui.engine.clone() else {
        // Neither door. Reachable only from a test that built a reading desk
        // without an engine, and said rather than silently dropped.
        ui.notify("nowhere to record this: no appender and no engine");
        return;
    };

    let mut scratch = crate::model::instance::Instance::new(ui.desk.device());
    say(&mut scratch);
    let facts: Vec<&crate::facts::Fact> = scratch.records().iter().map(|r| &r.fact).collect();
    if facts.is_empty() {
        return;
    }
    let counted = facts.len();
    let params = serde_json::json!({ "facts": facts });

    match client.call_within(
        gmuse_proto::request::LibraryOp::Edit.method(),
        Some(params),
        std::time::Duration::from_secs(2),
    ) {
        Ok(_) => {
            ui.audit
                .line("record", &format!("{counted} fact(s) sent to the engine"));
            // **Nothing is refreshed here.** The engine publishes a `library`
            // event when the facts land, and `follow_the_engine_topics` is what acts on
            // it — so what the screen shows comes from the log rather than from
            // this view assuming its own write succeeded.
        }
        Err(e) => {
            ui.notify(format!("the engine did not take it: {e}"));
            ui.audit.line("record", &format!("refused: {e}"));
        }
    }
}

/// Say what a background scan found, once it has finished.
///
/// Drained from the draw loop for the same reason underruns are: the work
/// happens on another thread and this is the one that can say so. Nothing
/// here blocks — an empty channel is the ordinary case.
fn note_finished_scans(ui: &mut Ui) {
    while let Ok(report) = ui.desk.scans().try_recv() {
        ui.audit.line("rescan", &report.to_string());
        ui.notify(format!("rescan: {report}"));
        // The scan replaced the holdings, so every locator may have moved.
        let answer = ui.desk.current();
        ui.listened = std::sync::Arc::clone(&answer.listened);
    }
}

/// Record any underruns since the last tick.
///
/// Polled from the UI loop rather than pushed from the callback, which may not
/// allocate or write. A 200ms tick is plenty: what matters is which track and
/// roughly when, not the exact millisecond.
fn audit_underruns(ui: &mut Ui, ctx: &Context<'_>) {
    if !ui.audit.is_enabled() {
        return;
    }
    let Some(player) = ctx.player else { return };
    let total = player.underruns();
    if total <= ui.seen_underruns {
        return;
    }
    let new = total - ui.seen_underruns;
    ui.seen_underruns = total;

    let track = ui
        .playback
        .current
        .and_then(|id| recording_of(ctx, id))
        .and_then(|r| ctx.library.row(r))
        .map(|row| format!("{} — {}", row.file_under, row.title))
        .unwrap_or_else(|| "nothing playing".into());

    ui.audit.line(
        "underrun",
        &format!(
            "+{new} (total {total}) at {:.3}s, {} frames short, in {track}",
            player.position().as_secs_f64(),
            player.last_short_frames(),
        ),
    );
}

/// **The output left: said with its name**, because "paused" alone reads as a key you did not
/// press — #318. One sentence for a player in this process and one over a socket (#319), so
/// the status line and the log read the same either way.
fn say_device_gone(ui: &mut Ui, left: &str, paused: bool) {
    ui.audit.line(
        "device",
        &format!("{left} left{}", if paused { ", paused" } else { "" }),
    );
    ui.notify(if paused {
        format!("paused: {left} disconnected")
    } else {
        format!("{left} disconnected")
    });
}

/// **What the transport had to say**, for a view whose playback is elsewhere — #319.
///
/// A player in this process says these as events, which [`drain_player_events`] reads; this is
/// the same news arriving over the socket.
fn drain_notices(ui: &mut Ui, ctx: &Context<'_>) {
    let Some(player) = ctx.player else { return };
    for notice in player.notices() {
        match notice {
            transport::Notice::DeviceGone { left, paused } => say_device_gone(ui, &left, paused),
            transport::Notice::Deck(said) => {
                ui.audit.line("deck", &said);
                ui.notify(said);
            }
            transport::Notice::Recorder(said) => {
                ui.audit.line("record", &said);
                ui.notify(said);
            }
        }
    }
}

/// Turn player events into UI state, and advance when a track ends.
fn drain_player_events(ui: &mut Ui, ctx: &Context<'_>) {
    let Some(player) = ctx.gapless else { return };
    let mut finished = false;
    while let Ok(event) = player.events().try_recv() {
        match event {
            // Answered the moment it is asked, so the resolution reflects the
            // pool as it stands right now. Nothing is announced ahead of time
            // and nothing can go stale between announcing and playing.
            crate::audio::PlayerEvent::NeedNext => {
                let next = splice_next(ui, ctx);
                ui.audit.line(
                    "next",
                    &match next.as_ref() {
                        Some(s) => format!("splicing {}", s.path.display()),
                        None => "end of pool, letting playback stop".into(),
                    },
                );
                player.set_next(next);
            }
            crate::audio::PlayerEvent::Finished => {
                ui.audit.line("finished", "track played to its end");
                // A track announced but never played means the player could
                // not open it. Adopt it so `advance` resolves past it rather
                // than handing back the same broken file.
                if let Some(id) = ui.pending_next.take() {
                    ui.playback.current = Some(id);
                }
                finished = true;
            }
            crate::audio::PlayerEvent::Error(e) => {
                ui.audit.line("error", &e);
                ui.notify(format!("error: {e}"));
            }
            crate::audio::PlayerEvent::DeviceLost(e) => {
                ui.audit.line("device", &format!("lost: {e}"));
                ui.notify(format!("device lost: {e}"));
            }
            // Kept to be offered again — #388, `splice_next`.
            crate::audio::PlayerEvent::Unspliced => {
                ui.audit.line(
                    "next",
                    "the splice was dropped by a seek; offering it again",
                );
                ui.withdrawn = ui.pending_next.take();
            }
            crate::audio::PlayerEvent::Recorder(news) => {
                let said = news.said();
                ui.audit.line("record", &said);
                ui.notify(said);
            }
            // **A deck's loader** — #416. Said as a line; nothing on screen shows a deck yet.
            crate::audio::PlayerEvent::Deck { deck, news } => {
                let said = match news {
                    crate::audio::deck::DeckNews::Loaded { path, .. } => {
                        format!("deck {} loaded {}", deck.label(), path.display())
                    }
                    crate::audio::deck::DeckNews::Failed { path, why } => {
                        format!(
                            "deck {} could not load {}: {why}",
                            deck.label(),
                            path.display()
                        )
                    }
                };
                ui.audit.line("deck", &said);
                ui.notify(said);
            }
            crate::audio::PlayerEvent::DeviceChanged => {
                ui.audit.line("device", "output rerouted by the OS");
                ui.notify("audio output changed");
            }
            // **Said with the device's name**, because "paused" alone reads as a key
            // you did not press — #318.
            crate::audio::PlayerEvent::DeviceGone { left, paused } => {
                say_device_gone(ui, &left, paused);
            }
            crate::audio::PlayerEvent::Loaded {
                path,
                duration,
                source_rate,
                channels,
                resampling,
                gain,
            } => {
                ui.audit.line(
                    "loaded",
                    &format!(
                        "{} — {source_rate} Hz, {channels} ch, {}{}, gain {}",
                        path.display(),
                        duration
                            .map(|d| format!("{:.1}s", d.as_secs_f64()))
                            .unwrap_or_else(|| "unknown length".into()),
                        if resampling { ", resampling" } else { "" },
                        db_label(gain),
                    ),
                );
                // A `Loaded` arrives when a track becomes audible, so this is
                // the moment a gapless splice actually takes effect.
                if let Some(id) = ui.pending_next.take() {
                    ui.playback.current = Some(id);
                    ui.status.clear();
                }
                ui.counted_current = false;
                // A track boundary is the cheapest honest save point: the
                // queue and current track have just changed, and writing on
                // quit alone would lose the whole session to a crash — which
                // is exactly the session worth having.
                //
                // The first `Loaded` after a restore is the exception: it is
                // this program's own doing and arrives before the seek has
                // landed. Skip it once, then resume saving normally.
                if ui.resuming {
                    ui.resuming = false;
                } else {
                    save_session(ui, ctx);
                }
            }
        }
    }
    if finished {
        advance(ui, ctx, true);
    }
}

/// Resolve and start the next (or previous) track.
///
/// The queue pop lives here rather than in `next()`, which stays pure — see
/// DESIGN §5 and the note on [`Source::Queue`].
fn advance(ui: &mut Ui, ctx: &Context<'_>, forward: bool) {
    // **The engine picks when the engine owns the queue** — #233. It holds the
    // queue, the pool and the modes; resolving here would pop a queue nobody plays
    // from and load a track the engine did not choose. What it picked arrives on
    // `playback`, and `follow_the_engine` adopts it.
    if let Some(player) = ctx.player
        && player.skip(forward)
    {
        return;
    }
    advance_here(ui, ctx, forward);
}

/// **One press of `prev`: from the top past a few seconds, else the track before** — #391.
///
/// An attached engine decides for itself, against its own playhead (`audio::backed`), so
/// this sends the press and stops. Only a player in this process is decided here.
///
/// **The position is capped by the time since the last restart**, as the engine's is: `3z`
/// is three presses inside one frame, before the first seek has landed, and the stale
/// position would restart three times. Never cleared, because it does not need to be — a
/// track loaded since has played for no longer than the restart is old.
fn back(ui: &mut Ui, ctx: &Context<'_>) {
    let Some(player) = ctx.player else {
        advance_here(ui, ctx, false);
        return;
    };
    if player.skip(false) {
        return;
    }
    let loaded = ui.playback.current.is_some() && player.state() != crate::audio::State::Stopped;
    let heard = match ui.prev_restarted {
        Some(at) => player.position().min(at.elapsed()),
        None => player.position(),
    };
    match crate::audio::backed(loaded, heard, ui.prev_restarts_after) {
        crate::audio::Backing::Restart => {
            player.seek(crate::audio::SeekTo::Absolute(Duration::ZERO));
            ui.prev_restarted = Some(Instant::now());
        }
        crate::audio::Backing::Previous => advance_here(ui, ctx, false),
    }
}

/// Step through the pool here, because no engine owns it.
fn advance_here(ui: &mut Ui, ctx: &Context<'_>, forward: bool) {
    // **Step past what cannot be played** — #155. The library holds rows for
    // tracks it has no file of, so a pool laid over an album is now allowed to
    // contain gaps; stopping dead at one is exactly the "a view that silently
    // queues an unplayable row" cost that issue names. A record you are three
    // tracks short of should play the fifteen you have.
    //
    // **Bounded by the pool**, so a library where nothing is held ends rather
    // than spins. The bound counts every row once and the queue besides,
    // which is the most a lap can visit.
    let bound = ui.library.len() + ui.queue.len() + 1;
    for skipped in 0..bound {
        let decision = if forward {
            next::next_with_source(next_input(ui))
        } else {
            next::prev(next_input(ui)).map(|id| (id, Source::Pool))
        };

        let Some((id, source)) = decision else {
            ui.notify("end of pool");
            ui.playback.current = None;
            return;
        };

        match source {
            Source::Queue => {
                ui.queue.pop_front();
            }
            // A shuffled lap that wrapped would otherwise replay in the same
            // order; reseed so the next pass differs.
            Source::Wrapped if ui.playback.shuffle => ui.playback.reshuffle(),
            _ => {}
        }
        if source_for(ui, ctx, id).is_some() {
            play(ui, ctx, id);
            if skipped > 0 {
                // Said out loud, because silently jumping three tracks looks
                // like the player losing its place.
                ui.notify(format!("skipped {skipped} not held"));
            }
            return;
        }
        // `current` moves so the next lap asks from where this one stopped;
        // without it `next` returns the same unheld row forever.
        ui.playback.current = Some(id);
    }
    ui.notify("nothing in the pool is held");
    ui.playback.current = None;
}

/// Resolve what follows the current track and hand back its path.
///
/// This is [`advance`] minus the load: the pool side effects happen here, so
/// the queue is popped and a wrapped shuffle reseeded exactly once, at the
/// point the decision is made. `playback.current` deliberately stays put —
/// the track it names is still the one being heard.
/// **What to splice on when the decoder asks** — the next track, or the splice it let go.
///
/// **A splice the decoder dropped is offered again** — #388. A seek in the last second sent
/// the decoder back to the track being heard, and `Unspliced` said so; resolving afresh would
/// skip a queued one, which `announce_next` has already popped.
fn splice_next(ui: &mut Ui, ctx: &Context<'_>) -> Option<crate::audio::TrackSource> {
    match ui.withdrawn.take() {
        Some(id) => {
            ui.pending_next = Some(id);
            source_for(ui, ctx, id).map(|(source, _)| source)
        }
        None => announce_next(ui, ctx),
    }
}

fn announce_next(ui: &mut Ui, ctx: &Context<'_>) -> Option<crate::audio::TrackSource> {
    let (id, source) = next::next_with_source(next_input(ui))?;
    match source {
        Source::Queue => {
            ui.queue.pop_front();
        }
        Source::Wrapped if ui.playback.shuffle => ui.playback.reshuffle(),
        _ => {}
    }
    // The encoding is not remembered here: this is the *next* track being
    // spliced on, and which copy is playing is only true once it is playing.
    // `Loaded` sets it, from the same choice made again.
    //
    // **A row nothing holds splices nothing**, and that is right rather than a
    // gap: the side effects above have already consumed it, so `advance` picks
    // up from after it when the current track ends. What is lost is the
    // gapless join across a track you do not own, which there was never going
    // to be a way to make seamless.
    let (source, _) = source_for(ui, ctx, id)?;
    ui.pending_next = Some(id);
    Some(source)
}

/// Write the session, if one is being kept. Failures are logged, never shown:
/// a full disk should not interrupt playback, and the atomic write means the
/// previous session survives anyway.
pub fn save_session(ui: &mut Ui, ctx: &Context<'_>) {
    if ui.resuming {
        return;
    }
    let Some(path) = ui.session_path.clone() else {
        return;
    };
    let snapshot = capture_session(ui, ctx);
    if let Err(e) = crate::session::save(&path, &snapshot) {
        ui.audit.line("session", &format!("could not save: {e}"));
    }
}

/// Capture where we are, for [`crate::session`].
///
/// Paths rather than `CopyId`s — see the note on `Session::queue`.
pub fn capture_session(ui: &Ui, ctx: &Context<'_>) -> crate::session::Session {
    // **Identities, not paths** (#112). A recording id survives a rename, a
    // move, and being carried to another machine; a path survives none of
    // those, and it was only ever here because a `CopyId` is an arena index
    // that does not outlive its cache.
    crate::session::Session {
        version: 0, // stamped by `save`
        open_playlist: ui.open.as_ref().map(|o| o.name().to_string()),
        view: Some(ui.view() as u8),
        // The copy too, so resuming reopens the file that was open rather
        // than whichever the canonical rule would pick now.
        current: ui
            .playback
            .current
            .and_then(|id| recording_of(ctx, id))
            .map(|recording| crate::session::Playing {
                recording,
                copy: ui.playback.playing,
            }),
        position_secs: ctx
            .player
            .map(|p| p.position().as_secs_f64())
            .unwrap_or(0.0),
        modes: crate::session::Modes {
            shuffle: ui.playback.shuffle,
            repeat: ui.playback.repeat,
            repeat_current: ui.playback.repeat_current,
            continue_playing: ui.continue_playing,
            scope: ui.playback.scope.label().into(),
            replaygain: ui.replaygain.label().into(),
            active: match ui.playback.active {
                next::ActiveSource::Playlist => "playlist".into(),
                next::ActiveSource::Library => "library".into(),
            },
            rng_state: ui.playback.rng_state,
        },
    }
}

/// Restore a saved session, leaving playback **paused**.
///
/// `fixed` names the settings the config spoke about; those are left alone.
/// The rule is "if you wrote it in `config.toml` you meant it, and anything it
/// does not mention remembers what you last did" — so editing the config takes
/// effect immediately rather than being shadowed by a stale session file.
///
/// Nothing here is an error worth interrupting a launch for: a track that has
/// moved or gone is skipped, and an unparseable mode falls back to the default.
pub fn restore_session(
    ui: &mut Ui,
    ctx: &Context<'_>,
    saved: &crate::session::Session,
    fixed: &std::collections::HashSet<SettingKey>,
) {
    use crate::cmd::ReplayGainMode;
    use next::{ActiveSource, Scope};

    let m = &saved.modes;
    if !fixed.contains(&SettingKey::Shuffle) {
        ui.playback.shuffle = m.shuffle;
    }
    if !fixed.contains(&SettingKey::Repeat) {
        ui.playback.repeat = m.repeat;
    }
    if !fixed.contains(&SettingKey::RepeatCurrent) {
        ui.playback.repeat_current = m.repeat_current;
    }
    if !fixed.contains(&SettingKey::Continue) {
        ui.continue_playing = m.continue_playing;
    }
    if !fixed.contains(&SettingKey::Scope)
        && let Some(mode) = Scope::parse(&m.scope)
    {
        ui.playback.scope = mode;
    }
    if !fixed.contains(&SettingKey::ReplayGain)
        && let Some(mode) = ReplayGainMode::parse(&m.replaygain)
    {
        ui.replaygain = mode;
    }
    ui.playback.active = match m.active.as_str() {
        "playlist" => ActiveSource::Playlist,
        _ => ActiveSource::Library,
    };
    // **Not restored: a launch is a new shuffle** — #320. The seed *is* the order, so
    // restoring it replayed the same sequence every time the player opened, and what a
    // person opening it with shuffle on asked for is a new one. `m.rng_state` is still
    // written, so an older build reading this file loses nothing.
    ui.playback.rng_state = gmuse_programme::fresh_seed();

    // Which file holds each recording, this time. An identity outlives a
    // path, but a *handle* does not outlive the cache that issued it, so the
    // pairing has to be made again on every launch — which is the whole reason
    // the session cannot store handles and no longer stores paths either.
    // **What was playing, and not the queue** — #321. A queue is for now; a saved
    // playlist is what lasts, and `:queue save` is how one becomes the other.
    let want: Vec<_> = saved.current.iter().map(|p| p.recording).collect();
    let here = holdings_here(ctx, &want);

    // The playlist comes back by *name*: its contents live in a file, and a
    // copy in the session could only be a stale one.
    refresh_playlist_rows(ui);
    if let Some(name) = &saved.open_playlist {
        open_playlist(ui, ctx, &name.clone());
    }

    // **After** the playlist, because opening one switches to view 3 — which
    // is exactly why every launch used to land there.
    if let Some(view) = saved
        .view
        .and_then(crate::cmd::ViewId::from_number)
        .map(View::from_id)
    {
        switch_view(ui, view);
        // Landing somewhere with no history of having been anywhere else.
        ui.windows.focused_mut().previous = view;
    }

    // **A view attached to a running engine restores nothing about playback** —
    // #219. The saved position is where *some earlier launch* left off, and
    // acting on it means loading over whatever is playing now and pausing it.
    // That is precisely the property the milestone is for, so the check is the
    // transport's own (`outlives_this_view`) rather than a flag passed down.
    //
    // What is playing arrives on the `playback` topic instead, and
    // `follow_the_engine` adopts it. Everything above this line — the view, the
    // open playlist, the settings — is this view's own state and still restores.
    if ctx.player.is_some_and(|p| p.outlives_this_view()) {
        follow_the_engine(ui, ctx);
        return;
    }

    if let Some(playing) = saved.current.as_ref()
        && let Some(&id) = here.get(&playing.recording)
    {
        ui.playback.current = Some(id);
        // Held until the resumed track's `Loaded` has been seen, so that the
        // save it triggers does not record a position of 0.
        ui.resuming = true;
        if let Some(player) = ctx.player {
            // Load, seek, then pause: resuming playback unbidden on launch
            // would be obnoxious. The commands queue in order, so the decoder
            // opens the file, moves to where you were, and stops there.
            if let Some((source, encoding)) = source_for(ui, ctx, id) {
                ui.playback.playing = encoding;
                let _ = player.load(crate::ui::transport::Loading {
                    recording: recording_of(ctx, id),
                    view: playing_within(ui),
                    playlist: playing_from(ui, ctx),
                    source,
                });
            }
            if saved.position_secs > 0.0 {
                player.seek(crate::audio::SeekTo::Absolute(
                    std::time::Duration::from_secs_f64(saved.position_secs),
                ));
            }
            player.pause();
        }
    } else if saved.current.is_some() {
        ui.notify("the track you left on is gone");
    }
}

/// A gain as decibels, for the log. Silence has no decibel value.
fn db_label(gain: f32) -> String {
    if gain <= 0.0 {
        return "silent".into();
    }
    format!("{:+.1} dB", 20.0 * gain.log10())
}

/// What to play, and at what gain — the ReplayGain tags turned into a number.
///
/// Untagged files come back at unity, so this is inert until something has
/// been tagged. Analysis is deliberately somebody else's job: §1 puts tag
/// *editing* out of scope, and `rsgain` already does it well.
/// What to open, and which copy it turned out to be — issue #85.
///
/// **The library chooses the copy; the player is handed a locator at the
/// moment of opening and never keeps one.** `Librarian::open` picks per
/// device, honours a pin, and refuses what this machine cannot reach — none of
/// which a path off a `Track` can do, because a path is one copy on one
/// machine and cannot say there is another.
///
/// The returned encoding is what a play will name, so "which of these four
/// copies did I actually listen to" is answered with data rather than by
/// assuming the canonical one.
///
/// **The gain still comes from the file**, and that is a gap rather than a
/// choice: ReplayGain lives in tags and no fact carries it, so the librarian
/// has nothing to answer with. `Encoding::gain` is the *measured* loudness an
/// analyser found, which is a different number for a different purpose.
fn source_for(
    ui: &Ui,
    ctx: &Context<'_>,
    id: CopyId,
) -> Option<(crate::audio::TrackSource, Option<Id<Encoding>>)> {
    let files: &dyn Listing = ctx.library;

    // The library first: it picks per device, honours a pin, and refuses what
    // this machine cannot reach. A file it cannot place still plays — the same
    // discipline the tree follows, because a library is used while it is being
    // catalogued.
    let chosen = recording_of(ctx, id)
        .and_then(|r| ctx.library.chosen(r, &[ui.desk.device()], &[]))
        .map(|(locator, id, levels)| (locator, Some(id), levels));
    // **How loud comes from the library too** (#109). It is per *copy* — two
    // rips of one recording are mastered differently and carry different
    // values — so it has to come from the copy that was chosen, not from
    // whichever file happens to be in front of us.
    let gain = replay_gain(
        ui,
        chosen
            .as_ref()
            .map(|(_, _, levels)| crate::model::rows::Loudness {
                track_db: levels.track_db(),
                track_peak: levels.track_peak(),
                album_db: levels.album_db(),
                album_peak: levels.album_peak(),
            })
            .or_else(|| files.playable(id).and_then(|p| p.gain)),
    );
    let chosen = chosen.map(|(locator, encoding, _)| (locator, encoding));
    let (locator, encoding) = match chosen {
        Some(both) => both,
        None => (files.playable(id)?.locator.to_string(), None),
    };

    Some((
        crate::audio::TrackSource {
            path: PathBuf::from(locator),
            gain,
            // Under a tempo target, this track's own speed (#407); the engine does the same.
            speed: ui
                .tempo
                .map(|t| crate::audio::speed_for(t, tempo_of(ctx, id))),
        },
        encoding,
    ))
}

/// A row's tempo, as the library answers it — #407.
fn tempo_of(ctx: &Context<'_>, id: CopyId) -> Option<f64> {
    let files: &dyn Listing = ctx.library;
    files
        .listed(id)
        .and_then(|slip| slip.bpm)
        .map(|b| f64::from(b.hundredths()) / 100.0)
}

/// Which file holds each of these recordings on this device.
///
/// **Asked for what is wanted, not for everything** — #261. This used to invert the whole
/// library and look up a hundred times, on the reasoning that it is a walk of the store either
/// way. True in this process; over a socket the walk was one round trip per row, and the
/// hundred lookups cost **706–956 ms** of asking about 7,273 rows nobody named. The seam
/// batches now, so a caller hands over the recordings it is holding and the library answers
/// those.
fn holdings_here(
    ctx: &Context<'_>,
    recordings: &[Id<Recording>],
) -> std::collections::HashMap<Id<Recording>, CopyId> {
    let rows: &dyn Listing = ctx.library;
    rows.copies_of(recordings)
}

/// Which recording a file holds, **as the model has it**.
///
/// There used to be a second answer — the scanner's, minted from the tags,
/// which knows nothing of a relink and after identifying 377 files returns the
/// id they used to have. There is one now (#86), and this is a name for it.
fn recording_of(ctx: &Context<'_>, id: CopyId) -> Option<Id<Recording>> {
    let rows: &dyn Listing = ctx.library;
    rows.recording_of(id)
}

/// **What the library has heard about a row, for a template to show** — #327.
///
/// Keyed by the recording, as a rating is, so every copy of a song shows the same stars.
pub fn about_row(
    heard: &crate::projection::heard::Heard,
    rows: &dyn Listing,
    id: CopyId,
) -> crate::query::format::About {
    crate::query::format::About {
        rating: rows
            .recording_of(id)
            .and_then(|r| heard.ratings.get(&r).copied()),
    }
}

fn replay_gain(ui: &Ui, loudness: Option<crate::model::rows::Loudness>) -> f32 {
    use crate::cmd::ReplayGainMode as Mode;

    let Some(rg) = loudness else {
        return 1.0;
    };
    let mode = match ui.replaygain {
        Mode::Off => return 1.0,
        // Shuffle jumps between masters, so each track's own level is what
        // matters. Playing in order, the album's internal balance is the
        // thing worth preserving — turning it into a per-track correction
        // would flatten exactly what the mastering engineer intended.
        Mode::Auto if ui.playback.shuffle => Mode::Track,
        Mode::Auto => Mode::Album,
        m => m,
    };
    let (db, peak) = match mode {
        Mode::Album => (rg.album_db.or(rg.track_db), rg.album_peak.or(rg.track_peak)),
        _ => (rg.track_db.or(rg.album_db), rg.track_peak.or(rg.album_peak)),
    };
    let Some(db) = db else { return 1.0 };
    let gain = 10f32.powf(db / 20.0);

    // Never push a known peak past full scale. A positive gain on a quiet
    // master is exactly where this bites, and clipping is worse than being a
    // decibel under the target.
    match peak {
        Some(p) if p > 0.0 => gain.min(1.0 / p),
        _ => gain,
    }
}

fn next_input(ui: &Ui) -> next::NextInput<'_> {
    next::NextInput {
        queue: &ui.queue,
        active: ui.playback.active,
        library: &ui.library,
        playlist: &ui.playlist,
        current: ui.playback.current,
        scope: ui.playback.scope,
        shuffle: ui.playback.shuffle,
        repeat: ui.playback.repeat,
        repeat_current: ui.playback.repeat_current,
        rng_state: ui.playback.rng_state,
    }
}

fn play(ui: &mut Ui, ctx: &Context<'_>, id: CopyId) {
    // The locator is produced here and used immediately. Nothing above this
    // line holds one, which is what stops anything being keyed by a path.
    let Some((source, encoding)) = source_for(ui, ctx, id) else {
        // **Playability is checked here, and it says so** — #155. The library
        // now holds rows for tracks it has no file of, so pressing enter on
        // one is an ordinary thing to do and returning in silence would read
        // as the player being broken. It is not: the record has this track and
        // you do not.
        ui.status = match ctx.library.listed(id) {
            Some(listed) => format!("no copy of \"{}\" is held", listed.title),
            None => "no copy of that is held".to_string(),
        };
        return;
    };
    // **Asked before anything is marked as playing** — #219. An attached view
    // can only name a recording, so a store file the library has no row for is
    // refused there; setting `current` first would draw it as playing while
    // nothing played.
    if let Some(player) = ctx.player {
        let accepted = player.load(crate::ui::transport::Loading {
            recording: recording_of(ctx, id),
            view: playing_within(ui),
            playlist: playing_from(ui, ctx),
            source,
        });
        if accepted == crate::ui::transport::Accepted::NotNamed {
            ui.status = "that file is not in the library yet, so an attached \
                         view cannot ask for it — `:import`"
                .to_string();
            return;
        }
    }
    ui.playback.current = Some(id);
    ui.playback.playing = encoding;
    ui.status.clear();
    // An explicit play discards whatever was queued up to be spliced on; the
    // player drops it too, on `Load`.
    ui.pending_next = None;
}

/// **The view a play is made from**, in the terms the engine resolves — the same string
/// `query.tree` is sent, so the programme that follows is built from what is on screen.
/// Empty composition means the whole library, which is `None` rather than `""`.
fn playing_within(ui: &Ui) -> Option<String> {
    (!ui.composed.is_empty()).then(|| ui.composed.label())
}

/// **The playlist a play is made from**, as recordings in its order — #329.
///
/// `ActiveSource::Playlist` was only ever read by `next.rs`, which an attached view does
/// not use: the engine builds the programme, and all it was told was the library view. So
/// the picked track played and a shuffle of the whole library followed it.
fn playing_from(ui: &Ui, ctx: &Context<'_>) -> Option<Vec<Id<Recording>>> {
    if ui.playback.active != ActiveSource::Playlist {
        return None;
    }
    Some(
        ui.playlist
            .entries()
            .iter()
            .filter_map(|&row| recording_of(ctx, row))
            .collect(),
    )
}

/// Whether a popup is up **and has something hidden to scroll to**.
///
/// The narrower question on purpose: it makes the key exception exactly as
/// wide as the affordance. A popup that fits shows no `^d ^u scroll` footer
/// and does not take the key either, so `^d` still means half a page there —
/// and there is never a press that looks like it should scroll and does not.
///
/// Not the completion menu: that has its own keys and its own scrolling
/// question (#43), where `^d` would have to argue with the `:` line.
fn popup_is_scrollable(ui: &Ui) -> bool {
    let (visible, total) = ui.help_view.get();
    ui.prompt.is_none() && total > visible
}

/// `^d`/`^u` inside a popup — half of what it is showing, clamped at both
/// ends, exactly as which-key's own scroll does (`win.lua:104`).
///
/// Returns whether the key was one of them, so the caller knows to stop.
fn scroll_popup(ui: &mut Ui, key: KeyEvent) -> bool {
    if !key.modifiers.contains(KeyModifiers::CONTROL) {
        return false;
    }
    let (visible, total) = ui.help_view.get();
    let half = (visible / 2).max(1);
    let furthest = total.saturating_sub(visible);
    match key.code {
        KeyCode::Char('d') => ui.help_scroll = (ui.help_scroll + half).min(furthest),
        KeyCode::Char('u') => ui.help_scroll = ui.help_scroll.saturating_sub(half),
        _ => return false,
    }
    true
}

/// Route a key.
///
/// A prompt swallows everything while it is open. Otherwise the key is
/// normalised, looked up in the bindings (context first, then `Common`), and
/// the resulting [`Command`] is handed to [`execute`] — which is the only
/// place UI state is mutated, per §6.
/// One door for every key: dispatch it, then let the focus catch up (#276).
///
/// **A wrapper rather than a second call in `run`**, because the tests press
/// keys through here and a tracking step they did not take would be a rule that
/// held only in production.
fn handle_key(key: KeyEvent, ui: &mut Ui, ctx: &Context<'_>) {
    dispatch_key(key, ui, ctx);
    track_focus(ui, ctx);
}

/// **The focus follows the cursor** — #276, `view-model.md` §3 and §10.
///
/// Resolved after a key rather than on every frame, and **only when a window is
/// actually showing the panel**: working out what a row is about reads the
/// library, and paying that for a `j` nobody is watching is exactly the cost §3
/// weighed. With no panel on screen this is two comparisons.
///
/// A projection cursor moving is a **new question**, so it replaces the path
/// rather than pushing onto it. That is what `K` has always meant — "a fresh
/// look-up starts a fresh path" — and moving the cursor is the same act without
/// the keystroke.
///
/// **Only when the keys are in a projection.** Moving inside the panel is
/// navigating it, and `info_sel` is not a cursor this should read; a prompt or
/// picker is taking the keys, so the cursor underneath has not moved at all.
fn track_focus(ui: &mut Ui, ctx: &Context<'_>) {
    use crate::model::about::Found;

    if ui.view() == View::Info
        || ui.prompt.is_some()
        || ui.picker.is_some()
        || !ui.windows.all().iter().any(|w| w.view == View::Info)
    {
        return;
    }
    // **Nothing moved, nothing to re-ask** — #285. The row under the cursor is
    // what this resolves, so the answer cannot have changed unless the cursor
    // did. A refold can, which is why `refresh_library` drops this with the
    // `About` cache it sits beside.
    let here = (ui.view(), current_cursor(ui));
    if ui.focus_at.get() == Some(here) {
        return;
    }
    ui.focus_at.set(Some(here));

    // Anything the cursor is not unambiguously *about* leaves the panel where it
    // is: a row that resolves to several candidates is a question for the picker
    // (#130), and answering it by guessing would be the panel choosing.
    let Ok((Found::One(focus), _, _)) = under_cursor(ui, ctx) else {
        return;
    };
    if ui.focus.last() != Some(&focus) {
        ui.focus = vec![focus];
        ui.info_sel = 0;
    }
}

fn dispatch_key(key: KeyEvent, ui: &mut Ui, ctx: &Context<'_>) {
    // `^d`/`^u` belong to the popup while one is up, and act *on* it rather
    // than through it — which is why they are the exception to the
    // any-key-dismisses rule below rather than a hole in it. which-key does
    // the same, and gets away without the exception only because its popup is
    // not sharing a keymap with anything.
    //
    // Nothing is shadowed by this: a chord cannot continue with `^d` (no
    // binding starts with a prefix and then a control key), so the alternative
    // was not "half a page" but "the chord is abandoned".
    if popup_is_scrollable(ui) && scroll_popup(ui, key) {
        return;
    }

    // Any key closes the help, and is swallowed doing it. Acting on the same
    // press would mean reading the popup and pressing something is different
    // from reading it and pressing nothing.
    if ui.help.is_some() {
        ui.help = None;
        ui.help_scroll = 0;
        return;
    }
    // The picker owns the keyboard while it is up: it is a mode with its own
    // grammar (bare text means something here that §7 refuses on the `:` line),
    // so nothing falls through to a binding.
    if ui.picker.is_some() {
        handle_picker_key(key, ui, ctx);
        return;
    }
    if ui.prompt.is_some() {
        handle_prompt_key(key, ui, ctx);
        return;
    }
    // **A value being typed owns the keyboard too** (#466), as the prompt does: digits go
    // into the field, and nothing falls through to a binding until it is ended.
    if ui.typing.is_some() {
        typing_key(key, ui, ctx);
        return;
    }
    // **The letter a mark waits for** (#467): any other key ends the wait and is swallowed,
    // as vim's `m` does.
    if let Some(waiting) = ui.awaiting.take() {
        if let KeyCode::Char(c) = key.code {
            execute(
                ui,
                ctx,
                match waiting {
                    Awaiting::Mark => Command::MarkHere(Some(c)),
                    Awaiting::Recall => Command::RecallHere(Some(c)),
                },
            );
        }
        return;
    }

    // Opening a prompt is a UI mode, not a command: there is nothing for it to
    // do until a line has been typed.
    //
    // **Unless a chord is part-typed.** `<leader> ?` cannot work if `?` always
    // means reverse search, and the whole point of a leader is that the second
    // key keeps its own meaning when pressed alone.
    // `/` and `?` are navigation, so they belong to normal mode — in transport
    // mode there is no list you are looking through, and `?` is the mode's own
    // "what works in here". `:` stays available from both: it is the way to
    // everything, and a mode should not be able to trap you away from it.
    let opens_prompt = ui.pending.is_empty()
        && (ui.mode == crate::cmd::Mode::Normal || key.code == KeyCode::Char(':'));
    match if opens_prompt {
        key.code
    } else {
        KeyCode::Null
    } {
        KeyCode::Char(':') => {
            ui.prompt = Some(Prompt {
                kind: PromptKind::Command,
                buffer: String::new(),
                menu: None,
                selected: 0,
            });
            return;
        }
        KeyCode::Char('/') => {
            ui.search_origin = Some(current_cursor(ui));
            ui.search_folds = Some(ui.tree.folds());
            ui.prompt = Some(Prompt {
                kind: PromptKind::Search(SearchDir::Forward),
                buffer: String::new(),
                menu: None,
                selected: 0,
            });
            return;
        }
        KeyCode::Char('?') => {
            ui.search_origin = Some(current_cursor(ui));
            ui.search_folds = Some(ui.tree.folds());
            ui.prompt = Some(Prompt {
                kind: PromptKind::Search(SearchDir::Backward),
                buffer: String::new(),
                menu: None,
                selected: 0,
            });
            return;
        }
        _ => {}
    }

    let key = Key::from_event(key);

    // A digit starts or extends a count, but only while no chord is part-typed
    // and only from 1-9 — `0` continues a count and is a motion of its own in
    // vim, so it may never start one.
    if ui.pending.is_empty()
        && let KeyCode::Char(c) = key.code
        && !key.ctrl
        && !key.alt
        && c.is_ascii_digit()
        && (c != '0' || ui.count.is_some())
    {
        let digit = c.to_digit(10).unwrap() as usize;
        ui.count = Some(
            ui.count
                .unwrap_or(0)
                .saturating_mul(10)
                .saturating_add(digit),
        );
        return;
    }

    // Set when a chord *begins*, and deliberately never cleared: it is only
    // ever read while `pending` is non-empty, and every chord that starts
    // overwrites it here. Clearing it at each of the two sites that empty
    // `pending` would be a second copy of the same truth to keep in step.
    if ui.pending.is_empty() {
        ui.pending_since = Some(Instant::now());
    }
    // Going deeper shows a different list, so it opens at its top. The delay
    // above deliberately does *not* restart; only the content did.
    ui.help_scroll = 0;
    ui.pending.push(key);
    match bind::resolve(&ui.bindings, ui.context(), &ui.pending) {
        bind::Resolved::Exact(cmds) => {
            let cmds = cmds.to_vec();
            let count = ui.count.take();
            ui.pending.clear();
            // **The count goes to the first, not to each** — #266. `3o` with
            // `o = ["add-queue", "next"]` means three of what `o` does, and
            // handing 3 to every command in the list would queue three and skip
            // three. The first is the one the count was typed for; the rest are
            // what follows it.
            let mut count = count;
            for cmd in cmds {
                execute_counted(ui, ctx, cmd, count.take());
            }
        }
        // Wait for the rest of the chord. The status line renders the pending
        // keys straight from this state — see `Ui::pending_label` — rather than
        // being written into, so there is nothing left to clear afterwards.
        bind::Resolved::Prefix => {}
        bind::Resolved::None => {
            ui.pending.clear();
            ui.count = None;
        }
    }
}

/// Recompute an open menu from the line.
///
/// The candidate list is a **view of the buffer**, so it is derived afresh on
/// every keystroke rather than whittled down. That is what makes Backspace
/// restore candidates for nothing: a shorter buffer simply matches more, and
/// there is no undo to implement. Filtering a stored list instead would need
/// both the original set and the prefix the menu opened on.
///
/// Deliberately does **not** extend the line. `Tab` is the only key that edits
/// what you typed.
fn refilter(ui: &mut Ui) {
    if ui.prompt.as_ref().is_none_or(|p| p.menu.is_none()) {
        return;
    }
    let buffer = ui.prompt.as_ref().expect("checked above").buffer.clone();
    let world = ui.completion_world();
    let matches = crate::cmd::complete::matches(&buffer, &world);
    if let Some(prompt) = ui.prompt.as_mut() {
        // The candidate under the cursor has usually gone; starting again at
        // the top is less surprising than landing somewhere arbitrary.
        prompt.selected = 0;
        prompt.menu = Some(matches);
    }
}

/// Open the picker over one source, and fill it.
/// **The field under the cursor**, or `None` said — #423, #424. A match over two views
/// rather than a `Page` trait: the trait would be this match moved, and a third view with
/// fields is when the dispatch it saves would be worth a type.
fn field_here(ui: &mut Ui) -> Option<crate::cmd::param::Knob> {
    let here = match ui.view() {
        View::Settings => settings::knob_at(ui.settings_sel),
        View::Mixer => mixer::knob_at(ui.live, ui.mixer_sel),
        _ => None,
    };
    if here.is_none() {
        ui.notify("no field here — the mixer is view 4, the settings view 5");
    }
    here
}

/// **The line, opened on a knob's value** — `enter` on a field, and `:set` on a number.
/// **Type a value into the field under the cursor, in place** — #466, vimtracker's Insert
/// on a field, and what `i` and `enter` do there. A number is typed where it is drawn; a
/// switch or a list has nothing to type, so it is picked.
fn type_in_place(ui: &mut Ui, ctx: &Context<'_>, knob: crate::cmd::param::Knob) {
    if !matches!(knob.param().kind, crate::cmd::param::Kind::Number(_)) {
        open_picker(ui, ctx, crate::ui::picker::Source::Values(knob));
        return;
    }
    ui.typing = Some((knob, String::new()));
}

/// **Open the `:` line on a setting**, with what it is now — #422, for `:set key` with no
/// value, where there is no field on screen to type into.
fn type_value(ui: &mut Ui, ctx: &Context<'_>, knob: crate::cmd::param::Knob) {
    let now = reading::now(ui, ctx, knob)
        .map(|r| crate::cmd::param::written_reading(&r))
        .unwrap_or_default();
    let buffer = match knob {
        crate::cmd::param::Knob::Setting(key) => format!("set {}={now}", key.name()),
        other => format!("{} {now}", other.param().name),
    };
    ui.prompt = Some(Prompt {
        kind: PromptKind::Command,
        buffer,
        menu: None,
        selected: 0,
    });
}

/// **What a pressed `m` or `'` is waiting for a letter to do** — #467.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Awaiting {
    Mark,
    Recall,
}

/// **A key while typing into a field** — #466. Digits, a sign and a point are the value;
/// Backspace takes the last back; Enter runs the field's own command for what was typed,
/// as the `:` line would; Escape leaves the value as it was. Anything else is ignored, so a
/// stray letter cannot become a binding half-way through a number.
fn typing_key(key: KeyEvent, ui: &mut Ui, ctx: &Context<'_>) {
    let Some((knob, text)) = ui.typing.as_mut() else {
        return;
    };
    let knob = *knob;
    match key.code {
        KeyCode::Esc => ui.typing = None,
        KeyCode::Backspace => {
            text.pop();
        }
        KeyCode::Char(c) if c.is_ascii_digit() || matches!(c, '.' | '-' | '+') => {
            if text.len() < 12 {
                text.push(c);
            }
        }
        KeyCode::Enter => {
            let typed = std::mem::take(text);
            ui.typing = None;
            if typed.is_empty() {
                return;
            }
            match knob.typed(&typed) {
                Ok(cmd) => execute(ui, ctx, cmd),
                Err(e) => ui.notify(format!("{}: {e}", knob.param().name)),
            }
        }
        _ => {}
    }
}

fn open_picker(ui: &mut Ui, ctx: &Context<'_>, source: crate::ui::picker::Source) {
    // **A number has no list to pick from, so it is typed** — #422. The line opens with
    // the setting and what it is now, as vim's `:set scrolloff=` completes to the value. (On
    // a field under the cursor `K` types in place instead, #466: see `Command::Choose`.)
    if let crate::ui::picker::Source::Values(knob) = source
        && knob.choices().is_empty()
    {
        type_value(ui, ctx, knob);
        return;
    }
    // **Nothing to mix with is said, not shown as an empty list** — #488: an empty picker
    // cannot tell "no deck is playing" from "nothing in your library fits".
    if source == crate::ui::picker::Source::Mixes {
        match sources::mixing_with(ctx) {
            Err(why) => {
                ui.notify(why);
                return;
            }
            Ok((pair, heard, _)) => ui.notify(format!(
                "with deck {}: {} {} at {:.1} — enter loads onto deck {}",
                pair.playing.label(),
                heard.key.written(),
                heard.key.camelot(),
                heard.bpm,
                pair.free.label()
            )),
        }
    }
    ui.picker = Some(crate::ui::picker::Picker::new(source));
    refresh_picker(ui, ctx);
}

/// Re-split the input, re-narrow, re-rank.
///
/// Whole-library on every keystroke, which is free: a filter pass is 0.92 ms
/// at 20k rows and this library is a third of that. Measured before it was
/// built rather than after it felt slow.
fn refresh_picker(ui: &mut Ui, ctx: &Context<'_>) {
    use crate::ui::picker::Source;

    let Some(picker) = ui.picker.as_mut() else {
        return;
    };
    let (predicate, needle, bad) = if picker.all_needle() {
        (None, picker.input.trim().to_string(), None)
    } else {
        crate::ui::picker::split(&picker.input)
    };
    picker.predicate = predicate.clone();
    picker.needle = needle.clone();
    picker.bad_predicate = bad;

    let source = picker.source;
    // A handed-over set is ranked, never re-sourced: it is a choice between
    // things somebody already found (#130).
    if let Source::Among(_) = source {
        let offered = picker.offered.clone();
        let shown = crate::ui::picker::rank(offered, &needle);
        ui.picker.as_mut().expect("still open").show(shown);
        return;
    }
    let candidates = sources::candidates(ui, ctx, source, predicate.as_deref(), &needle);
    let shown = crate::ui::picker::rank(candidates, &needle);
    if let Some(picker) = ui.picker.as_mut() {
        picker.show(shown);
    }
}

/// **One copy onto a deck** — `:deck a load` with the selection, and a pick from the mixes
/// picker (#488) with its row.
fn load_onto(
    ui: &mut Ui,
    ctx: &Context<'_>,
    deck: crate::audio::deck::DeckId,
    id: CopyId,
    force: bool,
) {
    let Some((source, _)) = source_for(ui, ctx, id) else {
        ui.notify("no copy of that is held");
        return;
    };
    if let Some(p) = ctx.player
        && let Err(why) = p.load_deck(
            deck,
            crate::ui::transport::Loading {
                recording: recording_of(ctx, id),
                view: None,
                playlist: None,
                source,
            },
            force,
        )
    {
        ui.notify(why);
    }
}

/// The picker's own keymap, which is small on purpose.
fn handle_picker_key(key: KeyEvent, ui: &mut Ui, ctx: &Context<'_>) {
    use crate::ui::picker::Focus;
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    let Some(p) = ui.picker.as_mut() else {
        return;
    };
    // **Either focus**: the arrows and `C-n`/`C-p` move, `enter` chooses.
    match key.code {
        KeyCode::Esc => {
            // **Out of a search started from the list, the list** — #421. The search is
            // dropped with it, so `escape` is "undo the typing", then "close".
            if p.focus == Focus::Search && p.opened_on == Focus::List {
                p.focus = Focus::List;
                p.input.clear();
                refresh_picker(ui, ctx);
            } else {
                ui.picker = None;
            }
            return;
        }
        KeyCode::Enter => {
            // **A number typed in the list picks that row** — vimtracker's digits, so a
            // short list is chosen from without moving at all.
            // A number no row has chooses nothing, rather than the row under the cursor:
            // `9 enter` meaning "whatever I was on" would be a guess.
            if let Some(n) = p.take_count()
                && !p.select_number(n)
            {
                ui.notify(format!("no row {n}"));
                return;
            }
            choose_from_picker(ui, ctx);
            return;
        }
        KeyCode::Down => return p.move_by(1),
        KeyCode::Up => return p.move_by(-1),
        KeyCode::Char('n') if ctrl => return p.move_by(1),
        KeyCode::Char('p') if ctrl => return p.move_by(-1),
        // **The page motions, in the search too** (#493): a control key is never text, so
        // `^d` there scrolls as it does in the list rather than typing nothing.
        KeyCode::Char(c @ ('d' | 'u' | 'f' | 'b')) if ctrl => {
            let cmd = match c {
                'd' => Command::HalfPageDown,
                'u' => Command::HalfPageUp,
                'f' => Command::PageDown,
                _ => Command::PageUp,
            };
            let count = p.take_count();
            picker_motion(p, &cmd, count);
            return;
        }
        _ => {}
    }
    // **The list's motions are the views'** (#493): anything not the picker's own — a count, a
    // number to pick, `/` — goes through the bindings, so `gg`, `G`, `zz`, `zt`, `zb` and the
    // rest mean here what they mean in a list, and a `:bind` that moves one moves it here.
    if p.focus == Focus::List
        && !matches!(
            key.code,
            KeyCode::Char('/' | '0'..='9') | KeyCode::Backspace
        )
    {
        p.chord.push(Key::from_event(key));
        let resolved = match bind::resolve(&ui.bindings, crate::cmd::Context::Common, &p.chord) {
            bind::Resolved::Exact(cmds) => Some(cmds.first().cloned()),
            bind::Resolved::Prefix => None,
            bind::Resolved::None => Some(None),
        };
        let Some(cmd) = resolved else {
            return;
        };
        let chord = std::mem::take(&mut p.chord);
        let count = p.take_count();
        if let Some(cmd) = cmd
            && picker_motion(p, &cmd, count)
        {
            return;
        }
        // **Anything else starts a search with what was typed**, as a letter always has: a
        // chord that came to nothing is the start of a word — `gr` is `green` being typed.
        let typed: String = chord
            .iter()
            .filter(|k| !k.ctrl && !k.alt && !k.cmd)
            .filter_map(|k| match k.code {
                KeyCode::Char(c) => Some(c),
                _ => None,
            })
            .collect();
        if !typed.is_empty() {
            p.focus = Focus::Search;
            p.input.push_str(&typed);
            refresh_picker(ui, ctx);
        }
        return;
    }
    match (p.focus, key.code) {
        // **The list: moving, counting, and any other letter starts a search with itself.**
        (Focus::List, KeyCode::Char(c @ '0'..='9')) if c != '0' || !p.count.is_empty() => {
            p.count.push(c);
        }
        (Focus::List, KeyCode::Char('/')) => {
            p.count.clear();
            p.focus = Focus::Search;
        }
        (Focus::Search, KeyCode::Backspace) => {
            p.input.pop();
            refresh_picker(ui, ctx);
        }
        (Focus::Search, KeyCode::Char(c)) => {
            p.input.push(c);
            refresh_picker(ui, ctx);
        }
        _ => {}
    }
}

/// **A list motion in the picker** — #493, vim's, as a list view has them: `Down` and `Up` by a
/// count, `Top`, `Bottom` (or the row a count names), a page less two rows of overlap, half a
/// page recentred, and `zt`/`zz`/`zb`. The page is the picker's as it was last drawn. `false`
/// for anything that is not a motion, which the caller treats as typing.
fn picker_motion(p: &mut crate::ui::picker::Picker, cmd: &Command, count: Option<usize>) -> bool {
    let n = count.unwrap_or(1).max(1) as isize;
    let last = p.shown.len().saturating_sub(1);
    let height = p.scroll.height.get().max(1) as isize;
    match cmd {
        Command::Down => p.move_by(n),
        Command::Up => p.move_by(-n),
        Command::Top => p.selected = 0,
        Command::Bottom => p.selected = count.map_or(last, |row| row.saturating_sub(1).min(last)),
        Command::PageDown => p.move_by((height - 2).max(1) * n),
        Command::PageUp => p.move_by(-(height - 2).max(1) * n),
        Command::HalfPageDown | Command::HalfPageUp => {
            let half = (height / 2).max(1) * n;
            p.move_by(if *cmd == Command::HalfPageDown {
                half
            } else {
                -half
            });
            // Recentred now, not owed to the next frame as a view's is: the row is known.
            p.scroll.row.set(p.selected);
            p.scroll.place(crate::cmd::Place::Centre);
        }
        // **From the row the cursor is on now**: a picker has no dividers, so its row is its
        // index, and `40G zt` places row 40 rather than wherever the last frame left it.
        Command::Place(place) => {
            p.scroll.row.set(p.selected);
            p.scroll.place(*place);
        }
        _ => return false,
    }
    true
}

/// `Enter`: **go there, do not play it.**
///
/// `gp` and `x` already separate "go there" from "play it", so the picker
/// keeps the distinction rather than inventing a third answer — and the
/// transport keys still work once you have arrived.
fn choose_from_picker(ui: &mut Ui, ctx: &Context<'_>) {
    use crate::ui::picker::Chosen;

    let Some(chosen) = ui
        .picker
        .as_ref()
        .and_then(|p| p.under_cursor())
        .map(|c| c.chosen.clone())
    else {
        return;
    };
    ui.picker = None;
    match chosen {
        Chosen::Track(id) => {
            // Flat, because a picked track is a row rather than a place in a
            // tree — and `levels` is what says flat now (#97).
            ui.set_levels(crate::shelf::Levels::Flat);
            switch_view(ui, View::Tree);
            if let Some(at) = ui.library.sorted().iter().position(|r| *r == id) {
                point_sorted_at(ui, at);
            }
        }
        // **Not forced**: a pick onto a deck that is playing is refused as `:deck b load` is.
        Chosen::Load(id, deck) => load_onto(ui, ctx, deck, id, false),
        // **Whatever the row runs, as if typed** — #421. The arms that were here did
        // what `:view in=…`, `:info` and `:file` do, by code of their own.
        Chosen::Run(cmd) => execute(ui, ctx, cmd),
    }
}

fn handle_prompt_key(key: KeyEvent, ui: &mut Ui, ctx: &Context<'_>) {
    let Some(prompt) = ui.prompt.as_mut() else {
        return;
    };
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    let menu_open = prompt.menu.is_some();

    // The menu keys come first: while it is open these belong to it, and must
    // not fall through to being typed into the line.
    //
    // The arrows are synonyms for C-n/C-p rather than the primary binding.
    // They are not what this UI is for, but a menu that ignores them feels
    // broken — and because candidates run *down* the columns, Down really is
    // the next candidate rather than an approximation of it.
    if menu_open {
        let handled = match key.code {
            KeyCode::Char('n') if ctrl => {
                prompt.step(true);
                true
            }
            KeyCode::Char('p') if ctrl => {
                prompt.step(false);
                true
            }
            KeyCode::Down => {
                prompt.step(true);
                true
            }
            KeyCode::Up => {
                prompt.step(false);
                true
            }
            KeyCode::Char('y') if ctrl => {
                if let Some(c) = prompt.candidates().get(prompt.selected).cloned() {
                    prompt.accept(&c);
                }
                true
            }
            _ => false,
        };
        if handled {
            return;
        }
    }

    match key.code {
        // Esc closes the menu first and the line second, so dismissing a menu
        // does not throw away what has been typed.
        KeyCode::Esc => {
            if menu_open {
                prompt.dismiss();
            } else {
                ui.prompt = None;
                abandon_search(ui);
            }
        }
        KeyCode::Backspace => {
            if prompt.buffer.pop().is_none() {
                // Backspacing past the sigil closes the line, as in vi.
                ui.prompt = None;
                abandon_search(ui);
            } else {
                // Widens the menu again, rather than dismissing it.
                refilter(ui);
                incsearch(ui, ctx);
            }
        }
        // Guarded on ctrl, or every chord types its letter: `C-n` on a bare
        // line put an "n" in the buffer, because a `Char` arm that ignores
        // modifiers cannot tell a keystroke from a command.
        KeyCode::Char(c) if !ctrl => {
            prompt.buffer.push(c);
            // Narrows the menu rather than closing it: you type to home in on
            // something, and throwing the list away is the opposite of that.
            refilter(ui);
            incsearch(ui, ctx);
        }
        // With a menu already open Tab cycles it, as vim's wildmenu does.
        // Re-completing would be a no-op — the candidate set has not changed —
        // so cycling is strictly the more useful reading of a second Tab.
        KeyCode::Tab if menu_open => prompt.step(true),
        KeyCode::BackTab if menu_open => prompt.step(false),
        // Tab completes. Search has no closed vocabulary to complete against,
        // so it is left alone.
        KeyCode::Tab if prompt.kind == PromptKind::Command => {
            let buffer = prompt.buffer.clone();
            let world = ui.completion_world();
            // `set key=value` is one word, so its value half needs separate
            // handling — the key/value split is inside the word, not at a
            // space.
            let last = buffer.rsplit(char::is_whitespace).next().unwrap_or("");
            let done = if last.contains('=') {
                crate::cmd::complete::complete_setting_value(last, &ui.completion_world()).map(
                    |c| {
                        let head = &buffer[..buffer.len() - last.len()];
                        (format!("{head}{}", c.line), c.options)
                    },
                )
            } else {
                crate::cmd::complete::complete(&buffer, &world).map(|c| (c.line, c.options))
            };
            match done {
                Some((line, options)) => {
                    if let Some(prompt) = ui.prompt.as_mut() {
                        prompt.buffer = line;
                        // One candidate is already applied, so a menu of one
                        // would be noise.
                        // Opens on the first candidate: `C-y` acts on a
                        // selection whether or not it has been moved, so the
                        // menu must show which one that is.
                        //
                        // A single match is already applied, so a menu of one
                        // would be noise — that stays closed rather than open
                        // and empty, which means something else now.
                        prompt.menu = (options.len() > 1).then_some(options);
                        prompt.selected = 0;
                    }
                }
                None => ui.notify("no completion"),
            }
        }
        KeyCode::Enter => {
            let prompt = ui.prompt.take().expect("checked above");
            match prompt.kind {
                PromptKind::Command => match parse::line(&prompt.buffer) {
                    Ok(Some(cmd)) => execute(ui, ctx, cmd),
                    Ok(None) => {}
                    Err(e) => ui.notify(e.to_string()),
                },
                PromptKind::Search(dir) => commit_search(ui, prompt.buffer, dir),
            }
        }
        _ => {}
    }
}

/// The one place all state mutation happens (DESIGN §6).
/// A key came up. Act only if it was holding a momentary verb — #228.
///
/// **Momentary is a property of the command, not of the binding.** There is no
/// second table and no flag on a binding to keep in step: the release resolves
/// through the same keymap the press did, and anything that is not a momentary
/// verb is dropped here. A binding added later becomes holdable by being bound
/// to a holdable command, which is the only place the question can be answered
/// once.
///
/// **Single keys only, and that decides where holding works.** A chord cannot
/// be held: the release names whichever key came up, not the sequence that was
/// typed. So `P` in transport mode is holdable and `<leader> P` outside it is
/// not — and the one outside *latches*, through the same rule, because the
/// release it never gets is the release `momentary` already copes with. The
/// verb stays reachable in both places, which is what criterion 7 asks.
fn released(key: KeyEvent, ui: &mut Ui, ctx: &Context<'_>) {
    let seq = [Key::from_event(key)];
    // **Exactly one command, and it is the momentary one.** A macro is not
    // holdable: "what does releasing `add-queue then next` mean" has no answer,
    // and guessing one would run half a list on a key coming up.
    if let Some([Command::CuePreview]) = bind::lookup(&ui.bindings, ui.context(), &seq) {
        preview(ui, ctx, transport::KeyPhase::Release);
    }
}

/// Begin or end a cue preview — #228.
///
/// **One place for both phases and both terminals.** `transport::momentary` is
/// the whole rule; this is the part that has a `Ui` to change and a transport to
/// ask. The end of a preview is `cue`, not a second engine command, because a
/// running deck already returns to the reference and waits there.
fn preview(ui: &mut Ui, ctx: &Context<'_>, phase: transport::KeyPhase) {
    match transport::momentary(ui.previewing, phase) {
        transport::Momentary::Begin => {
            ui.previewing = true;
            if let Some(p) = ctx.player {
                p.cue_preview();
            }
            if !ui.hold_capable {
                ui.notify("preview latched — this terminal cannot report key release");
            }
        }
        transport::Momentary::End => {
            ui.previewing = false;
            if let Some(p) = ctx.player {
                p.cue();
            }
        }
        transport::Momentary::Ignore => {}
    }
}

pub fn execute(ui: &mut Ui, ctx: &Context<'_>, cmd: Command) {
    execute_counted(ui, ctx, cmd, None);
}

/// As [`execute`], with a vim-style count prefix.
///
/// `None` and `Some(1)` differ: `gt` is "next view" while `1gt` is "view 1",
/// exactly as in vim. A command that ignores counts treats both the same.
pub fn execute_counted(ui: &mut Ui, ctx: &Context<'_>, cmd: Command, count: Option<usize>) {
    let len = current_len(ui, ctx);
    let cursor = current_cursor(ui);
    let n = count.unwrap_or(1).max(1);

    // One place, so a new editing command cannot forget to be undoable.
    remember(ui, &cmd);

    match cmd {
        // ---- navigation
        Command::Down => set_cursor(ui, (cursor + n).min(len.saturating_sub(1))),
        Command::Up => set_cursor(ui, cursor.saturating_sub(n)),
        Command::Top => set_cursor(ui, 0),
        // `G` goes to the end; `<count>G` goes to that row, 1-based, as in vim.
        Command::Bottom => match count {
            Some(row) => set_cursor(ui, row.saturating_sub(1).min(len.saturating_sub(1))),
            None => set_cursor(ui, len.saturating_sub(1)),
        },
        Command::PageDown => {
            let page = page_height(ui);
            set_cursor(ui, (cursor + page * n).min(len.saturating_sub(1)));
        }
        Command::PageUp => {
            let page = page_height(ui);
            set_cursor(ui, cursor.saturating_sub(page * n));
        }
        // `^d`/`^u`, then `zz`. The recentring is what keeps the cursor pinned
        // mid-screen so the text slides past it, instead of the cursor walking
        // to an edge and staying there — which makes each press show a
        // different amount of new context than the one before.
        //
        // In the guide body there is nothing to recentre: the "cursor" *is*
        // the scroll offset there, so moving it half a screen already is the
        // scroll. `focused_scroll` returns `None` for that pane and the
        // recentre is skipped, which is right rather than a gap.
        Command::HalfPageDown => {
            let half = half_page_height(ui);
            set_cursor(ui, (cursor + half * n).min(len.saturating_sub(1)));
            recentre(ui);
        }
        Command::HalfPageUp => {
            let half = half_page_height(ui);
            set_cursor(ui, cursor.saturating_sub(half * n));
            recentre(ui);
        }
        Command::PaneNext => {
            if ui.view() == View::Guide {
                ui.guide_pane = match ui.guide_pane {
                    Pane::Tree => Pane::Tracks,
                    Pane::Tracks => Pane::Tree,
                };
            }
            if ui.view() == View::Playlist {
                ui.playlist_pane = match ui.playlist_pane {
                    Pane::Tree => Pane::Tracks,
                    Pane::Tracks => Pane::Tree,
                };
            }
        }
        // vim's `z` family. Only view 1 has folds; elsewhere `fold toggle`
        // is what `o` means on a checkbox, which is the one form that has a
        // sensible reading outside a tree.
        Command::Fold(what) => {
            if ui.view() != View::Tree {
                // **The saved-view list was view 6 and is the picker now**
                // (#97, #119), so there is nothing here to toggle.
                return;
            }
            // Hold the cursor still **on screen** across a level change.
            //
            // `keeping_cursor` keeps the cursor on the right *node*, which is
            // the correct thing logically and the wrong thing to watch: a
            // level change inserts or removes rows above the cursor, so the
            // node keeps its identity and jumps up or down the screen. What
            // the eye is tracking is the row it is looking at, and the tree
            // should open and close behind it.
            let screen_row = ui.tree.selected.saturating_sub(ui.tree_scroll.top());

            let lib = &ui.library;
            match what {
                Fold::Open => ui.tree.open(lib),
                Fold::Close => {
                    ui.tree.close(lib);
                }
                Fold::Toggle => ui.tree.toggle(lib),
                Fold::OpenDeep => ui.tree.open_deep(lib),
                Fold::CloseDeep => ui.tree.close_deep(lib),
                Fold::ToggleDeep => ui.tree.toggle_deep(lib),
                Fold::All => ui.tree.open_everything(lib),
                Fold::None => ui.tree.close_everything(lib),
                Fold::More => ui.tree.more(lib),
                Fold::Less => ui.tree.less(lib),
                Fold::Only => ui.tree.only(lib),
            }

            // Only the level forms: `zo` and friends act on the node under the
            // cursor, so everything they change is *below* it and the row does
            // not move on its own.
            // `zx` holds the row too: it closes everything around the cursor,
            // so the one thing that must not move is the cursor.
            if what.levels() || what.reveals() {
                ui.tree_scroll
                    .scroll_to(ui.tree.selected.saturating_sub(screen_row));
            }
        }
        // vim's `zt`, `zz`, `zb`. Measured from the last frame, so a pane
        // that has never been drawn does nothing rather than guessing.
        Command::Place(place) => {
            if let Some(scroll) = focused_scroll(ui) {
                scroll.place(place);
            }
        }
        // Structural motions — #31. In view 1 they read the tree's depths; in
        // a flat list the album and artist boundaries are the structure, which
        // is the same idea seen edge-on.
        Command::Go(motion) => {
            // **Flat is not a tree**, and the structural motions read the
            // album dividers instead — the same idea seen edge-on (#31, #97).
            if ui.view() == View::Tree && !ui.levels().is_flat() {
                ui.tree.go(&ui.library, motion, n);
            } else if let Some(at) = flat_step(ui, ctx, motion, n) {
                set_cursor(ui, at);
            }
        }
        Command::Playing => go_to_playing(ui, ctx),
        Command::PaneLeft => match ui.view() {
            View::Playlist => ui.playlist_pane = Pane::Tree,
            View::Guide => ui.guide_pane = Pane::Tree,
            // **The strip to the left, on the same row** — #424.
            View::Mixer => ui.mixer_sel = mixer::across(ui.live, ui.mixer_sel, false),
            _ => {}
        },
        Command::PaneRight => match ui.view() {
            View::Playlist => ui.playlist_pane = Pane::Tracks,
            View::Guide => ui.guide_pane = Pane::Tracks,
            View::Mixer => ui.mixer_sel = mixer::across(ui.live, ui.mixer_sel, true),
            _ => {}
        },
        // Run a command as though the named pane had focus, then put focus
        // back. Reusing the ordinary command rather than duplicating every
        // motion per pane is the whole point of the wrapper.
        Command::In { pane, cmd } => {
            let want = match pane {
                crate::cmd::PaneTarget::Tree => Pane::Tree,
                crate::cmd::PaneTarget::Tracks => Pane::Tracks,
            };
            // View 3 is the only two-pane view now that the library tree
            // holds all three levels in one.
            if ui.view() != View::Playlist {
                return;
            }
            let focused = std::mem::replace(&mut ui.playlist_pane, want);
            execute_counted(ui, ctx, *cmd, count);
            ui.playlist_pane = focused;
        }
        Command::Activate => match ui.view() {
            // Enter follows the link under the cursor, or folds the section
            // header it is on — both are "act on this row", which is what
            // Enter means in every other view here.
            View::Info => follow_link(ui, ctx),
            // The list picks; Enter moves into what you picked, which is the
            // same thing it does everywhere else.
            View::Guide => ui.guide_pane = Pane::Tracks,
            // The left pane picks, so Enter there opens rather than plays —
            // and moves focus to the contents, which is what you wanted next.
            View::Playlist if ui.playlist_pane == Pane::Tree => {
                let Some(row) = ui.playlist_rows.get(ui.playlists_sel).cloned() else {
                    return;
                };
                open_playlist(ui, ctx, &row.name);
                ui.playlist_pane = Pane::Tracks;
            }
            // Enter *confirms*: it opens or closes a node, and on a track —
            // where there is nothing left to descend into — it plays. That is
            // snacks' rule, and with all three levels in one pane there is no
            // second pane to descend into instead.
            View::Tree => {
                let leaf = ui
                    .tree
                    .here(&ui.library)
                    .map(|r| r.is_leaf())
                    .unwrap_or(false);
                if leaf {
                    if let Some(id) = ui.selected_track(ctx) {
                        ui.playback.active = ActiveSource::Library;
                        play(ui, ctx, id);
                    }
                } else {
                    ui.tree.toggle(&ui.library);
                }
            }
            // Elsewhere there is nothing to confirm. Inert in a context is
            // already ordinary here — `h` outside the tree does nothing too.
            _ => {}
        },
        // `dd` takes a count, as in vim: `3dd` removes three. It cuts —
        // the rows go to the register, so `dd` … `p` moves them, here or in
        // another playlist.
        // **The whole queue, from any view.** `dd` empties it a row at a time and only from
        // view 4; a queue accumulates over a session (and, until #321, across them) and the
        // thing you want is usually "not these hundred". Undoable like every other queue edit.
        // **What was queued by hand, when the engine holds the programme** — #271. Under
        // one list the programme is the play order, and emptying it is not what "clear
        // the queue" asks; forgetting what a person put in front of it is.
        Command::ClearQueue if ui.engine.is_some() => {
            clear_queued_with_the_engine(ui);
            read_the_queue(ui, ctx);
            ui.queue_sel = 0;
            ui.notify("cleared what was queued by hand; the programme carries on");
        }
        Command::ClearQueue => {
            let had = ui.queue.entries().count();
            ui.queue.clear();
            ui.queue_sel = 0;
            ui.notify(match had {
                0 => "the queue was already empty".to_string(),
                1 => "cleared 1 from the queue".to_string(),
                n => format!("cleared {n} from the queue"),
            });
        }
        Command::Remove => remove_rows(ui, ctx, n),
        Command::Yank => yank_rows(ui, ctx, n),
        Command::Undo => step_history(ui, ctx, true),
        Command::Redo => step_history(ui, ctx, false),
        Command::YankToEnd => yank_rows(ui, ctx, len.saturating_sub(cursor)),
        Command::Put { before } => put_rows(ui, ctx, before, n),
        // `D` is delete-to-end. There is no "inside a line" here, so the list
        // is what has an end.
        Command::RemoveToEnd => remove_rows(ui, ctx, len.saturating_sub(cursor)),
        // **The same door as `set shuffle=true`**, which already reshuffles — locally by
        // advancing the seed, and in an engine by `set_mode` drawing the next one (#320).
        Command::Reshuffle => {
            apply_setting(ui, ctx, SettingKey::Shuffle, SettingValue::Bool(true));
            ui.notify("reshuffled");
        }
        Command::Rescan => {
            // **No longer a stub** (#120). The loop hands control back, `main`
            // walks the roots and refolds, and the loop resumes — the state
            // this `Ui` holds is untouched, only what it reads through is
            // replaced.
            ui.notify("rescanning…");
            ui.stop = Some(Stop::Rescan);
        }
        Command::Playlist(spec) => match spec {
            crate::cmd::PlaylistSpec::Open(name) => open_playlist(ui, ctx, &name),
            crate::cmd::PlaylistSpec::Save(name) => save_playlist(ui, ctx, &name),
            crate::cmd::PlaylistSpec::New(name) => new_playlist(ui, ctx, &name),
            crate::cmd::PlaylistSpec::List => list_playlists(ui),
            crate::cmd::PlaylistSpec::Rule { name, sort } => save_rule(ui, &name, sort),
            crate::cmd::PlaylistSpec::Drop(name) => drop_rule(ui, &name),
        },
        Command::Queue(crate::cmd::QueueSpec::Save(name)) => save_queue(ui, ctx, &name),
        Command::Collect(name) => collect(ui, ctx, &name),
        Command::File(name) => match name {
            Some(name) => file_into(ui, ctx, &name),
            None => offer_crates(ui, ctx),
        },
        Command::Find(source) => open_picker(ui, ctx, source),
        // **The new window starts on something else**, because a split showing
        // the same list twice is what `g<Tab>` already gives you and is not what
        // anybody splits for. The cursors are per view *kind* (#97), so two
        // windows on different views have their own and two on the same view
        // would share one — which is still why this does not offer that.
        Command::Split(axis) => {
            let here = *ui.windows.focused();
            if here.previous == here.view {
                ui.notify("nothing else to put in the other window — `g<Tab>` first");
                return;
            }
            // The new window inherits this one's `levels`: it is a different
            // view, so the grouping is not what distinguishes them, and
            // starting it on the default would be a second surprise.
            let other = Window {
                view: here.previous,
                levels: here.levels,
                previous: here.view,
            };
            let title = other.view.title();
            if ui.windows.split(axis, other) {
                ui.notify(format!("split: {} | {}", here.view.title(), title));
            }
        }
        Command::Only => {
            if ui.windows.only() {
                ui.notify(format!("one window: {}", ui.view().title()));
            }
        }
        // **Focus moves; the windows stay put.** The old model swapped the two
        // views, because the focused one was always drawn first — so `^w w`
        // shuffled the screen instead of moving the cursor, which is not what it
        // does in vim. Now `Windows` knows where each one is.
        Command::OtherPane => {
            if ui.windows.other() {
                ui.notify(format!("window: {}", ui.view().title()));
            } else {
                ui.notify("only one window".to_string());
            }
        }
        Command::Export(path) => export(ui, ctx, &path),
        Command::Freeze(name) => freeze(ui, ctx, &name),

        // ---- transport
        // `x` plays **what is under the cursor**. It used to mean "resume if
        // something is playing, else play the selection" — two behaviours on
        // one key, the first of which is what `c` already does.
        Command::Play => match ui.selected_track(ctx) {
            Some(id) => {
                ui.playback.active = match ui.view() {
                    View::Playlist => ActiveSource::Playlist,
                    _ => ActiveSource::Library,
                };
                // The queue is consumed as it plays, so playing from it takes
                // the entry rather than leaving a copy behind.
                if ui.view() == View::Queue {
                    ui.queue.pop_front();
                }
                play(ui, ctx, id);
            }
            // Nothing selectable here — scope and the guide. Resuming
            // is the only sensible reading of "play".
            None => {
                if let Some(p) = ctx.player {
                    p.play();
                }
            }
        },
        Command::Mode(want) => {
            ui.mode = want;
            // A part-typed chord belongs to the keymap it was started in.
            ui.pending.clear();
            ui.count = None;
        }
        // vim's `50%`, and the count is read the same way `12G` reads it.
        Command::SeekPercent => {
            let want = count.unwrap_or(50).min(100) as f64 / 100.0;
            // **How long it is comes from the library**, which takes it from
            // the copy that would play rather than from whichever file is in
            // front of us — the same reason `record_play_if_earned` asks.
            if let (Some(player), Some(id)) = (ctx.player, ui.playback.current)
                && let Some(row) = recording_of(ctx, id).and_then(|r| ctx.library.row(r))
            {
                player.seek(crate::audio::SeekTo::Absolute(row.length.mul_f64(want)));
            }
        }
        // **One key for play** (#462): with nothing on the player and not mixing, it plays what
        // the cursor is on, which `<leader>p` used to; otherwise it is the toggle. **Mixing, it
        // does nothing but say so**: one slipped key stopping both decks is a mix gone, and
        // the decks have keys of their own. The media key still reaches the engine.
        Command::Pause if ui.live == crate::audio::Mode::Dj => {
            ui.notify("mixing: <leader>a x and <leader>b x play and pause the decks");
        }
        Command::Pause => {
            let idle = ui.playback.current.is_none()
                && ui.live == crate::audio::Mode::Listen
                && ctx
                    .player
                    .is_none_or(|p| p.state() == crate::audio::State::Stopped);
            if idle {
                return execute(ui, ctx, Command::Play);
            }
            if let Some(p) = ctx.player {
                p.toggle();
            }
        }
        Command::Cue => {
            if let Some(p) = ctx.player {
                p.cue();
            }
        }
        // **A press, whichever terminal this is** — #228. `transport::momentary`
        // is the rule; a release reaches `released` instead, and on a terminal
        // that cannot report one this press is what ends the last preview.
        Command::CuePreview => preview(ui, ctx, transport::KeyPhase::Press),
        Command::Next => {
            for _ in 0..n {
                advance(ui, ctx, true);
            }
        }
        // **The first press may restart instead** — #391. Each press is one step, so `3z`
        // from mid-track restarts and then goes back two, as three presses would.
        Command::Prev => {
            for _ in 0..n {
                back(ui, ctx);
            }
        }
        Command::Speed(pct) => {
            // The pitch fader moved by hand ends a tempo target, as the engine's does.
            ui.tempo = None;
            if let Some(p) = ctx.player {
                p.set_speed(1.0 + pct / 100.0);
            }
        }
        // **The channel strip** — #409. Straight to whoever plays: the engine when attached,
        // the player in this process otherwise. Nothing here to keep.
        Command::Eq(band, level) => {
            if let Some(p) = ctx.player {
                p.set_band(band, level.gain());
            }
        }
        Command::Sweep(pct) => {
            if let Some(p) = ctx.player {
                p.set_filter(pct / 100.0);
            }
        }
        // **The mode** — #453, whoever has the mixer has it.
        Command::Enter(mode) => {
            if let Some(p) = ctx.player
                && let Err(why) = p.enter(mode)
            {
                ui.notify(why);
            }
        }
        // **The recorder** — #412, whoever has the mixer has it.
        Command::Record(on) => {
            if let Some(p) = ctx.player {
                p.record(on);
            }
        }
        // **A deck** — #416. A load takes the selected track, as `play` does; everything else
        // goes to whoever holds the decks.
        Command::Deck(deck, crate::cmd::DeckVerb::Load { force }) => {
            let Some(id) = ui.selected_track(ctx) else {
                ui.notify("nothing selected to load");
                return;
            };
            load_onto(ui, ctx, deck, id, force);
        }
        Command::Deck(deck, verb) => {
            if let Some(p) = ctx.player
                && let Err(why) = p.deck(deck, verb)
            {
                ui.notify(why);
            }
        }
        // **The mixer's pre-fader listen** — #412, to whoever has the mixer.
        Command::Pfl(to) => {
            if let Some(p) = ctx.player {
                p.set_pfl(to);
            }
        }
        Command::Tempo(target) => {
            if let Some(p) = ctx.player
                && !p.set_tempo(target)
            {
                ui.tempo = target;
                let current = ui.playback.current.and_then(|id| tempo_of(ctx, id));
                p.set_speed(target.map_or(1.0, |t| crate::audio::speed_for(t, current)));
            }
        }
        Command::Seek(spec) => {
            if let Some(p) = ctx.player {
                p.seek(match spec {
                    SeekSpec::Absolute(s) => {
                        crate::audio::SeekTo::Absolute(Duration::from_secs_f64(s.max(0.0)))
                    }
                    SeekSpec::Relative(s) => crate::audio::SeekTo::Relative(s),
                });
            }
        }
        Command::Vol(spec) => {
            if let Some(p) = ctx.player {
                // Stepping the *position*, not the gain: a step of the gain
                // is what made `-` do almost nothing at the top of the range
                // and fall off a cliff at the bottom.
                //
                // **A step is sent as a step** — #366. Adding it to `p.volume()` here
                // was a read-modify-write against an attached view's cache, which was
                // the constant 1.0: every `-` asked for 95% and the volume moved once.
                match spec {
                    VolSpec::Absolute(v) => p.set_volume(v),
                    VolSpec::Relative(d) => p.step_volume(d),
                }
                ui.volume_hint = true;
                ui.notify("");
            }
        }

        // ---- library
        Command::Add { target, .. } => add_selection(ui, ctx, target),

        // ---- settings
        Command::Set { key, value } => apply_setting(ui, ctx, key, value),
        Command::Toggle(key) => {
            let value = match key {
                SettingKey::Scope => SettingValue::Scope(ui.playback.scope.cycle()),
                SettingKey::ReplayGain => SettingValue::ReplayGain(ui.replaygain.cycle()),
                SettingKey::Shuffle => SettingValue::Bool(!ui.playback.shuffle),
                SettingKey::Repeat => SettingValue::Bool(!ui.playback.repeat),
                SettingKey::RepeatCurrent => SettingValue::Bool(!ui.playback.repeat_current),
                SettingKey::Continue => SettingValue::Bool(!ui.continue_playing),
                SettingKey::AlbumHeaders => SettingValue::Bool(!ui.album_headers),
                SettingKey::RelativeNumbers => SettingValue::Bool(!ui.relative_numbers),
                SettingKey::SmartArtistSort => SettingValue::Bool(!ui.smart_artist_sort),
                SettingKey::ResampleQuality => {
                    ui.notify("resample_quality needs :set, it is not a toggle");
                    return;
                }
                SettingKey::WhichKeyDelay => {
                    ui.notify("which_key_delay needs :set, it is a number");
                    return;
                }
                SettingKey::OnDeviceGone => {
                    ui.notify("on_device_gone needs :set, pause or continue");
                    return;
                }
                SettingKey::PrevRestartsAfter => {
                    ui.notify("prev_restarts_after needs :set, it is a number");
                    return;
                }
                SettingKey::Routing => {
                    ui.notify("routing needs :set, combined, split or separate");
                    return;
                }
                SettingKey::CueMix => {
                    ui.notify("cue_mix needs :set, it is a percentage");
                    return;
                }
            };
            apply_setting(ui, ctx, key, value);
        }
        Command::Bind {
            ctx: bctx,
            key,
            cmds,
        } => {
            let key = crate::cmd::keys::resolve_leader(&key, ui.leader);
            ui.bindings.insert((bctx, key), cmds);
        }
        Command::Unbind { ctx: bctx, key } => {
            let key = crate::cmd::keys::resolve_leader(&key, ui.leader);
            if ui.bindings.remove(&(bctx, key.clone())).is_none() {
                ui.notify(format!(
                    "{} is not bound in {}",
                    crate::cmd::keys::format_seq(&key),
                    bctx.name()
                ));
            }
        }

        // ---- views
        Command::View(id) => go_to_numbered_view(ui, ctx, id),
        // `gt` steps forward; `<count>gt` goes straight to that view — **through
        // the same door `:view <n>` uses**, which is #280.
        Command::ViewNext => match count {
            Some(n) => {
                if let Some(id) = ViewId::from_number(n as u8) {
                    go_to_numbered_view(ui, ctx, id);
                }
            }
            None => switch_view(ui, ui.view().next()),
        },
        Command::ViewPrev => switch_view(ui, ui.view().prev()),
        // A count repeats here and selects on `gt` — see `Command::ViewForward`.
        Command::ViewForward => switch_view(ui, ui.view().forward(n)),
        Command::ViewBack => switch_view(ui, ui.view().back(n)),
        // **One keystroke for an arrangement, not a new surface** (#273). A
        // window showing the panel, beside the list, with the focus following
        // the cursor (#276) *is* the live detail pane the proposal asked for.
        // The keys stay in the list, because a preview you have to leave to use
        // is not a preview.
        Command::InfoWindow => {
            if ui.windows.all().iter().any(|w| w.view == View::Info) {
                // Closing keeps the list, not the panel — `^w o` keeps whatever
                // has the keys, so move them first.
                if ui.windows.focus_where(|w| w.view != View::Info) {
                    ui.windows.only();
                    ui.notify("info window closed".to_string());
                } else {
                    // Every window is the panel, so there is no list to keep.
                    ui.notify("nothing beside it to keep — `g<Tab>` first".to_string());
                }
            } else if let Some(other) = ui.windows.unfocused_mut() {
                other.view = View::Info;
                ui.notify("info beside".to_string());
            } else {
                let here = *ui.windows.focused();
                ui.windows.split(
                    Axis::Vertical,
                    Window {
                        view: View::Info,
                        levels: here.levels,
                        previous: here.view,
                    },
                );
                ui.notify("info beside".to_string());
            }
        }
        // **No `switch_view`.** The panel is not a projection, so opening it
        // must not touch `ui.view()` — that is the whole distinction #274 draws,
        // and calling `switch_view` here would quietly make it a view again.
        Command::QueuePanel => {
            if ui.windows.all().iter().any(|w| w.view == View::Queue) {
                if ui.windows.focus_where(|w| w.view != View::Queue) {
                    ui.windows.only();
                    ui.notify("queue closed".to_string());
                } else {
                    ui.notify("nothing beside it to keep — `g<Tab>` first".to_string());
                }
            } else if let Some(other) = ui.windows.unfocused_mut() {
                other.view = View::Queue;
                ui.notify("up next".to_string());
            } else {
                let here = *ui.windows.focused();
                // **Sized, not halved.** A glance at the programme is vim's
                // `:copen` — and the height is the same function the bespoke
                // panel used, which is the whole of what it knew (#284).
                let rows = queue_panel_height(up_next(ui, ctx).len());
                ui.windows.split_sized(
                    Axis::Horizontal,
                    Window {
                        view: View::Queue,
                        levels: here.levels,
                        previous: here.view,
                    },
                    Some(rows),
                );
                ui.notify("up next".to_string());
            }
        }
        // The cursor only. `z` and `v` play things; these move where you are
        // looking in the programme, from whatever projection is active.
        Command::QueueNext | Command::QueuePrev => {
            let rows = up_next(ui, ctx).len();
            if rows == 0 {
                ui.notify("nothing queued".to_string());
            } else {
                ui.queue_sel = match cmd {
                    Command::QueuePrev => ui.queue_sel.saturating_sub(n),
                    _ => (ui.queue_sel + n).min(rows - 1),
                };
            }
        }
        Command::ViewLast => switch_view(ui, ui.windows.focused().previous),
        Command::Search { pattern, dir } => {
            if pattern.is_empty() {
                return;
            }
            ui.last_search = Some((pattern.clone(), dir));
            ui.highlight = Some(crate::text::Needle::new(&pattern));
            run_search(ui, ctx, &pattern, dir);
        }
        Command::NoHighlight => ui.highlight = None,
        Command::SearchNext | Command::SearchPrev => {
            let Some((pattern, dir)) = ui.last_search.clone() else {
                ui.notify("no previous search");
                return;
            };
            let dir = if cmd == Command::SearchPrev {
                match dir {
                    SearchDir::Forward => SearchDir::Backward,
                    SearchDir::Backward => SearchDir::Forward,
                }
            } else {
                dir
            };
            run_search(ui, ctx, &pattern, dir);
        }
        Command::Rate(spec, what) => rate(ui, ctx, spec, what),
        // **The loop has to stop before the editor starts.** Nothing inside
        // the draw loop may take the terminal, so this asks `main` to do it —
        // the same door `:collect` uses to get a refold (#120).
        Command::Edit => ui.stop = Some(Stop::Edit),
        Command::Info(what) => open_info(ui, ctx, what),
        Command::Back => go_back(ui, ctx),
        Command::Compose(term) => {
            use crate::cmd::ViewTerm;
            match term {
                ViewTerm::Clear => ui.composed.clear(),
                // 1-based, as the line shows them.
                ViewTerm::Drop(n) => {
                    if !ui.composed.drop_at(n.saturating_sub(1)) {
                        let terms = ui.composed.terms().len();
                        ui.notify(match terms {
                            0 => "nothing composed — no term to drop".to_string(),
                            1 => format!(
                                "no term {n} — the view is one term: {}",
                                ui.composed.label()
                            ),
                            _ => format!(
                                "no term {n} — the view has {terms}: {}",
                                ui.composed.label()
                            ),
                        });
                        return;
                    }
                }
                ViewTerm::Compose(op, what, first) => {
                    if first {
                        ui.composed.set(*what);
                    } else {
                        ui.composed.push(op, *what);
                    }
                }
                ViewTerm::Save(name) => {
                    save_view(ui, &name);
                    return;
                }
                // **Presentation, not membership** (#97). The rows are the
                // same either way, so this redraws rather than refiltering —
                // and it is on the *view*, which is why `:view levels genre`
                // is a thing to say at all.
                ViewTerm::Levels(levels) => {
                    // **A depth on an axis with nothing to climb draws the
                    // same tree as no depth at all** (#79), so it is refused
                    // by name rather than accepted and inert. The hierarchy is
                    // curated separately from the concepts, so "asked for a
                    // level before there is one" is the ordinary mistake.
                    if let Some(axis) = unplaced_level(ui, ctx, levels) {
                        ui.notify(format!(
                            "{axis} has no hierarchy yet — nothing to group a level of"
                        ));
                        return;
                    }
                    if let Some(other) = grouping_clash(ui, levels) {
                        ui.notify(say_clash(other));
                        return;
                    }
                    ui.set_levels(levels);
                    // **The drawing follows the value, never the other way**
                    // (#97). Views 1 and 2 are one set drawn two ways, so
                    // `levels` decides which and the two cannot disagree —
                    // which is what has to be true before the enum can go.
                    switch_view(ui, View::Tree);
                    rebuild_library(ui, ctx);
                    let said = if levels.is_flat() {
                        format!("levels: flat ({} tracks)", ui.library.len())
                    } else {
                        format!(
                            "levels: {} ({} {})",
                            levels.written(),
                            ui.library.artist_count(),
                            // **Many-valued dimensions do not sum**
                            // (`domain-model.md` §5, #79). A row with three
                            // genres is under three nodes, so this count reads
                            // as "groups a track is under" and never as a
                            // partition of the library — said here because the
                            // number is the thing somebody would otherwise add
                            // up.
                            if levels.outer_is_multi() {
                                "groups, a track may be in several — they do not sum"
                            } else {
                                "groups"
                            }
                        )
                    };
                    ui.notify(said);
                    return;
                }
            }
            rebuild_library(ui, ctx);
            // **A broken reference wins over the count.** "0 tracks" is the
            // most misleading thing this could say about a view naming one
            // that has gone, because it is what a query matching nothing says
            // too (#119).
            if let Some(problem) = ui.view_problem.clone() {
                ui.notify(problem);
                return;
            }
            let said = if ui.composed.is_empty() {
                "view: all".to_string()
            } else {
                format!("view: {}", ui.composed.label())
            };
            ui.notify(format!("{said} ({} tracks)", ui.library.len()));
        }
        Command::Filter(filter) => {
            let label = match &filter {
                Some(f) => format!("filtered: {}", f.source),
                None => "filter cleared".into(),
            };
            match filter {
                // `:filter x` narrows what is already composed, which is what
                // it always did — it is spelled as a term now.
                Some(f) => ui.composed.push(
                    crate::model::view::Op::And,
                    crate::view::What::Where(Box::new(f)),
                ),
                // And clearing takes the typed terms back off, leaving whatever
                // catalogs were selected.
                None => ui.composed.clear_predicates(),
            }
            rebuild_library(ui, ctx);
            if ui.library.is_empty() {
                ui.notify("nothing matches");
            } else {
                ui.notify(format!("{label} ({} tracks)", ui.library.len()));
            }
        }
        Command::Help => show_help(ui),
        // **The field verbs, on the field under the cursor** — #423.
        Command::Step { up, large } => {
            if let Some(knob) = field_here(ui) {
                match reading::now(ui, ctx, knob) {
                    Some(now) => {
                        if let Some(cmd) = knob.step(&now, up, large, n) {
                            execute(ui, ctx, cmd);
                        }
                    }
                    // Stepping from a value nobody reported would be stepping from a guess.
                    None => ui.notify(format!(
                        "{} is not reported here, so there is nothing to step from — `K` picks one",
                        knob.param().name
                    )),
                }
            }
        }
        // **Hot cues as marks** (#467): on the deck the cursor is on, as vim's `m` and `'`.
        Command::MarkHere(letter) | Command::RecallHere(letter) => {
            let marking = matches!(cmd, Command::MarkHere(_));
            let Some(crate::cmd::param::Knob::Deck(deck, _)) = field_here(ui) else {
                ui.notify("hot cues are a deck's: put the cursor on one in the mixer");
                return;
            };
            match letter {
                None => {
                    ui.awaiting = Some(if marking {
                        Awaiting::Mark
                    } else {
                        Awaiting::Recall
                    })
                }
                Some(c) => execute(
                    ui,
                    ctx,
                    Command::Deck(
                        deck,
                        if marking {
                            crate::cmd::DeckVerb::Mark(c)
                        } else {
                            crate::cmd::DeckVerb::Recall(c)
                        },
                    ),
                ),
            }
        }
        Command::Nothing => {
            if let Some(knob) = field_here(ui) {
                match knob.nothing() {
                    Some(cmd) => execute(ui, ctx, cmd),
                    None => ui.notify(format!("{} has no nothing", knob.param().name)),
                }
            }
        }
        Command::Reset => {
            if let Some(knob) = field_here(ui) {
                match knob.reset() {
                    Some(cmd) => execute(ui, ctx, cmd),
                    None => ui.notify(format!("{} has no default", knob.param().name)),
                }
            }
        }
        // `K` on a number has nothing to pick, so it types, in place (#466).
        Command::Choose => {
            if let Some(knob) = field_here(ui) {
                type_in_place(ui, ctx, knob);
            }
        }
        Command::TypeValue => {
            if let Some(knob) = field_here(ui) {
                type_in_place(ui, ctx, knob);
            }
        }
        Command::Quit => ui.quit = true,
        // **`:q` detaches, `:qa` stops the engine.** Attaching is the default (#233) and the
        // engine outlives any one view, so the ordinary quit leaves music playing — which is
        // right, and is also why there has to be a second one.
        Command::QuitAll { force } => quit_all(ui, force),
    }
}

/// Quit, and stop the engine — `:qa`.
///
/// **Refused while somebody else is attached**, because stopping the engine ends playback for
/// every client rather than only this one. `engine.status` counts *clients*, including this
/// one, so anything above one is somebody else: another view, a status bar, a `gmuse ctl`
/// mid-call.
///
/// **Clients and not connections**, which is the whole of `HelloParams::session`: this view is
/// three sockets — transport, reads, events — and counting those reported two strangers to a
/// view sitting on its own, so `:qa` refused every time and `:qa!` was the only one that
/// worked. Measured before and after: one TUI is `clients=1, connections=3`.
///
/// `:qa!` goes ahead anyway, which is vim's bang and is what a polling status bar makes
/// necessary — it is attached about as often as not.
///
/// **Detached, this is just `:q`**, and says so rather than reporting a shutdown that no engine
/// received.
fn quit_all(ui: &mut Ui, force: bool) {
    let Some(client) = ui.engine.clone() else {
        ui.quit = true;
        ui.notify("no engine to stop — quitting");
        return;
    };

    if !force {
        let others = client
            .call_within(
                gmuse_proto::request::method::ENGINE_STATUS,
                None,
                std::time::Duration::from_secs(2),
            )
            .ok()
            .and_then(|status| status["clients"].as_u64())
            .unwrap_or(1)
            .saturating_sub(1);
        if others > 0 {
            ui.notify(format!(
                "{others} other client(s) attached — `:qa!` stops the engine anyway"
            ));
            return;
        }
    }

    match client.call_within(
        gmuse_proto::request::method::ENGINE_SHUTDOWN,
        None,
        std::time::Duration::from_secs(2),
    ) {
        Ok(_) => ui.quit = true,
        // **Said rather than quit through.** A `:qa` that closed the view and left the engine
        // playing would look exactly like `:q`, and the next launch would attach to the thing
        // it thought it had stopped.
        Err(e) => ui.notify(format!("the engine did not stop: {e}")),
    }
}

/// Rebuild the library projection and put the cursors back somewhere valid.
///
/// Called whenever membership or ordering changes — a catalog switch, or
/// `smart_artist_sort`. The cursors have to be clamped: the row they pointed at
/// may not exist any more.
/// Every saved view, by name and source, sorted.
///
/// **Asked of the fold, not of a config table** (#119). A saved view is a fact
/// now, so this is a question the library answers — which is why view 6 lists
/// something that syncs.
fn saved_views(ui: &Ui) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = ui
        .listened
        .views
        .values()
        .map(|v| (v.name.clone(), v.source.clone()))
        .collect();
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

/// Why an edit to view 3 was refused.
///
/// Names the escape hatch rather than only saying no: the wish is legitimate,
/// it just cannot be granted while a rule owns the list.
/// How far ahead view 4 projects. `repeat` makes the true answer infinite, so
/// a limit is not a cap on a finite thing — it is the contract.
const UP_NEXT: usize = 200;

/// What would play next, if nothing else were done (#56).
///
/// Costs nothing new: shuffle is a seeded permutation, so `next()` already
/// materialises the whole play order on every call and keeps one element. This
/// reads the rest of it.
///
/// **Attached, the mirror is the whole answer** — #257. The programme the engine plays from
/// is one list, and `read_the_queue` holds a page of it; the pool walk `upcoming` appends
/// after the queue is this view's own guess from its own seed, which the engine never
/// consulted. Drawn after the page it listed the same tracks a second time in an order
/// nothing would play, under a heading that called it what would happen.
fn up_next(ui: &Ui, ctx: &Context<'_>) -> Vec<(crate::model::rows::CopyId, crate::next::Upcoming)> {
    let _ = ctx;
    let mut rows = crate::next::upcoming(&next_input(ui), UP_NEXT);
    if ui.engine.is_some() {
        // **The mirror is the whole page, and the engine says which rows a person queued**
        // — #271. Under one list "queued" and "the pool" are one programme, but the pane's
        // divider and `dd`'s gate still mean what they meant: what you put there, and what
        // follows it. The marks come back with the page, parallel to the rows.
        rows.retain(|(_, from)| *from == crate::next::Upcoming::Queued);
        for (i, row) in rows.iter_mut().enumerate() {
            if !ui.queue_by_hand.get(i).copied().unwrap_or(false) {
                row.1 = crate::next::Upcoming::Pool;
            }
        }
    }
    rows
}

/// The one track that would play next, for a line that has room for one.
///
/// [`up_next`]'s first row, so the transport panel and view 4 cannot disagree — except under
/// `repeat_current`, where the projection is deliberately empty (nothing *else* is coming)
/// and the honest answer to "next" is the track that is playing.
fn what_is_next(ui: &Ui, ctx: &Context<'_>) -> Option<CopyId> {
    if ui.playback.repeat_current {
        return ui.playback.current;
    }
    up_next(ui, ctx).first().map(|(id, _)| *id)
}

/// Whether the row under the cursor in view 4 is one the queue owns.
///
/// Only those can be edited. The rest is a **projection** — the pool's own
/// order, which has no seed that would yield "this permutation but with one
/// track moved", so an edit there has nowhere real to land.
fn queued_at_cursor(ui: &Ui, ctx: &Context<'_>) -> bool {
    up_next(ui, ctx)
        .get(ui.queue_sel)
        .is_some_and(|(_, from)| *from == crate::next::Upcoming::Queued)
}

fn projected(what: &str) -> String {
    format!("that row is what would play next, not a queued one — nothing to {what}")
}

fn rule_owned(what: &str) -> String {
    format!("this playlist is a rule — `:freeze` it to {what} it by hand")
}

/// Open a playlist by name, whichever kind it is.
///
/// A rule and a saved list are both play *sources* (#15), so they share one
/// verb rather than colliding in two. A rule wins a name clash, because it is
/// the one that cannot be renamed from inside the app.
fn open_playlist(ui: &mut Ui, ctx: &Context<'_>, name: &str) {
    if rule(ui, name).is_some() {
        load_smart(ui, ctx, name);
        return;
    }
    // A saved rule the language has moved out from under: say so, rather than
    // "no playlist" about a name view 7 has just shown you.
    if let Some(Err(why)) = saved_rule(ui, name) {
        ui.notify(why);
        return;
    }
    if saved_lists(ui).iter().any(|(n, _)| n == name) {
        load_collection(ui, ctx, name);
        return;
    }
    let known = known_playlists(ui);
    ui.notify(if known.is_empty() {
        "no playlists — `:playlist save <name>` writes the current one".into()
    } else {
        format!("no playlist {name:?} — try one of: {}", known.join(", "))
    });
}

/// Rebuild view 7's rows.
///
/// Rules first, then saved files, each alphabetical — rules change far less
/// often than lists do, so they are the fixed part of the list and keeping
/// them at the top stops the interesting half jumping around as playlists are
/// saved.
fn refresh_playlist_rows(ui: &mut Ui) {
    let mut rows: Vec<PlaylistRow> = Vec::new();
    let mut rules = rules(ui);
    rules.sort_by(|a, b| a.name.cmp(&b.name));
    for rule in rules {
        rows.push(PlaylistRow {
            name: rule.name.clone(),
            detail: rule.question.source(),
            rule: true,
        });
    }
    // **From the fold, not from a directory** (#118). There is no file to fail
    // to read any more, so the "unreadable" row this used to need is gone: a
    // collection either exists as facts or it does not.
    for (name, len) in saved_lists(ui) {
        if rows.iter().any(|r| r.name == name) {
            continue;
        }
        rows.push(PlaylistRow {
            detail: match len {
                1 => "1 track".to_string(),
                n => format!("{n} tracks"),
            },
            name,
            rule: false,
        });
    }
    ui.playlist_rows = rows;
    ui.playlists_sel = ui
        .playlists_sel
        .min(ui.playlist_rows.len().saturating_sub(1));
}

/// Every ordered collection, by name and length — the playlists.
///
/// **A playlist is an ordered collection** (#118), and SKOS says the same:
/// `OrderedCollection` is a subclass of `Collection` that adds a member *list*
/// where the parent has a member *set*. So this is not a separate store to
/// keep in step with anything — it is a question asked of the one the library
/// already holds.
/// The crates — the unordered collections — by name, with how many each holds.
///
/// The other half of [`saved_lists`], which is the ordered ones. Same source, and a
/// collection holding one recording twice holds one.
fn crates(ui: &Ui) -> Vec<(String, usize)> {
    let mut out: Vec<(String, usize)> = ui
        .listened
        .collections
        .iter()
        .filter(|(_, c)| !c.ordered)
        .map(|(id, c)| {
            let n = ui
                .listened
                .entries
                .iter()
                .filter(|(coll, _, _)| coll == id)
                .map(|(_, _, r)| *r)
                .collect::<std::collections::BTreeSet<_>>()
                .len();
            (c.name.clone(), n)
        })
        .collect();
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

fn saved_lists(ui: &Ui) -> Vec<(String, usize)> {
    let mut out: Vec<(String, usize)> = ui
        .listened
        .collections
        .iter()
        .filter(|(_, c)| c.ordered)
        .map(|(id, c)| {
            let n = ui
                .listened
                .entries
                .iter()
                .filter(|(coll, _, _)| coll == id)
                .count();
            (c.name.clone(), n)
        })
        .collect();
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

/// Fill view 3 from a collection's entries.
///
/// **Entries are recordings and view 3 holds copies**, so this is the hop —
/// and a recording the library knows about and this device does not hold is
/// said out loud rather than silently dropped, because a playlist quietly
/// missing three tracks is how you stop trusting it.
///
/// What it no longer does is read a path. The `.m3u8` this replaced named
/// locations, so a playlist saved here and opened on another machine resolved
/// nothing.
fn load_collection(ui: &mut Ui, ctx: &Context<'_>, name: &str) {
    use crate::model::entity::Collection;
    use crate::model::id::Id;

    let id = Id::<Collection>::of_name(name);
    let entries: Vec<_> = ui
        .listened
        .entries
        .iter()
        .filter(|(c, _, _)| *c == id)
        .map(|(_, _, recording)| *recording)
        .collect();
    let held = holdings_here(ctx, &entries);

    let mut missing = 0;
    ui.playlist.clear();
    for recording in entries {
        match held.get(&recording) {
            Some(copy) => ui.playlist.push(*copy),
            None => missing += 1,
        }
    }
    ui.playlist_sel = 0;
    ui.open = Some(Open::Saved(name.to_string()));
    switch_view(ui, View::Playlist);
    select_open_row(ui);
    ui.playlist_pane = Pane::Tracks;
    ui.notify(match missing {
        0 => format!("{name}: {} tracks", ui.playlist.len()),
        n => format!(
            "{name}: {} tracks, {n} not held on this device",
            ui.playlist.len()
        ),
    });
}

/// Every name `:playlist open` would accept.
fn known_playlists(ui: &Ui) -> Vec<String> {
    let mut names: Vec<String> = rules(ui).into_iter().map(|r| r.name).collect();
    for (name, _) in saved_lists(ui) {
        if !names.contains(&name) {
            names.push(name);
        }
    }
    names.sort();
    names
}

fn list_playlists(ui: &mut Ui) {
    let known = known_playlists(ui);
    if !known.is_empty() {
        ui.notify(known.join(", "));
        return;
    }
    ui.notify(if ui.data_dir.is_some() {
        "no playlists yet — `:playlist save <name>` writes the current one"
    } else {
        "no playlists — set `data_dir` in the config"
    });
}

/// What works here, as `key  command` rows.
///
/// The current view's context and `common`, because that is what is actually
/// reachable — and the view's own bindings first, since those are the ones
/// that differ from everywhere else and so the ones worth learning.
fn show_help(ui: &mut Ui) {
    let here = ui.context();
    let mut rows: Vec<String> = Vec::new();
    // In a mode there *is* no fallback, so listing `common` would be listing
    // keys that do nothing — the same rule `lookup` follows.
    for want in [here, crate::cmd::Context::Common] {
        if want == crate::cmd::Context::Common
            && (here == crate::cmd::Context::Common || !here.inherits_common())
        {
            continue;
        }
        for (ctx, key, cmd) in bind::sorted(&ui.bindings) {
            if ctx == want {
                rows.push(format!(
                    "{key}  {}",
                    crate::cmd::describe::describe_all(cmd)
                ));
            }
        }
    }
    ui.help = Some(rows);
    ui.help_scroll = 0;
}

/// The open playlist's history, if it has one.
///
/// Only a *saved* playlist: a rule cannot be edited, so it has nothing to
/// undo, and the library is a projection of the store rather than a list.
fn playlist_key(ui: &Ui) -> Option<crate::undo::Key> {
    match &ui.open {
        Some(Open::Saved(name)) => Some(crate::undo::Key::Playlist(name.clone())),
        _ => None,
    }
}

/// Which list `u` and `^r` act on: the one you are looking at.
fn undo_key(ui: &Ui) -> Option<crate::undo::Key> {
    match ui.view() {
        View::Playlist => playlist_key(ui),
        View::Queue => Some(crate::undo::Key::Queue),
        _ => None,
    }
}

/// Which list a command *changes* — which is not always the one on screen.
///
/// `a` in the library adds to the open playlist, so recording by view would
/// have filed that edit under nothing and left it un-undoable. What a command
/// edits is a property of the command.
fn edited_key(ui: &Ui, cmd: &Command) -> Option<crate::undo::Key> {
    match cmd {
        Command::Add {
            target: AddTarget::Playlist,
            ..
        } => playlist_key(ui),
        Command::Add {
            target: AddTarget::Queue | AddTarget::QueueNext,
            ..
        } => Some(crate::undo::Key::Queue),
        // Emptying is the largest edit the queue has, so it is the one that most needs `u`.
        Command::ClearQueue => Some(crate::undo::Key::Queue),

        Command::Remove | Command::RemoveToEnd | Command::Put { .. } => undo_key(ui),
        _ => None,
    }
}

fn snapshot_of(ui: &Ui, key: &crate::undo::Key) -> crate::undo::Snapshot {
    match key {
        crate::undo::Key::Queue => crate::undo::Snapshot {
            entries: ui.queue.entries().copied().collect(),
            selected: ui.queue_sel,
        },
        crate::undo::Key::Playlist(_) => crate::undo::Snapshot {
            entries: ui.playlist.entries().to_vec(),
            selected: ui.playlist_sel,
        },
    }
}

/// Remember the list as it is, before changing it.
///
/// Called from `execute` for every editing command rather than inside each
/// one, so a new edit cannot forget to be undoable — which is the failure that
/// makes an undo stack worse than none, because it is trusted until the once
/// it is not.
fn remember(ui: &mut Ui, cmd: &Command) {
    if let Some(key) = edited_key(ui, cmd) {
        // **Not the engine's programme** — #271. A snapshot here is the mirrored page, and
        // restoring one would send it back as the whole programme. `dd` leaves its rows in
        // the register, which `p` puts back; the rest has no undo yet, and says so.
        if key == crate::undo::Key::Queue && ui.engine.is_some() {
            return;
        }
        let now = snapshot_of(ui, &key);
        ui.undo.record(key, now);
    }
}

/// `u` and `^r`.
fn step_history(ui: &mut Ui, ctx: &Context<'_>, back: bool) {
    let Some(key) = undo_key(ui) else {
        ui.notify("nothing here keeps an undo history");
        return;
    };
    if key == crate::undo::Key::Queue && ui.engine.is_some() {
        ui.notify("the engine's programme has no undo yet — `p` puts back what `dd` took");
        return;
    }
    let now = snapshot_of(ui, &key);
    let step = if back {
        ui.undo.undo(&key, now)
    } else {
        ui.undo.redo(&key, now)
    };
    let Some(step) = step else {
        ui.notify(if back {
            "already at the oldest change"
        } else {
            "already at the newest change"
        });
        return;
    };

    match key {
        crate::undo::Key::Queue => {
            ui.queue.clear();
            for id in &step.entries {
                ui.queue.push_back(*id);
            }
            ui.queue_sel = step.selected.min(ui.queue.len().saturating_sub(1));
        }
        crate::undo::Key::Playlist(_) => {
            ui.playlist.clear();
            for id in &step.entries {
                ui.playlist.push(*id);
            }
            ui.playlist_sel = step.selected.min(ui.playlist.len().saturating_sub(1));
            // An undo is an edit like any other: the file follows.
            persist_open(ui, ctx);
        }
    }
    ui.notify(if back { "undo" } else { "redo" });
}

/// The rows `n` from the cursor covers, in whichever list is focused.
fn rows_at_cursor(ui: &Ui, n: usize) -> Vec<CopyId> {
    let (entries, at) = match ui.view() {
        View::Playlist if ui.playlist_pane == Pane::Tracks => {
            (ui.playlist.entries().to_vec(), ui.playlist_sel)
        }
        View::Playlist => return Vec::new(),
        View::Queue => (ui.queue.entries().copied().collect(), ui.queue_sel),
        View::Tree if ui.levels().is_flat() => (ui.library.sorted().to_vec(), sorted_cursor(ui)),
        // **A node is everything under it**, as `a` and `e` already read the tree: `yy` on
        // an artist yanks the artist. The count is a number of *rows*, and a closed node is
        // one row however many tracks it covers, so it does not multiply here.
        View::Tree => return ui.tree.tracks_for(&ui.library),
        _ => return Vec::new(),
    };
    entries.into_iter().skip(at).take(n).collect()
}

/// `yy` — copy without removing.
///
/// Works in the library too, not only in a playlist: yanking from view 2 and
/// putting into a playlist is the same act as `a`, spelled the way vim spells
/// it, and refusing it would be arbitrary.
fn yank_rows(ui: &mut Ui, ctx: &Context<'_>, n: usize) {
    let rows = rows_at_cursor(ui, n);
    if rows.is_empty() {
        ui.notify("nothing to yank here");
        return;
    }
    let count = rows.len();
    ui.register = rows;
    let _ = ctx;
    ui.notify(match count {
        1 => "yanked 1 track".to_string(),
        n => format!("yanked {n} tracks"),
    });
}

/// `p` / `P` — put the register after or before the cursor.
///
/// Only into a list that holds tracks of its own. The library is a projection
/// of the store, so there is nothing to put *into* — §4 makes that a rebuild,
/// not an edit.
fn put_rows(ui: &mut Ui, ctx: &Context<'_>, before: bool, times: usize) {
    if ui.register.is_empty() {
        ui.notify("the register is empty — `yy` or `dd` fills it");
        return;
    }
    let rows: Vec<CopyId> = ui
        .register
        .iter()
        .cycle()
        .take(ui.register.len() * times.max(1))
        .copied()
        .collect();
    let count = rows.len();

    match ui.view() {
        View::Playlist if ui.playlist_pane == Pane::Tree => {
            ui.notify("put into the tracks — `tab` moves there")
        }
        View::Playlist if ui.open.as_ref().is_some_and(Open::is_rule) => {
            ui.notify(rule_owned("put into"))
        }
        View::Playlist if ui.open.is_none() => {
            ui.notify("no playlist open — `:playlist new <name>` starts one")
        }
        View::Playlist => {
            // After the cursor, or before it — vim's `p` and `P`. That is what
            // makes `dd` then `p` swap a track with the next one.
            let at = if ui.playlist.is_empty() {
                0
            } else if before {
                ui.playlist_sel
            } else {
                ui.playlist_sel + 1
            };
            for (i, id) in rows.into_iter().enumerate() {
                ui.playlist.insert(at + i, id);
            }
            // The cursor follows what was put, as vim's does.
            ui.playlist_sel = at;
            persist_open(ui, ctx);
            ui.notify(format!("put {count}"));
        }
        // **Named by token, when the engine holds the programme** — #271. `p` is "right
        // after the row under the cursor", `P` "right after the one above it" — and above
        // the first row is what is sounding, which the engine anchors on when no token is
        // given. Editing the mirror instead and sending it back as `queue.set` replaced
        // the programme with the page.
        View::Queue if ui.engine.is_some() => {
            let after = if ui.queue.is_empty() {
                None
            } else if before {
                ui.queue_sel
                    .checked_sub(1)
                    .and_then(|i| ui.queue_tokens.get(i).copied())
            } else {
                ui.queue_tokens.get(ui.queue_sel).copied()
            };
            enqueue_with_the_engine(ui, ctx, &rows, true, after);
            read_the_queue(ui, ctx);
            ui.notify(format!("put {count}"));
        }
        View::Queue => {
            let at = if ui.queue.is_empty() {
                0
            } else if before {
                ui.queue_sel
            } else {
                ui.queue_sel + 1
            };
            for (i, id) in rows.into_iter().enumerate() {
                ui.queue.insert(at + i, id);
            }
            ui.queue_sel = at;
            ui.notify(format!("put {count}"));
        }
        // **Into the view — which is into the facts that make it** (#96). The library is
        // a projection and has no list to put a row into; a composed view does, by
        // asserting what it is composed of. `yy` over Aphex Twin in the whole library,
        // `:view in="Dance"`, `p`: the register is filed. Before or after means nothing to
        // a set, and neither does putting it twice, so the register goes once, as it is.
        View::Tree if ui.composed.is_empty() => {
            ui.notify("the library is a projection — `:view in=\"…\"` first, then `p` puts into it")
        }
        View::Tree => add_to_view(ui, ctx, &ui.register.clone()),
        _ => ui.notify("nothing to put into here"),
    }
}

/// Remove `n` rows from the cursor down, in whichever list is focused.
///
/// Removing repeatedly at the same index is what "the next one moves up under
/// the cursor" means, so this needs no index arithmetic. `Playlist::remove`
/// bounds-checks and returns `None`, so an overrunning count is already safe;
/// the `break` only saves spinning through a large one.
fn remove_rows(ui: &mut Ui, ctx: &Context<'_>, n: usize) {
    match ui.view() {
        View::Playlist if ui.playlist_pane == Pane::Tree => {
            ui.notify("that removes a track — `:playlist delete` is not a thing yet")
        }
        View::Playlist if ui.open.as_ref().is_some_and(Open::is_rule) => {
            ui.notify(rule_owned("remove from"))
        }
        View::Playlist => {
            // `dd` cuts: the rows land in the register, so `dd` … `p` moves
            // them — here, or into another playlist.
            ui.register = rows_at_cursor(ui, n);
            for _ in 0..n {
                if ui.playlist.remove(ui.playlist_sel).is_none() {
                    break;
                }
            }
            ui.playlist_sel = ui.playlist_sel.min(ui.playlist.len().saturating_sub(1));
            persist_open(ui, ctx);
        }
        View::Queue if !queued_at_cursor(ui, ctx) => ui.notify(projected("remove")),
        // **By token** — #271, see `p` above. The register still takes the rows, so `p`
        // puts back what `dd` took, which is the undo the engine's programme has.
        View::Queue if ui.engine.is_some() => {
            ui.register = rows_at_cursor(ui, n);
            let tokens: Vec<u64> = ui
                .queue_tokens
                .iter()
                .skip(ui.queue_sel)
                .take(n)
                .copied()
                .collect();
            remove_with_the_engine(ui, tokens);
            read_the_queue(ui, ctx);
            ui.queue_sel = ui.queue_sel.min(ui.queue.len().saturating_sub(1));
        }
        View::Queue => {
            ui.register = rows_at_cursor(ui, n);
            for _ in 0..n {
                if ui.queue.remove(ui.queue_sel).is_none() {
                    break;
                }
            }
            ui.queue_sel = ui.queue_sel.min(ui.queue.len().saturating_sub(1));
        }
        // **The panel: `dd` on a "filed in" row unfiles what the page stands for.** The
        // page is not a list, so nothing lands in the register; `a` is the way back.
        View::Info => unfile_at_cursor(ui, ctx),
        View::Tree if ui.composed.is_empty() => ui.notify(
            "the library is a projection — `:view in=\"…\"` first, then `dd` takes out of it",
        ),
        // **Out of the view, by retracting what put it there** — and into the register, so
        // `p` is the undo. The refusals are `p`'s, said the other way round.
        View::Tree => {
            // **Whether a view can be edited does not depend on the cursor** (#96), so
            // an empty selection still reaches the refusal — and does not empty the
            // register on the way.
            let rows = rows_at_cursor(ui, n);
            if !rows.is_empty() {
                ui.register = rows.clone();
            }
            remove_from_view(ui, ctx, &rows);
        }
        _ => ui.notify("nothing to remove here"),
    }
}

/// Start an empty playlist and open it.
///
/// The alternative to an invisible scratch list: adding to a playlist means
/// adding to *the one you picked*, so there has to be a way to pick a new one.
fn new_playlist(ui: &mut Ui, ctx: &Context<'_>, name: &str) {
    let Some(()) = ui.data_dir.as_ref().map(|_| ()) else {
        ui.notify("nowhere to keep playlists — set `data_dir` in the config");
        return;
    };
    if saved_lists(ui).iter().any(|(n, _)| n == name) || rule(ui, name).is_some() {
        ui.notify(format!("{name} already exists — `:playlist open {name}`"));
        return;
    }
    // **Named before it holds anything**, so it survives a crash and so it
    // appears in the list. `CollectionNamed` on its own is a legitimate
    // collection with no entries — the fold has always allowed that, and it is
    // what an empty playlist is.
    let id = crate::model::id::Id::<crate::model::entity::Collection>::of_name(name);
    let now = crate::history::now_ms();
    let named = name.to_string();
    record(ui, now, move |log| {
        log.name_collection(now, id, &named, true);
    });
    ui.playlist.clear();
    ui.playlist_sel = 0;
    ui.open = Some(Open::Saved(name.to_string()));
    refresh_playlist_rows(ui);
    select_open_row(ui);
    switch_view(ui, View::Playlist);
    ui.playlist_pane = Pane::Tracks;
    let _ = ctx;
    ui.notify(format!("{name}: empty — add with `y`"));
}

/// Put the left pane's cursor on whatever is open.
fn select_open_row(ui: &mut Ui) {
    if let Some(open) = &ui.open
        && let Some(i) = ui.playlist_rows.iter().position(|r| r.name == open.name())
    {
        ui.playlists_sel = i;
    }
}

/// **This machine's device**, as every writer here derives it — #349.
///
/// What a playlist's keeper is compared with: one adopted here is kept by this
/// device and is ours to edit.
fn this_device() -> crate::model::id::Id<crate::model::entity::Device> {
    static DEVICE: std::sync::OnceLock<crate::model::id::Id<crate::model::entity::Device>> =
        std::sync::OnceLock::new();
    *DEVICE.get_or_init(|| {
        let machine = crate::events::machine_id(&crate::config::default_state_dir());
        crate::model::id::Id::derived(machine.as_bytes())
    })
}

/// Write the open playlist back to its file.
///
/// Called after every edit rather than at exit: the same rule ratings and
/// plays follow, and for the same reason — losing what you meant is worse
/// than the cost of a write.
fn persist_open(ui: &mut Ui, ctx: &Context<'_>) {
    use crate::model::entity::Collection;
    use crate::model::id::Id;
    use crate::model::ord::OrdKey;

    let Some(Open::Saved(name)) = ui.open.clone() else {
        return;
    };
    if ui.data_dir.is_none() {
        return;
    }
    let id = Id::<Collection>::of_name(&name);
    // **Not ours to edit** — #349. A playlist another device keeps (a Plexamp one,
    // mirrored here) is decided there, and an edit made here would be undone by the
    // next mirror without a word. So the edit is refused and the screen goes back
    // to what the log says, rather than showing a change that was never kept.
    if ui
        .listened
        .collections_kept
        .get(&id)
        .is_some_and(|keeper| *keeper != this_device())
    {
        open_playlist(ui, ctx, &name);
        ui.notify(format!(
            "{name} is kept by another device (Plex) — edit it there, or adopt it: \
             `gmuse-tools plex adopt {name:?}`"
        ));
        return;
    }
    let rows: &dyn Listing = ctx.library;
    let desired: Vec<_> = ui
        .playlist
        .entries()
        .iter()
        .filter_map(|copy| rows.recording_of(*copy))
        .collect();
    let existing: Vec<(OrdKey, _)> = ui
        .listened
        .entries
        .iter()
        .filter(|(c, _, _)| *c == id)
        .map(|(_, ord, recording)| (ord.clone(), *recording))
        .collect();

    // **A diff, not a rewrite**, and this is what the fractional index is for
    // (`model/ord.rs`). Retracting every entry and re-adding the list would be
    // correct and would cost two facts per track on every edit — a hundred-
    // track playlist losing one row would append two hundred facts.
    //
    // A greedy alignment instead: walk the desired list against the existing
    // one, keep an entry's key where the recording still matches, mint a key
    // between its neighbours where it does not, and retract whatever is left
    // over. Deleting and inserting — which is all `y`, `p` and `D` do — then
    // cost one fact each. A wholesale reorder degrades to retract-and-add,
    // which is honest: nothing about the old keys describes the new order.
    let mut adds: Vec<(OrdKey, _)> = Vec::new();
    let mut kept = vec![false; existing.len()];
    let mut at = 0usize;
    let mut last: Option<OrdKey> = None;
    for recording in &desired {
        if let Some(i) = existing[at..].iter().position(|(_, r)| r == recording) {
            let i = at + i;
            kept[i] = true;
            last = Some(existing[i].0.clone());
            at = i + 1;
        } else {
            let next = existing[at..].first().map(|(k, _)| k.clone());
            let k = OrdKey::between(last.as_ref(), next.as_ref());
            adds.push((k.clone(), *recording));
            last = Some(k);
        }
    }
    let drops: Vec<_> = existing
        .iter()
        .zip(&kept)
        .filter(|(_, keep)| !**keep)
        .map(|((ord, recording), _)| (ord.clone(), *recording))
        .collect();

    if adds.is_empty() && drops.is_empty() {
        return;
    }
    let now = crate::history::now_ms();
    record(ui, now, move |log| {
        for (ord, recording) in &drops {
            log.remove_from_collection(now, id, *recording, ord.clone());
        }
        for (ord, recording) in &adds {
            log.add_to_collection(now, id, *recording, ord.clone());
        }
    });
    refresh_playlist_rows(ui);
}

/// Copy the open playlist under a new name.
fn save_playlist(ui: &mut Ui, ctx: &Context<'_>, name: &str) {
    let Some(()) = ui.data_dir.as_ref().map(|_| ()) else {
        ui.notify("nowhere to save playlists — set `data_dir` in the config");
        return;
    };
    if ui.playlist.is_empty() {
        ui.notify("the playlist is empty — nothing to save");
        return;
    }
    // **Entries are recordings, and view 3 holds copies.** A recording with
    // two copies contributes one entry, so saving may file fewer than it
    // shows — and the count says what was filed.
    let rows: &dyn Listing = ctx.library;
    let members: Vec<_> = ui
        .playlist
        .entries()
        .iter()
        .filter_map(|id| rows.recording_of(*id))
        .collect();

    let filed = file_playlist(ui, name, members);

    // Saving over an existing playlist replaces what the name means, so its
    // undo history no longer describes anything — `u` would restore a list
    // this name never held.
    ui.undo
        .forget(&crate::undo::Key::Playlist(name.to_string()));
    // Saving a rule-defined list writes what it *currently* holds and detaches
    // it, which is what `:freeze` does — so say so rather than leaving the
    // title claiming a rule still owns it.
    let was = ui.open.replace(Open::Saved(name.to_string()));
    refresh_playlist_rows(ui);
    ui.notify(match was {
        Some(Open::Rule(rule)) => format!("saved {filed} tracks as {name}, a copy of {rule}"),
        _ => format!("saved {filed} tracks as {name}"),
    });
}

/// **Write these recordings down as the playlist `name`, in this order.** Returns how many.
///
/// Shared by `:playlist save` and `:queue save` (#321), so a playlist is filed one way.
fn file_playlist(
    ui: &mut Ui,
    name: &str,
    members: Vec<crate::model::id::Id<crate::model::entity::Recording>>,
) -> usize {
    let id = crate::model::id::Id::<crate::model::entity::Collection>::of_name(name);
    let now = crate::history::now_ms();
    let filed = members.len();
    let named = name.to_string();
    record(ui, now, move |log| {
        log.name_collection(now, id, &named, true);
        // **Spread keys, because the order is the point.** A fractional index
        // means inserting between two entries later mints a key between theirs
        // and rewrites nothing — see `model/ord.rs`.
        let mut key: Option<crate::model::ord::OrdKey> = None;
        for recording in &members {
            let k = crate::model::ord::OrdKey::between(key.as_ref(), None);
            log.add_to_collection(now, id, *recording, k.clone());
            key = Some(k);
        }
    });
    filed
}

/// **`:queue save <name>`: what was queued by hand, as a saved playlist** — #321.
///
/// The queue does not outlive the engine; this is how one worth keeping becomes something that
/// does. **Only what a person queued**, not the programme behind it: a shuffled library is not
/// a list anybody made. **A new name only.** `:playlist save` overwrites, because saving the
/// open list under its own name is the ordinary case; here an existing name is far more
/// likely a collision than an intent, and a playlist overwritten by a queue is not undone.
fn save_queue(ui: &mut Ui, ctx: &Context<'_>, name: &str) {
    if ui.data_dir.is_none() {
        ui.notify("nowhere to save playlists — set `data_dir` in the config");
        return;
    }
    if saved_lists(ui).iter().any(|(n, _)| n == name) || rule(ui, name).is_some() {
        ui.notify(format!("{name} already exists — choose another name"));
        return;
    }
    let members = match hand_queued(ui, ctx) {
        Ok(members) => members,
        Err(why) => {
            ui.notify(why);
            return;
        }
    };
    if members.is_empty() {
        ui.notify("nothing queued by hand — nothing to save");
        return;
    }
    let filed = file_playlist(ui, name, members);
    refresh_playlist_rows(ui);
    ui.notify(format!("saved {filed} queued track(s) as {name}"));
}

/// **What a person queued, from what is playing onward**, as recordings.
///
/// Detached, the view's queue *is* what was queued by hand. Attached, the engine's programme
/// is one list and marks the entries a person put there (#271); the mirror holds one page of
/// it, so this pages the whole of it rather than trusting a page to hold a long queue.
fn hand_queued(
    ui: &Ui,
    ctx: &Context<'_>,
) -> Result<Vec<crate::model::id::Id<crate::model::entity::Recording>>, String> {
    let Some(client) = ui.engine.clone() else {
        let rows: &dyn Listing = ctx.library;
        return Ok(ui
            .queue
            .entries()
            .filter_map(|id| rows.recording_of(*id))
            .collect());
    };
    hand_queued_in_pages(|from| {
        let mut params = serde_json::json!({ "limit": 1_000 });
        if let Some(token) = from {
            params["from"] = serde_json::json!(token);
        }
        client
            .call_within(
                gmuse_proto::request::method::QUEUE_GET,
                Some(params),
                std::time::Duration::from_secs(5),
            )
            .map_err(|e| format!("could not read the queue: {e}"))
    })
}

/// **The marked entries of every page, in order**, asking for the next page by the token the
/// last one named. `fetch` is `queue.get` from a token, so a test can hand pages over directly.
fn hand_queued_in_pages(
    mut fetch: impl FnMut(Option<u64>) -> Result<serde_json::Value, String>,
) -> Result<Vec<crate::model::id::Id<crate::model::entity::Recording>>, String> {
    let mut out = Vec::new();
    let mut from: Option<u64> = None;
    // **Bounded**, because a page that named itself as next would loop for ever. A thousand
    // pages of a thousand is a million entries, which no library here approaches.
    for _ in 0..1_000 {
        let page = fetch(from)?;
        let entries = page["entries"].as_array().cloned().unwrap_or_default();
        let marks = page["by_hand"].as_array().cloned().unwrap_or_default();
        for (entry, mark) in entries.iter().zip(&marks) {
            if mark.as_bool() == Some(true)
                && let Some(id) = entry
                    .as_str()
                    .and_then(|s| s.parse::<uuid::Uuid>().ok())
                    .map(crate::model::id::Id::from_uuid)
            {
                out.push(id);
            }
        }
        match page["next"].as_u64() {
            Some(next) if Some(next) != from => from = Some(next),
            _ => return Ok(out),
        }
    }
    Ok(out)
}

/// Every row the library holds, in one pass.
///
/// A filter and a catalog both narrow **a set of rows**, and the set is the
/// caller's to supply — which is what lets them stop knowing where rows come
/// from (#86). Built here rather than taken as an iterator so a smart
/// playlist and a catalog see the same list.
fn all_rows(ctx: &Context<'_>) -> Vec<CopyId> {
    let rows: &dyn Listing = ctx.library;
    rows.rows()
}

/// Every rule there is to open: the config's, then the log's — #323.
///
/// **The config wins a name both define.** It is the one a person can see they
/// wrote, and `:playlist rule` refuses a config name, so a clash only arrives
/// from another device — where silently preferring the synced one would make
/// editing `config.toml` appear to do nothing.
///
/// A saved rule that no longer parses is left out here and reported by
/// [`saved_rule`] when somebody asks for it by name.
fn rules(ui: &Ui) -> Vec<crate::smart::SmartPlaylist> {
    let mut out: Vec<_> = ui.playlists.all().cloned().collect();
    for saved in ui.listened.rules.values() {
        if out.iter().any(|r| r.name == saved.name) {
            continue;
        }
        if let Ok(rule) = crate::smart::SmartPlaylist::saved(saved) {
            out.push(rule);
        }
    }
    out
}

/// One rule by name, wherever it was written.
fn rule(ui: &Ui, name: &str) -> Option<crate::smart::SmartPlaylist> {
    ui.playlists
        .get(name)
        .cloned()
        .or_else(|| saved_rule(ui, name).and_then(Result::ok))
}

/// The rule the log holds under `name`, read back — `None` if it holds none.
fn saved_rule(ui: &Ui, name: &str) -> Option<Result<crate::smart::SmartPlaylist, String>> {
    let id = crate::model::id::Id::<crate::model::entity::Rule>::of_name(name);
    ui.listened
        .rules
        .get(&id)
        .map(crate::smart::SmartPlaylist::saved)
}

/// `:playlist rule <name> [sort <keys>]` — keep the composed view as a rule (#323).
///
/// **The question, where `:freeze` keeps the answer.** What is stored is the
/// view's source line, the stack `:view` shows, so the rule holds what you were
/// looking at and stays live: rate a track and it joins, exactly as it would in
/// a `[playlists]` table.
///
/// Saying it again under the same name rewrites it — a rule is one definition,
/// not a list to add to — and that is the way to change one's order.
fn save_rule(ui: &mut Ui, name: &str, sort: Option<crate::query::sort::Sort>) {
    let name = name.trim();
    if ui.data_dir.is_none() {
        ui.notify("saving a rule needs somewhere to record it — set `data_dir` in the config");
        return;
    }
    if ui.composed.is_empty() {
        ui.notify(
            "nothing composed to keep — `:view rating>=4` first, then `:playlist rule <name>`",
        );
        return;
    }
    // **Refused rather than shadowed.** The config would win, so the saved rule
    // would be written and never seen — a save that does nothing is worse than one
    // that says no.
    if ui.playlists.get(name).is_some() {
        ui.notify(format!(
            "{name} is a rule in config.toml — edit it there, or choose another name"
        ));
        return;
    }
    if saved_lists(ui).iter().any(|(n, _)| n == name) {
        ui.notify(format!("{name} is a saved playlist — choose another name"));
        return;
    }
    let source = ui.composed.label();
    let order = sort.as_ref().map(|s| s.source.clone()).unwrap_or_default();
    let id = crate::model::id::Id::<crate::model::entity::Rule>::of_name(name);
    let now = crate::history::now_ms();
    let (named, stored, ordered) = (name.to_string(), source.clone(), order.clone());
    record(ui, now, move |log| {
        log.save_rule(now, id, &named, &stored, &ordered);
    });
    refresh_playlist_rows(ui);
    let said = if order.is_empty() {
        format!("saved rule {name}: {source}")
    } else {
        format!("saved rule {name}: {source}, sorted by {order}")
    };
    ui.audit.line("rule", &said);
    ui.notify(said);
}

/// `:playlist drop <name>` — delete a rule `:playlist rule` saved.
///
/// Only a saved one. A config table is the player's to read and not to rewrite,
/// and a drop that came back on the next launch would be the worst answer.
fn drop_rule(ui: &mut Ui, name: &str) {
    let name = name.trim();
    if ui.playlists.get(name).is_some() {
        ui.notify(format!("{name} is a rule in config.toml — remove it there"));
        return;
    }
    if saved_rule(ui, name).is_none() {
        ui.notify(if saved_lists(ui).iter().any(|(n, _)| n == name) {
            format!("{name} is a saved playlist, not a rule")
        } else {
            format!("no saved rule {name:?}")
        });
        return;
    }
    let id = crate::model::id::Id::<crate::model::entity::Rule>::of_name(name);
    let now = crate::history::now_ms();
    record(ui, now, move |log| log.drop_rule(now, id));
    // **What view 3 holds stays**, because it is on screen and somebody may be
    // playing from it — but it is no longer a rule, so nothing will refresh it
    // and nothing should claim it is one.
    if matches!(&ui.open, Some(Open::Rule(open)) if open == name) {
        ui.open = None;
    }
    refresh_playlist_rows(ui);
    let said = format!("dropped rule {name}");
    ui.audit.line("rule", &said);
    ui.notify(said);
}

/// Fill view 3 from a named smart playlist.
fn load_smart(ui: &mut Ui, ctx: &Context<'_>, name: &str) {
    let Some(spec) = rule(ui, name) else {
        return;
    };
    let ids = spec.members(ctx.library, &all_rows(ctx), &*ui.listened, ui.sort_env());
    let count = ids.len();
    // An empty result is the confusing case, so it says what the rule was
    // rather than leaving you to go and read the config — and, for a saved
    // rule naming a view that has gone, why it could not be answered at all.
    let said = if let Some(why) = spec.trouble(ctx.library, &*ui.listened, ui.sort_env()) {
        format!("{name}: {why}")
    } else if count == 0 {
        format!("{name}: nothing matches {}", spec.rule_label())
    } else {
        format!("{name}: {count} tracks")
    };
    ui.playlist.clear();
    for id in ids {
        ui.playlist.push(id);
    }
    ui.playlist_sel = 0;
    ui.open = Some(Open::Rule(name.to_string()));
    switch_view(ui, View::Playlist);
    select_open_row(ui);
    ui.playlist_pane = Pane::Tracks;
    ui.notify(said);
}

/// Recompute the loaded smart playlist, if there is one.
///
/// Called after anything that can change what the rule answers — a play, a
/// rating, a rescan. §15 settled that a smart playlist is a *live query*, and
/// this is what keeps that true without re-evaluating it on every redraw.
///
/// The cursor is kept where it was rather than reset: a list that jumped to
/// the top whenever a play count ticked over would be unusable.
fn refresh_smart(ui: &mut Ui, ctx: &Context<'_>) {
    let Some(Open::Rule(name)) = ui.open.clone() else {
        return;
    };
    let Some(spec) = rule(ui, &name) else {
        return;
    };
    ui.rule_answers += 1;
    let ids = rule_members(
        ui.engine.as_ref(),
        &spec,
        ctx.library,
        &all_rows(ctx),
        &*ui.listened,
        ui.sort_env(),
    );
    ui.playlist.clear();
    for id in ids {
        ui.playlist.push(id);
    }
    ui.playlist_sel = ui.playlist_sel.min(ui.playlist.len().saturating_sub(1));
}

/// **A rule's tracks, asked of whoever holds the library** — #326.
///
/// A rule saved from the player is a composed view, and an attached view's views are
/// resolved by the librarian (#261) — so this one is too. Resolved here it read every row
/// over the socket, ~0.5 s an answer on the draw thread, and a rating paid that before the
/// screen could redraw. A config rule's `where` stays here: it filters copy by copy, which
/// is not how a view resolves, so sending it as one would change what it answers.
///
/// A rule naming a saved view that has gone holds nothing either way: the librarian selects
/// no rows for it, and [`crate::smart::SmartPlaylist::trouble`] is what says why.
pub fn rule_members(
    engine: Option<&std::sync::Arc<gmuse_client::Client>>,
    spec: &crate::smart::SmartPlaylist,
    rows: &dyn Listing,
    all: &[CopyId],
    defs: &dyn crate::view::Definitions,
    env: crate::query::sort::SortEnv<'_>,
) -> Vec<CopyId> {
    let (Some(client), crate::smart::Question::View(stack)) = (engine, &spec.question) else {
        return spec.members(rows, all, defs, env);
    };
    let asked = crate::ui::holding_remote::Remote::showing(
        std::sync::Arc::clone(client),
        crate::ui::holding_remote::Showing {
            view: (!stack.is_empty()).then(|| stack.label()),
            levels: Some(Vec::new()),
        },
    );
    let held: std::collections::HashSet<CopyId> = Listing::rows(&asked).into_iter().collect();
    spec.ordered(&held, all, rows, env)
}

/// `:export <path>` — write what view 3 holds as an `.m3u8`.
///
/// **The only thing m3u is for** (#118). It was the playlist's storage, which
/// made a path authoritative for what a list contained — save here, open on
/// another machine, resolve nothing. A playlist is an ordered collection now,
/// and this is how one leaves the building: for a DJ program, a car stereo,
/// anything that reads the standard format.
///
/// One-way by construction. Nothing reads an `.m3u8` back as authority, so an
/// exported file going stale costs nothing and cannot re-key a list by
/// location.
fn export(ui: &mut Ui, ctx: &Context<'_>, path: &str) {
    if ui.playlist.is_empty() {
        ui.notify("nothing open to export");
        return;
    }
    let rows: &dyn Listing = ctx.library;
    // What to *say* is a row; where the file *is* is a holding. Two questions,
    // asked at the moment of writing and neither answer kept (#86). A track
    // this device does not hold has no location to write, so it is left out
    // and counted.
    let listed: Vec<_> = ui
        .playlist
        .entries()
        .iter()
        .filter_map(|id| Some((rows.listed(*id)?, rows.playable(*id)?)))
        .collect();
    let tracks: Vec<crate::m3u::Entry<'_>> = listed
        .iter()
        .map(|(row, at)| crate::m3u::Entry {
            locator: std::path::Path::new(&at.locator),
            who: row.artist.as_deref().unwrap_or(&row.file_under),
            title: &row.title,
            duration: std::time::Duration::from_millis(row.duration_ms),
        })
        .collect();
    let missing = ui.playlist.len() - tracks.len();
    let at = crate::config::expand_tilde(std::path::Path::new(path));
    match crate::m3u::write(&at, &tracks) {
        Ok(()) => {
            ui.audit
                .line("export", &format!("{} to {}", tracks.len(), at.display()));
            ui.notify(match missing {
                0 => format!("exported {} tracks to {}", tracks.len(), at.display()),
                n => format!(
                    "exported {} tracks to {}, {n} not held here",
                    tracks.len(),
                    at.display()
                ),
            });
        }
        Err(e) => ui.notify(e.to_string()),
    }
}

/// `:view save <name>` — name what is composed, as a fact.
///
/// **A definition, where `:collect` writes a list** (#119). The two are the
/// pair the whole design turns on: a saved view is intensional and stays
/// current as the library changes, a collection is extensional and stays put.
/// Freezing one into the other is `:collect`, and it only goes that way.
///
/// What is stored is the **source line**, so it is diffable, it is what you
/// typed, and it round-trips through the same parser the `:` line uses.
fn save_view(ui: &mut Ui, name: &str) {
    let name = name.trim();
    if name.is_empty() {
        ui.notify("a view needs a name");
        return;
    }
    if ui.composed.is_empty() {
        ui.notify("nothing composed to save");
        return;
    }
    if ui.data_dir.is_none() {
        ui.notify("saving a view needs somewhere to record it");
        return;
    }
    let source = ui.composed.label();
    // **Refused rather than saved and left to fail at use.** A view that names
    // itself is the one cycle somebody creates by accident, and catching it
    // here costs nothing.
    if source.contains(&format!("saved={name:?}")) {
        ui.notify(format!("{name} would name itself"));
        return;
    }
    let id = crate::model::id::Id::<crate::model::entity::View>::of_name(name);
    let now = crate::history::now_ms();
    let stored = source.clone();
    let named = name.to_string();
    record(ui, now, move |log| {
        log.save_view(now, id, &named, &stored);
    });
    ui.audit.line("view", &format!("saved {name} as {source}"));
    ui.notify(format!("saved {name}: {source}"));
}

/// `:freeze <name>` — a question becomes an answer somebody kept.
///
/// **The crossing between the two kinds of view** (#95, `query-language.md`
/// §3). A dynamic view is a question and stays current as the library changes;
/// a frozen one is what the answer was at a moment, and stays put.
///
/// Two gestures, one verb, and which you get depends on whether the name
/// already means something:
///
/// - **not yet frozen** — materialise the composed view, recording the query
///   it came from. That is `:collect`, and this is its name when the point is
///   the crossing rather than the filing.
/// - **already frozen** — re-run *what it was frozen from* and say what
///   changed. Without the recorded source that is a retype; with it, drift is
///   one keystroke to see and one to take.
///
/// **Order comes from the view's shape**, as it does for `:collect`: a
/// sequence keeps its running order, a set has none to keep. The sort you were
/// looking at is deliberately not copied — a sort is a presentation (#97), and
/// storing it as entry positions would make a display choice into a fact about
/// the list.
fn freeze(ui: &mut Ui, ctx: &Context<'_>, name: &str) {
    use crate::model::entity::Collection;
    use crate::model::id::Id;

    let name = name.trim();
    if name.is_empty() {
        ui.notify("a collection needs a name");
        return;
    }
    let id = Id::<Collection>::of_name(name);
    let Some(source) = ui
        .listened
        .collections
        .get(&id)
        .and_then(|c| c.from.clone())
    else {
        // **A rule open in view 3 is a question too**, and freezing it is the
        // same crossing. It was two gestures before — `:freeze` then
        // `:playlist save <name>`, because the first had nowhere to put the
        // answer — and a name is what it was missing.
        if let Some(Open::Rule(rule)) = ui.open.clone() {
            freeze_open_rule(ui, ctx, name, &rule);
            return;
        }
        // Otherwise this is the first crossing for the composed view.
        collect(ui, ctx, name);
        return;
    };

    // **Re-run what it was frozen from**, not what is on screen. Refreshing a
    // frozen crate from whatever view happens to be open would silently make
    // it something else — the one thing recording the source exists to stop.
    let Ok(stack) = crate::view::Stack::parse(&source) else {
        ui.notify(format!(
            "{name} was frozen from {source:?}, which no longer parses"
        ));
        return;
    };
    let env = crate::query::filter::Env {
        listened: Some(&*ui.listened),
        named: None,
        now: crate::history::now(),
    };
    let resolved = stack.resolve(ctx.library, &*ui.listened, env);
    if let Some(problem) = resolved.problems.first() {
        ui.notify(format!("{name}: {problem}"));
        return;
    }

    let ordered = resolved.rows.is_sequence();
    let wanted: Vec<_> = resolved.rows.iter().collect();
    let held: Vec<(crate::model::ord::OrdKey, _)> = ui
        .listened
        .entries
        .iter()
        .filter(|(c, _, _)| *c == id)
        .map(|(_, ord, r)| (ord.clone(), *r))
        .collect();

    let now: std::collections::BTreeSet<_> = wanted.iter().copied().collect();
    let before: std::collections::BTreeSet<_> = held.iter().map(|(_, r)| *r).collect();
    let added: Vec<_> = wanted
        .iter()
        .copied()
        .filter(|r| !before.contains(r))
        .collect();
    let gone: Vec<_> = held
        .iter()
        .filter(|(_, r)| !now.contains(r))
        .cloned()
        .collect();

    if added.is_empty() && gone.is_empty() {
        ui.notify(format!("{name} is up to date — {} tracks", held.len()));
        return;
    }
    let stamp = crate::history::now_ms();
    let (n_added, n_gone) = (added.len(), gone.len());
    let recorded = record(ui, stamp, move |log| {
        for (ord, recording) in &gone {
            log.remove_from_collection(stamp, id, *recording, ord.clone());
        }
        let mut key = held.last().map(|(k, _)| k.clone());
        for recording in &added {
            let k = if ordered {
                crate::model::ord::OrdKey::between(key.as_ref(), None)
            } else {
                crate::model::ord::OrdKey::first()
            };
            log.add_to_collection(stamp, id, *recording, k.clone());
            key = Some(k);
        }
    });

    // **What changed, not what it holds.** The count is the boring half; the
    // drift is why anybody re-froze it.
    let said = format!("{name}: +{n_added} −{n_gone}, from {source}");
    ui.audit.line("freeze", &said);
    ui.notify(said);
    refold_once_recorded(ui, recorded);
}

/// Freeze the rule open in view 3 into a named collection, and open that.
///
/// The members come from what the rule **currently** holds, which is what is
/// on screen — that is the whole meaning of freezing: this is the answer as of
/// now. The rule's own expression is recorded as the source, so re-freezing
/// re-runs the rule rather than whatever view is open later.
fn freeze_open_rule(ui: &mut Ui, ctx: &Context<'_>, name: &str, rule: &str) {
    use crate::model::entity::Collection;
    use crate::model::id::Id;
    use crate::model::ord::OrdKey;

    if ui.data_dir.is_none() {
        ui.notify("freezing needs somewhere to record it");
        return;
    }
    let Some(source) = self::rule(ui, rule).map(|p| p.question.source()) else {
        ui.notify(format!("no rule {rule:?}"));
        return;
    };
    let rows: &dyn Listing = ctx.library;
    let members: Vec<_> = ui
        .playlist
        .entries()
        .iter()
        .filter_map(|copy| rows.recording_of(*copy))
        .collect();
    if members.is_empty() {
        ui.notify(format!("{rule} holds nothing to freeze"));
        return;
    }

    let id = Id::<Collection>::of_name(name);
    let now = crate::history::now_ms();
    let filed = members.len();
    let named = name.to_string();
    let frozen = source.clone();
    let recorded = record(ui, now, move |log| {
        // **Ordered**, because a rule carries a sort and freezing keeps what
        // was on screen. That order is a fact now and will diverge from the
        // rule's the moment either changes — which is the point of freezing.
        log.name_collection(now, id, &named, true);
        log.froze(now, id, &frozen);
        let mut key: Option<OrdKey> = None;
        for recording in &members {
            let k = OrdKey::between(key.as_ref(), None);
            log.add_to_collection(now, id, *recording, k.clone());
            key = Some(k);
        }
    });
    ui.open = Some(Open::Saved(name.to_string()));
    refresh_playlist_rows(ui);
    let said = format!("froze {rule} as {name} — {filed} tracks, from {source}");
    ui.audit.line("freeze", &said);
    ui.notify(said);
    refold_once_recorded(ui, recorded);
}

/// **What is here, as recordings** — the grain a crate holds.
///
/// In the panel it is what the page stands for: one recording, or every recording an
/// artist or a record covers, asked of the library so an attached view gets the same
/// answer (`Listing::covers`). In a list it is the rows under the cursor, and in the
/// grouped tree the node — the same rule `a` and `e` read it by.
///
/// The word says what it was, for the confirmation: "filed Aphex Twin in Dance" is what
/// a person did; "filed 40 in Dance" is what the library recorded, and both are said.
fn subjects_here(ui: &Ui, ctx: &Context<'_>) -> Result<(Vec<Id<Recording>>, String), String> {
    if ui.view() == View::Info {
        let Some(focus) = ui.focus.last().copied() else {
            return Err("nothing in focus".to_string());
        };
        let covered = crate::model::rows::Listing::covers(ctx.library, focus);
        if covered.is_empty() {
            return Err(format!(
                "a {} stands for no recording — nothing to file",
                focus.kind()
            ));
        }
        let name = crate::model::rows::Listing::label_of(ctx.library, focus);
        return Ok((covered, name));
    }
    let ids: Vec<CopyId> = match ui.view() {
        View::Tree if !ui.levels().is_flat() => ui.tree.tracks_for(&ui.library),
        _ => rows_at_cursor(ui, 1),
    };
    let songs = recordings_of(ctx, &ids);
    if songs.is_empty() {
        return Err("nothing under the cursor to file".to_string());
    }
    let what = match songs.len() {
        1 => "1 recording".to_string(),
        n => format!("{n} recordings"),
    };
    Ok((songs, what))
}

/// `:file <name>` — file what is here into a crate, making the crate if it is new.
///
/// **A membership claim, not a positioning one**, so every entry takes the first key,
/// the same as `:collect` for a set and `p` into `in=`. Idempotent by construction:
/// entries are row existence, so filing an artist twice files nothing the second time.
fn file_into(ui: &mut Ui, ctx: &Context<'_>, name: &str) {
    use crate::model::entity::Collection;
    use crate::model::ord::OrdKey;

    let name = name.trim();
    if name.is_empty() {
        ui.notify("a crate needs a name");
        return;
    }
    if ui.data_dir.is_none() {
        ui.notify("filing needs somewhere to record it");
        return;
    }
    let (songs, what) = match subjects_here(ui, ctx) {
        Ok(found) => found,
        Err(why) => {
            ui.notify(why);
            return;
        }
    };
    // **A playlist is not a crate.** Filing into an ordered collection would give every
    // entry the same key and invent a running order out of nothing; `:playlist open` and
    // `a` are how a track joins one.
    if saved_lists(ui).iter().any(|(n, _)| n == name) {
        ui.notify(format!(
            "{name} is a playlist — `:playlist open {name}` and `a` add to it"
        ));
        return;
    }
    let id = Id::<Collection>::of_name(name);
    let is_new = !crates(ui).iter().any(|(n, _)| n == name);
    let count = songs.len();
    let named = name.to_string();
    let now = crate::history::now_ms();
    let recorded = record(ui, now, move |log| {
        if is_new {
            log.name_collection(now, id, &named, false);
        }
        for song in &songs {
            log.add_to_collection(now, id, *song, OrdKey::first());
        }
    });
    ui.notify(format!(
        "filed {what} in {name}{} ({count} recording{})",
        if is_new { " — new crate" } else { "" },
        if count == 1 { "" } else { "s" }
    ));
    refold_once_recorded(ui, recorded);
}

/// **`a` in the panel, and `:file` with no name: pick a crate.**
///
/// The picker lists the crates with how much each holds, and a name that matches none
/// is offered as a new crate — so making one is typing its name, not a separate verb.
fn offer_crates(ui: &mut Ui, ctx: &Context<'_>) {
    // Said now rather than after a pick: a picker over nothing to file is a control that
    // opens, closes and does nothing.
    if let Err(why) = subjects_here(ui, ctx) {
        ui.notify(why);
        return;
    }
    ui.picker = Some(crate::ui::picker::Picker::new(
        crate::ui::picker::Source::Crates,
    ));
    refresh_picker(ui, ctx);
}

/// `dd` in the panel: take what the page stands for out of the crate under the cursor.
///
/// Only a "filed in" row is a filing. A claim row is a different kind of fact with a
/// different retraction (`dd` in a `genre=` view rules one out), and a link to a record
/// or an artist is not something the page's subject is *in* — so those say what the row
/// is rather than doing nothing.
fn unfile_at_cursor(ui: &mut Ui, ctx: &Context<'_>) {
    use crate::model::entity::Collection;
    use crate::model::focus::Focus;

    let Some(about) = info_about(ui, ctx) else {
        ui.notify("nothing in focus");
        return;
    };
    let lines = info_lines(ui, &about);
    let crate_id: Option<Id<Collection>> = match lines.get(ui.info_sel) {
        Some(InfoLine::Row(crate::model::about::Row::Link {
            to: Focus::Collection(c),
            ..
        })) => Some(*c),
        Some(InfoLine::Row(crate::model::about::Row::Claim { .. })) => {
            ui.notify("that is a claim, not a filing — `dd` in a `genre=` view rules one out");
            return;
        }
        Some(InfoLine::Header { .. }) => {
            ui.notify("`dd` on a row, not a heading");
            return;
        }
        _ => {
            ui.notify("only a `filed in` row can be removed here");
            return;
        }
    };
    let Some(crate_id) = crate_id else { return };
    let (songs, what) = match subjects_here(ui, ctx) {
        Ok(found) => found,
        Err(why) => {
            ui.notify(why);
            return;
        }
    };
    let crate_name =
        crate::model::rows::Listing::label_of(ctx.library, Focus::Collection(crate_id));
    // **The entries as the crate holds them** — the key each has, not the key a fresh one
    // would get; the folder-pass seeds are not all at `OrdKey::first()`.
    let held: Vec<(Id<Recording>, crate::model::ord::OrdKey)> = ui
        .listened
        .entries
        .iter()
        .filter(|(c, _, r)| *c == crate_id && songs.contains(r))
        .map(|(_, ord, r)| (*r, ord.clone()))
        .collect();
    if held.is_empty() {
        ui.notify(format!("{what} is not in {crate_name}"));
        return;
    }
    let count = held
        .iter()
        .map(|(r, _)| *r)
        .collect::<std::collections::BTreeSet<_>>()
        .len();
    let now = crate::history::now_ms();
    let recorded = record(ui, now, move |log| {
        for (song, ord) in &held {
            log.remove_from_collection(now, crate_id, *song, ord.clone());
        }
    });
    ui.notify(format!(
        "took {what} out of {crate_name} ({count} recording{})",
        if count == 1 { "" } else { "s" }
    ));
    // The row is gone from the page once the fold says so; the cursor stays put and
    // lands on whatever is drawn there next.
    refold_once_recorded(ui, recorded);
}

/// `:collect <name>` — file what the view holds into a collection.
///
/// **The write the model never had** (#118). Collections have been facts since
/// #92 and nothing in the player could make one, so the Dance collection had
/// to be seeded by a tool pass that read a folder. This is the in-app route,
/// and it reads no path at all.
///
/// Three decisions worth stating, because each could plausibly have gone the
/// other way:
///
/// **Entries are recordings, and the view yields copies.** A recording held
/// twice — a FLAC and an MP3 — is one entry, so collecting 100 rows may file
/// fewer than 100 things. That is correct rather than a rounding error, and
/// the notification says the number it filed rather than the number it saw.
///
/// **The shape comes from the view.** A sequence keeps its order and becomes
/// an ordered collection; a set does not have one to keep. That is #92's
/// distinction being load-bearing rather than decorative — and it means
/// `:view <a playlist> & year>=2015` then `:collect` preserves the running
/// order, because narrowing a sequence leaves a subsequence of it.
///
/// **Adding to a collection that exists is a union, not a replacement.** The
/// entries are row existence, so re-collecting the same view is idempotent and
/// collecting a second view adds to the first. Emptying one is a retraction,
/// which is a separate verb nobody has asked for yet.
fn collect(ui: &mut Ui, ctx: &Context<'_>, name: &str) {
    use crate::model::entity::Collection;
    use crate::model::id::Id;
    use crate::model::ord::OrdKey;

    let name = name.trim();
    if name.is_empty() {
        ui.notify("a collection needs a name");
        return;
    }
    if ui.data_dir.is_none() {
        ui.notify("collecting needs somewhere to record it");
        return;
    }

    let resolved = {
        let env = crate::query::filter::Env {
            listened: Some(&*ui.listened),
            named: None,
            now: crate::history::now(),
        };
        ui.composed.resolve(ctx.library, &*ui.listened, env)
    };
    let ordered = resolved.rows.is_sequence();
    let members: Vec<_> = resolved.rows.iter().collect();
    if members.is_empty() {
        ui.notify(format!("nothing to collect into {name}"));
        return;
    }

    let id = Id::<Collection>::of_name(name);
    let now = crate::history::now_ms();
    // **What it was frozen from, always** (#95). There is no reason to file a
    // view into a collection and not record the query that produced it: it is
    // what makes drift answerable, and what makes re-freezing a keystroke
    // rather than a retype.
    let source = ui.composed.label();
    let named = name.to_string();
    let frozen = source.clone();
    let filed = members.len();
    let recorded = record(ui, now, move |log| {
        log.name_collection(now, id, &named, ordered);
        log.froze(now, id, &frozen);
        // **Keys spread only for a sequence.** A set has no running order, so
        // giving each entry a distinct key would invent one — and an arbitrary
        // order that looks meaningful is worse than none. Entries stay
        // distinct either way, because the fold keys them by
        // `(collection, position, recording)`.
        let mut key: Option<OrdKey> = None;
        for recording in &members {
            let k = if ordered {
                OrdKey::between(key.as_ref(), None)
            } else {
                OrdKey::first()
            };
            log.add_to_collection(now, id, *recording, k.clone());
            key = Some(k);
        }
    });

    let shape = if ordered { "in order" } else { "unordered" };
    let said = format!("collected {filed} into {name} ({shape})");
    ui.audit.line("collect", &said);
    ui.notify(said);
    // **A catalog defined by this collection now selects differently**, and
    // that answer comes through `Listing` (#94) — which is the librarian's
    // fold, not the log this just wrote to. So the fold is redone rather than
    // overlaid: `view::Fresh` was the patch for exactly this and is gone.
    let _ = ctx;
    refold_once_recorded(ui, recorded);
}

/// Redraw everything that is a projection of the librarian, after `main` has
/// rebuilt one (#120).
///
/// Through the same door a `:view` change uses, so a refold cannot file things
/// a second way (#84). The playlist rows go too: what a playlist holds is a
/// fold of the log, and the whole point of a refold is that the fold changed.
/// **Where what the library has heard comes from** — #261.
///
/// The engine's, when there is one: an attached view folds nothing, so there is no local answer
/// to take. A detached view *is* the librarian (§4.2) and takes its own.
///
/// **A failed ask keeps what it had.** Ratings and plays a frame stale are a smaller wrong than
/// every rating vanishing because a socket hiccuped.
pub fn refresh_listened(ui: &mut Ui) {
    match &ui.reader {
        Some(r) => {
            if let Some(heard) = r.heard() {
                ui.listened = std::sync::Arc::new(heard);
            }
        }
        None => ui.listened = std::sync::Arc::clone(&ui.desk.current().listened),
    }
}

pub fn refresh_library(ui: &mut Ui, ctx: &Context<'_>) {
    // **The page is a projection of the librarian too** (#128), and this is
    // the door every projection goes through after a refold — so the cache is
    // dropped here rather than in each of the places that cause one.
    ui.about.replace(None);
    // **And the album grouping** (#295): its headers are names, so a refold can rename one.
    ui.grouped.replace(None);
    // **And what the focus was resolved for** (#285): a refold can put a
    // different row under the same cursor index, so the marker is as stale as
    // the page above it.
    ui.focus_at.set(None);
    // `rebuild_library` ends by answering the open rule, so it is not answered again here
    // (#326): a second call was ~0.5 s of the same answer on every refold.
    rebuild_library(ui, ctx);
    refresh_playlist_rows(ui);
}

fn rebuild_library(ui: &mut Ui, ctx: &Context<'_>) {
    // §7's rule: active catalogs union, the transient filter intersects.
    // "Which bodies of music am I in" is a selection; "what am I looking for"
    // is a restriction.
    // **Who resolves the view** — #261. The librarian does when there is one: an attached view
    // sends its terms and the engine answers with the tree they select, having already folded
    // the library they select from. Resolving it here as well was 732-824ms of reading 7,273
    // rows to keep one, and `holding::of` then dropped the result because the engine's tree had
    // already been built from everything.
    let reader = ui.engine.clone().map(|client| {
        crate::ui::holding::reader(
            client,
            ui.reader.as_ref(),
            crate::ui::holding_remote::Showing {
                view: (!ui.composed.is_empty()).then(|| ui.composed.label()),
                // **The windows' grouping, not the focused window's** — see
                // `Windows::grouping` (#275).
                levels: Some(match ui.windows.grouping().pair() {
                    None => Vec::new(),
                    Some((outer, inner)) => vec![outer.written(), inner.written()],
                }),
            },
        )
    });
    let (members, order_lost, problems) = match &reader {
        Some(remote) => {
            let said = remote.said();
            (
                std::collections::HashSet::new(),
                said.widened,
                said.problems,
            )
        }
        None => {
            // Scoped so the borrows of `history` and `filter` end before the
            // library is replaced below.
            let env = crate::query::filter::Env {
                listened: Some(&*ui.listened),
                named: None,
                now: crate::history::now(),
            };
            // **One fold over one stack** (#94). This used to union the active
            // catalogs and then intersect the filter, with both operators baked
            // into their nouns — so `-` had nowhere to live.
            let (members, lost, problems) = ui.composed.members(ctx.library, &*ui.listened, env);
            (
                members,
                lost,
                problems.iter().map(ToString::to_string).collect(),
            )
        }
    };
    ui.reader = reader;
    // The same projection the startup path uses (#84), so refiltering cannot
    // quietly file things a second way.
    if let Some(at) = order_lost.first() {
        ui.notify(format!(
            "term {} widened the view, so the list order is gone",
            at + 1
        ));
    }
    // **A broken reference is said out loud, not shown as an empty library**
    // (#119). A saved view that names one which has gone, or one that names
    // itself, looks exactly like a query that matched nothing — and telling
    // those apart by staring at the screen is the failure this project keeps
    // paying for.
    ui.view_problem = problems.first().cloned();
    if let Some(p) = ui.view_problem.clone() {
        ui.audit.line("view", &p);
        ui.notify(p);
    }
    // **Where the cursor was, in terms that survive the rebuild.** Taken before the
    // shelf is replaced, because a mark names a row by its path or its copy and both
    // are read out of the list that is about to go.
    let was = ui.tree.mark(&ui.library);

    ui.library = holding::of(
        ctx.library.whole(),
        ui.reader.clone(),
        members,
        ui.levels(),
        ui.smart_artist_sort,
    );

    // **Put back rather than reset.** This set both to zero, which was right while the
    // only callers were a `:view` change and a filter change — those produce a genuinely
    // different list and no index into the old one means anything.
    //
    // It stopped being right when a librarian change started causing a rebuild: rating a
    // track sent the cursor to the top of the tree, and so did a play being counted
    // halfway through one, which happens with nobody touching the keyboard. `folds` had
    // been keyed on the ident path from the start "so expansion survives a re-sort or a
    // rescan"; the cursor is the same question and was answered differently.
    ui.tree.point_at(&ui.library, was);
    // **View 2's cursor is a mark and stays one**, so nothing here asks for the flat ordering.
    // Resolving it eagerly is what forced that ordering into existence — ~0.8 s of paging for
    // the whole library, on every rating and every counted play, to move a cursor nobody was
    // looking at. `sorted_cursor` resolves the mark the next time the pane is read, which is a
    // pane that has the ordering in hand anyway.
    // Playlists and the queue are deliberately untouched: they hold TrackIds
    // straight into the Scan and are meant to cross catalogs.
    //
    // A smart playlist is re-evaluated rather than left alone, but for a
    // different reason: it did not cross a catalog boundary, the *store* may
    // have changed under it.
    refresh_smart(ui, ctx);
}

/// Go where a **number** names, for both spellings of it: `:view <n>` and `<n>gt`.
///
/// **One path, which is the whole of #280.** A digit carries more than a view:
/// `1` and `2` are one library drawn two ways and set `levels`, and `6` is a
/// picker rather than a view at all. `Command::ViewNext` reached `switch_view`
/// directly, so `2gt` moved the view and left the drawing — landing on view 1
/// and looking like it had done nothing, because the grouped tree is what you
/// were already on.
///
/// #97 wrote "kept in step here rather than by remembering, so they cannot
/// disagree" about exactly this logic. A second caller that skipped it is how
/// they came to disagree anyway, so now there is no second caller.
fn go_to_numbered_view(ui: &mut Ui, ctx: &Context<'_>, id: ViewId) {
    // **The number names a value or a picker, not always a view** (#97).
    let wanted = match id {
        ViewId::Library => Some(crate::shelf::Levels::default()),
        ViewId::Sorted => Some(crate::shelf::Levels::Flat),
        ViewId::Filters => {
            open_picker(ui, ctx, crate::ui::picker::Source::Groups);
            return;
        }
        _ => None,
    };
    if let Some(levels) = wanted
        && levels != ui.levels()
    {
        if let Some(other) = grouping_clash(ui, levels) {
            ui.notify(say_clash(other));
            return;
        }
        ui.set_levels(levels);
        rebuild_library(ui, ctx);
    }
    switch_view(ui, View::from_id(id));
}

/// **One projection, so two groupings cannot both be drawn** — #279.
///
/// `ui.library` is one tree, built for `Windows::grouping()`. A second window
/// asking for a *different* grouping used to get the first one's rows with
/// nothing said: you typed `:view levels genre,album` and kept looking at
/// artist/album. Silently showing the wrong answer is the failure this refuses.
///
/// **Flat never clashes.** A flat window reads `sorted()` and asks the tree for
/// no grouping at all, which is why the tree-beside-flat layout #275 was for
/// keeps working — and is the case this has to be careful not to refuse.
///
/// **A refusal rather than a second projection**, and the measurement is why:
/// a whole-library shelf is **41 ms** (`just bench-shelf`), paid again on every
/// rebuild — and a rebuild happens when a play is counted, with nobody at the
/// keyboard. A second grouping also needs a second `TreeState`, because a fold
/// path in artist/album names nothing in genre/year, and per-window folds is a
/// question #97 answered the other way for cursors. Both are real work with a
/// real cost, and neither should be started to rescue a case that can be
/// refused in a line. #279 keeps the eventual shape.
fn grouping_clash(ui: &Ui, wanted: crate::shelf::Levels) -> Option<crate::shelf::Levels> {
    if wanted.is_flat() {
        return None;
    }
    ui.windows
        .all()
        .iter()
        .enumerate()
        .filter(|(i, _)| !ui.windows.has_focus(*i))
        .map(|(_, w)| w)
        .find(|w| w.view == View::Tree && !w.levels.is_flat() && w.levels != wanted)
        .map(|w| w.levels)
}

/// How a clash reads on the status line: what the other window is doing, and
/// the one keystroke that resolves it.
fn say_clash(other: crate::shelf::Levels) -> String {
    let by = match other.pair() {
        Some((outer, inner)) => format!("{} then {}", outer.written(), inner.written()),
        None => "something else".to_string(),
    };
    format!("the other window is grouped by {by} — one tree between them, so `^w o` first (#279)")
}

/// Change view, remembering where we came from so `g<Tab>` can go back.
fn switch_view(ui: &mut Ui, view: View) {
    // Entering view 3 is the moment the list matters — and the moment another
    // program may have dropped a playlist into the directory.
    if view == View::Playlist {
        refresh_playlist_rows(ui);
    }
    if view != ui.view() {
        ui.windows.focused_mut().previous = ui.view();
    }
    ui.set_view(view);
    ui.status.clear();
}

fn apply_setting(ui: &mut Ui, ctx: &Context<'_>, key: SettingKey, value: SettingValue) {
    // Every change, so the log carries the whole state trajectory rather than
    // just its effects. `replaygain=auto` resolves per track from `shuffle`,
    // so which figure a gain came from is only reconstructable if both are
    // recorded — and reconstructing it from the album ordering, as had to be
    // done once, is not a diagnostic.
    ui.audit
        .line("setting", &format!("{}={}", key.name(), value));

    // **A setting the engine owns is sent to it** — #233, §6, §7.12.
    //
    // `SettingKey::not_the_engines` is the one property that decides, and the same
    // one `cmd::instruction::instruction_of` answers — so a key that reaches here as the engine's
    // is one the engine will carry out rather than accept and ignore.
    //
    // **Applied locally as well**, which is not redundant: the engine publishes on
    // its 50 ms tick and a keypress that took that long to show would feel like a
    // dropped key. What comes back on `queue` confirms it, or corrects it if
    // another view got there first.
    if key.not_the_engines().is_none()
        && let Some(client) = ui.engine.clone()
    {
        let line = format!("set {}={}", key.name(), value);
        if let Err(e) = client.notify(
            gmuse_proto::request::method::EXEC_LINE,
            Some(serde_json::json!({ "line": line })),
        ) {
            ui.audit.line("setting", &format!("not sent: {e}"));
        }
    }

    match (key, value) {
        (SettingKey::Scope, SettingValue::Scope(mode)) => ui.playback.scope = mode,
        (SettingKey::ReplayGain, SettingValue::ReplayGain(m)) => ui.replaygain = m,
        (SettingKey::Shuffle, SettingValue::Bool(v)) => {
            ui.playback.shuffle = v;
            ui.playback.reshuffle();
        }
        (SettingKey::Repeat, SettingValue::Bool(v)) => ui.playback.repeat = v,
        (SettingKey::RepeatCurrent, SettingValue::Bool(v)) => ui.playback.repeat_current = v,
        (SettingKey::Continue, SettingValue::Bool(v)) => ui.continue_playing = v,
        (SettingKey::AlbumHeaders, SettingValue::Bool(v)) => ui.album_headers = v,
        (SettingKey::RelativeNumbers, SettingValue::Bool(v)) => ui.relative_numbers = v,
        (SettingKey::WhichKeyDelay, SettingValue::Millis(ms)) => {
            ui.which_key_delay = Duration::from_millis(ms as u64);
        }
        // **Kept here for a player in this process**; an attached engine was sent the line
        // above and decides `prev` itself.
        (SettingKey::PrevRestartsAfter, SettingValue::Millis(ms)) => {
            ui.prev_restarts_after = Duration::from_millis(ms as u64);
        }
        (SettingKey::SmartArtistSort, SettingValue::Bool(v)) => {
            ui.smart_artist_sort = v;
            // The projection is ours now, so this takes effect immediately.
            rebuild_library(ui, ctx);
        }
        // **Told to a player in this process**; an attached one was sent the line
        // above, and `Remote` leaves this a no-op for that reason.
        (SettingKey::OnDeviceGone, SettingValue::OnDeviceGone(to)) => {
            if let Some(p) = ctx.player {
                p.set_on_device_gone(to);
            }
        }
        // **Told to a mixer in this process**, as `on_device_gone` is (#412). A routing this
        // device cannot carry is kept, and said: it plays combined until there are outputs.
        (SettingKey::Routing, SettingValue::Routing(to)) => {
            if let Some(p) = ctx.player {
                p.set_routing(to);
                if let Some(outputs) = p.outputs()
                    && outputs < to.outputs()
                {
                    ui.notify(format!(
                        "{} routing needs {} outputs; this device has {outputs}, so it plays combined",
                        to.label(),
                        to.outputs()
                    ));
                }
            }
        }
        (SettingKey::CueMix, SettingValue::Percent(pct)) => {
            if let Some(p) = ctx.player {
                p.set_cue_mix(f32::from(pct) / 100.0);
            }
        }
        (SettingKey::ResampleQuality, SettingValue::Quality(_)) => {
            let _ = ctx;
            ui.notify("resample_quality applies to the next track loaded");
        }
        // The parser types values per key, so this is unreachable in practice.
        (k, v) => ui.notify(format!("{} cannot be {v}", k.name())),
    }
}

/// `a`/`y`/`e`: put the selection somewhere.
fn add_selection(ui: &mut Ui, ctx: &Context<'_>, target: AddTarget) {
    let ids: Vec<crate::model::rows::CopyId> = match ui.view() {
        // From the tree, add everything the cursor covers — an album or an
        // artist — which is the whole point of adding from a tree. A flat list
        // has no subtree: the cursor is one row, which the fallthrough gives.
        View::Tree if !ui.levels().is_flat() => ui.tree.tracks_for(&ui.library),
        _ => ui.selected_track(ctx).into_iter().collect(),
    };
    // **Whether a view can be edited does not depend on the cursor** (#96).
    // A view nobody authors offers no control at all, and saying "nothing
    // selected" first would be a control that quietly does nothing.
    if target == AddTarget::View {
        add_to_view(ui, ctx, &ids);
        return;
    }
    if ids.is_empty() {
        ui.notify("nothing selected");
        return;
    }
    let count = ids.len();
    match target {
        AddTarget::Playlist => {
            match &ui.open {
                Some(o) if o.is_rule() => {
                    ui.notify(rule_owned("add to"));
                    return;
                }
                // Adding means adding to the one you picked, so there has to
                // be one. Naming the remedy beats inventing a file.
                None => {
                    ui.notify("no playlist open — `:playlist new <name>` starts one");
                    return;
                }
                Some(_) => {}
            }
            for id in ids {
                ui.playlist.push(id);
            }
            let name = ui
                .open
                .as_ref()
                .map(|o| o.name().to_string())
                .unwrap_or_default();
            persist_open(ui, ctx);
            ui.notify(format!("added {count} to {name}"));
        }
        // **Asked of the engine, relative to what is sounding, when there is one.** The
        // mirror is a page of the programme, and an edit pushed as `queue.set` replaces the
        // whole programme with that page — so `e` landed after a hundred shuffled rows and
        // dropped the other seven thousand. `queue.enqueue` lands where `e` always meant:
        // after what was already queued by hand, before the programme resumes; `E` right
        // after what is playing. The mirror is read back rather than edited, so nothing
        // here has to guess where the engine put them.
        AddTarget::Queue | AddTarget::QueueNext if ui.engine.is_some() => {
            let next = target == AddTarget::QueueNext;
            enqueue_with_the_engine(ui, ctx, &ids, next, None);
            read_the_queue(ui, ctx);
            ui.notify(match (count, next) {
                (1, true) => "queued next".to_string(),
                (n, true) => format!("queued {n} next"),
                (1, false) => "queued — after what you already queued".to_string(),
                (n, false) => format!("queued {n} — after what you already queued"),
            });
        }
        AddTarget::Queue => {
            for id in ids {
                ui.queue.push_back(id);
            }
            // **Where it landed, not just that it did.** A queue accumulates, so
            // appending to a hundred entries puts a track below the fold in a pane that draws
            // from the top — reported as "I get the queue message and don't see it".
            ui.notify(format!("queued {count} — {} up next", ui.queue.len()));
        }
        // **The front, which is next**, because playing pops it: `advance` consumes the queue
        // once it commits, so index 0 cannot be ahead of what is sounding.
        AddTarget::QueueNext => {
            for (at, id) in ids.into_iter().enumerate() {
                // Enumerated, so a multi-row `add-queue-next` keeps the order it was given
                // rather than reversing it — each insert would otherwise land in front of the
                // last.
                ui.queue.insert(at, id);
            }
            ui.notify(match count {
                1 => "queued next".to_string(),
                n => format!("queued {n} next"),
            });
        }
        AddTarget::Library => {
            ui.notify("the library is what you are looking at; use :add <path> to scan more")
        }
        // Handled above, before the cursor is consulted.
        AddTarget::View => {}
    }
}

/// **A versioned queue edit, resynced once if the version moved under it** — #294.
///
/// A `STALE_VERSION` refusal means the engine applied **nothing**, so the edit is still
/// owed. `enqueue`, `remove` and `clear` each name what they touch — rows to append,
/// tokens to drop, "the hand-queued run" — and adding or subtracting from whatever is
/// there now is the *same* edit, so it is computed again against the engine's version and
/// sent once more rather than dropped on the floor.
///
/// **`queue.set` deliberately does not come through here.** It replaces the whole
/// programme with the caller's page, so a retry would overwrite the very edit whose
/// arrival caused the refusal — the lost update the version exists to prevent. See
/// [`push_the_queue`], which re-reads and shows the engine's instead.
///
/// The refusal was not merely reported before this existed: the keypress did nothing, said
/// so in a status line that a moment later was overwritten, and left the row unqueued —
/// reported as "even when I do `E` it is not playing, or queueing".
fn versioned_queue_call(
    ui: &mut Ui,
    client: &std::sync::Arc<gmuse_client::Client>,
    method: &str,
    params: serde_json::Value,
) -> Result<serde_json::Value, gmuse_client::ClientError> {
    let with_base = |base: u64, mut params: serde_json::Value| {
        if base > 0
            && let Some(map) = params.as_object_mut()
        {
            map.insert("base_version".into(), base.into());
        }
        params
    };
    let call = |params| client.call_within(method, Some(params), std::time::Duration::from_secs(2));

    let first = call(with_base(ui.queue_version, params.clone()));
    let stale = first.as_ref().err().is_some_and(|e| {
        e.rpc()
            .is_some_and(|r| r.code == gmuse_proto::error::code::STALE_VERSION)
    });
    if !stale {
        if let Ok(answer) = &first {
            ui.queue_version = answer["version"].as_u64().unwrap_or(ui.queue_version);
        }
        return first;
    }

    // **The version alone, not the whole mirror.** `read_the_queue` also pairs every
    // recording to a copy, which is the expensive half and is not what a retry needs; the
    // caller reads the mirror back once the edit has landed.
    let fresh = client
        .call_within(
            gmuse_proto::request::method::QUEUE_GET,
            None,
            std::time::Duration::from_secs(2),
        )
        .ok()
        .and_then(|a| a["version"].as_u64());
    let Some(fresh) = fresh else { return first };
    ui.audit.line(
        "queue",
        &format!("{method} was stale; retrying against version {fresh}"),
    );
    ui.queue_version = fresh;
    let again = call(with_base(fresh, params));
    if let Ok(answer) = &again {
        ui.queue_version = answer["version"].as_u64().unwrap_or(ui.queue_version);
    }
    again
}

/// **Queue rows with the engine**, at `next` or after what was queued by hand.
///
/// One call, versioned against the last read like every other queue edit; a stale version
/// is resynced and the edit sent once more by [`versioned_queue_call`], because a refusal
/// means nothing was applied and an append is the same append against a later version.
///
/// `pub` for the integration test that proves the retry, the way [`read_the_queue`] and
/// [`push_the_queue`] already are.
pub fn enqueue_with_the_engine(
    ui: &mut Ui,
    ctx: &Context<'_>,
    ids: &[CopyId],
    next: bool,
    after: Option<u64>,
) {
    let Some(client) = ui.engine.clone() else {
        return;
    };
    let recordings: Vec<String> = ids
        .iter()
        .filter_map(|id| recording_of(ctx, *id))
        .map(|r| r.to_string())
        .collect();
    if recordings.len() != ids.len() {
        ui.notify("that row is one the library cannot name, so it was not queued");
        return;
    }
    let mut params = serde_json::json!({
        "recordings": recordings,
        "at": if next { "next" } else { "queued" },
    });
    if let Some(map) = params.as_object_mut()
        && let Some(token) = after
    {
        map.insert("after".into(), token.into());
    }
    if let Err(e) = versioned_queue_call(
        ui,
        &client,
        gmuse_proto::request::method::QUEUE_ENQUEUE,
        params,
    ) {
        ui.notify(format!("the engine did not queue it: {e}"));
    }
}

/// **Take entries out of the engine's programme, by token** — #271.
fn remove_with_the_engine(ui: &mut Ui, tokens: Vec<u64>) {
    let Some(client) = ui.engine.clone() else {
        return;
    };
    if tokens.is_empty() {
        return;
    }
    let params = serde_json::json!({ "tokens": tokens });
    if let Err(e) = versioned_queue_call(
        ui,
        &client,
        gmuse_proto::request::method::QUEUE_REMOVE,
        params,
    ) {
        ui.notify(format!("the engine did not remove it: {e}"));
    }
}

/// **Forget what was queued by hand**, leaving the programme — #271.
fn clear_queued_with_the_engine(ui: &mut Ui) {
    let Some(client) = ui.engine.clone() else {
        return;
    };
    let params = serde_json::json!({ "queued_only": true });
    if let Err(e) = versioned_queue_call(
        ui,
        &client,
        gmuse_proto::request::method::QUEUE_CLEAR,
        params,
    ) {
        ui.notify(format!("the engine did not clear it: {e}"));
    }
}

/// **An edit to a view is an edit to the facts that made it true** — #96,
/// `query-language.md` §4.
///
/// The idea no comparable player has. iTunes and Roon make a derived list
/// strictly read-only; this can go further for one reason — membership is
/// caused by *named* facts, so the translation is inspectable rather than
/// magic. The price of going further is that the interface has to **name the
/// fact before it writes it**, and refuse where naming it would be a lie.
///
/// Three refusals, and each says why rather than doing nothing:
///
/// - **nothing composed** — there is no fact to write, because there is no
///   claim being made about what you are looking at
/// - **`A or B`** — ambiguous, and choosing one silently is exactly the kind
///   of guess this project refuses elsewhere
/// - **an observed or correctable field** — the whole point of #96's
///   classification. `year>=2015` translates perfectly well and must not
///   rewrite a release date because somebody dragged a row.
fn add_to_view(ui: &mut Ui, ctx: &Context<'_>, ids: &[CopyId]) {
    use crate::model::entity::Collection;

    let Some(write) = view_claim(ui, "adding") else {
        return;
    };
    let songs = recordings_of(ctx, ids);
    // **The fact is named even with nothing selected**, for the same
    // reason the refusals are: what a view would write does not depend
    // on where the cursor is, and "nothing selected" alone would hide
    // the one thing worth knowing.
    if songs.is_empty() {
        ui.notify(format!("nothing selected — would {}", write.names()));
        return;
    }
    // Taken before the closure, which owns both from here on.
    let names = write.names().to_string();
    let count = songs.len();
    let now = crate::history::now_ms();
    let recorded = record(ui, now, move |log| match &write {
        Assert::Member(name) => {
            let id = Id::<Collection>::of_name(name);
            for song in &songs {
                // **A membership claim, not a positioning one.** The
                // same reasoning `:collect` uses for a set: adding to
                // a view says this belongs in the crate and says
                // nothing about where, so spreading keys here would
                // invent a running order out of the selection's.
                log.add_to_collection(now, id, *song, crate::model::ord::OrdKey::first());
            }
        }
        Assert::Concept { facet, label } => {
            for song in &songs {
                log.assert_concept(
                    now,
                    crate::model::facet::Described::Recording(*song),
                    facet,
                    label,
                    // **A person said so**, which is what outranks an
                    // import on the next sync (#96's precedence).
                    crate::model::reference::Source::Manual,
                    crate::model::ingest::Confidence::Confirmed,
                );
            }
        }
        Assert::Rating(stars) => {
            for song in &songs {
                log.rate(now, *song, Some(*stars));
            }
        }
    });
    // **The confirmation names the fact, not the list.** "Added to
    // list" hides what was written; the point of going further than
    // iTunes is that the translation can be shown.
    ui.notify(format!("{names} {count}"));
    // **The view is resolved by the librarian, so the row it now holds is not on screen
    // until the fold is.** Without this a `p` into `in="Dance"` wrote the fact and drew
    // the same list, which reads as the put having failed.
    refold_once_recorded(ui, recorded);
}

/// **`dd` in a composed view retracts the fact that made the row true** — the other half
/// of [`add_to_view`], and the half that makes a view an editor rather than a funnel.
///
/// `add-view` could only reach rows already in the view, because the view is what the
/// cursor walks; the row you want to file is by definition somewhere else. vim's answer is
/// the register — `yy` there, `p` here — and `p` lands in `add_to_view`. This is `dd`: the
/// rows leave the view by the fact that put them in it, and land in the register, so `p`
/// is the undo.
///
/// **Each kind retracts by its own shape**, and every one of them is a shadow rather than a
/// delete, for the reason `query-language.md` §4 gives — the log is append-only and merges
/// by union, so a deleted fact would return on the next sync:
///
/// - membership: `CollectionEntryRemoved`, one per entry the crate actually holds — the
///   entries are keyed by position, and the 6,311 seeded by the folder pass do not all sit
///   at the key `:collect` uses, so the retraction names the key the entry has rather than
///   the key a fresh one would get
/// - a concept: `ConceptRetracted` by a person, which outranks an import on the next sync
///   (#96) and draws as *ruled out* in the info panel rather than vanishing
/// - a rating: `None` — leaving `rating=4` cannot say which other number was meant, and the
///   one retraction a rating has is not having one
fn remove_from_view(ui: &mut Ui, ctx: &Context<'_>, ids: &[CopyId]) {
    use crate::model::entity::Collection;

    let Some(write) = view_claim(ui, "removing") else {
        return;
    };
    let songs = recordings_of(ctx, ids);
    if songs.is_empty() {
        ui.notify(format!("nothing selected — would {}", write.undoes()));
        return;
    }
    let undoes = write.undoes().to_string();
    let count = songs.len();
    let now = crate::history::now_ms();
    // **The entries as the crate holds them**, looked up before the closure because the
    // closure crosses to the engine as a list of facts (I15) and cannot read anything back.
    let held: Vec<(Id<Recording>, crate::model::ord::OrdKey)> = match &write {
        Assert::Member(name) => {
            let id = Id::<Collection>::of_name(name);
            ui.listened
                .entries
                .iter()
                .filter(|(c, _, r)| *c == id && songs.contains(r))
                .map(|(_, ord, r)| (*r, ord.clone()))
                .collect()
        }
        _ => Vec::new(),
    };
    let recorded = record(ui, now, move |log| match &write {
        Assert::Member(name) => {
            let id = Id::<Collection>::of_name(name);
            for (song, ord) in &held {
                log.remove_from_collection(now, id, *song, ord.clone());
            }
        }
        Assert::Concept { facet, label } => {
            for song in &songs {
                log.retract_concept(
                    now,
                    crate::model::facet::Described::Recording(*song),
                    facet,
                    label,
                    crate::model::reference::Source::Manual,
                );
            }
        }
        Assert::Rating(_) => {
            for song in &songs {
                log.rate(now, *song, None);
            }
        }
    });
    ui.notify(format!("{undoes} {count}"));
    refold_once_recorded(ui, recorded);
}

/// The recordings a selection of copies names — the grain a fact is about.
///
/// A recording held twice is one entry, so this may be shorter than `ids`; the count a
/// confirmation shows is this one, which is the number of facts written.
fn recordings_of(ctx: &Context<'_>, ids: &[CopyId]) -> Vec<Id<Recording>> {
    let mut seen = std::collections::HashSet::new();
    ids.iter()
        .filter_map(|id| crate::model::rows::Listing::recording_of(ctx.library, *id))
        .filter(|r| seen.insert(*r))
        .collect()
}

/// **What the composed view asserts of a member**, or why it asserts nothing.
///
/// The refusal ladder [`add_to_view`] and [`remove_from_view`] share, so they cannot
/// disagree about which views are editable. `by` is the gesture — "adding", "removing" —
/// because a refusal names the thing you did.
///
/// Three refusals, and each says why rather than doing nothing:
///
/// - **nothing composed** — there is no fact to write, because there is no
///   claim being made about what you are looking at
/// - **`A or B`** — ambiguous, and choosing one silently is exactly the kind
///   of guess this project refuses elsewhere
/// - **an observed or correctable field** — the whole point of #96's
///   classification. `year>=2015` translates perfectly well and must not
///   rewrite a release date because somebody dragged a row.
fn view_claim(ui: &mut Ui, by: &str) -> Option<Assert> {
    use crate::model::view::Op;
    use crate::query::format::Authorship;

    let terms = ui.composed.terms();
    if terms.is_empty() {
        ui.notify("nothing composed — there is no fact to write");
        return None;
    }
    // **Only a narrowing has one answer.** `A or B` cannot say which to
    // assert, so it is refused by name rather than resolved by guess.
    if terms.iter().skip(1).any(|t| t.op == Op::Or) {
        ui.notify(format!(
            "ambiguous — {} says two things; add to one of them",
            ui.composed.label()
        ));
        return None;
    }

    // The last term is what "this view" means; the ones before it are the
    // scope it narrows.
    let last = terms.last()?;
    let (what, clause, fact) = match &last.what {
        crate::view::What::Collection(name) => (
            Authorship::Authored,
            name.clone(),
            Some(Assert::Member(name.clone())),
        ),
        crate::view::What::Where(f) => match sole_authored_field(f) {
            // The field is known and the value is not — `year>=2015` names no
            // one year. Its authorship still decides the message, so a
            // correctable field says so rather than reading as observed.
            Some((what, name, write)) => (what, name, write),
            None => {
                ui.notify(format!(
                    "{} names no single fact — add to one clause of it",
                    ui.composed.label()
                ));
                return None;
            }
        },
        crate::view::What::Saved(name) => {
            ui.notify(format!(
                "{name} is a definition — edit what it names, not the name"
            ));
            return None;
        }
        crate::view::What::Everything => {
            ui.notify("everything is not a claim about anything");
            return None;
        }
        // A group is a composition, so it is the union case again: it may name
        // several facts and cannot say which one membership turns on.
        crate::view::What::Group(inner) => {
            ui.notify(format!(
                "({}) is composed — add to one term of it",
                inner.label()
            ));
            return None;
        }
    };

    match what {
        Authorship::Observed => {
            ui.notify(format!("{clause} is observed — there is nothing to assert"));
            None
        }
        Authorship::Correctable => {
            ui.notify(format!(
                "{clause} is read off the world — correct it deliberately, not by {by}"
            ));
            None
        }
        Authorship::Authored => match fact {
            Some(write) => Some(write),
            None => {
                ui.notify(format!("{clause} names no single value to assert"));
                None
            }
        },
    }
}

/// The axis a level asks to climb, when there is nothing there to climb.
///
/// `None` means every level in the spec is answerable — either it names no
/// depth, or the facet it names has narrower-of edges to walk.
fn unplaced_level(_ui: &Ui, ctx: &Context<'_>, levels: crate::shelf::Levels) -> Option<String> {
    let (outer, inner) = levels.pair()?;
    [outer, inner].into_iter().find_map(|level| {
        let crate::query::format::Field::Facet(facet) = level.field else {
            return None;
        };
        level.at?;
        (!crate::model::rows::Listing::places(ctx.library, facet)).then(|| level.field.name())
    })
}

/// What adding to a view would write — the fact, not the list.
///
/// Typed rather than a sentence, because the sentence in the status line and
/// the fact appended to the log have to be the same thing. A string that only
/// *described* a write is how a control ends up quietly doing nothing.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Assert {
    /// An entry in a collection — the same fact `:collect` writes.
    Member(String),
    /// A concept on a facet: the paradigm authored fact.
    Concept {
        facet: String,
        label: String,
    },
    Rating(u8),
}

impl Assert {
    /// What the status line says before the fact is written.
    fn names(&self) -> String {
        match self {
            Assert::Member(name) => format!("put in the {name} collection"),
            Assert::Concept { facet, label } => format!("assign {facet} {label} to"),
            Assert::Rating(stars) => format!("rate {stars} star(s)"),
        }
    }

    /// What taking a row out of the view writes — see [`remove_from_view`].
    fn undoes(&self) -> String {
        match self {
            Assert::Member(name) => format!("took out of the {name} collection"),
            Assert::Concept { facet, label } => format!("ruled out {facet} {label} for"),
            Assert::Rating(_) => "unrated".to_string(),
        }
    }
}

/// The one field a filter is about, when it is about exactly one — and what
/// asserting it would write.
///
/// A conjunction of clauses over one field still names one fact; anything else
/// does not, and `None` is what makes the caller refuse rather than guess.
///
/// The write comes back separately and may be absent: `year>=2015` names the
/// field perfectly well — which is all the authorship check needs — while
/// naming no single value to assert. Conflating the two is what an earlier
/// draft of this did, and it made a year read as observed.
fn sole_authored_field(
    f: &crate::query::filter::Filter,
) -> Option<(crate::query::format::Authorship, String, Option<Assert>)> {
    use crate::query::filter::{Expr, Op, Quant, Reach, Selector, Value};

    type Named = (crate::query::format::Authorship, String, Option<Assert>);

    fn walk(e: &Expr, found: &mut Vec<Named>, bad: &mut bool) {
        match e {
            Expr::Cmp {
                selector,
                op,
                value,
            } => {
                // **Only an equality names one value.** `rating>=4` says four,
                // five *or* nothing in particular, and `year>=2015` names no
                // one year — a comparison is a test, not a fact to write.
                let literal = match (op, value) {
                    (Op::Eq, Value::Text(glob)) => glob.literal(),
                    (Op::Eq, Value::Number(n)) => Some(n.to_string()),
                    _ => None,
                };
                match selector {
                    Selector::Field(quant, reach, field) => {
                        // **Only an exact, existential clause names the
                        // concept to assert.** `genre*="electronic"` is
                        // satisfied by anything under it, so writing the broad
                        // one is a guess; `all(genre)="techno"` is not made
                        // true by adding techno to a row that has others.
                        let exact =
                            *reach == Reach::Exact && matches!(quant, Quant::Unsaid | Quant::Any);
                        found.push((
                            field.authorship(),
                            field.name(),
                            literal.filter(|_| exact).map(|label| Assert::Concept {
                                facet: field.name(),
                                label,
                            }),
                        ));
                    }
                    // **A rating is authored too**, and it is the judgement
                    // this player exists to collect — so the classification
                    // has to reach the history fields, not only the row's.
                    Selector::History(h) => {
                        let write = literal
                            .filter(|_| *h == crate::query::filter::HistoryField::Rating)
                            .and_then(|v| v.parse::<u8>().ok())
                            .filter(|stars| (1..=5).contains(stars))
                            .map(Assert::Rating);
                        found.push((h.authorship(), h.name().to_string(), write));
                    }
                    Selector::Any => *bad = true,
                }
            }
            Expr::And(a, b) => {
                walk(a, found, bad);
                walk(b, found, bad);
            }
            // A disjunction, a negation, a presence test, a bracket: none of
            // them names one fact to write.
            _ => *bad = true,
        }
    }
    let (mut found, mut bad) = (Vec::new(), false);
    walk(&f.expr, &mut found, &mut bad);
    if bad {
        return None;
    }
    match found.as_slice() {
        [one] => Some(one.clone()),
        _ => None,
    }
}

/// A structural motion over a flat track list.
///
/// The album divider *is* the structure here — a "sibling" is the next album,
/// a "section" the next artist, and the "group" the run of tracks sharing an
/// album. Boundaries come from `list::album_starts`, the same key that decides
/// where a divider is drawn, so a motion always lands where the eye expects.
///
/// Returns a **track** index, which is what every flat view's cursor counts.
fn flat_step(ui: &Ui, ctx: &Context<'_>, motion: Motion, count: usize) -> Option<usize> {
    let owned;
    let ids: &[crate::model::rows::CopyId] = match ui.view() {
        View::Tree if ui.levels().is_flat() => ui.library.sorted(),
        View::Playlist if ui.playlist_pane == Pane::Tracks => ui.playlist.entries(),
        View::Queue => {
            owned = ui.queue.entries().copied().collect::<Vec<_>>();
            &owned
        }
        _ => return None,
    };
    if ids.is_empty() {
        return None;
    }

    let starts = match motion {
        Motion::NextSection
        | Motion::PrevSection
        | Motion::NextSectionEnd
        | Motion::PrevSectionEnd => list::artist_starts(ctx.library, ids),
        _ => list::album_starts(ctx.library, ids),
    };
    let mut at = current_cursor(ui).min(ids.len() - 1);

    // The last row of the run `s` begins: everything up to the next start.
    let run_end = |s: usize| {
        starts
            .iter()
            .copied()
            .find(|n| *n > s)
            .map(|n| n - 1)
            .unwrap_or(ids.len() - 1)
    };
    // The start of the run the cursor is in.
    let run_start = |at: usize| starts.iter().rev().copied().find(|s| *s <= at);

    for _ in 0..count.max(1) {
        let next = match motion {
            Motion::NextSibling | Motion::NextSection | Motion::NextFold => {
                starts.iter().copied().find(|s| *s > at)
            }
            Motion::PrevSibling | Motion::PrevSection => {
                starts.iter().rev().copied().find(|s| *s < at)
            }
            // vim's `zk` is the end of the previous fold. In a flat list the
            // album run is the fold, so that is the row before this run began
            // — and landing there puts the cursor in the previous run, so a
            // second press walks back again.
            Motion::PrevFold => run_start(at).filter(|s| *s > 0).map(|s| s - 1),
            // The first track of the run the cursor is in — and if it is
            // already there, the one above, so `-` walks out rather than
            // sticking.
            Motion::Parent => starts
                .iter()
                .rev()
                .copied()
                .find(|s| *s < at)
                .filter(|_| starts.binary_search(&at).is_ok())
                .or_else(|| run_start(at))
                .filter(|s| *s != at),
            // The last track before the next run begins.
            Motion::GroupEnd => Some(run_end(at)).filter(|s| *s != at),
            // `][` — the end of this artist's run, then the end of the next.
            Motion::NextSectionEnd => match run_start(at).map(run_end) {
                Some(end) if end > at => Some(end),
                _ => starts.iter().copied().find(|s| *s > at).map(run_end),
            },
            // `[]` — the row before this run started is the last of the one
            // before it.
            Motion::PrevSectionEnd => run_start(at).filter(|s| *s > 0).map(|s| s - 1),
        };
        match next {
            Some(to) => at = to,
            None => break,
        }
    }
    Some(at)
}

/// The list `zz`, `zt` and `zb` act on: the one you are looking at.
///
/// `None` where the focused pane is not a scrolling list — view 3's set of
/// playlists and view 7's open guide both draw themselves, and neither is long
/// enough to want this.
/// `zz` on whatever pane has the cursor, when it has a `Scroll` to do it with.
///
/// Separate from `Command::Place` so a motion can recentre without going back
/// through `execute`, which would record a second undo step and a second entry
/// in the repeat state for one keystroke.
fn recentre(ui: &Ui) {
    if let Some(scroll) = focused_scroll(ui) {
        scroll.centre_next.set(true);
    }
}

/// How far a page motion moves, from the pane's real height (#45).
///
/// This used to be a hardcoded 10, so `^f` moved a third of a page on a tall
/// terminal and overshot what was on screen in a short one — the one thing a
/// page motion is for is landing somewhere you can relate to where you were.
///
/// vim keeps **two lines** of the old screen as an anchor (`:h CTRL-F`), and
/// that overlap is not incidental: it is what makes the jump readable.
fn page_height(ui: &Ui) -> usize {
    ui.body_height.get().saturating_sub(2).max(1)
}

/// Half a screen — `^d` and `^u`. No overlap to subtract: half a page already
/// leaves half the screen in common.
fn half_page_height(ui: &Ui) -> usize {
    (ui.body_height.get() / 2).max(1)
}

fn focused_scroll(ui: &Ui) -> Option<&Scroll> {
    Some(match ui.view() {
        View::Tree if ui.levels().is_flat() => &ui.sorted_scroll,
        View::Tree => &ui.tree_scroll,
        View::Playlist if ui.playlist_pane == Pane::Tracks => &ui.playlist_scroll,
        View::Queue => &ui.queue_scroll,
        View::Info => &ui.info_scroll,
        View::Settings => &ui.settings_scroll,
        // The strips fit on a screen and do not scroll.
        View::Mixer => return None,
        View::Guide if ui.guide_pane == Pane::Tree => &ui.guides_scroll,
        View::Playlist | View::Guide => return None,
    })
}

/// Put the cursor on the playing track, wherever the current view keeps it.
///
/// In view 1 that means opening the folds hiding it, and nothing else — the
/// point is to find it without losing the shape you built up looking for it.
fn go_to_playing(ui: &mut Ui, _ctx: &Context<'_>) {
    let Some(id) = ui.playback.current else {
        ui.notify("nothing is playing");
        return;
    };
    let found = match ui.view() {
        View::Tree if ui.levels().is_flat() => {
            match ui.library.sorted().iter().position(|t| *t == id) {
                Some(at) => {
                    point_sorted_at(ui, at);
                    true
                }
                None => false,
            }
        }
        View::Tree => ui.tree.reveal(&ui.library, id),
        View::Playlist => match ui.playlist.entries().iter().position(|t| *t == id) {
            Some(at) => {
                ui.playlist_sel = at;
                ui.playlist_pane = Pane::Tracks;
                true
            }
            None => false,
        },
        View::Queue => match ui.queue.entries().position(|t| *t == id) {
            Some(at) => {
                ui.queue_sel = at;
                true
            }
            None => false,
        },
        _ => false,
    };
    if !found {
        ui.notify("the playing track is not in this view");
    }
}

/// Search from where the `/` prompt opened, on every keystroke.
///
/// vim's `incsearch`. Searching from the **origin** rather than from the
/// cursor is what makes it a preview: typing `bur` then `i` refines one search
/// rather than starting a second from wherever the first landed, so deleting a
/// character walks back to exactly where adding it went.
fn incsearch(ui: &mut Ui, ctx: &Context<'_>) {
    let Some(prompt) = ui.prompt.as_ref() else {
        return;
    };
    let PromptKind::Search(dir) = prompt.kind else {
        return;
    };
    let pattern = prompt.buffer.clone();
    if let Some(folds) = ui.search_folds.clone() {
        ui.tree.set_folds(folds);
    }
    if let Some(origin) = ui.search_origin {
        set_cursor(ui, origin);
    }
    if pattern.is_empty() {
        ui.highlight = None;
        return;
    }
    ui.highlight = Some(crate::text::Needle::new(&pattern));
    run_search(ui, ctx, &pattern, dir);
}

/// `Enter`: the preview is over, and **where it landed is where we stay**.
///
/// It used to run the search again here, from the cursor `incsearch` had
/// already moved — so `/bur` previewed the first Burial and `Enter` jumped
/// past it to the second. The comment said the right thing and the code did
/// not: in vim, `<CR>` accepts the match you are looking at.
///
/// So this records the search and keeps the highlight without moving. `n` is
/// how you go to the next one, which is the whole reason `n` exists.
fn commit_search(ui: &mut Ui, pattern: String, dir: SearchDir) {
    ui.search_origin = None;
    // Committed: whatever was opened to show the match stays open, as vim's
    // `foldopen+=search` leaves it.
    ui.search_folds = None;
    if pattern.is_empty() {
        return;
    }
    ui.highlight = Some(crate::text::Needle::new(&pattern));
    ui.last_search = Some((pattern, dir));
}

/// `Esc`, or backspacing past the sigil: put the cursor back and stop
/// highlighting. The search never happened.
fn abandon_search(ui: &mut Ui) {
    // **The folds go back too.** "The search never happened" has to include
    // what it opened, or `/` becomes a way to accidentally unfold the library
    // and `<Esc>` a way to notice afterwards (#131).
    if let Some(folds) = ui.search_folds.take() {
        ui.tree.set_folds(folds);
    }
    if let Some(origin) = ui.search_origin.take() {
        set_cursor(ui, origin);
    }
    ui.highlight = None;
}

/// Move the cursor to the next row matching `pattern`, wrapping once.
fn run_search(ui: &mut Ui, ctx: &Context<'_>, pattern: &str, dir: SearchDir) {
    let needle = crate::text::Needle::new(pattern);
    let start = search_cursor(ui, ctx);

    // **The tree asks the library, and the flat views search their own rows** — #261.
    //
    // The tree used to keep a haystack of every line, convert the cursor into that list's
    // coordinates, hunt in it and hand the row back to be revealed. All four steps were the
    // library's answer to one question, kept as a second copy of the tree that had to be
    // dropped by hand whenever the fold changed.
    if in_the_tree(ui) {
        let lib = std::mem::take(&mut ui.library);
        let hit = ui
            .tree
            .search(&lib, pattern, matches!(dir, SearchDir::Backward));
        ui.library = lib;
        if !hit {
            ui.notify(format!("no match for {pattern:?}"));
        }
        return;
    }
    match hunt(&search_rows(ui, ctx), &needle, start, dir) {
        Some(index) => place_search(ui, ctx, index),
        None => ui.notify(format!("no match for {pattern:?}")),
    }
}

/// The index of the next row matching, wrapping once.
///
/// **From one past the cursor**, so repeating a search advances rather than
/// finding where you already are.
fn hunt(
    haystack: &[crate::text::Haystack],
    needle: &crate::text::Needle,
    start: usize,
    dir: SearchDir,
) -> Option<usize> {
    let len = haystack.len();
    if len == 0 {
        return None;
    }
    (1..=len)
        .map(|offset| match dir {
            SearchDir::Forward => (start + offset) % len,
            SearchDir::Backward => (start + len - (offset % len)) % len,
        })
        .find(|index| haystack[*index].contains(needle))
}

/// Whether the current view is the folded tree, which is the one that searches
/// rows it is not showing.
fn in_the_tree(ui: &Ui) -> bool {
    ui.view() == View::Tree && !ui.levels().is_flat()
}

/// Where the cursor is, in the coordinates the search runs in — #131.
///
/// The tree searches every row and the cursor counts visible ones, so without
/// this the search would start from an index into a different list.
fn search_cursor(ui: &Ui, _ctx: &Context<'_>) -> usize {
    current_cursor(ui)
}

/// Put the cursor on the row a search found, opening the way to it — #131.
fn place_search(ui: &mut Ui, _ctx: &Context<'_>, at: usize) {
    set_cursor(ui, at);
}

/// Folded text for each row of the current view, for searching. Folded here
/// rather than per comparison, so a search over the library does the work once
/// per row instead of once per row per keystroke.
fn search_rows(ui: &Ui, ctx: &Context<'_>) -> Vec<crate::text::Haystack> {
    let rows: &dyn Listing = ctx.library;
    let describe = |id: &crate::model::rows::CopyId| {
        rows.listed(*id)
            .map(|r| {
                crate::text::Haystack::of(&format!("{} {} {}", r.file_under, r.album, r.title))
            })
            .unwrap_or_else(|| crate::text::Haystack::of(""))
    };
    match ui.view() {
        View::Tree if ui.levels().is_flat() => ui.library.sorted().iter().map(describe).collect(),
        // Artists, albums and tracks are all rows now, so `/` searches the
        // lot — which is what a single buffer should do.
        // **The tree does not come through here** (#131). Its haystack is
        // every row in the library, cached and lent by `with_searchable`
        // rather than built and handed over — this returns owned lists, and
        // for 7,178 rows that copy is the cost the cache exists to avoid.
        View::Tree => Vec::new(),
        View::Playlist => ui.playlist.entries().iter().map(describe).collect(),
        View::Queue => ui.queue.entries().map(describe).collect(),
        // **The panel searches its own lines** (#131). A fact log is exactly
        // the sort of thing you want to search, and its rows are already a
        // flat list with a cursor over them.
        View::Info => info_about(ui, ctx).map_or_else(Vec::new, |about| {
            info_lines(ui, &about)
                .iter()
                .map(|line| crate::text::Haystack::of(&info_text(line)))
                .collect()
        }),
        // Prose, scrolled rather than stepped through: `/` here would want to
        // search *within* a guide, which is a different motion than moving a
        // cursor between rows.
        View::Guide => Vec::new(),
        // Twenty fields under three strips; nothing worth searching.
        View::Mixer => Vec::new(),
        // A setting by its name or by what it does — `/headers` finds album_headers.
        View::Settings => settings::KNOBS
            .iter()
            .map(|(key, _)| {
                let knob = crate::cmd::param::Knob::Setting(*key);
                crate::text::Haystack::of(&format!("{} {}", key.name(), knob.param().meaning))
            })
            .collect(),
    }
}

/// One info line as text, for searching — the same words it is drawn with.
fn info_text(line: &InfoLine<'_>) -> String {
    use crate::model::about::Row;
    match line {
        InfoLine::Header { title, .. } => (*title).to_string(),
        InfoLine::Row(row) => match row {
            Row::Link { label, name, .. } => format!("{label} {name}"),
            Row::Claim { label, value, .. } => format!("{label} {value}"),
            Row::Fact { label, value } => format!("{label} {value}"),
            Row::Many { label, query, .. } => format!("{label} {query}"),
            Row::Happened {
                name,
                detail,
                device,
                ..
            } => format!("{name} {detail} {device}"),
        },
    }
}

/// One drawable line of the info panel — #126.
///
/// **Sections and rows in one list**, because that is what the cursor moves
/// through: a header is a thing you land on and fold, not a decoration between
/// the things you land on.
pub enum InfoLine<'a> {
    Header {
        title: &'a str,
        folded: bool,
        rows: usize,
    },
    Row(&'a crate::model::about::Row),
}

/// The panel's lines, folds applied.
///
/// Computed rather than cached: `about` is 66µs on the real library (#125),
/// which is nothing beside a keystroke, and a cache would be a second place
/// for the panel's contents to be wrong.
pub fn info_lines<'a>(ui: &Ui, about: &'a crate::model::about::About) -> Vec<InfoLine<'a>> {
    let mut out = Vec::new();
    for section in &about.sections {
        let folded = ui.info_folded.contains(&section.title);
        out.push(InfoLine::Header {
            title: &section.title,
            folded,
            rows: section.rows.len(),
        });
        if !folded {
            out.extend(section.rows.iter().map(InfoLine::Row));
        }
    }
    out
}

/// What the panel is showing, or nothing if it has not been pointed at
/// anything yet.
/// The page about the focus, **shared rather than copied** — #285.
///
/// `Rc`, because five callers ask for it and two of them run on every keystroke
/// in the panel: `current_len` to count the rows and `draw_info` to draw them.
/// Each was getting a deep clone of every section, row and string on a page that
/// had not changed — the cache made the *build* happen once and then handed out
/// a copy anyway.
pub fn info_about(ui: &Ui, ctx: &Context<'_>) -> Option<std::rc::Rc<crate::model::about::About>> {
    let focus = *ui.focus.last()?;
    let history = !ui.info_folded.contains(crate::model::about::FACTS);
    if let Some((was, asked, about)) = ui.about.borrow().as_ref()
        && *was == focus
        && *asked == history
    {
        return Some(std::rc::Rc::clone(about));
    }
    // **Asked, and only when the history pane is open** — #256. It used to be a flag on
    // a fold that carried a clone of the whole log; the log's owner answers it now, and
    // the cache above means a focus change asks once rather than a redraw asking always.
    // **And not at all when the library is the engine's.** `Remote::about` ignores what
    // it is handed and has the engine read its own history, so an attached view asking
    // its reading desk first was parsing 87 MB and walking 280,000 records for an answer
    // nobody read — ~670 ms per K press, and again on every play counted.
    let happened = if history && ui.reader.is_none() {
        ui.desk.history(focus)
    } else {
        Vec::new()
    };
    // **The question, not only the answer** — #293. `Folded` is what stops an
    // attached view paying for a log read nobody is looking at; `Shown` with an
    // empty slice is "open, and this side has no log to read from", which is an
    // attached view and is the case the engine answers for itself.
    let asked = if history {
        crate::model::about::History::Shown(&happened)
    } else {
        crate::model::about::History::Folded
    };
    let built = Instant::now();
    let about = std::rc::Rc::new(crate::model::rows::Listing::about(
        ctx.library,
        focus,
        asked,
    ));
    // **Only when it was actually built**, so a slow frame's line can say
    // whether the page was the reason — #291.
    ui.page_cost.set(Some(built.elapsed()));
    *ui.about.borrow_mut() = Some((focus, history, std::rc::Rc::clone(&about)));
    Some(about)
}

fn current_len(ui: &Ui, ctx: &Context<'_>) -> usize {
    match ui.view() {
        View::Tree if ui.levels().is_flat() => ui.library.sorted().len(),
        View::Tree => ui.tree.total(&ui.library),
        View::Playlist => match ui.playlist_pane {
            Pane::Tree => ui.playlist_rows.len(),
            Pane::Tracks => ui.playlist.len(),
        },
        // The whole projection, not just the queued part: the cursor ranges
        // over what would play next, and only the edits are confined.
        View::Queue => up_next(ui, ctx).len(),
        View::Guide => match ui.guide_pane {
            Pane::Tree => crate::guides::GUIDES.len(),
            // Scrolling *is* moving a cursor down the text, so the pane's
            // length is its line count and `G` reaches the end for free.
            // The furthest the text can scroll, from what was last drawn —
            // so `G` lands on the last screenful and `k` moves from there.
            Pane::Tracks => {
                let (lines, height) = ui.guide_view.get();
                lines.saturating_sub(height) + 1
            }
        },
        View::Settings => settings::KNOBS.len(),
        View::Mixer => mixer::fields(ui.live).len(),
        // Counted, not built: the lines are a `Vec` of every row every call, and this is
        // asked on every motion.
        View::Info => info_about(ui, ctx).map_or(0, |a| {
            a.sections
                .iter()
                .map(|s| {
                    1 + if ui.info_folded.contains(&s.title) {
                        0
                    } else {
                        s.rows.len()
                    }
                })
                .sum()
        }),
    }
}

/// Where view 2's cursor is, resolving the mark when the index has gone stale.
///
/// **The index is a hint and the mark is the truth.** Checking the hint is one lookup and it is
/// right whenever the list has not moved under it, which is almost always; the scan is what a
/// rebuild costs instead of the ~0.8 s it used to spend paging the ordering in to avoid one.
///
/// Read-only, so the hint is not written back here — the next motion sets it, through
/// [`set_cursor`].
fn sorted_cursor(ui: &Ui) -> usize {
    let rows = ui.library.sorted();
    match ui.sorted_mark {
        Some(mark) if rows.get(ui.sorted) == Some(&mark) => ui.sorted,
        Some(mark) => rows
            .iter()
            .position(|row| *row == mark)
            // Gone from the list: stay where you were, clamped. Row 0 is a guess that is wrong
            // every time the list is longer than one.
            .unwrap_or_else(|| ui.sorted.min(rows.len().saturating_sub(1))),
        None => ui.sorted.min(rows.len().saturating_sub(1)),
    }
}

fn current_cursor(ui: &Ui) -> usize {
    match ui.view() {
        View::Tree if ui.levels().is_flat() => sorted_cursor(ui),
        View::Tree => ui.tree.selected,
        View::Playlist => match ui.playlist_pane {
            Pane::Tree => ui.playlists_sel,
            Pane::Tracks => ui.playlist_sel,
        },
        View::Queue => ui.queue_sel,
        View::Guide => match ui.guide_pane {
            Pane::Tree => ui.guide_sel,
            Pane::Tracks => ui.guide_scroll,
        },
        View::Info => ui.info_sel,
        View::Settings => ui.settings_sel,
        View::Mixer => ui.mixer_sel,
    }
}

/// Move view 2's cursor to a row, and remember which row that is.
///
/// The ordering is certainly here: a motion in view 2 happens in a pane that has drawn.
fn point_sorted_at(ui: &mut Ui, next: usize) {
    ui.sorted = next;
    ui.sorted_mark = ui.library.sorted().get(next).copied();
}

fn set_cursor(ui: &mut Ui, next: usize) {
    match ui.view() {
        View::Info => ui.info_sel = next,
        View::Settings => ui.settings_sel = next,
        View::Mixer => ui.mixer_sel = next,
        View::Tree if ui.levels().is_flat() => point_sorted_at(ui, next),
        View::Tree => ui.tree.selected = next,
        View::Playlist => match ui.playlist_pane {
            Pane::Tree => ui.playlists_sel = next,
            Pane::Tracks => ui.playlist_sel = next,
        },
        View::Queue => ui.queue_sel = next,
        View::Guide => match ui.guide_pane {
            Pane::Tree => {
                ui.guide_sel = next;
                // A new guide starts at its top, not wherever the last one
                // happened to be scrolled to.
                ui.guide_scroll = 0;
            }
            Pane::Tracks => ui.guide_scroll = next,
        },
    }
}

/// View 7: the guides. Titles on the left, the guide on the right.
///
/// Two panes rather than one scrolling document, for the same reason view 1
/// and view 3 have them: the list is how you *choose*, and it must stay
/// visible while you read.
fn draw_guides(frame: &mut Frame, area: Rect, ui: &Ui) {
    let theme = &ui.theme;
    let [left, right] =
        Layout::horizontal([Constraint::Percentage(28), Constraint::Percentage(72)]).areas(area);

    let mut titles: Vec<ListItem> = crate::guides::GUIDES
        .iter()
        .map(|g| ListItem::new(Line::from(Span::raw(format!("  {}", g.title)))))
        .collect();
    let mut state =
        ui.guides_scroll
            .state_within(Some(ui.guide_sel), titles.len(), view_height(left));
    pad_to_view(&mut titles, theme, left, state.offset());
    frame.render_stateful_widget(
        List::new(titles)
            .block(pane_block(theme, "guide", ui.guide_pane == Pane::Tree))
            .highlight_style(highlight(theme, ui.guide_pane == Pane::Tree)),
        left,
        &mut state,
    );
    ui.guides_scroll.remember(&state);

    let Some(guide) = crate::guides::GUIDES.get(ui.guide_sel) else {
        return;
    };
    let height = right.height.saturating_sub(2) as usize;
    let body = crate::guides::body(guide, &ui.bindings);
    let text = crate::guides::wrapped(&body, right.width.saturating_sub(3) as usize);
    // Recorded so the cursor's range matches what is actually on screen. Only
    // here are the pane's width and height known.
    ui.guide_view.set((text.len(), height));
    // Scrolled by the cursor, so `j`, `3j`, `gg` and `G` reach the text with
    // no scroll keys of its own.
    let first = ui
        .guide_scroll
        .min(text.len().saturating_sub(height.max(1)));
    let lines: Vec<Line> = text
        .iter()
        .skip(first)
        .take(height)
        .map(|(kind, raw)| {
            let style = match kind {
                crate::guides::Kind::Heading => theme.get(theme::Role::SettingKey),
                crate::guides::Kind::Example => theme.get(theme::Role::StatusNotice),
                crate::guides::Kind::Prose => theme.get(theme::Role::StatusText),
            };
            Line::from(Span::styled(format!(" {raw}"), style))
        })
        .collect();

    frame.render_widget(
        Paragraph::new(lines).block(pane_block(
            theme,
            guide.title,
            ui.guide_pane == Pane::Tracks,
        )),
        right,
    );
}

/// View 3's left pane: what there is to open.
fn draw_playlists(frame: &mut Frame, area: Rect, ui: &Ui) {
    let theme = &ui.theme;
    let mut lines: Vec<Line> = Vec::new();

    if ui.playlist_rows.is_empty() {
        let hint = if ui.data_dir.is_some() {
            "  no playlists yet — `:playlist save <name>` writes the current one"
        } else {
            "  no playlists — set `data_dir` in the config"
        };
        lines.push(Line::from(Span::styled(
            hint,
            theme.get(theme::Role::StatusDim),
        )));
    }

    for (i, row) in ui.playlist_rows.iter().enumerate() {
        let open = ui.open.as_ref().is_some_and(|o| o.name() == row.name);
        let body = if i == ui.playlists_sel {
            theme.get(theme::Role::SelectionFocused)
        } else {
            theme.get(theme::Role::StatusText)
        };
        lines.push(Line::from(vec![
            // A rule is marked, not hidden: opening one gives a list you
            // cannot edit, and that is worth knowing before you press enter.
            Span::styled(
                if open { "  > " } else { "    " },
                theme.get(theme::Role::StatusPlaying),
            ),
            Span::styled(format!("{:<20}", row.name), body),
            Span::styled(
                if row.rule { "rule  " } else { "      " },
                theme.get(theme::Role::StatusNotice),
            ),
            Span::styled(row.detail.clone(), theme.get(theme::Role::StatusDim)),
        ]));
    }

    frame.render_widget(
        Paragraph::new(lines).block(pane_block(
            theme,
            "playlists",
            ui.playlist_pane == Pane::Tree,
        )),
        area,
    );
}

pub fn draw(frame: &mut Frame, ui: &Ui, ctx: &Context<'_>) {
    // A completion menu takes room from the bottom of the body, so the view
    // above stays visible rather than being replaced.
    // The help popup shares the completion menu's slot: same shape, same
    // reason — a list of things you might type next, without covering the view
    // it is helping you use.
    // A third occupant of the same slot: the keys that could follow what you
    // have typed so far. Derived from `pending` rather than stored, for the
    // same reason the pending-key indicator is — there is no second copy of
    // the truth to keep in step.
    let which = which_key_rows(ui, Instant::now());
    //
    // **Not any more** — #420. With the views behind the leader it offered eighteen keys,
    // and a slot capped at ten rows hid the transport row under "… 4 more". It floats in
    // the bottom right of the body now, as vimtracker's does, one key to a line and as
    // tall as the body allows.
    let menu_height = match (&ui.prompt, &ui.help) {
        (Some(p), _) => menu_height(p, frame.area().width),
        (None, Some(rows)) => rows_height(rows, frame.area().width),
        _ => 0,
    };

    // **Two rows at the bottom** — #425: what is playing and the mode, then what was just
    // said or the line being typed.
    let [tabs, body, menu, status, message] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Min(1),
        Constraint::Length(menu_height),
        Constraint::Length(1),
        Constraint::Length(1),
    ])
    .areas(frame.area());
    ui.body_height.set(view_height(body));

    // Cleared when nothing is drawn, so the key exception above is asking
    // about the popup that is actually on screen rather than the last one.
    if ui.prompt.is_some() || (ui.help.is_none() && which.is_none()) {
        ui.help_view.set((0, 0));
    }

    if menu_height > 0 {
        match (&ui.prompt, &ui.help, &which) {
            (Some(prompt), _, _) => draw_completions(frame, menu, ui, prompt),
            (None, Some(rows), _) => draw_help(
                frame,
                menu,
                ui,
                rows,
                // The mode's name when there is one: in transport mode these
                // are the mode's keys and not the view's, and naming the view
                // would be naming the thing they are *not* coming from.
                &format!(
                    "{} — keys that work here",
                    match ui.mode {
                        crate::cmd::Mode::Normal => ui.view().title(),
                        crate::cmd::Mode::Transport => "transport",
                    }
                ),
            ),
            _ => {}
        }
    }

    frame.render_widget(statusline::tabs(&ui.theme, ui.view()), tabs);
    // **The CPU figure in the corner** (#486), over the tab row's right end.
    if let Some(load) = ctx.player.and_then(|p| p.cpu_load()) {
        frame.render_widget(Paragraph::new(statusline::system(&ui.theme, load)), tabs);
    }
    frame.render_widget(statusline::status(ui, ctx), status);
    match &ui.prompt {
        Some(prompt) => {
            frame.render_widget(statusline::prompt_line(&ui.theme, prompt), message);
            // Park the cursor after the typed text, so the line looks like the
            // input it is.
            frame.set_cursor_position((
                message.x + 1 + prompt.buffer.chars().count() as u16,
                message.y,
            ));
        }
        None => frame.render_widget(statusline::message(ui), message),
    }

    // A rule-owned list says whose rule it is, so "why can I not delete this
    // row" has an answer on screen rather than only in the refusal message.
    //
    // **Each window draws itself, from its own `Window`** (#275). It used to be
    // `ui.view` for the first half and `split.other` for the second, which is
    // why the focused one was always on the left: the state had no place to put
    // *where* a window is. A window carries its own `levels` too, so a body
    // drawn here never reads the focused window's grouping for a window that is
    // not focused — the bug that shape could not even express.
    let areas: Vec<Rect> = if ui.windows.is_split() {
        let extent = match ui.windows.axis() {
            Axis::Vertical => body.width,
            Axis::Horizontal => body.height,
        };
        let sizes = ui.windows.constraints(extent);
        match ui.windows.axis() {
            Axis::Vertical => Layout::horizontal(sizes),
            Axis::Horizontal => Layout::vertical(sizes),
        }
        .split(body)
        .to_vec()
    } else {
        vec![body]
    };
    for (i, (window, area)) in ui.windows.all().iter().zip(areas).enumerate() {
        draw_body(frame, area, ui, ctx, *window, ui.windows.has_focus(i));
    }

    // **Last, and over the middle of the view.** #34 put this in the bottom
    // slot, where it read as one more transient helper beside the completion
    // menu — and a mode you do not notice is a mode you press navigation keys
    // in, which is exactly what happened in use.
    //
    // Floating over the centre is the difference between a panel that *reports*
    // the mode and one that *is* it. It covers the list on purpose: in transport
    // mode the list is not what your hands are doing.
    if ui.mode == crate::cmd::Mode::Transport {
        draw_transport(frame, body, ui, ctx);
    }

    // **What can follow the keys typed so far, in the bottom right** — #420. Named for
    // the prefix rather than the view: what you are looking at is the continuation of
    // something you started typing. Only when no prompt or help has the slot, which is
    // the precedence it had when it shared it.
    if let (None, None, Some(rows)) = (&ui.prompt, &ui.help, &which) {
        let area = bottom_right(
            body,
            completion_column(rows) as u16 + 4,
            rows.len() as u16 + 2,
        );
        frame.render_widget(ratatui::widgets::Clear, area);
        draw_help(
            frame,
            area,
            ui,
            rows,
            &format!("after {}", crate::cmd::keys::format_seq(&ui.pending)),
        );
    }

    // **Over everything, including transport.** The picker is a mode with the
    // whole keyboard, so it is drawn where your attention is.
    if let Some(picker) = &ui.picker {
        draw_picker(frame, body, ui, picker);
    }
}

/// How tall the picker floats, and how wide. Wide enough for the rendered row
/// the title format produces, which is what it ranks over.
const PICKER_WIDTH: u16 = 78;
const PICKER_HEIGHT: u16 = 18;

/// Draw one pane.
///
/// **Takes the view rather than reading `ui.view()`**, because a split draws two
/// (#97). Everything else about a pane still comes from `ui`: the cursors are
/// per view *kind*, so two panes showing different views already have their
/// own — and two showing the same view share one, which is the honest
/// limitation of not giving a pane its own state.
/// How tall the queue panel is: as tall as the programme wants, capped twice.
///
/// Twelve rows, so a long programme cannot take the screen; and half the frame,
/// so a short terminal keeps a usable view above it. Three is the floor — two
/// rows of border and one of content, which is the smallest thing that still
/// reads as a list.
///
/// **A function rather than three chained calls inside `draw`**, because the
/// cap is the claim and a claim wants somewhere to be asserted. Testing it
/// through `render` did not work: at eight rows the string that was supposed to
/// prove the body survived (`One Artist`) is also in the panel's own track
/// rows, so the assertion passed with the half-frame cap deleted (§13).
fn queue_panel_height(rows: usize) -> u16 {
    u16::try_from(rows)
        .unwrap_or(u16::MAX)
        .saturating_add(2)
        .clamp(3, 12)
}

/// The programme, wherever it is drawn — view 4's body or `gq`'s panel.
///
/// **One renderer, because they are one set of rows** (#274). The proposal this
/// came from modelled the queue as a quickfix *list*, which is a different
/// thing from a quickfix *window*: the panel is a second place to put the same
/// page, not a second copy of it. A panel that built its own rows could
/// disagree with view 4 about what is next, which is the failure `up_next`
/// exists to prevent — it is already the single source the transport line and
/// view 4 share.
///
/// The cursor is `queue_sel` in both, for the same reason: #97 made cursors
/// per view *kind*, and the queue drawn small is still the queue.
fn draw_queue(frame: &mut Frame, area: Rect, ui: &Ui, ctx: &Context<'_>, focused: bool) {
    let rows = up_next(ui, ctx);
    let entries: Vec<_> = rows.iter().map(|(id, _)| *id).collect();
    let queued = rows
        .iter()
        .take_while(|(_, from)| *from == crate::next::Upcoming::Queued)
        .count();
    draw_tracks(
        frame,
        area,
        ui,
        ctx,
        TrackList {
            scroll: &ui.queue_scroll,
            ids: &entries,
            selected: ui.queue_sel,
            title: "up next",
            focused,
            divide: false,
            // Drawn above the first row the queue does not own, so the line
            // between "you can move this" and "this is what would happen" is
            // shown rather than described.
            section: (queued < entries.len()).then(|| (queued, "the pool, from here".to_string())),
        },
    )
}

/// One window's body.
///
/// **Takes the `Window`, not a `View`** — a non-focused window's grouping is its
/// own, and reading `ui.levels()` here would draw it the way the *focused*
/// window is grouped (#275).
fn draw_body(
    frame: &mut Frame,
    body: Rect,
    ui: &Ui,
    ctx: &Context<'_>,
    window: Window,
    focused: bool,
) {
    let view = window.view;
    let playlist_title = match &ui.open {
        Some(o) => o.name().to_string(),
        None => "nothing open".to_string(),
    };
    match view {
        // **One view, drawn by what `levels` says** (#97).
        View::Tree if !window.levels.is_flat() => draw_tree(frame, body, ui, ctx),
        View::Tree => draw_tracks(
            frame,
            body,
            ui,
            ctx,
            TrackList {
                scroll: &ui.sorted_scroll,
                ids: ui.library.sorted(),
                selected: sorted_cursor(ui),
                title: "sorted",
                focused,
                divide: true,
                section: None,
            },
        ),
        View::Playlist => {
            // Pick on the left, see it on the right — view 1's shape, because
            // it is the same idea and `tab` already means this.
            let [left, right] =
                Layout::horizontal([Constraint::Percentage(35), Constraint::Percentage(65)])
                    .areas(body);
            draw_playlists(frame, left, ui);
            draw_tracks(
                frame,
                right,
                ui,
                ctx,
                TrackList {
                    scroll: &ui.playlist_scroll,
                    ids: ui.playlist.entries(),
                    selected: ui.playlist_sel,
                    title: &playlist_title,
                    focused: focused && ui.playlist_pane == Pane::Tracks,
                    divide: false,
                    section: None,
                },
            );
        }
        View::Queue => draw_queue(frame, body, ui, ctx, focused),
        View::Guide => draw_guides(frame, body, ui),
        View::Info => draw_info(frame, body, ui, ctx, focused),
        View::Settings => settings::draw(frame, body, ui, ctx, focused),
        View::Mixer => mixer::draw(frame, body, ui, ctx, focused),
    }
}

/// Cut a label to fit, by characters rather than bytes.
///
/// A row is a rendered template and may hold anything a tag does; slicing on a
/// byte boundary would panic on the first accented artist.
/// How wide each column of an info row may be, in a panel this wide — #282.
///
/// **The last column is the one that must not vanish.** Every row kind puts its
/// provenance or its handle last: a claim's basis, a count's query, an event's
/// detail. The widths were fixed — `{label:<14}`, `{value:<22}`, then the rest —
/// so a half-width panel ran the last column off the edge with nothing to say it
/// had. `artist="Anderson .Paak"` became `artist="Anderson`, which is worse than
/// eliding it: what is left is a **plausible** query rather than a visibly
/// incomplete one, and a claim whose source is gone is a value the library never
/// asserted, which inverts `info-panel.md`'s one rule.
///
/// So the earlier columns give way and the tail is reserved. Anything that gives
/// way is elided with `…` by [`clip`], because the point is not to fit — it is
/// that you can see when something did not.
///
/// **Wide is byte-for-byte what it was**, so view 8 full-screen is unchanged and
/// the tests that read it did not have to move.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Cols {
    label: usize,
    value: usize,
    /// What the tail has to play with. Advisory: the tail is last, so it is
    /// clipped to this rather than padded to it.
    tail: usize,
}

impl Cols {
    /// The indent every row carries, which is not available to any column.
    const INDENT: usize = 4;
    /// Widest sensible label, and what it has always been.
    const LABEL: usize = 14;
    /// Ditto the value.
    const VALUE: usize = 22;
    /// Below this a label stops being readable, so the value gives way first.
    const LABEL_MIN: usize = 8;
    const VALUE_MIN: usize = 6;
    /// Enough for `tag · certain` or `ruled out · …`, which is the shortest a
    /// source can be and still say who.
    const TAIL_MIN: usize = 13;

    /// `inner` is the width inside the panel's border.
    fn of(inner: usize) -> Self {
        let free = inner.saturating_sub(Self::INDENT);
        // The roomy case first, and it is exactly the old numbers.
        if free >= Self::LABEL + Self::VALUE + Self::TAIL_MIN {
            return Self {
                label: Self::LABEL,
                value: Self::VALUE,
                tail: free - Self::LABEL - Self::VALUE,
            };
        }
        // The value gives way before the label: a label is a word you are
        // scanning down a column, and a clipped one stops being findable.
        let value = free
            .saturating_sub(Self::LABEL + Self::TAIL_MIN)
            .clamp(Self::VALUE_MIN, Self::VALUE);
        let label = free
            .saturating_sub(value + Self::TAIL_MIN)
            .clamp(Self::LABEL_MIN, Self::LABEL);
        Self {
            label,
            value,
            tail: free.saturating_sub(label + value).max(Self::TAIL_MIN),
        }
    }
}

fn clip(s: &str, width: usize) -> String {
    if s.chars().count() <= width {
        return s.to_string();
    }
    s.chars().take(width.saturating_sub(1)).collect::<String>() + "…"
}

/// A device id, short enough to sit in a column.
///
/// The whole uuid is what a log holds and is unreadable in a line; the leading
/// hex is enough to tell two machines apart, which is what the column is for.
fn short(device: &str) -> String {
    device.chars().take(8).collect()
}

/// The path taken, as the panel shows it — #127.
///
/// **Elided in the middle**, keeping the first and the last: where the reader
/// started and where they are are the two that matter, and the steps between
/// are what a one-line trail has no room for.
fn breadcrumb(ui: &Ui, ctx: &Context<'_>) -> String {
    /// Beyond this the middle is replaced by how many were dropped.
    const SHOWN: usize = 4;

    // **A name, not a page.** Asking `about` for each step built the whole
    // thing — the fact log included — once per step, per frame.
    let name = |focus: &crate::model::focus::Focus| {
        crate::model::rows::Listing::label_of(ctx.library, *focus)
    };
    let steps: Vec<String> = match ui.focus.len() {
        0 => return String::new(),
        n if n <= SHOWN => ui.focus.iter().map(name).collect(),
        n => {
            let mut out = vec![name(&ui.focus[0]), format!("… {} more", n - (SHOWN - 1))];
            out.extend(ui.focus[n - (SHOWN - 2)..].iter().map(name));
            out
        }
    };
    steps.join(" ▸ ")
}

/// **How deep a path may go before the oldest step is forgotten** — #127.
///
/// A jump list, bounded like every other walk in this model (#79, #93). A
/// cycle is *ordinary* here — recording → concept → back to the same recording
/// is a real path somebody may want to take — so this is not cycle detection
/// and must not be: it is the bound that stops an unbounded one costing
/// memory. The oldest step goes, as vim's jumplist does.
const DEEPEST: usize = 32;

/// Follow the link under the cursor, or fold the section it is on — #127.
fn follow_link(ui: &mut Ui, ctx: &Context<'_>) {
    use crate::model::about::Row;
    let Some(about) = info_about(ui, ctx) else {
        return;
    };
    let lines = info_lines(ui, &about);
    let Some(line) = lines.get(ui.info_sel) else {
        return;
    };
    let to = match line {
        InfoLine::Header { title, .. } => {
            let title = (*title).to_string();
            drop(lines);
            if !ui.info_folded.remove(&title) {
                ui.info_folded.insert(title);
            }
            // The cursor stays on the header it just folded, which is where
            // the reader is looking.
            return;
        }
        InfoLine::Row(Row::Link { to, .. }) => Some(*to),
        InfoLine::Row(Row::Claim { to, .. }) => *to,
        // **Nothing to follow, and it says so.** A row that silently did
        // nothing would read as a broken link rather than as a fact. A
        // recorded fact is the same: it is a thing that happened, not a place.
        InfoLine::Row(Row::Fact { .. } | Row::Happened { .. }) => None,
        InfoLine::Row(Row::Many { query, .. }) => {
            let query = query.clone();
            drop(lines);
            ui.notify(format!("{query} — :view it to see them"));
            return;
        }
    };
    drop(lines);
    let Some(to) = to else {
        ui.notify("nothing to follow here");
        return;
    };
    ui.focus.push(to);
    if ui.focus.len() > DEEPEST {
        ui.focus.remove(0);
    }
    ui.info_sel = 0;
    // **A navigation, so the projections follow** — #281.
    relocate_to(ui, ctx, to);
}

/// Put the panel where the reader can see it, **without taking a window that is
/// already showing something else** (#276).
///
/// With one window this is what it always was: `K` switches to the panel. With
/// the panel already open in another window, `K` is a question asked *of that
/// window* — switching this one too would answer it by covering the list the
/// question was about.
fn show_info(ui: &mut Ui) {
    if ui.windows.all().iter().any(|w| w.view == View::Info) {
        return;
    }
    switch_view(ui, View::Info);
}

/// **Walk the projections to what somebody just navigated to** — #281.
///
/// `just bench-reveal` measured what this costs: **1.3–1.7 ms**, dominated by
/// the unfolded flatten `Browsing::find` needs before it can scan. That number
/// is why this is called from the *navigation* sites and not from
/// [`track_focus`]:
///
/// > **A projection relocates when somebody navigated, not when the cursor
/// > drifted.**
///
/// A focus changes two ways and they are different acts. The cursor moved under
/// it — #276, cheap, and moving other windows for it would pay a flatten per
/// `j`. Or somebody followed a link, typed `:info`, chose from the picker:
/// deliberate, a few a minute, and the one where moving the other windows is
/// the point. That is sharper than the one-way fall-back `view-model.md` §10
/// reached for, and it is what the measurement actually implies — the thing to
/// switch off was never a direction.
///
/// **Unconditional, not only when a tree is on screen.** It is the same 1.3 ms
/// either way and it means `g<Tab>` back to the library finds the cursor where
/// you navigated, rather than the feature working only in a split.
///
/// `covers` is what makes every focus kind reachable: it answers "which
/// recordings is this focus about" for all eight, and `copies_of` turns those
/// into rows. It already existed for the panel's own "filed in" section.
fn relocate_to(ui: &mut Ui, ctx: &Context<'_>, focus: crate::model::focus::Focus) {
    ui.relocations.set(ui.relocations.get() + 1);
    let recordings = ctx.library.covers(focus);
    let Some(copy) = recordings.iter().find_map(|r| {
        ctx.library
            .copies_of(std::slice::from_ref(r))
            .get(r)
            .copied()
    }) else {
        return;
    };
    // Opens the way and lands on the track. For a recording that is the answer;
    // for anything else it is how the ancestors get opened at all.
    if !ui.tree.reveal(&ui.library, copy) {
        return;
    }

    // **Nearest ancestor, and it falls out of trying the exact seat first**
    // (§10). A focus that is *about* a record wants the record's row, and an
    // artist wants the artist's — but a window grouped by genre has neither, and
    // since #275 the grouping is per window. So ask for the deepest seat that
    // fits the kind, then a shallower one, and if the tree holds neither the
    // cursor stays on the track, which is the nearest thing it does hold.
    use crate::model::focus::Focus;
    let depth = match focus {
        // The track itself is the seat; `reveal` already put the cursor there.
        Focus::Recording(_) | Focus::Encoding(_) => return,
        Focus::Release(_) | Focus::ReleaseGroup(_) | Focus::Work(_) => 2,
        Focus::Artist(_) | Focus::Concept(_) | Focus::Collection(_) => 1,
    };
    let Some((artist, album)) = ui.library.locate(copy) else {
        return;
    };
    for want in (1..=depth).rev() {
        let path = match want {
            1 => vec![artist.clone()],
            _ => vec![artist.clone(), album.clone()],
        };
        if let Some(at) = ui.library.at(&ui.tree.folds(), &(path, None)) {
            ui.tree.selected = at;
            return;
        }
    }
}

/// Back to where the reader came from — #127.
///
/// **Popping past the bottom leaves the panel**, because the way in is the way
/// out: the step before the first focus is the view `K` was pressed in.
fn go_back(ui: &mut Ui, ctx: &Context<'_>) {
    ui.focus.pop();
    ui.info_sel = 0;
    if ui.focus.is_empty() {
        let _ = ctx;
        switch_view(ui, ui.windows.focused().previous);
    }
}

/// Open the panel on the row under the cursor — #126.
///
/// **On its recording**, not on the copy. The row is an `Id<Encoding>`, the
/// bytes, and almost everything worth reading is about the performance — so
/// opening on the encoding would put the useful screen one hop away every
/// time. The copy is listed under `copies`, one keystroke away, and the
/// section is named for what it is rather than hiding the distinction.
fn open_info(ui: &mut Ui, ctx: &Context<'_>, what: Option<crate::cmd::Named>) {
    use crate::model::about::Found;

    // **A named thing reaches past the cursor** (#129). Half of what the panel
    // can show is not a row — a release group, an artist, a concept, a crate —
    // and without this they are reachable only by finding a track that happens
    // to link to one and walking there.
    if let Some(named) = what {
        let (found, asked) = match &named {
            crate::cmd::Named::Exactly(focus) => (Found::One(*focus), focus.kind().to_string()),
            crate::cmd::Named::Called(kind, name) => (
                crate::model::rows::Listing::find(ctx.library, *kind, name),
                format!("{} called {name:?}", kind.word()),
            ),
        };
        let what = match &named {
            crate::cmd::Named::Called(kind, _) => kind.word(),
            crate::cmd::Named::Exactly(_) => "things",
        };
        land(ui, ctx, found, &asked, what);
        return;
    }

    // Already in the panel: `K` again is a no-op rather than a re-open, so it
    // cannot quietly throw away where you have navigated to (#127).
    if ui.view() == View::Info {
        return;
    }
    match under_cursor(ui, ctx) {
        Ok((found, asked, what)) => land(ui, ctx, found, &asked, what),
        Err(why) => ui.notify(why),
    }
}

/// **What the cursor is on, as a thing the panel can be about** — the row's own kind.
///
/// `K` resolved the cursor through `selected_track`, which is the right question for `x`
/// — a closed album plays from the top — and the wrong one here: `K` over Aphex Twin
/// opened the page of the first track under him, and the artist's page, which is where
/// "filed in" for the artist would go, was reachable only as `:info artist "Aphex Twin"`.
///
/// A node is what its *level* says it is, not what the row variant is called: the tree's
/// `Artist` row is the outer key, and `:view levels genre,album` makes that a concept.
/// So the field decides — an artist field finds the artist by name, a facet finds the
/// concept on that axis, and an album reaches its release group through the first track
/// under it, because album titles are not unique and a group is not found by name.
///
/// **Refused by name where the library has no page.** A year or a label is a value the
/// tree can group by and nothing the panel can be about; saying which is what stops `K`
/// from silently opening a track instead.
///
/// Returns what was found, what was asked for (for the "no such" message), and the word
/// for the kind (for the picker's title).
fn under_cursor(
    ui: &Ui,
    ctx: &Context<'_>,
) -> Result<(crate::model::about::Found, String, &'static str), String> {
    use crate::model::about::{Found, Kind};
    use crate::model::focus::Focus;
    use crate::query::format::Field;
    use crate::ui::tree::Row;

    let listing = ctx.library;
    let recording_page = |copy: Option<CopyId>| -> Result<_, String> {
        let Some(copy) = copy else {
            return Err("nothing under the cursor to look up".to_string());
        };
        // **A row with no recording says so.** A file nothing has identified is an
        // ordinary row (§1) and it has no performance to describe; opening an
        // empty page would read as "nothing is known", which is a different claim.
        let Some(recording) = crate::model::rows::Listing::recording_of(listing, copy) else {
            return Err("this row names no recording — nothing to say about it".to_string());
        };
        Ok((
            Found::One(Focus::Recording(recording)),
            "recording".to_string(),
            "recordings",
        ))
    };

    let Some((outer, inner)) = ui.levels().pair().filter(|_| ui.view() == View::Tree) else {
        return recording_page(ui.selected_track(ctx));
    };
    let Some(row) = ui.tree.here(&ui.library) else {
        return recording_page(None);
    };
    // **The record a node is on**, through the first track's own page — which is how the
    // library says what record a row is on; a title is not an identity and cannot be
    // looked up.
    let record = || -> Result<_, String> {
        let first = ui.tree.tracks_for(&ui.library).into_iter().next();
        let Some(recording) =
            first.and_then(|copy| crate::model::rows::Listing::recording_of(listing, copy))
        else {
            return Err("this album names no recording — nothing to say about it".to_string());
        };
        let about = crate::model::rows::Listing::about(
            listing,
            Focus::Recording(recording),
            crate::model::about::History::Folded,
        );
        let group = about
            .sections
            .iter()
            .flat_map(|s| &s.rows)
            .find_map(|row| match row {
                crate::model::about::Row::Link {
                    to: to @ Focus::ReleaseGroup(_),
                    ..
                } => Some(*to),
                _ => None,
            });
        match group {
            Some(focus) => Ok((Found::One(focus), "release group".to_string(), "records")),
            None => Err("this album is on no release the library knows — K on a track".to_string()),
        }
    };

    let (level, display) = match row {
        Row::Track { id, .. } => return recording_page(Some(id)),
        Row::Artist { display, .. } => (outer, display),
        Row::Album { display, .. } => (inner, display),
        // A disc is part of its record, and the record is what has a page.
        Row::Disc { .. } => return record(),
    };
    // **A field the library has no page for is refused before its value is read**: a
    // year node has no page whether it says 2015 or nothing at all.
    if !matches!(
        level.field,
        Field::Artist | Field::AlbumArtist | Field::FileUnder | Field::Facet(_) | Field::Album
    ) {
        return Err(format!(
            "a {} has no page — K on a track or an artist",
            level.field.name()
        ));
    }
    // **The stand-in is a node and not a thing.** A row with no genre is drawn under
    // "Nothing said", and looking that up as a genre would report no genre by that name —
    // true, and the wrong answer.
    if display == crate::model::tree::NOTHING_SAID {
        return Err(format!(
            "nothing is said about these — there is no {} to look up",
            level.field.name()
        ));
    }
    if display == crate::model::tree::NO_ALBUM {
        return Err("these are on no record the library knows — K on a track".to_string());
    }
    match level.field {
        Field::Artist | Field::AlbumArtist | Field::FileUnder => Ok((
            crate::model::rows::Listing::find(listing, Kind::Artist, &display),
            format!("artist called {display:?}"),
            "artists",
        )),
        Field::Facet(facet) => {
            let Some((key, _)) = crate::model::facet::ALL.iter().find(|(key, _)| {
                crate::model::id::Id::<crate::model::entity::Facet>::of_key(key) == facet
            }) else {
                return Err("that axis has no page".to_string());
            };
            Ok((
                crate::model::rows::Listing::find(listing, Kind::Concept(key), &display),
                format!("{key} called {display:?}"),
                "concepts",
            ))
        }
        // The list above and this match are the same claim twice, so a field added to
        // one without the other is unreachable rather than wrong.
        _ => record(),
    }
}

/// **Open what was found, offer what was several, say what was nothing** — one landing
/// for the named path and the cursor path, so `K` and `:info` cannot disagree about it.
fn land(
    ui: &mut Ui,
    ctx: &Context<'_>,
    found: crate::model::about::Found,
    asked: &str,
    what: &'static str,
) {
    use crate::model::about::Found;
    match found {
        Found::One(focus) => {
            // A fresh look-up starts a fresh path: `K` from the library is a new
            // question, not a step in the one before it.
            ui.focus = vec![focus];
            ui.info_sel = 0;
            show_info(ui);
            // **`:info artist "…"` reaches past the cursor** (#129), so it is a
            // navigation and the projections follow it. `K` over a row is one
            // too — it just happens to land where the cursor already is, which
            // costs a reveal that changes nothing and keeps the rule simple.
            relocate_to(ui, ctx, focus);
        }
        // **It does not choose — it offers** (#130). Looking at a list of
        // candidates and picking one is what a picker is for, and the
        // candidates are already in hand: going back to the library for
        // them would be a second search that could disagree with the
        // first.
        Found::Several(several) => {
            ui.notify(format!("{} match — pick one", several.len()));
            ui.picker = Some(crate::ui::picker::Picker::among(
                what,
                several
                    .into_iter()
                    .map(|(focus, name)| {
                        crate::ui::picker::Candidate::runs(
                            name,
                            Command::Info(Some(crate::cmd::Named::Exactly(focus))),
                        )
                        .category(focus.kind().to_string())
                    })
                    .collect(),
            ));
            refresh_picker(ui, ctx);
        }
        Found::Nothing => ui.notify(format!("no {asked}")),
    }
}

/// The info panel — #126, `info-panel.md`.
///
/// Three columns of text, not a table widget: a label, a value, and what the
/// row *is*. A claim's third column is who said it and how sure, which is the
/// whole reason this panel exists — every other player shows the value, and
/// this one can show why the value is what it is.
fn draw_info(frame: &mut Frame, body: Rect, ui: &Ui, ctx: &Context<'_>, focused: bool) {
    let drawing = Instant::now();
    draw_info_inner(frame, body, ui, ctx, focused);
    ui.panel_cost.set(Some(drawing.elapsed()));
}

fn draw_info_inner(frame: &mut Frame, body: Rect, ui: &Ui, ctx: &Context<'_>, focused: bool) {
    use crate::model::about::Row;
    let theme = &ui.theme;

    let Some(about) = info_about(ui, ctx) else {
        let empty = Paragraph::new(ratatui::text::Text::from(vec![
            Line::default(),
            Line::from(Span::styled(
                "  nothing in focus",
                theme.get(theme::Role::StatusText),
            )),
            Line::from(Span::styled(
                "  press K over a row, or `:info`",
                theme.get(theme::Role::StatusDim),
            )),
        ]))
        .block(pane_block(theme, "info", focused));
        frame.render_widget(empty, body);
        return;
    };

    let dim = theme.get(theme::Role::StatusDim);
    let text = theme.get(theme::Role::StatusText);
    let head = theme.get(theme::Role::AlbumHeader);

    let mut items: Vec<ListItem> = Vec::new();
    // The head: what it is, and what it is called.
    items.push(ListItem::new(Line::from(vec![
        Span::styled(format!("  {}", about.title), head),
        Span::styled(format!("   {}", about.kind), dim),
    ])));
    if let Some(subtitle) = &about.subtitle {
        items.push(ListItem::new(Line::from(Span::styled(
            format!("  {subtitle}"),
            dim,
        ))));
    }
    items.push(ListItem::new(Line::default()));
    // Everything above the sections is unselectable, so the cursor's index has
    // to be offset by it — kept here rather than in `info_lines`, which is
    // about the model and should not know how tall a header is drawn.
    let above = items.len();

    // **The path, and it is the stack rather than a rendering of one.** If the
    // two could disagree, one of them is lying about where the reader is.
    let [body, trail] = Layout::vertical([Constraint::Min(1), Constraint::Length(1)]).areas(body);

    // **A screenful, not the page** — the same change the tree and the lists got. This
    // built a `ListItem` for every line and handed the widget the lot; an artist with
    // 9,400 history rows was 9,400 `format!`s a frame, felt as a small lag on every
    // keystroke in the panel. The window is decided first, from the count alone, and
    // only the lines in it are formatted.
    // **The columns, from this panel's width** — #282. Beside a list it gets half
    // the screen, so this is the ordinary case rather than a corner.
    let cols = Cols::of(body.width.saturating_sub(2) as usize);
    let lines = info_lines(ui, &about);
    let total = above + lines.len();
    let height = view_height(body);
    let mut top = ui.info_scroll.window(ui.info_sel + above, total, height);
    // **The head comes with the first section.** The title and kind are above the first
    // selectable line, and "scroll the least" would leave them just off the top after
    // `gg` from the end of a long page — which is where a person looks for the title.
    if top <= above {
        top = 0;
        ui.info_scroll.top.set(0);
    }
    let end = (top + height).min(total);
    // The head rows are built already; keep the ones in the window.
    items.drain(..top.min(above));
    for line in lines
        .into_iter()
        .skip(top.saturating_sub(above))
        .take(end.saturating_sub(top.max(above)))
    {
        items.push(ListItem::new(match line {
            InfoLine::Header {
                title,
                folded,
                rows,
            } => Line::from(vec![
                Span::styled(
                    format!("  {} {title}", if folded { "▸" } else { "▾" }),
                    head,
                ),
                Span::styled(format!(" ({rows})"), dim),
            ]),
            InfoLine::Row(row) => match row {
                Row::Link { label, name, .. } => Line::from(vec![
                    Span::styled(
                        format!("    {:<w$}", clip(label, cols.label), w = cols.label),
                        dim,
                    ),
                    // The `→` is what says this is somewhere to go, so the name
                    // gives way to it rather than the other way round.
                    Span::styled(clip(name, cols.value + cols.tail - 2), text),
                    Span::styled(" →", dim),
                ]),
                // **Struck, not omitted.** A claim somebody ruled out and a
                // claim nobody made are different answers (#96), and only a
                // visible row can say the first.
                Row::Claim {
                    label,
                    value,
                    said,
                    retracted,
                    ..
                } => Line::from(vec![
                    Span::styled(
                        format!("    {:<w$}", clip(label, cols.label), w = cols.label),
                        dim,
                    ),
                    // **Padded, so the third column lines up.** Who said it
                    // is the column being compared down the page — four
                    // genres from one tagger and one from a person read as
                    // different things only if the eye can find them.
                    //
                    // And **elided rather than cut**, because a value with its
                    // source missing is a value pretending to be a fact (#282).
                    Span::styled(
                        format!("{:<w$}", clip(value, cols.value), w = cols.value),
                        match retracted {
                            Some(_) => dim.add_modifier(ratatui::style::Modifier::CROSSED_OUT),
                            None => text,
                        },
                    ),
                    Span::styled(
                        clip(
                            &match (said, retracted) {
                                (_, Some(by)) => format!(" ruled out · {}", by.written()),
                                (Some((basis, sure)), None) => {
                                    format!(" {} · {}", basis.written(), sure.written())
                                }
                                (None, None) => String::new(),
                            },
                            cols.tail,
                        ),
                        dim,
                    ),
                ]),
                Row::Fact { label, value } => Line::from(vec![
                    Span::styled(
                        format!("    {:<w$}", clip(label, cols.label), w = cols.label),
                        dim,
                    ),
                    Span::styled(clip(value, cols.value + cols.tail), text),
                ]),
                Row::Many {
                    label,
                    count,
                    query,
                } => Line::from(vec![
                    Span::styled(
                        format!("    {:<w$}", clip(label, cols.label), w = cols.label),
                        dim,
                    ),
                    Span::styled(format!("{count:<4}"), text),
                    // **The query is the row's point** — the count says how many
                    // and this says how to see them. A count is four characters,
                    // so what is left over goes here, elided rather than cut:
                    // `artist="Anderson` is a query that means something else.
                    Span::styled(clip(&format!(" {query}"), cols.value + cols.tail - 4), dim),
                ]),
                // **When, and on which machine.** A withdrawal is marked
                // rather than reading as one more thing somebody said.
                Row::Happened {
                    at,
                    device,
                    name,
                    detail,
                    withdrawal,
                } => Line::from(vec![
                    Span::styled(
                        format!("    {:<12}", crate::text::ago(*at, crate::history::now())),
                        dim,
                    ),
                    Span::styled(format!("{:<10}", short(device)), dim),
                    Span::styled(
                        format!("{}{name:<26}", if *withdrawal { "⊘ " } else { "  " }),
                        if *withdrawal { dim } else { text },
                    ),
                    Span::styled(detail.clone(), dim),
                ]),
            },
        }));
    }

    frame.render_widget(
        Paragraph::new(Line::from(Span::styled(
            format!(" {}", breadcrumb(ui, ctx)),
            dim,
        ))),
        trail,
    );

    // Offset zero and the selection made relative: the widget is handed the window and
    // nothing else, so its coordinates are the window's. `Scroll::window` above recorded
    // where it starts, which is why `remember` is not called.
    let mut state = ListState::default()
        .with_selected((ui.info_sel + above).checked_sub(top))
        .with_offset(0);
    pad_to_view(&mut items, theme, body, 0);
    frame.render_stateful_widget(
        List::new(items)
            .block(pane_block(theme, "info", focused))
            .highlight_style(highlight(theme, focused)),
        body,
        &mut state,
    );
}

fn draw_picker(frame: &mut Frame, body: Rect, ui: &Ui, picker: &crate::ui::picker::Picker) {
    let Some(area) = centred(body, PICKER_WIDTH, PICKER_HEIGHT) else {
        return;
    };
    let theme = &ui.theme;
    frame.render_widget(ratatui::widgets::Clear, area);

    use crate::ui::picker::Focus;
    let mut lines: Vec<Line> = Vec::new();
    // The line you are typing, with a block cursor — the same shape the `:`
    // line uses, so the two read as one idea. **In the list there is no cursor**,
    // because typing there moves rather than writes; it shows the count instead, or
    // what a letter would do.
    lines.push(match picker.focus {
        Focus::Search => Line::from(vec![
            Span::styled("  > ", theme.get(theme::Role::StatusNotice)),
            Span::styled(picker.input.clone(), theme.get(theme::Role::StatusText)),
            Span::styled("█", theme.get(theme::Role::StatusNotice)),
        ]),
        Focus::List => Line::from(vec![
            Span::styled("  > ", theme.get(theme::Role::StatusDim)),
            Span::styled(
                if picker.count.is_empty() {
                    "j k to move · a number picks · type to search".to_string()
                } else {
                    picker.count.clone()
                },
                theme.get(theme::Role::StatusDim),
            ),
        ]),
    });
    lines.push(Line::from(""));

    if picker.shown.is_empty() {
        lines.push(Line::from(Span::styled(
            "  nothing matches",
            theme.get(theme::Role::StatusDim),
        )));
    }
    // **Numbered when opened on the list**, because that is where a number picks.
    let numbered = picker.opened_on == Focus::List;
    let inner = usize::from(PICKER_WIDTH).saturating_sub(2);
    let category = picker
        .shown
        .iter()
        .filter_map(|c| c.category.as_ref().map(|k| k.chars().count()))
        .max()
        .unwrap_or(0);
    let detail = picker
        .shown
        .iter()
        .map(|c| c.detail.chars().count())
        .max()
        .unwrap_or(0)
        .min(32);
    // marker (2) + number (4 when numbered) + current mark (2) + gaps around the columns.
    // One more at the end, so the last column does not touch the border.
    let label_width = inner
        .saturating_sub(5 + if numbered { 4 } else { 0 })
        .saturating_sub(detail + 2)
        .saturating_sub(if category > 0 { category + 2 } else { 0 })
        .max(12);
    // Two rows of chrome above, one border below.
    let room = usize::from(PICKER_HEIGHT).saturating_sub(5);
    // **Scrolled as every list is** (#493): the least that keeps the cursor in view, and
    // where `zz`, `zt`, `zb` or a `^d` put it otherwise.
    let first = picker
        .scroll
        .window(picker.selected, picker.shown.len(), room);
    for (at, c) in picker.shown.iter().enumerate().skip(first).take(room) {
        let selected = at == picker.selected;
        let body_style = if selected {
            theme.get(theme::Role::SelectionFocused)
        } else {
            theme.get(theme::Role::StatusText)
        };
        let dim = theme.get(theme::Role::StatusDim);
        let mut spans = vec![Span::styled(if selected { "> " } else { "  " }, body_style)];
        if numbered {
            spans.push(Span::styled(format!("{:>3} ", picker.number_of(at)), dim));
        }
        // **The value it already has** — #421.
        spans.push(Span::styled(
            if c.current { "• " } else { "  " },
            body_style,
        ));
        // **The letters the needle matched, drawn** — #421, so a fuzzy match says why
        // it matched rather than leaving you to guess.
        let clipped = clip(&c.label, label_width);
        let hit = theme.get(theme::Role::SearchMatch);
        for (i, ch) in clipped.chars().enumerate() {
            let style = if c.hits.contains(&i) {
                body_style.patch(hit)
            } else {
                body_style
            };
            spans.push(Span::styled(ch.to_string(), style));
        }
        let used = clipped.chars().count();
        spans.push(Span::styled(
            " ".repeat(label_width.saturating_sub(used) + 2),
            body_style,
        ));
        spans.push(Span::styled(
            format!("{:<detail$}", clip(&c.detail, detail)),
            dim,
        ));
        if let Some(kind) = &c.category {
            spans.push(Span::styled(format!("  {kind:>category$}"), dim));
        }
        lines.push(Line::from(spans));
    }

    frame.render_widget(
        Paragraph::new(lines).block(pane_block(theme, &picker.title(), true)),
        area,
    );
}

/// Rows the completion menu needs, borders included. Zero when there is
/// nothing to show.
/// How tall a popup of `rows` needs to be, borders included and capped.
/// The keys that could follow what has been typed so far, or `None` when
/// nothing is pending.
///
/// which-key, without a timeout: a chord here is always deliberate — no key is
/// both a command and a prefix, because `resolve` fires the shorter one — so
/// there is nothing to wait to find out. A fast `gg` flashes the panel for one
/// frame, which is what which-key looks like with `timeoutlen` at zero.
fn which_key_rows(ui: &Ui, now: Instant) -> Option<Vec<String>> {
    if ui.pending.is_empty() {
        return None;
    }
    // The wait is only for the popup nobody asked for. `<leader>?` sets
    // `ui.help` and takes a different path, because a panel you requested by
    // name should not make you wait for it — which is the same split which-key
    // makes between its prefix popup and its marks/registers plugins
    // (`config.lua:13`, `ctx.plugin and 0 or 200`).
    if !which_key_due(ui.pending_since, now, ui.which_key_delay) {
        return None;
    }
    let next = bind::continuations(&ui.bindings, ui.context(), &ui.pending);
    // **Keys in a column of their own**, so `space` does not push its description
    // out of line with `c`'s.
    let width = next
        .iter()
        .map(|(key, _)| key.chars().count())
        .max()
        .unwrap_or(0);
    let rows: Vec<String> = next
        .into_iter()
        .map(|(key, next)| (format!("{key:<width$}"), next))
        .map(|(key, next)| match next {
            // **What it does, not what it is called** — #420. `go next-section` is the
            // language; "next section" is what the person deciding which key to press
            // wants to read.
            bind::Next::Runs(cmd) => format!("{key}  {}", crate::cmd::describe::describe_all(cmd)),
            // which-key's `+prefix`, and the `+` is why it is not mistaken for
            // a command name.
            bind::Next::More(n) => format!("{key}  +{n} more"),
        })
        .collect();
    (!rows.is_empty()).then_some(rows)
}

fn rows_height(rows: &[String], width: u16) -> u16 {
    if rows.is_empty() {
        return 3;
    }
    // The same cap the completion menu uses, and for the same reason: a
    // popup must not swallow the view it is helping you use.
    (completion_rows(rows, width).len() as u16 + 2).min(10)
}

/// The keys that work here.
///
/// Laid out in the same columns as the completion menu, from the same helper —
/// two popups in one slot that disagreed about their shape would read as two
/// different things.
fn draw_help(frame: &mut Frame, area: Rect, ui: &Ui, rows: &[String], title: &str) {
    let laid_out = completion_rows(rows, area.width);
    let column = completion_column(rows);
    let available = (area.height.saturating_sub(2)) as usize;
    let overflows = laid_out.len() > available;
    // One row goes to the footer when there is one, so the count it carries is
    // exact rather than off by the row it is written on.
    let shown = if overflows {
        available.saturating_sub(1)
    } else {
        available
    };
    // Clamped here rather than where the key is handled: only this function
    // knows how many rows the layout produced at this width, and the width can
    // change under a popup that is already open.
    let first = ui.help_scroll.min(laid_out.len().saturating_sub(shown));
    ui.help_view.set((shown, laid_out.len()));

    let text = ui.theme.get(theme::Role::StatusText);
    let mut lines: Vec<Line> = laid_out
        .iter()
        .skip(first)
        .take(shown)
        .map(|row| {
            let mut spans = Vec::with_capacity(row.len() * 2);
            for (n, &i) in row.iter().enumerate() {
                spans.push(Span::styled(rows[i].clone(), text));
                if n + 1 < row.len() {
                    spans.push(Span::raw(
                        " ".repeat(column.saturating_sub(rows[i].chars().count())),
                    ));
                }
            }
            Line::from(spans)
        })
        .collect();
    // The affordance appears only when it is true, which is which-key's rule
    // (`view.lua:448`, guarded on the content being taller than the window). A
    // popup that fits advertises nothing, and the hint does not become
    // furniture you stop reading.
    if overflows {
        let below = laid_out.len() - shown - first;
        let position = if below > 0 {
            format!("… {below} more")
        } else {
            "… end".to_string()
        };
        lines.push(Line::from(Span::styled(
            format!("{position}   ^d ^u scroll"),
            ui.theme.get(theme::Role::StatusDim),
        )));
    }

    let title = title.to_string();
    frame.render_widget(
        Paragraph::new(lines).block(pane_block(&ui.theme, &title, false)),
        area,
    );
}

/// How tall the transport panel is. Fixed, because it always says the same
/// four things and a panel that resized as a track's tags changed would be
/// worse than one that is simply this tall.
const TRANSPORT_PANEL: u16 = 6;
/// And how wide. Wide enough for a long artist — title line, narrow enough
/// that the list is visibly still there around it.
const TRANSPORT_WIDTH: u16 = 64;

/// **A rect of at most `width` by `height` in the bottom-right corner of `area`** — where
/// which-key floats (#420), out of the way of the cursor, which lives top and left.
fn bottom_right(area: Rect, width: u16, height: u16) -> Rect {
    let width = width.min(area.width);
    let height = height.min(area.height);
    Rect {
        x: area.x + area.width - width,
        y: area.y + area.height - height,
        width,
        height,
    }
}

/// A rect of `width` by `height` centred in `area`, or `None` if it would not
/// leave the view visible around it.
///
/// The margin is what makes this read as floating *over* something rather than
/// as a replacement for it — if the panel would fill the pane, showing nothing
/// is better than showing a panel that looks like the whole screen.
fn centred(area: Rect, width: u16, height: u16) -> Option<Rect> {
    const MARGIN: u16 = 2;
    if area.width < width + MARGIN || area.height < height + MARGIN {
        return None;
    }
    Some(Rect {
        x: area.x + (area.width - width) / 2,
        y: area.y + (area.height - height) / 2,
        width,
        height,
    })
}

/// The panel that rises with the mode (#34).
///
/// **Scoped to the mode, which is what keeps it the right side of §1.** A
/// permanent now-playing panel is the "something to watch" that has been
/// refused twice; this is not there at all while you are browsing, and appears
/// only once you have said — by entering the mode — that playback is what you
/// are attending to. A panel you cannot dismiss is clutter; a panel that *is*
/// the thing you switched to is the screen doing what you asked.
fn draw_transport(frame: &mut Frame, body: Rect, ui: &Ui, ctx: &Context<'_>) {
    let Some(area) = centred(body, TRANSPORT_WIDTH, TRANSPORT_PANEL) else {
        // No room to float without covering the whole view. The status line
        // still says `-- TRANSPORT --`, so the mode is never invisible.
        return;
    };
    // Blank what is underneath, or the list shows through the panel's gaps.
    frame.render_widget(ratatui::widgets::Clear, area);
    let theme = &ui.theme;
    let text = theme.get(theme::Role::StatusText);
    let dim = theme.get(theme::Role::StatusDim);
    let mut lines: Vec<Line> = Vec::new();

    let state = ctx
        .player
        .map(|p| p.state())
        .unwrap_or(crate::audio::State::Stopped);
    let position = ctx.player.map(|p| p.position()).unwrap_or(Duration::ZERO);
    let files: &dyn Listing = ctx.library;
    let track = ui.playback.current.and_then(|id| files.listed(id));
    let about = ui
        .playback
        .current
        .map(|id| about_row(&ui.listened, files, id))
        .unwrap_or_default();

    match track {
        Some(track) => {
            lines.push(Line::from(vec![
                // The same three glyphs the status line uses. `▶` is
                // single-width everywhere; `⏸` and `⏹` are in a range many
                // terminals draw double-width or not at all, so `■` stands in
                // for stop and the row cannot be shifted by a mis-measured
                // glyph.
                Span::styled(
                    match state {
                        crate::audio::State::Playing => "▶  ",
                        crate::audio::State::Paused => "⏸  ",
                        crate::audio::State::Stopped => "■  ",
                    },
                    theme.get(theme::Role::StatusPlaying),
                ),
                Span::styled(ui.transport_line.render_about(&track.listed(), about), text),
            ]));
            lines.push(Line::from(Span::styled(
                progress_bar(
                    position,
                    std::time::Duration::from_millis(track.duration_ms),
                    area.width.saturating_sub(2),
                ),
                theme.get(theme::Role::StatusPlaying),
            )));
            lines.push(Line::from(vec![
                Span::styled(
                    format!(
                        "{} / {}",
                        list::fmt_duration(position),
                        list::fmt_duration(std::time::Duration::from_millis(track.duration_ms))
                    ),
                    dim,
                ),
                Span::styled(
                    match ctx.player {
                        Some(p) => format!("   vol {:.0}%", p.volume() * 100.0),
                        None => String::new(),
                    },
                    dim,
                ),
            ]));
        }
        None => {
            lines.push(Line::from(Span::styled("nothing playing", dim)));
            lines.push(Line::from(""));
            lines.push(Line::from(Span::styled(
                "x plays what the cursor is on",
                dim,
            )));
        }
    }

    // What is next is worth a line precisely because shuffle makes it
    // unguessable, and the projection is pure so asking costs nothing.
    let next = what_is_next(ui, ctx)
        .and_then(|id| Some((id, files.listed(id)?)))
        .map(|(id, row)| {
            let about = about_row(&ui.listened, files, id);
            format!(
                "next  {}",
                ui.now_playing.render_about(&row.listed(), about)
            )
        })
        .unwrap_or_else(|| "next  —".to_string());
    lines.push(Line::from(Span::styled(next, dim)));

    // **Not `pane_block`.** A pane border says "this is one of the panes"; the
    // whole complaint was that the panel read as furniture rather than as the
    // mode. It takes the mode's own role — the same one the status line's
    // `-- TRANSPORT --` uses — and says so in its title, so the thing on screen
    // and the thing in the status line are visibly one fact.
    frame.render_widget(
        Paragraph::new(lines).block(
            Block::default()
                .borders(Borders::ALL)
                .border_type(ratatui::widgets::BorderType::Double)
                .title(" -- TRANSPORT -- ")
                .title_style(theme.get(theme::Role::Mode))
                .border_style(theme.get(theme::Role::Mode)),
        ),
        area,
    );
}

/// A position bar drawn from block characters rather than with a gauge widget,
/// so it takes a theme role like everything else and cannot introduce a colour
/// of its own.
fn progress_bar(position: Duration, total: Duration, width: u16) -> String {
    let width = width.max(1) as usize;
    let fraction = if total.is_zero() {
        0.0
    } else {
        (position.as_secs_f64() / total.as_secs_f64()).clamp(0.0, 1.0)
    };
    let filled = (fraction * width as f64).round() as usize;
    let mut out = String::with_capacity(width * 3);
    for i in 0..width {
        out.push(if i < filled { '━' } else { '─' });
    }
    out
}

fn menu_height(prompt: &Prompt, width: u16) -> u16 {
    let Some(candidates) = prompt.menu.as_deref() else {
        return 0;
    };
    // Open with nothing matching: one row for the notice, plus borders.
    if candidates.is_empty() {
        return 3;
    }
    let rows = completion_rows(prompt.candidates(), width).len() as u16;
    // Capped, so a 63-verb list cannot swallow the view it is helping you
    // navigate.
    (rows + 2).min(10)
}

/// Width of one column, candidate plus its gutter.
fn completion_column(candidates: &[String]) -> usize {
    candidates
        .iter()
        .map(|c| c.chars().count())
        .max()
        .unwrap_or(1)
        + 2
}

/// Lay candidates out in columns, as a shell does — a single column of 63
/// verbs is unreadable and does not fit.
///
/// Returns *indices* rather than formatted text, because one candidate in a
/// row has to be styled differently from its neighbours and a pre-formatted
/// row is a single opaque string. It also makes the overflow count exact:
/// counting words in a rendered row miscounts any candidate containing a
/// space, which catalog names can.
fn completion_rows(candidates: &[String], width: u16) -> Vec<Vec<usize>> {
    let column = completion_column(candidates);
    let usable = width.saturating_sub(4).max(1) as usize;
    let columns = (usable / column).max(1);
    let rows = candidates.len().div_ceil(columns);

    (0..rows)
        .map(|r| {
            (0..columns)
                .map(|c| c * rows + r)
                .filter(|i| *i < candidates.len())
                .collect()
        })
        .collect()
}

fn draw_completions(frame: &mut Frame, area: Rect, ui: &Ui, prompt: &Prompt) {
    // Open with nothing matching. Saying so is the whole point of keeping the
    // menu up: a list that vanished would read as a swallowed keystroke.
    if prompt.candidates().is_empty() {
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(
                "no matches",
                ui.theme.get(theme::Role::StatusDim),
            )))
            .block(pane_block(&ui.theme, "completions", false)),
            area,
        );
        return;
    }
    let rows = completion_rows(prompt.candidates(), area.width);
    let column = completion_column(prompt.candidates());
    let available = (area.height.saturating_sub(2)) as usize;
    // Reserve a row for the overflow notice, or it is drawn outside the block
    // and silently clipped.
    let shown = if rows.len() > available {
        available.saturating_sub(1)
    } else {
        available
    };

    // Scroll so the selection is on screen. Cycling past the last visible row
    // would otherwise move a selection nobody can see.
    let first = if shown > 0 {
        let row = rows
            .iter()
            .position(|r| r.contains(&prompt.selected))
            .unwrap_or(0);
        row.saturating_sub(shown - 1)
            .min(rows.len() - shown.min(rows.len()))
    } else {
        0
    };

    let text = ui.theme.get(theme::Role::StatusText);
    let picked = ui.theme.get(theme::Role::CompletionSelected);
    let mut lines: Vec<Line> = rows
        .iter()
        .skip(first)
        .take(shown)
        .map(|row| {
            let mut spans = Vec::with_capacity(row.len() * 2);
            for (n, &i) in row.iter().enumerate() {
                let item = &prompt.candidates()[i];
                let style = if prompt.selected == i { picked } else { text };
                spans.push(Span::styled(item.clone(), style));
                // Pad between columns, not after the last one, so a selection
                // at the end of a row does not trail a highlighted block.
                if n + 1 < row.len() {
                    let pad = column.saturating_sub(item.chars().count());
                    spans.push(Span::raw(" ".repeat(pad)));
                }
            }
            Line::from(spans)
        })
        .collect();
    let hidden = prompt.candidates().len()
        - rows
            .iter()
            .skip(first)
            .take(shown)
            .map(Vec::len)
            .sum::<usize>();
    if hidden > 0 {
        lines.push(Line::from(Span::styled(
            format!("… {hidden} more"),
            ui.theme.get(theme::Role::StatusDim),
        )));
    }
    frame.render_widget(
        Paragraph::new(lines).block(pane_block(
            &ui.theme,
            &format!("{} completions", prompt.candidates().len()),
            true,
        )),
        area,
    );
}

fn draw_tree(frame: &mut Frame, area: Rect, ui: &Ui, ctx: &Context<'_>) {
    if ui.library.is_empty() {
        let dim = ui.theme.get(theme::Role::StatusDim);
        let lines = if ui.composed.is_empty() {
            vec![
                Line::from(""),
                Line::from(Span::styled("  no library yet", dim)),
                Line::from(Span::styled(
                    "  start gmuse with --library <dir>, or set library = [\"~/Music\"] in your config",
                    dim,
                )),
            ]
        } else {
            vec![
                Line::from(""),
                Line::from(Span::styled("  nothing in this view", dim)),
                Line::from(Span::styled("  :view  shows everything", dim)),
            ]
        };
        frame.render_widget(
            Paragraph::new(lines).block(pane_block(&ui.theme, "library", true)),
            area,
        );
        return;
    }

    // **A screenful, not the library** — #261, `tree-over-the-wire.md` §7.
    //
    // This built a `ListItem` for every one of 8,932 lines and handed ratatui the lot, forty of
    // which are on screen — and called `ctx.library.listed` once per line per frame to do it.
    // `Scroll::window` owns the scrolling now, because ratatui cannot adjust an offset over
    // lines it is never shown.
    let height = view_height(area);
    let total = ui.tree.total(&ui.library);
    let top = ui.tree_scroll.window(ui.tree.selected, total, height);
    let rows = ui.tree.page(&ui.library, top, height);
    // Artists, albums and tracks in one list. A track row is rendered through
    // the format template rather than labelled, because it has to look
    // different from the artist row above it — which is what makes a single
    // pane readable at all.
    let items: Vec<ListItem> = rows
        .iter()
        .enumerate()
        // **The absolute line number, not the window's.** The relative gutter counts from the
        // cursor, which is an index into the whole tree.
        .map(|(j, row)| {
            let i = top + j;
            let mut spans: Vec<Span> = Vec::new();
            if ui.relative_numbers {
                spans.push(Span::styled(
                    list::gutter(i, ui.tree.selected),
                    ui.theme.get(theme::Role::Gutter),
                ));
            }
            // **The tree highlights what a search matched, like every other
            // list.** `list::highlighted` says in its own doc that it is one
            // helper "so the tree and the flat lists highlight" — and the tree
            // was the one that never called it, so `/` moved the cursor and
            // left you to work out why.
            let needle = ui.highlight.as_ref();
            match row {
                tree::Row::Track { id, .. } => {
                    let files: &dyn Listing = ctx.library;
                    // **The tree greys a row it holds no file for, like every
                    // other list** — #155. It did not, because this pane
                    // renders its own rows rather than going through
                    // `list::items`, and the styling was added there alone.
                    // The result was the case that pane exists for: view 1 is
                    // where a record is read album by album, so it is where a
                    // missing track is most worth seeing, and it was the one
                    // place it looked exactly like a track you own.
                    let style = files
                        .listed(*id)
                        .map(|listed| {
                            list::body_style(
                                &ui.theme,
                                &listed.listed(),
                                ui.playback.current == Some(*id),
                            )
                        })
                        .unwrap_or_default();
                    spans.push(Span::styled(row.label(), style));
                    let text = files
                        .listed(*id)
                        .map(|listed| {
                            let line = ui.track_line.render_about(
                                &listed.listed(),
                                about_row(&ui.listened, files, *id),
                            );
                            // **The album it stands in for, drawn here because
                            // it has nowhere else to be** (#135). A collapsed
                            // group has no row above to carry its name, and a
                            // name nobody drew is a name nobody can search.
                            match ui.library.standing_for(row, &listed.title) {
                                Some(album) => format!("{album} — {line}"),
                                None => line,
                            }
                        })
                        .unwrap_or_default();
                    // The rendered line, not the haystack: a search matches an
                    // album the template does not show, and painting a range
                    // of text nobody can see would be a lie about where.
                    spans.extend(list::highlighted(&text, style, needle, &ui.theme));
                }
                _ => spans.extend(list::highlighted(
                    &row.label(),
                    Style::default(),
                    needle,
                    &ui.theme,
                )),
            }
            ListItem::new(Line::from(spans))
        })
        .collect();

    let mut items = items;
    // **Offset zero, selection relative.** The widget is handed the window and nothing else, so
    // its coordinates are the window's; `Scroll::window` above already recorded where that
    // window starts, which is why `remember` is not called here.
    let mut state = ListState::default()
        .with_selected(ui.tree.selected.checked_sub(top))
        .with_offset(0);
    pad_to_view(&mut items, &ui.theme, area, 0);
    frame.render_stateful_widget(
        List::new(items)
            .block(pane_block(&ui.theme, "library", true))
            .highlight_style(highlight(&ui.theme, true)),
        area,
        &mut state,
    );
}

/// What to draw a track list as.
/// Where a list is scrolled to, remembered between frames.
///
/// A fresh `ListState` starts at offset zero, and ratatui then scrolls the
/// least it can to bring the selection into view — which lands the selection
/// on the **last** visible row whenever it is past the first page. That reads
/// fine going down and wrong coming back: after `G`, `k` drags the whole view
/// up a line at a time with the cursor stuck to the bottom, instead of walking
/// the cursor up the page it is already on.
///
/// A `Cell` for the same reason `guide_view` is one — only `draw` knows the
/// pane's height, and nothing outside a frame does.
#[derive(Debug, Default, Clone)]
pub struct Scroll {
    top: std::cell::Cell<usize>,
    /// The cursor's **row**, and the pane's visible height, as of the last
    /// frame. `zz`/`zt`/`zb` need both as numbers, and only `draw` has them:
    /// the height because it depends on the pane, and the row because album
    /// dividers make it differ from the track index every other caller uses.
    row: std::cell::Cell<usize>,
    height: std::cell::Cell<usize>,
    /// A `zz` owed to the next frame, from a motion that moved the cursor and
    /// wants to recentre after it — `^d` and `^u`.
    ///
    /// Deferred rather than applied at once, because `row` above is the
    /// cursor's **screen row** as of the last frame, and a track list's rows
    /// and its track indices differ by however many album dividers are above
    /// the cursor. Recentring immediately would centre where the cursor *was*,
    /// and be wrong by a growing amount the further down the list you went.
    centre_next: std::cell::Cell<bool>,
}

impl Scroll {
    /// Called after rendering, with the state ratatui just adjusted.
    fn remember(&self, state: &ListState) {
        self.top.set(state.offset());
    }

    /// **Where a windowed pane is scrolled to** — #261.
    ///
    /// The panes that hand ratatui every row let it do this: it adjusts the offset to bring the
    /// selection into view and [`Scroll::remember`] reads the answer back. A pane that draws a
    /// *window* cannot, because ratatui only ever sees lines that are already on screen — so
    /// the rule moves here, and it is ratatui's own: scroll the least that puts the cursor in
    /// view, and otherwise do not scroll at all.
    ///
    /// Returns the first visible line and remembers it, so this replaces `remember` rather than
    /// preceding it — asking ratatui afterwards would read back the window's own offset, which
    /// is always zero.
    fn window(&self, selected: usize, len: usize, height: usize) -> usize {
        self.row.set(selected);
        self.height.set(height);
        // Now that the row is this frame's, honour any deferred `zz`.
        if self.centre_next.replace(false) {
            self.place(crate::cmd::Place::Centre);
        }
        let mut top = self.top.get().min(len.saturating_sub(1));
        if selected < top {
            top = selected;
        } else if height > 0 && selected >= top + height {
            top = selected + 1 - height;
        }
        self.top.set(top);
        top
    }

    /// The first visible row, as of the last frame.
    fn top(&self) -> usize {
        self.top.get()
    }

    /// The state for this frame, with the remembered offset clamped so the
    /// pane can show filler *below* the list but never only filler.
    fn state_within(&self, selected: Option<usize>, len: usize, height: usize) -> ListState {
        self.row.set(selected.unwrap_or(0));
        self.height.set(height);
        // Now that the row is this frame's, honour any deferred `zz`.
        if self.centre_next.replace(false) {
            self.place(crate::cmd::Place::Centre);
        }
        let top = self.top.get().min(len.saturating_sub(1));
        self.top.set(top);
        ListState::default()
            .with_selected(selected)
            .with_offset(top)
    }

    /// Put the cursor's row at the top, the middle or the bottom of the pane —
    /// vim's `zt`, `zz` and `zb`.
    ///
    /// Measured from the last frame. Before the first one both numbers are
    /// zero, and every branch below then asks for row zero — which is where it
    /// already is, so an undrawn pane needs no guard of its own.
    ///
    /// `~` filler is what lets `zt` work on the last row rather than being
    /// quietly ignored.
    fn place(&self, place: crate::cmd::Place) {
        let (row, height) = (self.row.get(), self.height.get());
        self.top.set(match place {
            crate::cmd::Place::Top => row,
            crate::cmd::Place::Centre => row.saturating_sub(height / 2),
            crate::cmd::Place::Bottom => row.saturating_sub(height.saturating_sub(1)),
        });
    }

    /// Scroll so `row` is the first visible one. ratatui clamps at render, so
    /// this can ask for more than the list has.
    fn scroll_to(&self, row: usize) {
        self.top.set(row);
    }
}

/// A pane's visible height: its rows, less the border above and below.
fn view_height(area: Rect) -> usize {
    area.height.saturating_sub(2) as usize
}

/// vim's `~`: the rows past the end of the list.
///
/// Without them a list can only scroll until its last row sits on the bottom
/// line, so the cursor's screen position depends on how many rows happen to be
/// *below* it — collapse a fold near the end and the cursor drops to the last
/// line however carefully the fold code held it. Padding out to the viewport
/// makes the padding a property of the screen rather than of the list, which
/// is the whole reason vim draws `~` at all.
fn pad_to_view(items: &mut Vec<ListItem<'static>>, theme: &theme::Theme, area: Rect, top: usize) {
    let height = view_height(area);
    let filler = theme.get(theme::Role::Filler);
    while items.len() < top + height {
        items.push(ListItem::new(Line::from(Span::styled("~", filler))));
    }
}

struct TrackList<'a> {
    /// Where this list was scrolled to last frame. Threaded through rather
    /// than looked up, because one function draws view 2, view 3's right pane
    /// and the queue, and they scroll independently.
    scroll: &'a Scroll,
    ids: &'a [crate::model::rows::CopyId],
    /// A **track** index, not a screen row.
    selected: usize,
    title: &'a str,
    focused: bool,
    /// Divide by album. Off for the playlist and queue: they are deliberate
    /// orderings, and dividing an interleaved one puts a header on nearly
    /// every row.
    divide: bool,
    /// A divider to draw above a given **track** index, for a list whose
    /// sections are not albums. View 4 uses one to say where the queue stops
    /// and the projection begins, which is the difference between a row you can
    /// move and a row you can only read.
    section: Option<(usize, String)>,
}

fn draw_tracks(frame: &mut Frame, area: Rect, ui: &Ui, ctx: &Context<'_>, spec: TrackList<'_>) {
    if spec.ids.is_empty() {
        frame.render_widget(
            Paragraph::new(empty_hint(&ui.theme, spec.title))
                .block(pane_block(&ui.theme, spec.title, true)),
            area,
        );
        return;
    }
    draw_track_list(frame, area, ui, ctx, spec);
}

/// Draw a track list, dividing it by album where that helps.
///
/// `selected` is a **track** index. Album dividers occupy a screen row but no
/// index, so this is the one place the two coordinate systems meet — every
/// other caller counts tracks.
fn draw_track_list(frame: &mut Frame, area: Rect, ui: &Ui, ctx: &Context<'_>, spec: TrackList<'_>) {
    // **Grouped once and kept, not once a frame** — #295. Finding album boundaries reads every
    // row, which is the library in view 2; see [`Ui::grouped`] for the measurement and for why
    // the read-ahead could not hit its own cache.
    let grouped: std::rc::Rc<Vec<list::Row>> = if spec.divide && ui.album_headers {
        // Compared part by part, so a hit allocates nothing: only the miss below owns a title.
        let same = |had: &GroupedKey| {
            had.0 == spec.title
                && had.1 == spec.ids.len()
                && had.2 == spec.ids.first().copied()
                && had.3 == spec.ids.last().copied()
                && had.4
        };
        let hit = ui
            .grouped
            .borrow()
            .as_ref()
            .filter(|(had, _)| same(had))
            .map(|(_, rows)| std::rc::Rc::clone(rows));
        match hit {
            Some(rows) => rows,
            None => {
                let key: GroupedKey = (
                    spec.title.to_string(),
                    spec.ids.len(),
                    spec.ids.first().copied(),
                    spec.ids.last().copied(),
                    true,
                );
                // One trip rather than one per row (#261), and now once per list rather than
                // once per frame.
                ctx.library.ahead(spec.ids);
                let built = std::rc::Rc::new(list::rows(ctx.library, spec.ids));
                ui.grouped.replace(Some((key, std::rc::Rc::clone(&built))));
                built
            }
        }
    } else {
        std::rc::Rc::new(spec.ids.iter().copied().map(list::Row::Track).collect())
    };
    // **The section marker is not cached**, because it moves independently of the grouping and
    // is set on a search rather than a scroll — so the rare frame that has one pays a clone
    // and the common frame keeps the shared list.
    let mut sectioned: Option<Vec<list::Row>> = None;
    if let Some((at, ref text)) = spec.section {
        let mut rows = (*grouped).clone();
        // Counted in tracks, then converted — the two coordinate systems meet
        // here, as they do for `selected` just below.
        let mut seen = 0usize;
        let screen_row = rows
            .iter()
            .position(|r| {
                matches!(r, list::Row::Track(_)) && {
                    let hit = seen == at;
                    seen += 1;
                    hit
                }
            })
            .unwrap_or(rows.len());
        rows.insert(screen_row, list::Row::Header(text.clone()));
        sectioned = Some(rows);
    }
    let rows: &[list::Row] = sectioned.as_deref().unwrap_or(&grouped);
    // **A screenful, not the list** — #261, and the same change the tree pane got. This built a
    // `ListItem` for every row and called `ctx.library.listed` once for each: fine while that
    // was a map lookup, and *four thousand socket round trips a frame* once the library moved
    // to the engine. The queue is where it showed, because "up next" is the whole projection
    // rather than a playlist — reported as the view being very laggy, and the tree being laggy
    // afterwards, which was this thrashing the row cache on the way past.
    let at = list::row_of_track(rows, spec.selected).unwrap_or(0);
    let height = view_height(area);
    let top = spec.scroll.window(at, rows.len(), height);
    let shown = &rows[top.min(rows.len())..(top + height).min(rows.len())];
    // **The window, named before it is drawn** — #261. `list::items` asks the seam for one row
    // at a time, which is a map lookup when the library is here and a round trip when it is not:
    // forty a frame, because the seam's own read-ahead follows library order and a queue is not
    // in library order. 198ms a keystroke in view 4, against 2.3ms in the tree, which reads no
    // rows at all.
    ctx.library.ahead(
        &shown
            .iter()
            .filter_map(|r| match r {
                list::Row::Track(id) => Some(*id),
                list::Row::Header(_) => None,
            })
            .collect::<Vec<_>>(),
    );
    let items = list::items(
        &ui.theme,
        ctx.library,
        shown,
        list::RowStyle {
            relative: ui.relative_numbers,
            // **Absolute**, both of them: the gutter counts tracks from the top of the list, and
            // `from` says how many are above this window.
            selected: spec.selected,
            from: rows[..top.min(rows.len())]
                .iter()
                .filter(|r| matches!(r, list::Row::Track(_)))
                .count(),
            playing: ui.playback.current,
            needle: ui.highlight.as_ref(),
            heard: Some(&ui.listened),
        },
    );
    let mut items = items;
    // Offset zero and the selection made relative: the widget is handed the window and nothing
    // else, so its coordinates are the window's. `Scroll::window` above recorded where it
    // starts, which is why `remember` is not called below.
    let mut state = ListState::default()
        .with_selected(at.checked_sub(top))
        .with_offset(0);
    pad_to_view(&mut items, &ui.theme, area, 0);
    // A selection landing on the playing track keeps the playing colour, or
    // the cursor hides the one thing you are watching for. Only while focused:
    // an unfocused pane should still read as unfocused.
    let on_playing = ui.playback.current.is_some()
        && spec.ids.get(spec.selected).copied() == ui.playback.current;
    let selection = if on_playing && spec.focused {
        ui.theme.get(theme::Role::SelectionPlaying)
    } else {
        highlight(&ui.theme, spec.focused)
    };

    frame.render_stateful_widget(
        List::new(items)
            .block(pane_block(&ui.theme, spec.title, spec.focused))
            .highlight_style(selection),
        area,
        &mut state,
    );
}

fn empty_hint(theme: &theme::Theme, title: &str) -> Vec<Line<'static>> {
    let dim = theme.get(theme::Role::StatusDim);
    vec![
        Line::from(""),
        Line::from(Span::styled(format!("  the {title} is empty"), dim)),
        Line::from(Span::styled(
            "  add to it with `a`, `y` or `e` from the library",
            dim,
        )),
    ]
}

/// **Every pane and popup, one window style** — #425, vimtracker's rounded border. The
/// transport panel keeps its double line, which is what makes it read as a mode.
fn pane_block<'a>(theme: &theme::Theme, title: &'a str, focused: bool) -> Block<'a> {
    Block::default()
        .borders(Borders::ALL)
        .border_type(ratatui::widgets::BorderType::Rounded)
        .title(format!(" {title} "))
        .border_style(theme.get(if focused {
            theme::Role::BorderFocused
        } else {
            theme::Role::BorderUnfocused
        }))
}

/// The unfocused pane keeps a dimmer highlight rather than losing it, so you
/// can still see where you left the cursor after `Tab`.
fn highlight(theme: &theme::Theme, focused: bool) -> Style {
    theme.get(if focused {
        theme::Role::SelectionFocused
    } else {
        theme::Role::SelectionUnfocused
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    // A test builds the thing production picks through `holding::of`.
    use crate::fixture::Tagged as Track;
    use crate::operations::scan::Holdings as Scan;
    use crate::shelf::Shelf;
    use ratatui::backend::TestBackend;
    use std::time::{Duration, Instant};

    /// A library with the three things §9 says the tree must get right: a
    /// compilation, a multi-disc album, and a track with no tags at all.
    /// A library long enough that a page motion has somewhere to go, on one
    /// album so the flat list has no dividers to complicate the arithmetic.
    /// Give a test track an identity.
    ///
    /// History hangs off a recording now, and a recording's id derives from
    /// the audio (#81). A fixture track with no `audio_id` is a file gmuse
    /// could not read — a real case, but not the one most of these tests are
    /// about, and it would silently make every rating and play a no-op.
    type Recording2 = crate::model::id::Id<crate::model::entity::Recording>;

    fn identified(mut track: Track) -> Track {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        track.path.hash(&mut h);
        track.audio_id = Some(crate::audio_id::AudioId {
            scheme: 1,
            hash: u128::from(h.finish()),
        });
        track
    }

    fn big_fixture(n: u32) -> Scan {
        let mut store = Scan::new();
        for i in 1..=n {
            store.upsert(identified(Track {
                path: PathBuf::from(format!("/m/long/{i:04}.mp3")),
                artist: Some("One Artist".into()),
                albumartist: Some("One Artist".into()),
                album: Some("One Album".into()),
                title: Some(format!("Track {i:04}")),
                tracknumber: Some(i),
                duration: Duration::from_secs(200),
                ..Default::default()
            }));
        }
        store
    }

    pub(super) fn fixture() -> Scan {
        let mut store = Scan::new();

        // A normal album, with a guest credit on one track — the case that
        // would split the album if we filed by `artist`.
        for (n, title, artist) in [
            (1u32, "The Bird", "Anderson .Paak"),
            (3, "The Waters", "Anderson Paak, BJ The Chicago Kid"),
        ] {
            store.upsert(identified(Track {
                path: PathBuf::from(format!("/m/paak/{n}.mp3")),
                artist: Some(artist.into()),
                albumartist: Some("Anderson .Paak".into()),
                album: Some("Malibu".into()),
                title: Some(title.into()),
                tracknumber: Some(n),
                duration: Duration::from_secs(180 + n as u64),
                ..Default::default()
            }));
        }

        // A compilation: three different artists, one albumartist.
        for (n, title, artist) in [
            (1u32, "The Mountain", "Benjamin Tod"),
            (2, "Years", "Sierra Ferrell"),
        ] {
            store.upsert(identified(Track {
                path: PathBuf::from(format!("/m/va/{n}.opus")),
                artist: Some(artist.into()),
                albumartist: Some("Various Artists".into()),
                album: Some("YouTube Sessions".into()),
                title: Some(title.into()),
                tracknumber: Some(n),
                duration: Duration::from_secs(200),
                ..Default::default()
            }));
        }

        // A multi-disc album, inserted with disc 2 first.
        for (disc, n, title) in [
            (2u32, 1u32, "Second Disc Opener"),
            (1, 1, "First Disc Opener"),
        ] {
            store.upsert(identified(Track {
                path: PathBuf::from(format!("/m/multi/d{disc}t{n}.flac")),
                artist: Some("The Wall Builders".into()),
                album: Some("Long Player".into()),
                title: Some(title.into()),
                discnumber: Some(disc),
                tracknumber: Some(n),
                duration: Duration::from_secs(240),
                ..Default::default()
            }));
        }

        // No tags whatsoever.
        store.upsert(identified(Track {
            path: PathBuf::from("/m/orphan/unlabelled.mp3"),
            duration: Duration::from_secs(65),
            ..Default::default()
        }));

        store
    }

    /// **The CPU figure sits at the right of the tab row** — #486, vimtracker's corner: what
    /// the engine says, at the row's right edge, with the tabs still drawn to its left; the
    /// late callbacks and underruns only once there are any. And with nothing measured,
    /// nothing — so the figure is the engine's and not drawn regardless.
    #[test]
    fn the_cpu_figure_sits_at_the_right_of_the_tab_row() {
        let store = fixture();
        let noted = Noted::default();
        let ctx = Context {
            library: lib_of(&store),
            player: Some(&noted),
            gapless: None,
        };
        let ui = ui_of(&store, false);
        let top = |ctx: &Context<'_>| {
            render(&ui, ctx, 100, 20)
                .lines()
                .next()
                .unwrap_or("")
                .to_string()
        };
        assert!(
            !top(&ctx).contains("CPU"),
            "a figure with nothing measured: {}",
            top(&ctx)
        );
        *noted.6.lock().unwrap() = Some(crate::audio::Load {
            cpu: 12.4,
            late: 0,
            underruns: 0,
        });
        let row = top(&ctx);
        assert!(row.contains("1:library"), "the tabs were drawn over: {row}");
        assert!(
            row.trim_end().ends_with("CPU 12%"),
            "not at the right edge: {row:?}"
        );
        assert!(!row.contains("late") && !row.contains("underruns"), "{row}");
        *noted.6.lock().unwrap() = Some(crate::audio::Load {
            cpu: 97.0,
            late: 2,
            underruns: 3,
        });
        let row = top(&ctx);
        assert!(
            row.trim_end().ends_with("CPU 97%  late 2  underruns 3"),
            "the trouble is not said: {row:?}"
        );
    }

    pub(super) fn render(ui: &Ui, ctx: &Context<'_>, w: u16, h: u16) -> String {
        let mut terminal = Terminal::new(TestBackend::new(w, h)).unwrap();
        terminal.draw(|f| draw(f, ui, ctx)).unwrap();
        let buf = terminal.backend().buffer().clone();
        (0..buf.area.height)
            .map(|y| {
                (0..buf.area.width)
                    .map(|x| buf[(x, y)].symbol().to_string())
                    .collect::<String>()
                    .trim_end()
                    .to_string()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// **A screen region pinned as text and style** — #425, vimtracker's widget pins.
    ///
    /// `render` reads characters, and most of what the visual pass changes is not a
    /// character: a badge is a colour behind a word, a dim value is the same digits. So
    /// each row is followed by a row of letters, one per cell, naming its style — `.` for
    /// the terminal's own, and `a`, `b`, … in order of first appearance — and a legend
    /// after. Trailing default cells are trimmed from both rows alike.
    pub(super) fn pin(
        ui: &Ui,
        ctx: &Context<'_>,
        w: u16,
        h: u16,
        rows: std::ops::Range<u16>,
        columns: u16,
    ) -> String {
        let mut terminal = Terminal::new(TestBackend::new(w, h)).unwrap();
        terminal.draw(|f| draw(f, ui, ctx)).unwrap();
        let buf = terminal.backend().buffer().clone();
        let mut seen: Vec<ratatui::style::Style> = Vec::new();
        let mut out = String::new();
        for y in rows {
            let (mut text, mut marks) = (String::new(), String::new());
            for x in 0..columns.min(w) {
                let cell = &buf[(x, y)];
                text.push_str(cell.symbol());
                let style = cell.style();
                let bare = ratatui::style::Style {
                    underline_color: None,
                    ..style
                };
                let reset = |c: Option<ratatui::style::Color>| {
                    matches!(c, None | Some(ratatui::style::Color::Reset))
                };
                if reset(bare.fg) && reset(bare.bg) && bare.add_modifier.is_empty() {
                    marks.push('.');
                } else {
                    let at = seen.iter().position(|s| *s == bare).unwrap_or_else(|| {
                        seen.push(bare);
                        seen.len() - 1
                    });
                    marks.push((b'a' + at as u8) as char);
                }
            }
            out.push_str(text.trim_end());
            out.push('\n');
            out.push_str(marks.trim_end_matches('.'));
            out.push('\n');
        }
        for (at, style) in seen.iter().enumerate() {
            out.push_str(&format!("{} {style:?}\n", (b'a' + at as u8) as char));
        }
        out
    }

    /// Which screen row the selection highlight landed on.
    ///
    /// **Styles, not symbols.** `render` reads the buffer's characters, and a highlight is a
    /// colour — so a selection pointing at the wrong line, or off the end of a window, draws
    /// exactly the same text. It is the one thing about a windowed pane that a text comparison
    /// cannot see.
    pub(super) fn highlighted(ui: &Ui, ctx: &Context<'_>, w: u16, h: u16) -> Option<u16> {
        let mut terminal = Terminal::new(TestBackend::new(w, h)).unwrap();
        terminal.draw(|f| draw(f, ui, ctx)).unwrap();
        let buf = terminal.backend().buffer().clone();
        let want = highlight(&ui.theme, true).bg?;
        // **Inside the pane, and one column in.** The tab bar carries the same background —
        // it is the theme's selected colour and the bar uses it too — so a scan from row zero
        // finds the tabs every time and reports row 0 whatever the list did. Content starts
        // below the tab bar and the pane's top border; `x = 1` is inside its left edge.
        (2..buf.area.height).find(|y| buf[(1, *y)].bg == want)
    }

    /// **The tree draws a window, and scrolls both ways** — #261.
    ///
    /// The pane used to hand ratatui every line and let it choose the offset. It gets a
    /// screenful now, so the "scroll the least that puts the cursor in view" rule is
    /// `Scroll::window`'s — and a rule that only ever scrolls *down* looks perfectly correct
    /// until you press `k` at the top of the screen.
    #[test]
    fn the_tree_scrolls_both_ways_over_a_window() {
        let store = fixture();
        let ctx = Context {
            library: lib_of(&store),
            player: None,
            gapless: None,
        };
        let mut ui = ui_of(&store, true);
        ui.relative_numbers = true;
        ui.tree.open_everything(&ui.library);

        // A pane far shorter than the tree, or there is no window to speak of.
        let (w, h) = (74u16, 8u16);
        let height = view_height(Rect::new(0, 0, w, h));
        let total = ui.tree.total(&ui.library);
        assert!(
            total > height * 2,
            "{total} lines in a {height}-line pane cannot show scrolling"
        );

        let head = render(&ui, &ctx, w, h);
        assert!(!head.is_empty(), "nothing drew");

        // Down past the bottom: the pane must follow.
        ui.tree.selected = total - 1;
        let tail = render(&ui, &ctx, w, h);
        assert_ne!(head, tail, "the pane did not scroll down to the last line");
        assert!(
            ui.tree_scroll.top.get() > 0,
            "the last line was drawn without scrolling"
        );

        // **And back up.** This is the half that survived its mutation: everything above still
        // passes when the rule only ever scrolls downwards.
        ui.tree.selected = 0;
        let again = render(&ui, &ctx, w, h);
        assert_eq!(
            ui.tree_scroll.top.get(),
            0,
            "the pane did not scroll back up to the first line"
        );
        assert_eq!(
            again, head,
            "scrolling back did not redraw the first screenful"
        );
    }

    /// **The relative gutter and the highlight both follow the cursor through a scrolled
    /// window** — #261.
    ///
    /// A window that numbered itself would be right on the first screenful and wrong by the
    /// scroll offset on every one after. A selection index that stayed the tree's would point
    /// past the end of a six-item list — which draws **identical text**, and highlights the
    /// wrong line or none at all. That second one is why this reads styles as well as symbols.
    #[test]
    fn the_gutter_numbers_the_tree_not_the_window() {
        let store = fixture();
        let ctx = Context {
            library: lib_of(&store),
            player: None,
            gapless: None,
        };
        let mut ui = ui_of(&store, true);
        ui.relative_numbers = true;
        ui.tree.open_everything(&ui.library);

        let (w, h) = (74u16, 8u16);
        let total = ui.tree.total(&ui.library);

        // Scroll to the end, then put the cursor one line *inside* that window. Moving it up
        // past the top would scroll again and land it on row 0, which is the one row where
        // every way of numbering agrees.
        ui.tree.selected = total - 1;
        let _ = render(&ui, &ctx, w, h);
        let top = ui.tree_scroll.top.get();
        assert!(
            top > 0,
            "the pane did not scroll, so there is no window to get wrong"
        );
        ui.tree.selected = top + 1;
        let out = render(&ui, &ctx, w, h);
        assert_eq!(ui.tree_scroll.top.get(), top, "the pane scrolled again");

        // **The pane's own height, counted from what it drew.** `view_height` measures the
        // whole terminal rect, which is two rows more than this pane gets — and reasoning from
        // it is how the first version of this test put the cursor on the window's last line
        // while believing it was in the middle.
        let drawn = out.lines().filter(|l| l.starts_with('\u{2502}')).count();
        assert!(
            drawn > 2,
            "{drawn} lines drawn, so row 1 is on an edge and proves nothing:\n{out}"
        );

        let row = 1;
        let gutter = |l: &str| {
            l.trim_start_matches(['\u{2502}', ' '])
                .split_whitespace()
                .next()
                .unwrap_or("")
                .to_owned()
        };
        // The cursor's own line carries the absolute number; its neighbours their distance.
        assert_eq!(
            gutter(out.lines().nth(2 + row).unwrap_or_default()),
            format!("{}", ui.tree.selected + 1),
            "the cursor's line is not row {row} of the window:\n{out}"
        );
        assert_eq!(
            highlighted(&ui, &ctx, w, h),
            Some(2 + row as u16),
            "the highlight is not on the cursor's line:\n{out}"
        );
    }

    #[test]
    fn tree_view_renders_artists_collapsed() {
        let store = fixture();
        let ctx = Context {
            library: lib_of(&store),
            player: None,
            gapless: None,
        };
        let ui = ui_of(&store, true);
        let out = render(&ui, &ctx, 74, 12);

        // Smart sort files "The Wall Builders" under W, so it comes last.
        assert!(out.contains("▸ Anderson .Paak"), "{out}");
        assert!(out.contains("▸ Unknown Artist"), "{out}");
        assert!(out.contains("▸ Various Artists"), "{out}");
        assert!(out.contains("▸ The Wall Builders"), "{out}");
        let paak = out.find("Anderson .Paak").unwrap();
        let wall = out.find("The Wall Builders").unwrap();
        let unknown = out.find("Unknown Artist").unwrap();
        assert!(paak < unknown && unknown < wall, "sort order wrong:\n{out}");
        assert!(out.contains("1:library"), "{out}");
        assert!(out.contains("7 tracks"), "{out}");
    }

    #[test]
    fn compilation_stays_one_artist_with_every_track() {
        let store = fixture();
        let ctx = Context {
            library: lib_of(&store),
            player: None,
            gapless: None,
        };
        let mut ui = ui_of(&store, true);
        // Select "Various Artists" and expand it.
        let rows = ui.tree.rows(&ui.library);
        ui.tree.selected = rows
            .iter()
            .position(|r| r.label().contains("Various Artists"))
            .unwrap();
        expand_to_tracks(&mut ui, &store);

        let out = render(&ui, &ctx, 74, 12);
        assert!(out.contains("▾ Various Artists"), "{out}");
        assert!(out.contains("YouTube Sessions"), "{out}");
        // Both tracks show, despite having different `artist` tags.
        assert!(out.contains("The Mountain"), "{out}");
        assert!(out.contains("Years"), "{out}");
    }

    /// **A record of more than one disc says where each one starts** — #169.
    ///
    /// The ordering was never wrong: `place_of` returns `(disc, track)` and
    /// the tree has always sorted by it. What was missing was a row, and
    /// without one a five-disc *Let It Be* draws five track 1s adjacent under
    /// identical numbering — which reads as the library holding one song five
    /// times, and is exactly what #168's shadow rows looked like from an
    /// unrelated cause. Two faults presenting identically is its own argument
    /// for fixing this one.
    #[test]
    fn multi_disc_album_says_which_disc_is_which() {
        let store = fixture();
        let ctx = Context {
            library: lib_of(&store),
            player: None,
            gapless: None,
        };
        let mut ui = ui_of(&store, true);
        let rows = ui.tree.rows(&ui.library);
        ui.tree.selected = rows
            .iter()
            .position(|r| r.label().contains("Wall Builders"))
            .unwrap();
        expand_to_tracks(&mut ui, &store);

        // **Opening the record is enough.** A disc header exists to say where
        // a disc starts, not to hide it, so the level opens by itself — two
        // shut rows would be a keystroke spent to see the thing just asked
        // for.
        let out = render(&ui, &ctx, 90, 16);
        let one = out.find("Disc 1").expect(&out);
        let two = out.find("Disc 2").expect(&out);
        assert!(one < two, "disc 2 drew before disc 1:\n{out}");
        let first = out.find("First Disc Opener").expect(&out);
        let second = out.find("Second Disc Opener").expect(&out);
        assert!(first < second, "disc 2 sorted before disc 1:\n{out}");
        assert!(
            one < first && first < two && two < second,
            "a track did not sit under its own disc:\n{out}"
        );

        // And it is still a fold: `h` on a track shuts *its* disc, leaving the
        // record and the other disc where they were.
        ui.tree.selected = ui
            .tree
            .rows(&ui.library)
            .iter()
            .position(|r| r.label().contains("Disc 2"))
            .expect("disc 2 has a row");
        let lib = std::mem::take(&mut ui.library);
        ui.tree.close(&lib);
        ui.library = lib;
        let shut = render(&ui, &ctx, 90, 16);
        assert!(shut.contains("Disc 2"), "the header went with it:\n{shut}");
        assert!(
            !shut.contains("Second Disc Opener"),
            "a shut disc still showed its tracks:\n{shut}"
        );
        assert!(
            shut.contains("First Disc Opener"),
            "shutting disc 2 shut disc 1 as well:\n{shut}"
        );
    }

    #[test]
    fn untagged_track_shows_its_file_name() {
        let store = fixture();
        let ctx = Context {
            library: lib_of(&store),
            player: None,
            gapless: None,
        };
        let mut ui = ui_of(&store, true);
        let rows = ui.tree.rows(&ui.library);
        ui.tree.selected = rows
            .iter()
            .position(|r| r.label().contains("Unknown Artist"))
            .unwrap();
        expand_to_tracks(&mut ui, &store);

        let out = render(&ui, &ctx, 90, 14);
        assert!(out.contains("unlabelled.mp3"), "{out}");
        assert!(out.contains("1:05"), "duration missing:\n{out}");
    }

    #[test]
    fn empty_playlist_says_so_rather_than_rendering_blank() {
        let store = fixture();
        let ctx = Context {
            library: lib_of(&store),
            player: None,
            gapless: None,
        };
        let mut ui = ui_of(&store, true);
        ui.set_view(View::Playlist);
        let out = render(&ui, &ctx, 90, 10);
        assert!(out.contains("3:playlist"), "{out}");
        // Both halves say what is going on rather than rendering blank.
        assert!(out.contains("nothing open"), "{out}");
        assert!(out.contains("no playlists"), "{out}");
    }

    #[test]
    fn navigation_clamps_at_both_ends() {
        let store = fixture();
        let ctx = Context {
            library: lib_of(&store),
            player: None,
            gapless: None,
        };
        let mut ui = ui_of(&store, true);
        let rows = ui.tree.rows(&ui.library).len();

        for _ in 0..rows * 2 {
            handle_key(KeyEvent::from(KeyCode::Char('j')), &mut ui, &ctx);
        }
        assert_eq!(ui.tree.selected, rows - 1, "ran off the bottom");

        for _ in 0..rows * 2 {
            handle_key(KeyEvent::from(KeyCode::Char('k')), &mut ui, &ctx);
        }
        assert_eq!(ui.tree.selected, 0, "ran off the top");
    }

    // ---- playback wiring (M5) -------------------------------------------
    //
    // `ctx.player` is None here: these cover the decisions the UI makes, which
    // is where the bugs are. Whether cpal then makes a sound is M1/M2's ground.

    /// A librarian for this store, leaked so a `Context` can borrow it.
    ///
    /// Leaking is the cheap way to give a test borrow a `'static` life. The
    /// process is about to end, and the alternative is threading a second
    /// local through every call site in a ten-thousand-line file.
    pub(super) fn lib_of(store: &Scan) -> &'static crate::model::seam::Librarian {
        Box::leak(Box::new(crate::bridge::imported(
            store,
            &std::collections::BTreeSet::new(),
            crate::model::id::Id::derived(b"test"),
            0,
        )))
    }

    /// A context whose librarian has folded the facts this UI has written —
    /// which is what `main` does on [`Stop::Refold`] (#120).
    ///
    /// Leaked, like `lib_of`: a test's librarian outlives the borrow checker's
    /// patience and nothing here is long-lived enough for it to matter.
    fn refolded(store: &Scan, ui: &Ui) -> Context<'static> {
        Context {
            library: Box::leak(Box::new(crate::bridge::imported(
                store,
                &ui.desk.records().expect("a live desk answers"),
                crate::model::id::Id::derived(b"test"),
                0,
            ))),
            player: None,
            gapless: None,
        }
    }

    /// The library view drawn flat — what view 2 was (#97).
    fn flat_view(ui: &mut Ui) {
        ui.set_view(View::Tree);
        ui.set_levels(crate::shelf::Levels::Flat);
    }

    fn ctx_of(store: &Scan) -> Context<'_> {
        Context {
            library: lib_of(store),
            player: None,
            gapless: None,
        }
    }

    /// Open the artist under the cursor and its first album, so the tracks
    /// are on screen. Tracks live inline now, two folds down.
    fn expand_to_tracks(ui: &mut Ui, _store: &Scan) {
        let lib = std::mem::take(&mut ui.library);
        ui.tree.toggle(&lib);
        ui.tree.selected += 1;
        ui.tree.toggle(&lib);
        ui.library = lib;
    }

    /// A `Ui` over the whole fixture library.
    pub(super) fn ui_of(store: &Scan, smart: bool) -> Ui {
        Ui::new(Box::new(Shelf::rebuild(lib_of(store), smart)))
    }

    /// **A warning has no deadline at all** — #227.
    ///
    /// The distinction is the whole reason `warn` exists beside `notify`: a
    /// config problem is true for the session, and four seconds of it at startup
    /// is four seconds competing with every other notice a launch fires.
    ///
    /// **Asserted on the absence of a deadline, not on surviving one.** The
    /// first version called `expire_status` and checked the text was still
    /// there, which a four-second deadline also satisfies — it had not come due
    /// yet. That test passed against a `warn` that was `notify` under another
    /// name, which is the whole thing it exists to rule out.
    ///
    /// **The first half is the instrument**: the same `expire_status` must be
    /// seen to clear an ordinary notice, or "no deadline" and "deadlines are
    /// never checked" are the same observation.
    #[test]
    fn a_warning_has_no_deadline_to_expire() {
        let store = fixture();
        let mut ui = ui_of(&store, true);

        ui.notify("passing");
        assert!(
            ui.status_until.is_some(),
            "a notice should carry a deadline"
        );
        ui.status_until = Some(Instant::now() - Duration::from_secs(1));
        ui.expire_status();
        assert!(
            ui.status.is_empty(),
            "an ordinary notice outlived its deadline, so the check below \
             proves nothing about expiry"
        );

        ui.warn("lasting");
        assert!(
            ui.status_until.is_none(),
            "a warning was given a deadline; a config problem is a condition, \
             not an event"
        );
        ui.expire_status();
        assert_eq!(ui.status, "lasting", "the warning was cleared anyway");
    }

    /// **Browsing never touches the playhead** — #227, D-17.
    ///
    /// Moving a cursor is the most-pressed thing in the program and the playhead
    /// is the most expensive thing to disturb, so the coupling this forbids is
    /// the kind that arrives by accident — a `set_cursor` that helpfully loads
    /// what it landed on, a paging command that stops playback to avoid a stale
    /// row. Nothing does that today; the point is that nothing starts to.
    ///
    /// **Asserted as "asks the transport for nothing"** rather than by comparing
    /// a position, because a position that did not change is also what you get
    /// from a seek to where you already were.
    ///
    /// **The second half is the instrument.** An empty `asked` is the same shape
    /// whether nothing was asked or nothing was wired — §13's standing warning
    /// about asserting an absence — so the same double must be seen to record
    /// something when a command that *should* reach it runs.
    #[test]
    fn browsing_asks_the_transport_for_nothing() {
        let store = fixture();
        let noted = Noted::default();
        let ctx = Context {
            library: lib_of(&store),
            player: Some(&noted),
            gapless: None,
        };

        let mut ui = ui_of(&store, true);
        expand_to_tracks(&mut ui, &store);

        let browsing = [
            Command::Down,
            Command::Down,
            Command::Up,
            Command::Bottom,
            Command::Top,
            Command::PageDown,
            Command::PageUp,
            Command::HalfPageDown,
            Command::HalfPageUp,
        ];
        let moves = browsing.len();
        for cmd in browsing {
            execute(&mut ui, &ctx, cmd);
        }
        assert!(moves >= 9, "only {moves} movements exercised");
        assert!(
            noted.asked().is_empty(),
            "browsing reached the transport: {:?}",
            noted.asked()
        );

        // The instrument: the same double, wired to the same `ctx`, does record
        // a command that is supposed to reach it.
        execute(&mut ui, &ctx, Command::Pause);
        assert!(
            !noted.asked().is_empty(),
            "the transport double recorded nothing at all, so the check above \
             proved only that it was never connected"
        );
    }

    /// **A transport that is somewhere else**, like the engine over a socket.
    ///
    /// The two methods that matter are `playing` and `outlives_this_view`; the
    /// rest are inert because nothing below asks them. A `Remote` against a real
    /// engine is covered in `tests/driven_from_a_shell.rs` — what is cheap to
    /// test here and expensive there is what the *view* does with the answer.
    struct Elsewhere(std::sync::Mutex<Option<Id<Recording>>>);

    impl transport::Transport for Elsewhere {
        fn state(&self) -> crate::audio::State {
            crate::audio::State::Playing
        }
        fn position(&self) -> Duration {
            Duration::ZERO
        }
        fn play(&self) {}
        fn pause(&self) {}
        fn toggle(&self) {}
        fn cue(&self) {}
        fn cue_preview(&self) {}
        fn load(&self, _what: transport::Loading) -> transport::Accepted {
            transport::Accepted::Yes
        }
        fn seek(&self, _to: crate::audio::SeekTo) {}
        fn set_speed(&self, _speed: f64) {}
        fn set_band(&self, _band: Option<crate::audio::Band>, _gain: f32) {}
        fn set_filter(&self, _knob: f32) {}
        fn set_pfl(&self, _to: Option<bool>) {}
        fn record(&self, _on: bool) {}
        fn deck(
            &self,
            _deck: crate::audio::deck::DeckId,
            _verb: crate::cmd::DeckVerb,
        ) -> Result<(), String> {
            Ok(())
        }
        fn load_deck(
            &self,
            _deck: crate::audio::deck::DeckId,
            _what: transport::Loading,
            _force: bool,
        ) -> Result<(), String> {
            Ok(())
        }
        fn volume(&self) -> f32 {
            1.0
        }
        fn set_volume(&self, _position: f32) {}
        fn underruns(&self) -> u32 {
            0
        }
        fn last_short_frames(&self) -> u32 {
            0
        }
        fn playing(&self) -> Option<Id<Recording>> {
            *self.0.lock().expect("playing")
        }
        fn outlives_this_view(&self) -> bool {
            true
        }
    }

    /// **An attached view follows rather than chooses** — #219.
    ///
    /// The engine splices the next track on a gapless join and another view's
    /// keypress is just as real, so what is current comes off the `playback`
    /// topic. Adopting `None` matters as much as adopting a track: keeping the
    /// last one drawn is how a view shows something playing that has stopped.
    #[test]
    fn an_attached_view_adopts_what_the_engine_says_is_playing() {
        let store = fixture();
        let library = lib_of(&store);
        let rows: &dyn Listing = library;
        let row = rows.rows()[0];
        let recording = rows
            .recording_of(row)
            .expect("the fixture's rows are identified");

        let engine = Elsewhere(std::sync::Mutex::new(Some(recording)));
        let ctx = Context {
            library,
            player: Some(&engine),
            gapless: None,
        };
        let mut ui = ui_of(&store, true);
        assert_eq!(ui.playback.current, None, "nothing chosen here");

        follow_the_engine(&mut ui, &ctx);
        assert_eq!(
            ui.playback.current,
            Some(row),
            "the recording the engine named resolved to the row that draws it"
        );

        // Idempotent, and cheaply so: the second call compares one `Option` and
        // does not walk the library again.
        follow_the_engine(&mut ui, &ctx);
        assert_eq!(ui.playback.current, Some(row));

        *engine.0.lock().expect("playing") = None;
        follow_the_engine(&mut ui, &ctx);
        assert_eq!(
            ui.playback.current, None,
            "the engine stopping is news, not something to keep drawing"
        );
    }

    /// **A local player is never followed, and this is the guard that says so.**
    ///
    /// `Transport::playing` defaults to `None`, so without the
    /// `outlives_this_view` check every launch would have `current` cleared on
    /// the first tick of the draw loop — playback continuing while the status
    /// line claimed nothing was on. Exactly the kind of fault that looks green:
    /// no test fails, the audio keeps playing, and the display is a lie.
    #[test]
    fn a_local_player_is_not_followed_so_nothing_clears_what_it_chose() {
        let store = fixture();
        let library = lib_of(&store);
        let rows: &dyn Listing = library;
        let row = rows.rows()[0];

        // `Recorded`-shaped: the defaults, which is what `PlayerHandle` uses.
        struct Here;
        impl transport::Transport for Here {
            fn state(&self) -> crate::audio::State {
                crate::audio::State::Playing
            }
            fn position(&self) -> Duration {
                Duration::ZERO
            }
            fn play(&self) {}
            fn pause(&self) {}
            fn toggle(&self) {}
            fn cue(&self) {}
            fn cue_preview(&self) {}
            fn load(&self, _what: transport::Loading) -> transport::Accepted {
                transport::Accepted::Yes
            }
            fn seek(&self, _to: crate::audio::SeekTo) {}
            fn set_speed(&self, _speed: f64) {}
            fn set_band(&self, _band: Option<crate::audio::Band>, _gain: f32) {}
            fn set_filter(&self, _knob: f32) {}
            fn set_pfl(&self, _to: Option<bool>) {}
            fn record(&self, _on: bool) {}
            fn deck(
                &self,
                _deck: crate::audio::deck::DeckId,
                _verb: crate::cmd::DeckVerb,
            ) -> Result<(), String> {
                Ok(())
            }
            fn load_deck(
                &self,
                _deck: crate::audio::deck::DeckId,
                _what: transport::Loading,
                _force: bool,
            ) -> Result<(), String> {
                Ok(())
            }
            fn volume(&self) -> f32 {
                1.0
            }
            fn set_volume(&self, _position: f32) {}
            fn underruns(&self) -> u32 {
                0
            }
            fn last_short_frames(&self) -> u32 {
                0
            }
        }

        let here = Here;
        let ctx = Context {
            library,
            player: Some(&here),
            gapless: None,
        };
        let mut ui = ui_of(&store, true);
        ui.playback.current = Some(row);

        follow_the_engine(&mut ui, &ctx);
        assert_eq!(
            ui.playback.current,
            Some(row),
            "what this process chose is not up for adoption"
        );
    }

    #[test]
    fn play_starts_the_track_row_under_the_cursor() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        expand_to_tracks(&mut ui, &store);

        // Down onto the second track of the open album.
        press(&mut ui, &ctx, "j");
        press(&mut ui, &ctx, "j");
        let expected = ui.tree.tracks_for(&ui.library)[0];
        start(&mut ui, &ctx);

        let played = ui.playback.current.expect("nothing started playing");
        assert_eq!(played, expected);
    }

    #[test]
    fn enter_confirms_opening_a_node_and_playing_a_track() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        let closed = ui.tree.rows(&ui.library).len();

        // On an artist, Enter opens it — there is nothing to play there.
        handle_key(KeyEvent::from(KeyCode::Enter), &mut ui, &ctx);
        assert!(ui.tree.rows(&ui.library).len() > closed);
        assert!(ui.playback.current.is_none(), "Enter played an artist");

        // Down to the album, open it, down to the first track.
        press(&mut ui, &ctx, "j");
        handle_key(KeyEvent::from(KeyCode::Enter), &mut ui, &ctx);
        assert!(ui.playback.current.is_none(), "Enter played an album");
        press(&mut ui, &ctx, "j");

        // At a track there is nothing left to open, so Enter plays it —
        // snacks' rule, and since #229 left the bottom row to transport, Enter
        // is the only key that starts the row under the cursor.
        handle_key(KeyEvent::from(KeyCode::Enter), &mut ui, &ctx);
        let rows = ui.tree.rows(&ui.library);
        assert!(
            ui.playback.current.is_some(),
            "Enter did not play the track; rows: {:?}",
            rows.iter().map(|r| r.label()).collect::<Vec<_>>()
        );
    }

    #[test]
    fn leader_v_and_leader_z_walk_forwards_and_backwards() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        start(&mut ui, &ctx);
        let first = ui.playback.current.unwrap();

        press(&mut ui, &ctx, "<leader> v");
        let second = ui.playback.current.unwrap();
        assert_ne!(first, second);

        press(&mut ui, &ctx, "<leader> z");
        assert_eq!(
            ui.playback.current,
            Some(first),
            "<leader>z should come back"
        );
    }

    #[test]
    fn mode_keys_toggle_and_show_in_the_status_line() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);

        assert!(!ui.playback.shuffle);
        handle_key(KeyEvent::from(KeyCode::Char('s')), &mut ui, &ctx);
        assert!(ui.playback.shuffle);
        handle_key(KeyEvent::from(KeyCode::Char('r')), &mut ui, &ctx);
        assert!(ui.playback.repeat);
        handle_key(KeyEvent::from(KeyCode::Char('m')), &mut ui, &ctx);
        assert_eq!(ui.playback.scope, crate::next::Scope::Outer);

        let out = render(&ui, &ctx, 90, 8);
        // **`file_under`, not `artist`** — #234. The status line shows the field
        // the tree is grouped by, and the default outer level is
        // `Field::FileUnder`, which is a different field from `Field::Artist`:
        // they part company on a compilation, where a row files under Various
        // Artists and its artist is somebody else. The old label said "artist"
        // while narrowing by `file_under`, which was a small lie the rename
        // surfaced rather than introduced.
        assert!(out.contains("[file_under]"), "{out}");
        assert!(out.contains("[shuffle]"), "{out}");
        assert!(out.contains("[repeat]"), "{out}");
    }

    /// The queue outranks the library, and playing from it consumes it — the
    /// §5 rule that most often goes wrong in a UI.
    #[test]
    fn finishing_a_track_takes_from_the_queue_and_pops_it() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);

        let sorted: Vec<_> = ui.library.sorted().to_vec();
        ui.playback.current = Some(sorted[0]);
        let queued = sorted[4];
        ui.queue.push_back(queued);

        advance(&mut ui, &ctx, true);

        assert_eq!(ui.playback.current, Some(queued));
        assert!(ui.queue.is_empty(), "the queue was not consumed");

        // With the queue drained, playback resumes after the library cursor —
        // which the queued track must not have moved.
        advance(&mut ui, &ctx, true);
        assert_eq!(ui.playback.current, Some(sorted[5]));
    }

    #[test]
    fn running_off_the_end_stops_rather_than_looping() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        let last = *ui.library.sorted().last().unwrap();
        ui.playback.current = Some(last);

        advance(&mut ui, &ctx, true);
        assert_eq!(ui.playback.current, None);
        assert!(ui.status.contains("end of pool"), "{}", ui.status);

        // With repeat on, the same position wraps instead.
        ui.playback.current = Some(last);
        ui.playback.repeat = true;
        advance(&mut ui, &ctx, true);
        assert_eq!(ui.playback.current, Some(ui.library.sorted()[0]));
    }

    /// **A track the library holds no file for is stepped over** — #155.
    ///
    /// The cost that issue names: once the library holds catalogue entries as
    /// well as files, a pool laid over an album has gaps in it, and a player
    /// that stopped at the first one would look broken on a record you are
    /// three tracks short of. It plays the ones you have and says how many it
    /// passed.
    #[test]
    fn a_track_no_file_is_held_for_is_skipped_rather_than_stopping_playback() {
        use crate::facts::{Fact, Record};

        // A recording the library knows about and holds nothing of, **in a
        // slot on a record it does hold part of** — which is the shape #155
        // describes and the only shape that is a gap. The fixture holds two
        // *Malibu* tracks, so the position after them is the hole, exactly as a
        // catalogued tracklist leaves one. The scan numbers what it finds
        // sequentially, so the two files sit at 1 and 2 and the hole is 3.
        //
        // The album is not incidental to this. A recording in no slot that
        // nothing holds is not a gap in anything — it is residue from an
        // identification that moved away — and since #168 it is not drawn at
        // all, so building this case without a medium would test nothing.
        let store = fixture();
        let l = lib_of(&store);
        let seat = Listing::rows(l)[0];
        let filled = l
            .placed_at(l.shown_copy(seat).expect("the fixture fills it"))
            .expect("the fixture places its copies");
        let medium = l.spine.tracks[&filled].medium.id();

        let absent = Id::<crate::model::spine::Recording>::derived(b"catalogued only");
        let mut clock = crate::model::clock::HybridClock::new(Id::derived(b"test"));
        let records: std::collections::BTreeSet<Record> = [
            Fact::ArtistNamed {
                artist: Id::of_artist(None, "Anderson .Paak"),
                name: "Anderson .Paak".into(),
            },
            Fact::RecordingCatalogued {
                recording: absent,
                title: "The One We Lack".into(),
                artist: Id::of_artist(None, "Anderson .Paak"),
            },
            Fact::TrackPlaced {
                track: Id::<crate::model::entity::Track>::of_track(medium, absent),
                medium,
                recording: absent,
                position: 3,
                title_on_release: None,
            },
        ]
        .into_iter()
        .map(|fact| Record {
            stamp: clock.stamp(100),
            fact,
        })
        .collect();

        let library = Box::leak(Box::new(crate::bridge::imported(
            &store,
            &records,
            Id::derived(b"test"),
            100,
        )));
        let ctx = Context {
            library,
            player: None,
            gapless: None,
        };
        let mut ui = Ui::new(Box::new(Shelf::rebuild(library, true)));

        let sorted: Vec<_> = ui.library.sorted().to_vec();
        let at = sorted
            .iter()
            .position(|id| {
                library
                    .listed(*id)
                    .is_some_and(|l| l.title == "The One We Lack")
            })
            .expect("the catalogued row is in the pool");
        assert!(
            !library.listed(sorted[at]).unwrap().held,
            "and it is the row this is about"
        );
        assert!(at + 1 < sorted.len(), "something has to follow it");

        ui.playback.current = Some(sorted[at.saturating_sub(1)]);
        advance(&mut ui, &ctx, true);

        assert_eq!(
            ui.playback.current,
            Some(sorted[at + 1]),
            "playback landed on the gap instead of stepping past it"
        );
        assert!(ui.status.contains("skipped 1"), "{}", ui.status);
    }

    /// And pressing play on one **says why**, rather than doing nothing.
    #[test]
    fn playing_a_track_no_file_is_held_for_says_so() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        let row = ui.library.sorted()[0];

        // A row whose file the library cannot open is the same case from the
        // player's side, and `play` must not return in silence.
        play(
            &mut ui,
            &ctx,
            crate::model::rows::CopyId::Loose(Id::derived(b"nothing")),
        );
        assert!(ui.status.contains("no copy"), "{}", ui.status);
        assert_eq!(ui.playback.current, None, "and nothing started");

        // The ordinary row still plays and clears the notice.
        play(&mut ui, &ctx, row);
        assert_eq!(ui.playback.current, Some(row));
        assert!(ui.status.is_empty(), "{}", ui.status);
    }

    #[test]
    fn playing_from_the_playlist_view_makes_it_the_active_source() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        let sorted: Vec<_> = ui.library.sorted().to_vec();
        ui.playlist.push(sorted[3]);
        ui.playlist.push(sorted[1]);

        ui.set_view(View::Playlist);
        ui.playlist_pane = Pane::Tracks;
        start(&mut ui, &ctx);
        assert_eq!(ui.playback.active, ActiveSource::Playlist);
        assert_eq!(ui.playback.current, Some(sorted[3]));

        // `next` now walks the playlist, not the library.
        advance(&mut ui, &ctx, true);
        assert_eq!(ui.playback.current, Some(sorted[1]));
    }

    /// **An attached play from view 3 tells the engine the playlist** — #329.
    ///
    /// `ActiveSource::Playlist` was read only by `next.rs`, and an attached view does not
    /// use it: the engine builds the programme, from what `load` carries. It carried the
    /// library view, so the picked track played and a shuffle of the library followed.
    #[test]
    fn an_attached_play_from_the_playlist_carries_the_playlist() {
        let store = fixture();
        let noted = Noted::default();
        let ctx = Context {
            library: lib_of(&store),
            player: Some(&noted),
            gapless: None,
        };
        let mut ui = ui_of(&store, true);
        let sorted: Vec<_> = ui.library.sorted().to_vec();
        ui.playlist.push(sorted[3]);
        ui.playlist.push(sorted[1]);
        let recordings: Vec<_> = [sorted[3], sorted[1]]
            .into_iter()
            .map(|row| recording_of(&ctx, row).expect("a recording"))
            .collect();

        ui.set_view(View::Playlist);
        ui.playlist_pane = Pane::Tracks;
        start(&mut ui, &ctx);

        // The instrument: a play from the queue is a play from the library, and the
        // same double sees it carry no playlist.
        ui.queue.push_back(sorted[0]);
        ui.set_view(View::Queue);
        start(&mut ui, &ctx);

        let loads = noted.1.lock().expect("noted").clone();
        assert_eq!(
            loads.len(),
            2,
            "the double did not see both plays: {loads:?}"
        );
        assert_eq!(
            loads[0].as_deref(),
            Some(&recordings[..]),
            "a play from the playlist did not carry it"
        );
        assert_eq!(loads[1], None, "a play from the queue carried a playlist");
    }

    /// **`:deck b load` loads the selected track onto deck b** — #416, as `play` would
    /// play it, and the player is left alone. The instrument is the row's own locator, read
    /// from the listing rather than through `source_for`, so a load that named some other
    /// file fails rather than agreeing with itself; and a play of the same row afterwards is
    /// seen by the same double, so the absence of a `load` before it means something.
    #[test]
    fn deck_load_loads_the_selected_track_and_leaves_the_player() {
        let store = fixture();
        let noted = Noted::default();
        let ctx = Context {
            library: lib_of(&store),
            player: Some(&noted),
            gapless: None,
        };
        let mut ui = ui_of(&store, true);
        let id = ui.selected_track(&ctx).expect("a selected track");
        let files: &dyn Listing = ctx.library;
        let locator = files.playable(id).expect("a held row").locator;
        let current = ui.playback.current;

        execute(
            &mut ui,
            &ctx,
            Command::Deck(
                crate::audio::deck::DeckId::B,
                crate::cmd::DeckVerb::Load { force: true },
            ),
        );
        assert_eq!(
            noted.asked(),
            [format!("load deck b {locator} force=true")],
            "the deck was not handed the selected file, or the player was asked too"
        );
        assert_eq!(ui.playback.current, current, "a deck load moved the player");

        execute(
            &mut ui,
            &ctx,
            Command::Deck(crate::audio::deck::DeckId::A, crate::cmd::DeckVerb::Play),
        );
        start(&mut ui, &ctx);
        assert_eq!(noted.asked()[1..], ["deck a Play", "load"]);
    }

    /// **`<leader>a` and `<leader>b` are the decks by name** — #439. Each key reaches the
    /// deck its prefix names and does what it says: the instrument is the transport the
    /// commands land on, and every one is told apart by deck and by verb.
    #[test]
    fn the_deck_keys_reach_the_deck_they_name() {
        let store = fixture();
        let noted = Noted::default();
        let ctx = Context {
            library: lib_of(&store),
            player: Some(&noted),
            gapless: None,
        };
        let mut ui = ui_of(&store, true);
        let id = ui.selected_track(&ctx).expect("a selected track");
        let files: &dyn Listing = ctx.library;
        let locator = files.playable(id).expect("a held row").locator;

        press(&mut ui, &ctx, "<leader> a l");
        press(&mut ui, &ctx, "<leader> b L");
        press(&mut ui, &ctx, "<leader> a x");
        press(&mut ui, &ctx, "<leader> b c");
        press(&mut ui, &ctx, "<leader> b h");
        assert_eq!(
            noted.asked(),
            [
                format!("load deck a {locator} force=false"),
                format!("load deck b {locator} force=true"),
                "deck a Toggle".to_string(),
                "deck b Cue".to_string(),
                "deck b Pfl(None)".to_string(),
            ]
        );
    }

    #[test]
    fn now_playing_replaces_the_library_summary() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        let out = render(&ui, &ctx, 90, 8);
        assert!(out.contains("7 tracks"), "{out}");

        ui.playback.current = Some(ui.library.sorted()[0]);
        let out = render(&ui, &ctx, 90, 8);
        assert!(!out.contains("7 tracks"), "summary should give way:\n{out}");
        assert!(out.contains("Anderson .Paak"), "{out}");
    }
    #[test]
    fn a_transient_notice_expires_instead_of_sticking() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);

        ui.notify("audio output changed");
        assert!(render(&ui, &ctx, 90, 8).contains("audio output changed"));

        // Pretend the deadline passed.
        ui.status_until = Some(Instant::now() - Duration::from_secs(1));
        ui.expire_status();
        let out = render(&ui, &ctx, 90, 8);
        assert!(!out.contains("audio output changed"), "{out}");
        // The library summary comes back once the notice clears.
        assert!(out.contains("7 tracks"), "{out}");
    }

    #[test]
    fn a_device_reroute_is_not_reported_as_an_error() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        ui.notify("audio output changed");
        let out = render(&ui, &ctx, 90, 8);
        // Switching headphones in must not look like a failure.
        assert!(!out.contains("error"), "{out}");
        assert!(!out.contains("device lost"), "{out}");
    }
    /// `c` must not lose the title: cue returns to the reference and waits
    /// there, so the track stays loaded and the UI has to keep it too, or the
    /// two desync. This was the same claim about `stop` before #229 spent that
    /// key on `next` and D-14 absorbed what stop was for.
    #[test]
    fn cue_keeps_the_current_track() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);

        start(&mut ui, &ctx);
        let playing = ui.playback.current.expect("nothing started");
        assert!(render(&ui, &ctx, 90, 8).contains("Anderson .Paak"));

        press(&mut ui, &ctx, "<leader> c");
        assert_eq!(
            ui.playback.current,
            Some(playing),
            "cue must leave the track current, or resuming loses the title"
        );

        // Still named in the status line while stopped.
        let out = render(&ui, &ctx, 90, 8);
        assert!(out.contains("Anderson .Paak"), "{out}");

        // And next still steps from where we stopped, rather than restarting.
        press(&mut ui, &ctx, "<leader> v");
        assert_ne!(ui.playback.current, Some(playing));
    }
    // ---- the command layer (M6) ------------------------------------------

    use crate::cmd::keys;
    use ratatui::crossterm::event::KeyModifiers;

    /// Feed a key sequence, e.g. `"j"`, `"g g"`, `"^f"`.
    /// Backdate the pending chord past its delay, so a test about what the
    /// popup *says* is not also a test of when it appears.
    ///
    /// Deliberately not "set the delay to zero in `ui_of`": that would make
    /// every render test run in a configuration no user has, and the delay
    /// would then be exercised by nothing that draws.
    fn waited(ui: &mut Ui) {
        ui.pending_since = ui
            .pending_since
            .map(|t| t - ui.which_key_delay - Duration::from_millis(1));
    }

    /// Start whatever the cursor is on.
    ///
    /// **The command, not the key that reaches it** — #229. These tests pressed
    /// `<leader> x`, and when the bottom row claimed that letter nine of them
    /// failed at once — every one of them about what playback does *afterwards*,
    /// none about the binding. Asking for the command is what stops the next
    /// keymap decision from looking like nine regressions.
    ///
    /// The key itself is `<leader> p` now, and
    /// `the_leader_plays_what_the_cursor_is_on` is where that is asserted.
    fn start(ui: &mut Ui, ctx: &Context<'_>) {
        execute(ui, ctx, Command::Play);
    }

    fn press(ui: &mut Ui, ctx: &Context<'_>, keys_text: &str) {
        let seq = keys::parse_seq(keys_text)
            .unwrap_or_else(|e| panic!("bad test key {keys_text:?}: {e}"));
        // `<leader>` is a sentinel until it is resolved, exactly as it is when
        // a binding is inserted — a test that pressed the placeholder would be
        // pressing a key no keyboard has.
        let seq = keys::resolve_leader(&seq, ui.leader);
        for k in seq {
            let mut mods = KeyModifiers::NONE;
            if k.ctrl {
                mods |= KeyModifiers::CONTROL;
            }
            if k.alt {
                mods |= KeyModifiers::ALT;
            }
            handle_key(KeyEvent::new(k.code, mods), ui, ctx);
        }
    }

    fn type_line(ui: &mut Ui, ctx: &Context<'_>, line: &str) {
        for c in line.chars() {
            handle_key(KeyEvent::from(KeyCode::Char(c)), ui, ctx);
        }
        handle_key(KeyEvent::from(KeyCode::Enter), ui, ctx);
    }

    /// A `Ui` with two smart playlists defined and a history to test against.
    fn with_playlists(store: &Scan) -> Ui {
        let mut ui = ui_of(store, true);
        ui.playlists.define(
            "electronic",
            crate::query::filter::Filter::parse("genre=\"electronic\"").unwrap(),
            Some(crate::query::sort::Sort::parse("title").unwrap()),
        );
        ui.playlists.define(
            "good",
            crate::query::filter::Filter::parse("rating>=4").unwrap(),
            None,
        );
        ui.data_dir = Some(scratch("smart-playlists"));
        ui.desk = crate::librarian::Desk::detached(crate::model::id::Id::derived(b"test"))
            .into_enquiries();
        ui
    }

    /// A store where genre is set, so a rule has something to select on.
    fn genre_fixture() -> Scan {
        let mut s = Scan::new();
        for (path, title, genre) in [
            ("/m/a.mp3", "Zebra", "electronic"),
            ("/m/b.mp3", "Antelope", "electronic"),
            ("/m/c.mp3", "Marmot", "folk"),
        ] {
            s.upsert(identified(Track {
                path: PathBuf::from(path),
                artist: Some("Someone".into()),
                album: Some("An Album".into()),
                title: Some(title.into()),
                genres: vec![genre.into()],
                duration: Duration::from_secs(200),
                ..Default::default()
            }));
        }
        s
    }

    #[test]
    fn loading_a_smart_playlist_fills_view_three_in_its_order() {
        let store = genre_fixture();
        let ctx = ctx_of(&store);
        let mut ui = with_playlists(&store);

        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "playlist open electronic");

        assert_eq!(ui.view(), View::Playlist);
        assert_eq!(ui.open.as_ref().map(Open::name), Some("electronic"));
        let titles: Vec<String> = ui
            .playlist
            .entries()
            .iter()
            .map(|id| Listing::listed(lib_of(&store), *id).unwrap().title)
            .collect();
        assert_eq!(titles, ["Antelope", "Zebra"], "sorted by title");
    }

    /// The design decision this whole feature turns on: a smart playlist is a
    /// **source**, not a narrowing. Loading one must leave the library exactly
    /// as it was — otherwise it is a catalog wearing another name.
    #[test]
    fn loading_a_smart_playlist_does_not_narrow_the_library() {
        let store = genre_fixture();
        let ctx = ctx_of(&store);
        let mut ui = with_playlists(&store);
        let before = ui.library.sorted().to_vec();

        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "playlist open electronic");

        assert_eq!(ui.playlist.len(), 2, "the rule selected two");
        assert_eq!(
            ui.library.sorted(),
            before,
            "the library must be untouched — narrowing is what :catalog does"
        );
    }

    #[test]
    fn an_unknown_smart_playlist_lists_the_ones_there_are() {
        let store = genre_fixture();
        let ctx = ctx_of(&store);
        let mut ui = with_playlists(&store);

        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "playlist open nope");
        assert!(ui.status.contains("electronic"), "{}", ui.status);
        assert!(ui.status.contains("good"), "{}", ui.status);
        assert!(ui.open.is_none());
    }

    #[test]
    fn a_rule_matching_nothing_says_what_the_rule_was() {
        let store = genre_fixture();
        let ctx = ctx_of(&store);
        let mut ui = with_playlists(&store);

        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "playlist open good");
        assert!(ui.playlist.is_empty());
        assert!(ui.status.contains("rating>=4"), "{}", ui.status);
    }

    /// Editing is refused while a rule owns the list, and the refusal names
    /// the way out rather than only saying no.
    #[test]
    fn a_rule_owned_playlist_refuses_edits_and_names_freeze() {
        let store = genre_fixture();
        let ctx = ctx_of(&store);
        let mut ui = with_playlists(&store);

        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "playlist open electronic");
        let before = ui.playlist.len();

        execute(&mut ui, &ctx, Command::Remove);
        assert_eq!(ui.playlist.len(), before, "a rule-owned entry was removed");
        assert!(ui.status.contains(":freeze"), "{}", ui.status);

        flat_view(&mut ui);
        execute(
            &mut ui,
            &ctx,
            Command::Add {
                target: crate::cmd::AddTarget::Playlist,
                path: None,
            },
        );
        assert_eq!(ui.playlist.len(), before, "a track was added to a rule");
        assert!(ui.status.contains(":freeze"), "{}", ui.status);
    }

    /// **Freezing a rule keeps its tracks and makes them editable**, and now
    /// it takes a name — it was two gestures before, because the first had
    /// nowhere to put the answer (#95).
    #[test]
    fn freezing_a_rule_keeps_the_tracks_and_makes_them_editable() {
        use crate::model::entity::Collection;
        use crate::model::id::Id;

        let store = genre_fixture();
        let ctx = ctx_of(&store);
        let mut ui = with_playlists(&store);
        ui.data_dir = Some(scratch("freeze-rule"));
        ui.desk = crate::librarian::Desk::detached(crate::model::id::Id::derived(b"test"))
            .into_enquiries();

        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "playlist open electronic");
        let before = ui.playlist.len();
        assert!(ui.open.as_ref().is_some_and(Open::is_rule));

        execute(&mut ui, &ctx, Command::Freeze("kept".into()));
        assert_eq!(
            ui.open.as_ref().map(Open::name),
            Some("kept"),
            "{}",
            ui.status
        );
        assert!(!ui.open.as_ref().unwrap().is_rule(), "still a rule");
        assert_eq!(ui.playlist.len(), before, "freezing must keep the tracks");

        // **And it remembers what it was frozen from**, which is what makes
        // drift answerable and re-freezing a keystroke.
        let id = Id::<Collection>::of_name("kept");
        assert_eq!(
            ui.listened.collections[&id].from.as_deref(),
            ui.playlists
                .get("electronic")
                .map(|p| p.question.source())
                .as_deref(),
            "the rule was not recorded"
        );

        ui.set_view(View::Playlist);
        ui.playlist_pane = Pane::Tracks;
        execute(&mut ui, &ctx, Command::Remove);
        assert_eq!(ui.playlist.len(), before - 1, "still not editable");
    }

    /// A live query, not a snapshot: rating a track has to change what a
    /// rating-based rule answers, without anyone reloading it by hand.
    #[test]
    fn rating_a_track_re_evaluates_the_loaded_rule() {
        let store = genre_fixture();
        let ctx = ctx_of(&store);
        let mut ui = with_playlists(&store);

        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "playlist open good");
        assert!(ui.playlist.is_empty(), "nothing is rated yet");

        // Rate the track under the cursor in view 2.
        flat_view(&mut ui);
        ui.sorted = 0;
        execute(
            &mut ui,
            &ctx,
            Command::Rate(crate::cmd::RateSpec::Set(5), crate::cmd::RateWhat::Playing),
        );

        assert_eq!(ui.playlist.len(), 1, "the rule did not notice the rating");
        assert_eq!(ui.open.as_ref().map(Open::name), Some("good"));
    }

    /// **A rated row shows its stars, in the tree and the flat list** — #327.
    ///
    /// The two panes draw rows two ways: view 1 through `format.track`, view 2 and the
    /// playlist through `list::items`. So it is asserted in both, and on the screen rather
    /// than on a template. The instrument is the row count: three rows drawn, one of them
    /// starred, so "one" cannot come from a pane that drew a single row.
    #[test]
    fn a_rated_row_shows_its_stars_in_both_panes() {
        let store = genre_fixture();
        let ctx = ctx_of(&store);
        let mut ui = with_playlists(&store);
        let rows = |screen: &str, what: &str| screen.lines().filter(|l| l.contains(what)).count();

        flat_view(&mut ui);
        ui.sorted = 0;
        let before = render(&ui, &ctx, 80, 12);
        assert_eq!(rows(&before, "★"), 0, "nothing is rated yet:\n{before}");
        execute(
            &mut ui,
            &ctx,
            Command::Rate(crate::cmd::RateSpec::Set(4), crate::cmd::RateWhat::Here),
        );
        let flat = render(&ui, &ctx, 80, 12);
        let drawn = ["Zebra", "Antelope", "Marmot"]
            .iter()
            .filter(|t| flat.contains(*t))
            .count();
        assert_eq!(drawn, 3, "the flat list did not draw every row:\n{flat}");
        assert_eq!(rows(&flat, "★★★★☆"), 1, "view 2:\n{flat}");
        assert_eq!(rows(&flat, "★"), 1, "and only that row:\n{flat}");

        ui.set_view(View::Tree);
        ui.set_levels(crate::shelf::Levels::default());
        ui.tree.open_everything(&ui.library);
        let tree = render(&ui, &ctx, 80, 12);
        assert_eq!(rows(&tree, "★★★★☆"), 1, "view 1:\n{tree}");
    }

    /// **A refold answers the open rule once** — #326.
    ///
    /// `refresh_library` called `rebuild_library`, which ends by answering the rule, and
    /// then answered it again: ~0.5 s each through the socket, on the draw thread, on every
    /// rating and every counted play. The second assertion is the playlist itself, so a
    /// count of one cannot come from a rule that was never open.
    #[test]
    fn a_refold_answers_the_open_rule_once() {
        let store = genre_fixture();
        let ctx = ctx_of(&store);
        let mut ui = with_playlists(&store);
        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "playlist open electronic");
        assert!(!ui.playlist.is_empty(), "the rule holds nothing to answer");

        let before = ui.rule_answers;
        refresh_library(&mut ui, &ctx);
        assert_eq!(ui.rule_answers - before, 1, "answered more than once");
    }

    /// **A rating the engine takes is left to the engine's event** — #326.
    ///
    /// An attached view's rating is only proposed, so answering the rule straight after it
    /// read a fold without the rating and then paid again when the `library` event
    /// refolded. A local rating is in the fold at once, and must still answer: that half is
    /// the instrument, or "not answered" would pass on a `rate` that never answers at all.
    #[test]
    fn a_proposed_rating_does_not_answer_the_rule_before_it_lands() {
        let store = genre_fixture();
        let ctx = ctx_of(&store);
        let rate = Command::Rate(crate::cmd::RateSpec::Set(5), crate::cmd::RateWhat::Playing);
        let open = |ui: &mut Ui| {
            press(ui, &ctx, ":");
            type_line(ui, &ctx, "playlist open good");
            flat_view(ui);
            ui.sorted = 0;
        };

        let mut local = with_playlists(&store);
        open(&mut local);
        let before = local.rule_answers;
        execute(&mut local, &ctx, rate.clone());
        assert_eq!(local.rule_answers - before, 1, "a local rating must answer");
        assert_eq!(
            local.playlist.len(),
            1,
            "and the answer has the rating in it"
        );

        let mut attached = with_playlists(&store);
        let dir = std::env::temp_dir().join("gmuse-proposed-rating");
        attached.data_dir = Some(dir.clone());
        attached.desk = crate::librarian::Desk::read_only(
            Default::default(),
            crate::model::id::Id::derived(b"attached"),
            0,
            dir,
        )
        .into_enquiries();
        open(&mut attached);
        let before = attached.rule_answers;
        execute(&mut attached, &ctx, rate);
        assert_eq!(
            attached.rule_answers, before,
            "answered before the engine said the rating landed"
        );
    }

    /// Every row view 3 holds, by title, in order.
    fn titles_open(ui: &Ui, ctx: &Context<'_>) -> Vec<String> {
        let rows: &dyn Listing = ctx.library;
        ui.playlist
            .entries()
            .iter()
            .map(|id| {
                rows.listed(*id)
                    .map(|r| r.title.to_string())
                    .unwrap_or_default()
            })
            .collect()
    }

    /// **A rule saved from the player is a fact, and opens as one** — #323.
    ///
    /// The question is the composed view and the order is the one given, so
    /// it opens in that order and as a rule rather than a list.
    #[test]
    fn a_rule_saved_from_the_player_is_a_fact_and_opens_in_its_order() {
        use crate::model::entity::Rule;
        use crate::model::id::Id;

        let store = genre_fixture();
        let ctx = ctx_of(&store);
        let mut ui = with_playlists(&store);

        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, r#"view genre="electronic""#);
        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "playlist rule mine sort -title");

        let saved = ui.listened.rules.get(&Id::<Rule>::of_name("mine"));
        assert_eq!(
            saved.map(|r| (r.source.as_str(), r.sort.as_str())),
            Some((r#"genre="electronic""#, "-title")),
            "{}",
            ui.status
        );
        assert!(
            ui.playlist_rows.iter().any(|r| r.name == "mine" && r.rule),
            "view 7 does not list it as a rule"
        );

        // Take the view apart first, so what opens is the rule and not the
        // composition that happened to be on screen.
        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "view");
        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "playlist open mine");
        assert!(ui.open.as_ref().is_some_and(Open::is_rule), "{}", ui.status);
        assert_eq!(titles_open(&ui, &ctx), ["Zebra", "Antelope"]);
    }

    /// **It stays live**: rating a track changes what a saved rule holds, the
    /// way it does for a `[playlists]` table.
    #[test]
    fn a_saved_rule_answers_a_rating_without_being_reopened() {
        let store = genre_fixture();
        let ctx = ctx_of(&store);
        let mut ui = with_playlists(&store);

        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "view rating>=5");
        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "playlist rule best");
        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "view");
        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "playlist open best");
        assert_eq!(
            ui.open.as_ref().map(Open::name),
            Some("best"),
            "{}",
            ui.status
        );
        assert!(ui.playlist.is_empty(), "nothing is rated yet");

        flat_view(&mut ui);
        ui.sorted = 0;
        execute(
            &mut ui,
            &ctx,
            Command::Rate(crate::cmd::RateSpec::Set(5), crate::cmd::RateWhat::Playing),
        );
        assert_eq!(
            ui.playlist.len(),
            1,
            "the saved rule did not notice the rating"
        );
    }

    /// **A config name is refused, not shadowed**: the config would win, so a
    /// rule saved under its name would be written and never seen.
    #[test]
    fn saving_a_rule_under_a_config_name_is_refused() {
        let store = genre_fixture();
        let ctx = ctx_of(&store);
        let mut ui = with_playlists(&store);

        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, r#"view genre="folk""#);
        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "playlist rule good");
        assert!(ui.status.contains("config.toml"), "{}", ui.status);
        assert!(ui.listened.rules.is_empty(), "it was written anyway");

        // The same composition under a free name is saved, so the refusal
        // above was about the name and not about a save that cannot happen.
        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "playlist rule folk");
        assert_eq!(ui.listened.rules.len(), 1, "{}", ui.status);
    }

    /// Nothing composed is the library, and a rule that is the library is
    /// almost certainly a mistake — said, and the way in named.
    #[test]
    fn a_rule_needs_something_composed() {
        let store = genre_fixture();
        let ctx = ctx_of(&store);
        let mut ui = with_playlists(&store);

        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "playlist rule everything");
        assert!(ui.status.contains(":view"), "{}", ui.status);
        assert!(ui.listened.rules.is_empty());
    }

    /// **Dropping a rule removes it from view 7 and from `open`**, and leaves
    /// what view 3 is showing — somebody may be playing from it.
    #[test]
    fn a_dropped_rule_is_gone_and_a_config_one_is_not_droppable() {
        let store = genre_fixture();
        let ctx = ctx_of(&store);
        let mut ui = with_playlists(&store);

        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, r#"view genre="electronic""#);
        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "playlist rule mine");
        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "playlist open mine");
        let held = ui.playlist.len();
        assert!(held > 0, "the rule held nothing to begin with");

        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "playlist drop mine");
        assert!(ui.listened.rules.is_empty(), "{}", ui.status);
        assert!(!ui.playlist_rows.iter().any(|r| r.name == "mine"));
        assert!(ui.open.is_none(), "view 3 still claims to be the rule");
        assert_eq!(ui.playlist.len(), held, "dropping emptied view 3");

        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "playlist open mine");
        assert!(ui.status.contains("no playlist"), "{}", ui.status);

        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "playlist drop good");
        assert!(ui.status.contains("config.toml"), "{}", ui.status);
        assert!(ui.playlists.get("good").is_some());
    }

    /// The rating `ui` holds for the recording behind one row.
    fn stars_of(ui: &Ui, ctx: &Context<'_>, id: CopyId) -> Option<u8> {
        let rows: &dyn Listing = ctx.library;
        let recording = rows.recording_of(id).expect("a row with an identity");
        ui.listened.ratings.get(&recording).copied()
    }

    /// **`here` rates the row under the cursor while something else plays** — #324.
    /// Before it, the playing track always won, and nothing on screen said so.
    #[test]
    fn rating_here_rates_the_cursor_and_not_what_is_playing() {
        let store = genre_fixture();
        let ctx = ctx_of(&store);
        let mut ui = with_playlists(&store);
        flat_view(&mut ui);
        let rows = ui.library.sorted().to_vec();
        let (playing, looked_at) = (rows[0], rows[1]);
        ui.playback.current = Some(playing);
        ui.sorted = 1;

        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "rate 4 here");
        assert_eq!(stars_of(&ui, &ctx, looked_at), Some(4), "{}", ui.status);
        assert_eq!(
            stars_of(&ui, &ctx, playing),
            None,
            "the playing track was rated"
        );

        // The instrument: without `here`, the same cursor and the same track playing
        // rate the other one — so the two rows really were different targets.
        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "rate 2");
        assert_eq!(stars_of(&ui, &ctx, playing), Some(2), "{}", ui.status);
        assert_eq!(stars_of(&ui, &ctx, looked_at), Some(4));
    }

    /// **A group row is not a track**, so rating one writes nothing and says why —
    /// rather than rating the album's first track under a title nobody chose (#324).
    #[test]
    fn rating_a_group_row_rates_nothing_and_says_so() {
        let store = genre_fixture();
        let ctx = ctx_of(&store);
        let mut ui = with_playlists(&store);
        ui.set_view(View::Tree);

        // The instrument: the cursor is on a group, which is the case where the old
        // lookup stood a track in for the row.
        assert!(
            ui.selected_track(&ctx).is_some(),
            "no track stands in for this row"
        );
        assert!(
            ui.track_under_cursor().is_none(),
            "the cursor is on a track already"
        );

        for line in ["rate 4", "rate 4 here"] {
            press(&mut ui, &ctx, ":");
            type_line(&mut ui, &ctx, line);
            assert!(
                ui.listened.ratings.is_empty(),
                "{line} rated {:?}",
                ui.listened.ratings
            );
            assert!(ui.status.contains("group"), "{line}: {}", ui.status);
        }
    }

    #[test]
    fn view_three_names_the_rule_it_is_showing() {
        let store = genre_fixture();
        let ctx = ctx_of(&store);
        let mut ui = with_playlists(&store);

        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "playlist open electronic");
        // The right pane is titled by what is open, and the left marks it.
        let out = render(&ui, &ctx, 90, 10);
        assert!(out.contains("electronic"), "{out}");

        // Freezing renames what is open rather than closing it: the answer
        // has somewhere to live now, which is the name it takes (#95).
        ui.data_dir = Some(scratch("freeze-title"));
        ui.desk = crate::librarian::Desk::detached(crate::model::id::Id::derived(b"test"))
            .into_enquiries();
        execute(&mut ui, &ctx, Command::Freeze("kept".into()));
        let out = render(&ui, &ctx, 90, 10);
        assert!(out.contains("kept"), "{out}");
    }

    /// The defect #22 opened with — a playlist lost on quit while the
    /// throwaway queue survived. Now it comes back by **name**: the tracks
    /// live in a file, so a copy in the session could only go stale.
    #[test]
    fn the_open_playlist_comes_back_by_name() {
        let store = genre_fixture();
        let ctx = ctx_of(&store);
        let (mut ui, _) = ui_with_saved(&store, "session-open");

        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "playlist new roadtrip");
        flat_view(&mut ui);
        execute(
            &mut ui,
            &ctx,
            Command::Add {
                target: crate::cmd::AddTarget::Playlist,
                path: None,
            },
        );
        assert_eq!(ui.playlist.len(), 1, "{}", ui.status);

        let snapshot = capture_session(&ui, &ctx);
        assert_eq!(snapshot.open_playlist.as_deref(), Some("roadtrip"));

        let mut fresh = with_playlists(&store);
        fresh.data_dir = ui.data_dir.clone();
        // A relaunch folds the same log off disk — a playlist is facts now
        // (#118) — so the fixture merges the records rather than sharing state.
        fresh.desk = crate::librarian::Desk::detached(crate::model::id::Id::derived(b"test2"))
            .into_enquiries();
        let carried = ui.desk.records().expect("a live desk answers");
        fresh
            .desk
            .appender()
            .expect("a test desk appends")
            .say(move |log| log.merge(200, &carried));
        fresh.desk.settled();
        fresh.listened = std::sync::Arc::clone(&fresh.desk.current().listened);
        restore_session(&mut fresh, &ctx, &snapshot, &Default::default());
        assert_eq!(
            fresh.open.as_ref().map(Open::name),
            Some("roadtrip"),
            "the playlist did not reopen"
        );
        assert_eq!(fresh.playlist.len(), 1, "its tracks did not come back");
    }

    /// You land where you left. Reopening a playlist switches to view 3, so
    /// without this every launch arrived there whatever you had been on.
    #[test]
    fn the_view_comes_back_and_a_reopened_playlist_does_not_override_it() {
        let store = genre_fixture();
        let ctx = ctx_of(&store);
        let (mut ui, _) = ui_with_saved(&store, "session-view");
        new_playlist(&mut ui, &ctx, "mix");
        assert_eq!(ui.view(), View::Playlist, "`new` should open it");

        // Wander off to a different view and quit from there.
        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "view 7");
        let snapshot = capture_session(&ui, &ctx);
        assert_eq!(snapshot.view, Some(7));
        assert_eq!(snapshot.open_playlist.as_deref(), Some("mix"));

        let mut fresh = with_playlists(&store);
        fresh.data_dir = ui.data_dir.clone();
        // A relaunch folds the same log off disk — a playlist is facts now
        // (#118) — so the fixture merges the records rather than sharing state.
        fresh.desk = crate::librarian::Desk::detached(crate::model::id::Id::derived(b"test2"))
            .into_enquiries();
        let carried = ui.desk.records().expect("a live desk answers");
        fresh
            .desk
            .appender()
            .expect("a test desk appends")
            .say(move |log| log.merge(200, &carried));
        fresh.desk.settled();
        fresh.listened = std::sync::Arc::clone(&fresh.desk.current().listened);
        restore_session(&mut fresh, &ctx, &snapshot, &Default::default());

        assert_eq!(fresh.view(), View::Guide, "it landed on the playlist view");
        // And the playlist still came back — the view restore is on top of it,
        // not instead of it.
        assert_eq!(fresh.open.as_ref().map(Open::name), Some("mix"));
    }

    /// A session from before this existed has no view; it must not land on
    /// view 1 by surprise, it must simply not move.
    #[test]
    fn a_session_without_a_view_leaves_it_alone() {
        let store = genre_fixture();
        let ctx = ctx_of(&store);
        let (mut ui, _) = ui_with_saved(&store, "session-no-view");
        let mut snapshot = capture_session(&ui, &ctx);
        snapshot.view = None;

        ui.set_view(View::Queue);
        restore_session(&mut ui, &ctx, &snapshot, &Default::default());
        assert_eq!(ui.view(), View::Queue);
    }

    /// A rule is remembered by name too, and **recomputed** on open — which is
    /// the point of storing a name rather than a list.
    #[test]
    fn a_rule_is_remembered_by_name_and_recomputed() {
        let store = genre_fixture();
        let ctx = ctx_of(&store);
        let (mut ui, _) = ui_with_saved(&store, "session-rule");

        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "playlist open electronic");
        let snapshot = capture_session(&ui, &ctx);
        assert_eq!(snapshot.open_playlist.as_deref(), Some("electronic"));

        let mut fresh = with_playlists(&store);
        fresh.data_dir = ui.data_dir.clone();
        // A relaunch folds the same log off disk — a playlist is facts now
        // (#118) — so the fixture merges the records rather than sharing state.
        fresh.desk = crate::librarian::Desk::detached(crate::model::id::Id::derived(b"test2"))
            .into_enquiries();
        let carried = ui.desk.records().expect("a live desk answers");
        fresh
            .desk
            .appender()
            .expect("a test desk appends")
            .say(move |log| log.merge(200, &carried));
        fresh.desk.settled();
        fresh.listened = std::sync::Arc::clone(&fresh.desk.current().listened);
        restore_session(&mut fresh, &ctx, &snapshot, &Default::default());
        assert!(fresh.open.as_ref().is_some_and(Open::is_rule));
        assert_eq!(fresh.playlist.len(), 2, "the rule was not re-evaluated");
    }

    /// How many entries a playlist holds, **read back from the facts**.
    ///
    /// Was `m3u::read(&path).len()` — a file on disk. A playlist is an ordered
    /// collection now (#118), so "was it written through" is a question for
    /// the log.
    fn filed(ui: &Ui, name: &str) -> usize {
        let id = crate::model::id::Id::<crate::model::entity::Collection>::of_name(name);
        ui.listened
            .entries
            .iter()
            .filter(|(c, _, _)| *c == id)
            .count()
    }

    /// A UI that can write facts — which is where a playlist lives now (#118).
    fn ui_with_saved(store: &Scan, name: &str) -> (Ui, PathBuf) {
        let dir = scratch(name);
        let mut ui = with_playlists(store);
        ui.data_dir = Some(dir.clone());
        ui.desk = crate::librarian::Desk::detached(crate::model::id::Id::derived(b"test"))
            .into_enquiries();
        (ui, dir)
    }

    /// **A playlist another device keeps is not edited here** — #349. The edit is
    /// refused, the screen goes back to what the log says, and the way out is named.
    /// The instrument is the same edit on a playlist this device keeps, which lands.
    #[test]
    fn a_playlist_kept_by_another_device_refuses_edits() {
        use crate::model::entity::{Collection, Device};
        use crate::model::id::Id;

        let store = genre_fixture();
        let ctx = ctx_of(&store);
        let keep = |ui: &mut Ui, name: &str, by: Id<Device>| {
            let collection = Id::<Collection>::of_name(name);
            record(ui, 1, move |log| {
                log.append_fact(1, crate::facts::Fact::CollectionKept { collection, by });
            });
        };
        let save = |ui: &mut Ui, name: &str| {
            let ids: Vec<_> = Listing::rows(lib_of(&store));
            ui.playlist.clear();
            ui.playlist.push(ids[2]);
            ui.playlist.push(ids[0]);
            press(ui, &ctx, ":");
            type_line(ui, &ctx, &format!("playlist save {name}"));
            assert_eq!(filed(ui, name), 2, "{}", ui.status);
        };

        let (mut ui, _dir) = ui_with_saved(&store, "kept-elsewhere");
        save(&mut ui, "from plexamp");
        keep(&mut ui, "from plexamp", Id::derived(b"plex:server"));
        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "playlist open from plexamp");
        execute(&mut ui, &ctx, Command::Remove);
        assert_eq!(filed(&ui, "from plexamp"), 2, "the edit reached the log");
        assert_eq!(
            ui.playlist.len(),
            2,
            "the screen kept a change the log did not"
        );
        assert!(ui.status.contains("plex adopt"), "{}", ui.status);

        let (mut ui, _dir) = ui_with_saved(&store, "kept-here");
        save(&mut ui, "adopted");
        keep(&mut ui, "adopted", this_device());
        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "playlist open adopted");
        execute(&mut ui, &ctx, Command::Remove);
        assert_eq!(
            filed(&ui, "adopted"),
            1,
            "instrument: a playlist kept here is edited"
        );
    }

    #[test]
    fn a_saved_playlist_round_trips_through_the_log() {
        let store = genre_fixture();
        let ctx = ctx_of(&store);
        let (mut ui, dir) = ui_with_saved(&store, "save-open");
        let ids: Vec<_> = Listing::rows(lib_of(&store));
        ui.playlist.push(ids[2]);
        ui.playlist.push(ids[0]);

        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "playlist save roadtrip");
        assert_eq!(filed(&ui, "roadtrip"), 2, "{}", ui.status);
        let _ = &dir;

        ui.playlist.clear();
        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "playlist open roadtrip");
        assert_eq!(ui.playlist.entries(), [ids[2], ids[0]]);
        assert!(
            !ui.open.as_ref().unwrap().is_rule(),
            "a saved playlist is editable"
        );
        assert_eq!(ui.view(), View::Playlist);
    }

    /// **`:queue save` files what was queued, in order, under a new name only** — #321.
    ///
    /// Detached, where the view's queue is what a person queued. A name that exists is refused
    /// rather than overwritten, and an empty queue says so rather than filing nothing.
    #[test]
    fn a_queue_is_saved_as_a_playlist_under_a_new_name() {
        let store = genre_fixture();
        let ctx = ctx_of(&store);
        let (mut ui, _) = ui_with_saved(&store, "queue-save");
        let ids: Vec<_> = Listing::rows(lib_of(&store));

        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "queue save nothing-yet");
        assert!(ui.status.contains("nothing queued"), "{}", ui.status);
        assert_eq!(filed(&ui, "nothing-yet"), 0);

        ui.queue.push_back(ids[2]);
        ui.queue.push_back(ids[0]);
        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "queue save keepers");
        assert_eq!(filed(&ui, "keepers"), 2, "{}", ui.status);

        ui.queue.push_back(ids[1]);
        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "queue save keepers");
        assert!(ui.status.contains("already exists"), "{}", ui.status);
        assert_eq!(
            filed(&ui, "keepers"),
            2,
            "an existing playlist was written over"
        );

        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "playlist open keepers");
        assert_eq!(
            ui.playlist.entries(),
            [ids[2], ids[0]],
            "the order was not kept"
        );
    }

    /// **Attached, only the marked entries, across every page** — #321, #271.
    ///
    /// The engine's programme is one list and marks what a person queued; the view's mirror is
    /// one page of it, so a long queue is read by paging. Two pages here, each with a marked and
    /// an unmarked entry, and the second reached only by the token the first named.
    #[test]
    fn a_saved_queue_is_every_marked_entry_on_every_page() {
        let id = |n: u128| uuid::Uuid::from_u128(n).to_string();
        let mut asked = Vec::new();
        let got = hand_queued_in_pages(|from| {
            asked.push(from);
            Ok(match from {
                None => serde_json::json!({
                    "entries": [id(1), id(2)], "by_hand": [true, false], "next": 7,
                }),
                Some(7) => serde_json::json!({
                    "entries": [id(3), id(4)], "by_hand": [false, true], "next": null,
                }),
                other => panic!("asked for a page nobody named: {other:?}"),
            })
        })
        .expect("read");
        assert_eq!(
            asked,
            vec![None, Some(7)],
            "the instrument: both pages were read"
        );
        let want: Vec<_> = [1u128, 4]
            .into_iter()
            .map(|n| crate::model::id::Id::from_uuid(uuid::Uuid::from_u128(n)))
            .collect();
        assert_eq!(got, want);
    }

    /// Saving is also how a rule becomes editable, so it must detach — leaving
    /// the title claiming a rule still owns the list would be a lie.
    #[test]
    fn saving_a_rule_owned_playlist_detaches_it() {
        let store = genre_fixture();
        let ctx = ctx_of(&store);
        let (mut ui, _) = ui_with_saved(&store, "save-detach");

        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "playlist open electronic");
        let before = ui.playlist.len();

        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "playlist save keepers");
        // The copy is now what is open, and it is editable.
        assert_eq!(ui.open.as_ref().map(Open::name), Some("keepers"));
        assert!(!ui.open.as_ref().unwrap().is_rule());
        assert_eq!(ui.playlist.len(), before);

        ui.set_view(View::Playlist);
        ui.playlist_pane = Pane::Tracks;
        execute(&mut ui, &ctx, Command::Remove);
        assert_eq!(ui.playlist.len(), before - 1, "still not editable");
    }

    /// A playlist holding music **this device** does not have is short, and
    /// says so — quietly dropping tracks is how you stop trusting it.
    ///
    /// **The question changed with the storage** (#118). An `.m3u8` named
    /// paths, so the miss was "the library does not know this path". Entries
    /// are recordings, so the library always knows them and the miss is now
    /// "no copy here" — a row on the NAS is an ordinary row and an unopenable
    /// one, which is a better answer than the old one could give.
    #[test]
    fn tracks_a_playlist_holds_but_this_device_lacks_are_reported() {
        use crate::model::entity::{Collection, Recording};
        use crate::model::id::Id;

        let store = genre_fixture();
        let ctx = ctx_of(&store);
        let (mut ui, _dir) = ui_with_saved(&store, "missing");

        let here = Listing::recording_of(lib_of(&store), Listing::rows(lib_of(&store))[0])
            .expect("a scanned row");
        let elsewhere = Id::<Recording>::derived(b"held on the NAS");
        let id = Id::<Collection>::of_name("partial");
        let now = 100;
        record(&mut ui, now, move |log| {
            log.name_collection(now, id, "partial", true);
            let first = crate::model::ord::OrdKey::between(None, None);
            log.add_to_collection(now, id, here, first.clone());
            log.add_to_collection(
                now,
                id,
                elsewhere,
                crate::model::ord::OrdKey::between(Some(&first), None),
            );
        });

        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "playlist open partial");
        assert_eq!(ui.playlist.len(), 1);
        assert!(
            ui.status.contains("1 not held on this device"),
            "{}",
            ui.status
        );
    }

    /// One vocabulary: `open` takes a rule or a file without caring which.
    #[test]
    fn listing_shows_rules_and_saved_files_together() {
        let store = genre_fixture();
        let ctx = ctx_of(&store);
        let (mut ui, _dir) = ui_with_saved(&store, "listing");
        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "playlist new roadtrip");

        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "playlist list");
        for expected in ["electronic", "good", "roadtrip"] {
            assert!(
                ui.status.contains(expected),
                "{expected} missing: {}",
                ui.status
            );
        }
    }

    #[test]
    fn saving_an_empty_playlist_says_so_rather_than_writing_a_stub() {
        let store = genre_fixture();
        let ctx = ctx_of(&store);
        let (mut ui, dir) = ui_with_saved(&store, "empty-save");

        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "playlist save nothing");
        assert!(ui.status.contains("empty"), "{}", ui.status);
        assert_eq!(filed(&ui, "nothing"), 0);
        let _ = &dir;
    }

    /// #45: this used to be a hardcoded 10, whatever the pane's height.
    ///
    /// Two different heights, because a test against a pane that happens to be
    /// ten rows tall cannot tell the old behaviour from the new one — the
    /// coincident-answers failure this project has now paid for three times.
    #[test]
    fn a_page_is_the_pane_it_is_in() {
        let store = big_fixture(200);
        let ctx = ctx_of(&store);

        // A terminal loses the tab strip and the two status rows (#425), then the
        // pane loses two border rows, then vim's page keeps two rows of overlap.
        let page_of = |rows: u16| rows as usize - 3 - 2 - 2;

        for rows in [24u16, 44] {
            let expect = page_of(rows);
            let mut ui = ui_of(&store, true);
            flat_view(&mut ui);
            // A frame, so the body height is recorded.
            let _ = render(&ui, &ctx, 100, rows);
            press(&mut ui, &ctx, "^f");
            assert_eq!(
                ui.sorted, expect,
                "a page in a {rows}-row terminal should be {expect}"
            );
        }
    }

    /// Half of it, and vim's two-row page overlap does not apply — half a page
    /// already leaves half the screen in common.
    #[test]
    fn a_half_page_is_half_the_pane() {
        let store = big_fixture(200);
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        flat_view(&mut ui);
        let _ = render(&ui, &ctx, 100, 24);

        press(&mut ui, &ctx, "^d");
        // 24 rows less the tabs, two status rows and two borders is a 19-row pane.
        assert_eq!(ui.sorted, 9, "half of a 19-row pane");
        press(&mut ui, &ctx, "^u");
        assert_eq!(ui.sorted, 0, "and back");
    }

    /// The recentre is owed to the *next* frame, not applied at once.
    ///
    /// `Scroll::row` is the cursor's **screen row** as of the last frame, and
    /// a track list's rows and its track indices differ by however many album
    /// dividers sit above the cursor. Centring immediately would centre where
    /// the cursor was, wrongly and by a growing amount — so this asserts the
    /// cursor ends up near the middle of the pane after the frame, which is
    /// the property, rather than asserting on an offset.
    #[test]
    fn a_half_page_leaves_the_cursor_centred() {
        let store = big_fixture(200);
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        flat_view(&mut ui);
        let _ = render(&ui, &ctx, 100, 24);

        for _ in 0..6 {
            press(&mut ui, &ctx, "^d");
            let _ = render(&ui, &ctx, 100, 24);
        }

        let scroll = focused_scroll(&ui).expect("view 2 has one");
        let screen_row = scroll.row.get() - scroll.top();
        let height = scroll.height.get();
        assert!(
            screen_row.abs_diff(height / 2) <= 1,
            "cursor sat {screen_row} rows into a {height}-row pane"
        );
    }

    /// The pane the report came from. It has no `Scroll` at all — its cursor
    /// *is* the scroll offset — so a half-page motion has to work through
    /// `body_height` rather than through `focused_scroll`, and there is
    /// nothing to recentre.
    #[test]
    fn half_page_scrolls_the_guide_body() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        ui.set_view(View::Guide);
        ui.guide_pane = Pane::Tracks;
        let _ = render(&ui, &ctx, 100, 24);

        assert_eq!(ui.guide_scroll, 0);
        press(&mut ui, &ctx, "^d");
        assert_eq!(ui.guide_scroll, 9, "the guide body did not scroll");
        press(&mut ui, &ctx, "^u");
        assert_eq!(ui.guide_scroll, 0);
    }

    /// The tree numbers every row, because an artist and an album are both
    /// jumpable — unlike a track list, which skips its album dividers.
    #[test]
    fn relative_numbers_reach_the_artist_pane() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);

        // The *tree* pane's own cell, not the track pane beside it — which
        // has a gutter of its own and would satisfy a looser assertion.
        let tree_cell = |ui: &Ui, want: &str| -> String {
            render(ui, &ctx, 100, 12)
                .lines()
                .find(|l| l.contains(want))
                .and_then(|l| l.split('\u{2502}').nth(1).map(str::to_string))
                .unwrap_or_default()
        };

        assert!(
            !tree_cell(&ui, "Anderson .Paak").starts_with(|c: char| c.is_ascii_digit()),
            "a gutter appeared with the setting off"
        );

        ui.relative_numbers = true;
        // The cursor is on row 0, so it shows its *absolute* number — vim's
        // hybrid, and the number a count for `G` takes.
        let cursor = tree_cell(&ui, "Anderson .Paak");
        assert!(cursor.starts_with("1   "), "{cursor:?}");

        // The next artist is one row away, so it shows the distance instead,
        // right-aligned against the absolute.
        let next = tree_cell(&ui, "Unknown Artist");
        assert!(next.starts_with("  1 "), "{next:?}");

        // Dimmed, like the track pane's, so the numbers sit behind the names.
        assert_eq!(
            gutter_colour(&ui, &ctx, "Unknown Artist"),
            ui.theme.get(theme::Role::Gutter).fg,
            "the tree gutter is not drawn in the gutter role"
        );
    }

    /// The colour of the gutter on the tree row naming `want`.
    ///
    /// Read off the rendered buffer, because a role the code passes but the
    /// screen does not show is not a colour. Deliberately not the *cursor*
    /// row: ratatui's row highlight covers the whole line there, including the
    /// gutter, exactly as it does in the track pane.
    fn gutter_colour(ui: &Ui, ctx: &Context<'_>, want: &str) -> Option<ratatui::style::Color> {
        let mut terminal = Terminal::new(ratatui::backend::TestBackend::new(100, 12)).unwrap();
        terminal.draw(|f| draw(f, ui, ctx)).unwrap();
        let buf = terminal.backend().buffer().clone();
        for y in 0..buf.area.height {
            let line: String = (0..buf.area.width)
                .map(|x| buf[(x, y)].symbol().to_string())
                .collect();
            // The gutter is the first cells inside the pane's left border.
            if line.contains(want) {
                return Some(buf[(4, y)].fg);
            }
        }
        None
    }

    #[test]
    fn the_left_pane_lists_rules_and_saved_files() {
        let store = genre_fixture();
        let ctx = ctx_of(&store);
        let (mut ui, _dir) = ui_with_saved(&store, "view8");
        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "playlist new roadtrip");

        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "view 3");
        assert_eq!(ui.view(), View::Playlist);

        let out = render(&ui, &ctx, 110, 12);
        assert!(out.contains("3:playlist"), "{out}");
        // Rules are marked rather than hidden: opening one gives a list you
        // cannot edit, which is worth knowing before pressing enter.
        assert!(out.contains("electronic"), "{out}");
        assert!(out.contains("rule"), "{out}");
        assert!(out.contains("roadtrip"), "{out}");
    }

    /// `ALL` drives `gt`/`gT` and the tab strip, so a view missing from it is
    /// unreachable and invisible while still being a legal `:view <n>` target.
    /// Its order must match the ids, which is what lets the strip be numbered
    /// at all.
    ///
    /// **The ids are ascending and unique, not contiguous.** 5 is deliberately
    /// unbound — it was the file browser (§13, 2026-09-02) — and asserting a
    /// dense `1..=n` here would make leaving that gap look like a bug.
    #[test]
    fn every_view_is_in_all_exactly_once_and_in_id_order() {
        let ids: Vec<u8> = View::ALL.iter().map(|v| *v as u8).collect();
        let mut sorted = ids.clone();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(ids, sorted, "ALL has a view twice, or is out of id order");

        for id in &ids {
            let parsed = crate::cmd::ViewId::from_number(*id).expect("a legal :view target");
            assert!(
                View::ALL.contains(&View::from_id(parsed)),
                "view {id} unreachable"
            );
        }
    }

    /// **5 was the file browser, and is the settings now** — #423. The browser is not
    /// coming back as a context either: `ui-direction.md` §6 gave the number away rather
    /// than leaving it to drift back.
    #[test]
    fn five_is_the_settings_and_not_the_browser() {
        assert_eq!(
            crate::cmd::ViewId::from_number(5),
            Some(crate::cmd::ViewId::Settings)
        );
        assert!(
            crate::cmd::Context::parse("browser").is_none(),
            ":bind must not accept a context that no view provides"
        );
    }

    /// The tab strip numbers from each view's own id, which is what `3gt` and
    /// `:view 3` mean. Equivalent to numbering by position only while `ALL`
    /// stays in id order — which the test above is what actually guarantees.
    #[test]
    fn the_tab_strip_numbers_match_the_view_ids() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let ui = ui_of(&store, true);
        let out = render(&ui, &ctx, 110, 6);
        for view in View::ALL {
            let expected = format!("{}:{}", *view as u8, view.title());
            assert!(out.contains(&expected), "{expected} missing from: {out}");
        }
    }

    #[test]
    fn enter_in_the_left_pane_opens_that_playlist() {
        let store = genre_fixture();
        let ctx = ctx_of(&store);
        let (mut ui, _) = ui_with_saved(&store, "view8-enter");

        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "view 3");
        // Rules sort first, so the cursor starts on `electronic`.
        execute(&mut ui, &ctx, Command::Activate);

        assert_eq!(
            ui.view(),
            View::Playlist,
            "the left pane is a place to leave"
        );
        assert_eq!(ui.open.as_ref().map(Open::name), Some("electronic"));
        assert_eq!(ui.playlist.len(), 2);
    }

    /// Saving is the one thing that changes the set from inside the app, so
    /// the left pane has to notice without being left and re-entered.
    #[test]
    fn saving_a_playlist_shows_up_in_the_left_pane() {
        let store = genre_fixture();
        let ctx = ctx_of(&store);
        let (mut ui, _) = ui_with_saved(&store, "view8-refresh");
        ui.playlist.push(Listing::rows(lib_of(&store))[0]);

        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "view 3");
        assert!(!ui.playlist_rows.iter().any(|r| r.name == "keepers"));

        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "playlist save keepers");
        assert!(
            ui.playlist_rows.iter().any(|r| r.name == "keepers"),
            "the left pane did not notice the save"
        );
    }

    #[test]
    fn an_empty_left_pane_says_where_playlists_would_go() {
        let store = genre_fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        let dir = scratch("view8-empty");
        ui.data_dir = Some(dir.clone());

        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "view 3");
        let out = render(&ui, &ctx, 100, 8);
        assert!(out.contains("no playlists yet"), "{out}");
        assert!(out.contains("playlists"), "{out}");
    }

    // **`an_unreadable_playlist_is_listed_rather_than_hidden` lived here and
    // is gone** (#118). It made a directory named `broken.m3u8`, opened view
    // 3, and asserted the row said "unreadable".
    //
    // There is no file to fail to read any more. A playlist is a collection,
    // so it exists as facts or it does not exist — the state the test was
    // guarding against cannot be reached.

    /// The two panes are view 1's shape, so `tab` and `pane-left`/`right`
    /// work here without any new keys.
    /// vim's `dd`, including its count. `D` was cmus's and meant this, which
    /// sat oddly in a keymap whose navigation is otherwise nvim's.
    #[test]
    fn dd_removes_one_and_takes_a_count() {
        let store = genre_fixture();
        let ctx = ctx_of(&store);
        let (mut ui, _) = ui_with_saved(&store, "dd");
        new_playlist(&mut ui, &ctx, "mix");
        for id in Listing::rows(lib_of(&store)) {
            ui.playlist.push(id);
        }
        let all = ui.playlist.len();
        assert!(all >= 3, "the fixture needs three tracks");

        ui.set_view(View::Playlist);
        ui.playlist_pane = Pane::Tracks;
        press(&mut ui, &ctx, "d d");
        assert_eq!(ui.playlist.len(), all - 1);

        press(&mut ui, &ctx, "2 d d");
        assert_eq!(ui.playlist.len(), all - 3, "the count was ignored");
    }

    /// `D` is delete-to-end. There is no "inside a line" here, so the list is
    /// what has an end — which makes the analogy hold rather than rhyme.
    #[test]
    fn capital_d_removes_to_the_end_of_the_list() {
        let store = genre_fixture();
        let ctx = ctx_of(&store);
        let (mut ui, dir) = ui_with_saved(&store, "capital-d");
        new_playlist(&mut ui, &ctx, "mix");
        for id in Listing::rows(lib_of(&store)) {
            ui.playlist.push(id);
        }
        assert!(ui.playlist.len() >= 3, "the fixture needs three tracks");

        ui.set_view(View::Playlist);
        ui.playlist_pane = Pane::Tracks;
        ui.playlist_sel = 1;
        press(&mut ui, &ctx, "D");

        assert_eq!(ui.playlist.len(), 1, "everything from the cursor should go");
        // Written through, like any other edit.
        assert_eq!(filed(&ui, "mix"), 1);
        let _ = &dir;
    }

    /// A count that runs off the end takes what is there and stops, rather
    /// than wrapping or panicking.
    #[test]
    fn removing_past_the_end_stops_there() {
        let store = genre_fixture();
        let ctx = ctx_of(&store);
        let (mut ui, _) = ui_with_saved(&store, "dd-overrun");
        new_playlist(&mut ui, &ctx, "mix");
        ui.playlist.push(Listing::rows(lib_of(&store))[0]);

        ui.set_view(View::Playlist);
        ui.playlist_pane = Pane::Tracks;
        press(&mut ui, &ctx, "9 d d");
        assert!(ui.playlist.is_empty());
    }

    /// The leader's whole purpose: `?` stays reverse search, as in vim, and
    /// help lives behind a prefix instead of taking a key it should not.
    #[test]
    fn leader_question_mark_shows_the_keys_that_work_here() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);

        press(&mut ui, &ctx, "space");
        assert!(ui.help.is_none(), "the leader alone must do nothing yet");
        press(&mut ui, &ctx, "?");
        let rows = ui.help.as_ref().expect("no help popup");

        // The view's own bindings and common's, which is what is reachable.
        // **`undo` stands for common here.** It was `quit`, until quitting
        // stopped being a key at all — a proxy for "common is present" has to
        // be a binding that exists.
        assert!(rows.iter().any(|r| r.contains("undo")), "{rows:?}");
        assert!(rows.iter().any(|r| r.starts_with("j ")), "{rows:?}");

        // It is drawn, not merely stored.
        let out = render(&ui, &ctx, 90, 20);
        assert!(out.contains("keys that work here"), "{out}");
    }

    /// "What can I do *here*" — so another view's bindings must not appear.
    /// The Index guide's flat list of every binding answers the other question.
    #[test]
    fn help_leaves_out_another_views_bindings() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "view 3");

        press(&mut ui, &ctx, "space");
        press(&mut ui, &ctx, "?");
        let rows = ui.help.as_ref().expect("no help popup");

        assert!(rows.iter().any(|r| r.contains("undo")), "common is missing");
        assert!(
            rows.iter().any(|r| r.starts_with("l ")),
            "the common bindings are missing: {rows:?}"
        );
    }

    /// `?` on its own is still reverse search — the reason for a leader.
    #[test]
    fn question_mark_alone_is_still_reverse_search() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        press(&mut ui, &ctx, "?");
        assert!(ui.help.is_none());
        assert!(ui.prompt.is_some(), "the search line did not open");
    }

    /// Any key closes it, and is swallowed doing so — reading the popup and
    /// pressing something must not differ from reading it and pressing nothing.
    #[test]
    fn any_key_dismisses_the_help_without_acting() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        let before = ui.view();

        press(&mut ui, &ctx, "space");
        press(&mut ui, &ctx, "?");
        assert!(ui.help.is_some());

        press(&mut ui, &ctx, "g");
        assert!(ui.help.is_none(), "the popup stayed up");
        press(&mut ui, &ctx, "t");
        assert_eq!(ui.view(), before, "the dismissing key also did something");
    }

    /// Space is the leader, so `expand` moved to `o` — a chord cannot extend a
    /// key that is bound on its own.
    #[test]
    fn o_expands_and_space_no_longer_does() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        let before = ui.tree.rows(&ui.library).len();

        press(&mut ui, &ctx, "space");
        assert_eq!(
            ui.tree.rows(&ui.library).len(),
            before,
            "space still expands, so it cannot be a leader"
        );
        press(&mut ui, &ctx, "escape");

        press(&mut ui, &ctx, "o");
        assert!(ui.tree.rows(&ui.library).len() > before);
    }

    /// `<leader>` is substituted where the configuration lives, so a binding
    /// written with it lands on the configured key.
    #[test]
    fn a_binding_written_with_leader_resolves_to_the_configured_key() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        ui.leader = keys::Key::new(KeyCode::Char(','));

        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "bind common \"<leader> x\" quit");
        press(&mut ui, &ctx, ", x");
        assert!(ui.quit, "the comma leader did not fire");
    }

    /// The whole point of a register over a nudge key: vim's registers are
    /// global, so yanking here and putting there needs nothing special.
    #[test]
    fn yank_crosses_playlists() {
        let store = genre_fixture();
        let ctx = ctx_of(&store);
        let (mut ui, _) = ui_with_saved(&store, "yank-cross");
        new_playlist(&mut ui, &ctx, "one");
        flat_view(&mut ui);
        press(&mut ui, &ctx, "a");
        assert_eq!(ui.playlist.len(), 1);

        // Copy it out of the first playlist.
        ui.set_view(View::Playlist);
        ui.playlist_pane = Pane::Tracks;
        press(&mut ui, &ctx, "y y");
        assert_eq!(ui.register.len(), 1);

        // Open another and put it there. The track stays in the first: `yy`
        // copies, `dd` moves.
        new_playlist(&mut ui, &ctx, "two");
        assert!(ui.playlist.is_empty());
        press(&mut ui, &ctx, "p");
        assert_eq!(ui.playlist.len(), 1, "{}", ui.status);

        open_playlist(&mut ui, &ctx, "one");
        assert_eq!(ui.playlist.len(), 1, "`yy` removed it from the source");
    }

    /// vim's swap idiom, which is why no separate nudge key is needed: `p`
    /// puts *after* the cursor, so `dd` then `p` exchanges two rows.
    #[test]
    fn dd_then_p_swaps_a_track_with_the_next() {
        let store = genre_fixture();
        let ctx = ctx_of(&store);
        let (mut ui, _) = ui_with_saved(&store, "swap");
        new_playlist(&mut ui, &ctx, "mix");
        for id in Listing::rows(lib_of(&store)) {
            ui.playlist.push(id);
        }
        let before = ui.playlist.entries().to_vec();
        assert!(before.len() >= 3);

        ui.set_view(View::Playlist);
        ui.playlist_pane = Pane::Tracks;
        press(&mut ui, &ctx, "d d");
        press(&mut ui, &ctx, "p");

        assert_eq!(
            ui.playlist.entries(),
            [before[1], before[0], before[2]],
            "the first two did not swap"
        );
    }

    /// `P` puts before the cursor, `p` after — vim's distinction.
    #[test]
    fn capital_p_puts_before_the_cursor() {
        let store = genre_fixture();
        let ctx = ctx_of(&store);
        let (mut ui, _) = ui_with_saved(&store, "put-before");
        new_playlist(&mut ui, &ctx, "mix");
        let ids: Vec<_> = Listing::rows(lib_of(&store));
        ui.playlist.push(ids[0]);
        ui.playlist.push(ids[1]);

        ui.set_view(View::Playlist);
        ui.playlist_pane = Pane::Tracks;
        ui.playlist_sel = 1;
        ui.register = vec![ids[2]];

        press(&mut ui, &ctx, "P");
        assert_eq!(ui.playlist.entries(), [ids[0], ids[2], ids[1]]);
    }

    /// Counts compose on both halves, as in vim.
    #[test]
    fn counts_work_on_yank_and_put() {
        let store = genre_fixture();
        let ctx = ctx_of(&store);
        let (mut ui, _) = ui_with_saved(&store, "counts");
        new_playlist(&mut ui, &ctx, "mix");
        for id in Listing::rows(lib_of(&store)) {
            ui.playlist.push(id);
        }
        let all = ui.playlist.len();

        ui.set_view(View::Playlist);
        ui.playlist_pane = Pane::Tracks;
        press(&mut ui, &ctx, "2 y y");
        assert_eq!(ui.register.len(), 2, "the count was ignored");

        press(&mut ui, &ctx, "2 p");
        assert_eq!(ui.playlist.len(), all + 4, "`2p` should put it twice");
    }

    /// An edit is an edit: putting writes the file like `y` and `dd` do.
    #[test]
    fn putting_is_written_through() {
        let store = genre_fixture();
        let ctx = ctx_of(&store);
        let (mut ui, dir) = ui_with_saved(&store, "put-write");
        new_playlist(&mut ui, &ctx, "mix");
        ui.register = vec![Listing::rows(lib_of(&store))[0]];

        ui.set_view(View::Playlist);
        ui.playlist_pane = Pane::Tracks;
        press(&mut ui, &ctx, "p");

        assert_eq!(filed(&ui, "mix"), 1, "{}", ui.status);
        let _ = &dir;
    }

    #[test]
    fn putting_an_empty_register_says_so() {
        let store = genre_fixture();
        let ctx = ctx_of(&store);
        let (mut ui, _) = ui_with_saved(&store, "put-empty");
        new_playlist(&mut ui, &ctx, "mix");
        ui.set_view(View::Playlist);
        ui.playlist_pane = Pane::Tracks;

        press(&mut ui, &ctx, "p");
        assert!(ui.status.contains("register is empty"), "{}", ui.status);
    }

    /// A rule has no tracks of its own to put into.
    #[test]
    fn putting_into_a_rule_is_refused() {
        let store = genre_fixture();
        let ctx = ctx_of(&store);
        let (mut ui, _) = ui_with_saved(&store, "put-rule");
        open_playlist(&mut ui, &ctx, "electronic");
        ui.register = vec![Listing::rows(lib_of(&store))[0]];

        press(&mut ui, &ctx, "p");
        assert!(ui.status.contains(":freeze"), "{}", ui.status);
    }

    /// The case that asked for this: an accidental `p`, taken back.
    #[test]
    fn u_takes_back_a_put_and_a_cut() {
        let store = genre_fixture();
        let ctx = ctx_of(&store);
        let (mut ui, dir) = ui_with_saved(&store, "undo-basic");
        new_playlist(&mut ui, &ctx, "mix");
        for id in Listing::rows(lib_of(&store)) {
            ui.playlist.push(id);
        }
        let original = ui.playlist.entries().to_vec();
        ui.set_view(View::Playlist);
        ui.playlist_pane = Pane::Tracks;

        press(&mut ui, &ctx, "y y");
        press(&mut ui, &ctx, "p");
        assert_eq!(ui.playlist.len(), original.len() + 1);

        press(&mut ui, &ctx, "u");
        assert_eq!(ui.playlist.entries(), original, "the put was not undone");

        press(&mut ui, &ctx, "d d");
        assert_eq!(ui.playlist.len(), original.len() - 1);
        press(&mut ui, &ctx, "u");
        assert_eq!(ui.playlist.entries(), original, "the cut was not undone");

        // An undo is an edit like any other: the facts follow.
        assert_eq!(filed(&ui, "mix"), original.len());
        let _ = &dir;
    }

    #[test]
    fn ctrl_r_redoes_what_u_took_back() {
        let store = genre_fixture();
        let ctx = ctx_of(&store);
        let (mut ui, _) = ui_with_saved(&store, "undo-redo");
        new_playlist(&mut ui, &ctx, "mix");
        ui.playlist.push(Listing::rows(lib_of(&store))[0]);
        ui.set_view(View::Playlist);
        ui.playlist_pane = Pane::Tracks;

        press(&mut ui, &ctx, "d d");
        assert!(ui.playlist.is_empty());
        press(&mut ui, &ctx, "u");
        assert_eq!(ui.playlist.len(), 1);
        press(&mut ui, &ctx, "^r");
        assert!(ui.playlist.is_empty(), "redo did not reapply the cut");
    }

    /// vim's undo is per buffer, and a playlist is a buffer: undoing in one
    /// must not reach into another you are no longer looking at.
    #[test]
    fn history_is_per_playlist() {
        let store = genre_fixture();
        let ctx = ctx_of(&store);
        let (mut ui, _) = ui_with_saved(&store, "undo-per-list");
        let ids: Vec<_> = Listing::rows(lib_of(&store));

        new_playlist(&mut ui, &ctx, "one");
        flat_view(&mut ui);
        press(&mut ui, &ctx, "a");
        assert_eq!(ui.playlist.len(), 1);

        // A second playlist, never edited: `u` there has nothing to do.
        new_playlist(&mut ui, &ctx, "two");
        ui.set_view(View::Playlist);
        ui.playlist_pane = Pane::Tracks;
        press(&mut ui, &ctx, "u");
        assert!(ui.status.contains("oldest"), "{}", ui.status);
        assert!(ui.playlist.is_empty(), "it undid the other playlist");

        // Back in the first, the step is still there — as a vim buffer keeps
        // its history across being left and returned to.
        let _ = ids;
        open_playlist(&mut ui, &ctx, "one");
        ui.playlist_pane = Pane::Tracks;
        press(&mut ui, &ctx, "u");
        assert!(ui.playlist.is_empty(), "the add was not undone");
    }

    /// **A queue accumulates, so it needs a way out** — the one thing `dd` per row is not.
    ///
    /// A hundred entries nobody remembers choosing is the ordinary case: every `e` appends,
    /// the queue was written at quit and read back at launch until #321, and nothing drains it
    /// but playing through. Reported as "lots of songs the user didn't select to hear before what they
    /// want", which was the queue working exactly as designed and having no undo for a year's
    /// worth of it.
    #[test]
    fn clearing_the_queue_empties_it_and_can_be_taken_back() {
        let store = genre_fixture();
        let ctx = ctx_of(&store);
        let (mut ui, _) = ui_with_saved(&store, "clear-queue");
        flat_view(&mut ui);
        press(&mut ui, &ctx, "e");
        press(&mut ui, &ctx, "j");
        press(&mut ui, &ctx, "e");
        let before = ui.queue.entries().count();
        // The instrument: clearing an empty queue empties it just as well.
        assert!(
            before > 1,
            "only {before} queued, so clearing proves little"
        );

        type_line(&mut ui, &ctx, ":clear-queue");
        assert_eq!(ui.queue.entries().count(), 0, "the queue was not emptied");
        assert!(
            ui.status.contains(&before.to_string()),
            "it cleared {before} and said {:?}",
            ui.status
        );

        // **Undoable, which is what makes it safe to reach for** — and undone *in the queue*,
        // because `undo_key` is the list on screen while `edited_key` is the list the command
        // changed. The same split that lets `a` in the library be undone in view 3.
        ui.set_view(View::Queue);
        press(&mut ui, &ctx, "u");
        assert_eq!(
            ui.queue.entries().count(),
            before,
            "undo did not put the queue back"
        );
    }

    /// **Undone where the queue is, which is where its history lives.**
    ///
    /// Asserted rather than left implicit, because "nothing happened" is what both a missing
    /// snapshot and a wrong-view undo look like — and only one of them is a bug.
    #[test]
    fn clearing_the_queue_is_undone_in_the_queue() {
        let store = genre_fixture();
        let ctx = ctx_of(&store);
        let (mut ui, _) = ui_with_saved(&store, "clear-queue-view");
        flat_view(&mut ui);
        press(&mut ui, &ctx, "e");
        let before = ui.queue.entries().count();
        assert!(before > 0, "nothing queued");

        type_line(&mut ui, &ctx, ":clear-queue");
        press(&mut ui, &ctx, "u");
        assert_eq!(
            ui.queue.entries().count(),
            0,
            "the library view undid the queue's edit"
        );
        assert!(
            ui.status.contains("undo"),
            "it should say why nothing happened, and said {:?}",
            ui.status
        );
    }

    /// Clearing an already-empty queue says so rather than reporting an edit it did not make.
    #[test]
    fn clearing_an_empty_queue_says_it_was_empty() {
        let store = genre_fixture();
        let ctx = ctx_of(&store);
        let (mut ui, _) = ui_with_saved(&store, "clear-empty");
        assert_eq!(
            ui.queue.entries().count(),
            0,
            "the fixture queued something"
        );

        type_line(&mut ui, &ctx, ":clear-queue");
        assert!(
            ui.status.contains("already empty"),
            "it said {:?}",
            ui.status
        );
    }

    /// **`E` puts it at the front, and `e` at the back** — the two things a person means by
    /// queueing.
    ///
    /// Appending is the ordinary case and keeps the unshifted key. But the queue accumulates: append to a hundred entries and the track is somewhere you
    /// reach next week, which is what "I get the queue message and don't see it" was.
    #[test]
    fn queueing_next_goes_to_the_front_and_keeps_its_order() {
        let store = genre_fixture();
        let ctx = ctx_of(&store);
        let (mut ui, _) = ui_with_saved(&store, "queue-next");
        flat_view(&mut ui);

        // Two appended, so "the front" is somewhere to be in front *of*.
        press(&mut ui, &ctx, "e");
        press(&mut ui, &ctx, "j");
        press(&mut ui, &ctx, "e");
        let appended: Vec<_> = ui.queue.entries().copied().collect();
        assert_eq!(appended.len(), 2, "the fixture queued {appended:?}");

        // A third, in front.
        press(&mut ui, &ctx, "j");
        let cursor = ui.selected_track(&ctx).expect("a track under the cursor");
        press(&mut ui, &ctx, "E");
        let now: Vec<_> = ui.queue.entries().copied().collect();
        assert_eq!(now.len(), 3, "nothing was queued");
        assert_eq!(now[0], cursor, "`E` did not put it first");
        assert_eq!(
            &now[1..],
            &appended[..],
            "`E` disturbed what was already queued"
        );
        assert!(ui.status.contains("next"), "it said {:?}", ui.status);

        // **And it is undoable**, like every other queue edit.
        ui.set_view(View::Queue);
        press(&mut ui, &ctx, "u");
        assert_eq!(
            ui.queue.entries().copied().collect::<Vec<_>>(),
            appended,
            "undo did not take the front one back off"
        );
    }

    /// **Several rows keep the order they were given**, rather than arriving reversed.
    ///
    /// `E` on an album inserts each of its tracks at the front, and inserting each at index 0
    /// would play the record backwards — which is the shape of bug that looks right on a single
    /// track and is wrong on every real use.
    #[test]
    fn queueing_an_album_next_does_not_reverse_it() {
        let store = genre_fixture();
        let ctx = ctx_of(&store);
        let (mut ui, _) = ui_with_saved(&store, "queue-next-album");

        // An album row, so one press queues several tracks under it.
        ui.set_view(View::Tree);
        ui.tree.open_everything(&ui.library);
        let album = ui
            .library
            .lines(&ui.tree.folds(), false)
            .into_iter()
            .position(|n| matches!(n, crate::browse::Node::Album { .. }))
            .expect("an album row");
        ui.tree.selected = album;
        let folds = ui.tree.folds();
        let under = ui.library.tracks_under(
            &ui.library
                .page(&folds, album, 1)
                .into_iter()
                .next()
                .expect("the album"),
        );
        assert!(under.len() > 1, "the album holds {} tracks", under.len());

        press(&mut ui, &ctx, "E");
        let queued: Vec<_> = ui.queue.entries().copied().collect();
        assert_eq!(
            queued, under,
            "the album was queued in some other order than its own"
        );
    }

    /// The queue is edited by hand too, so it gets the same protection.
    #[test]
    fn the_queue_has_its_own_undo() {
        let store = genre_fixture();
        let ctx = ctx_of(&store);
        let (mut ui, _) = ui_with_saved(&store, "undo-queue");
        flat_view(&mut ui);
        press(&mut ui, &ctx, "e");
        let before = ui.queue.len();
        assert!(before > 0);

        ui.set_view(View::Queue);
        press(&mut ui, &ctx, "d d");
        assert_eq!(ui.queue.len(), before - 1);
        press(&mut ui, &ctx, "u");
        assert_eq!(ui.queue.len(), before);
    }

    /// A rule cannot be edited, so it has nothing to undo — and `u` says that
    /// rather than appearing to do nothing.
    /// Saving over a playlist replaces its contents, so its history stops
    /// describing anything — `u` must not restore a list that name never held.
    #[test]
    fn saving_over_a_playlist_forgets_its_history() {
        let store = genre_fixture();
        let ctx = ctx_of(&store);
        let (mut ui, _) = ui_with_saved(&store, "undo-overwrite");
        new_playlist(&mut ui, &ctx, "mix");
        flat_view(&mut ui);
        press(&mut ui, &ctx, "a");
        assert!(!ui.playlist.is_empty());

        // Overwrite it with something else entirely.
        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "playlist save mix");

        ui.set_view(View::Playlist);
        ui.playlist_pane = Pane::Tracks;
        press(&mut ui, &ctx, "u");
        assert!(
            ui.status.contains("oldest"),
            "stale history survived: {}",
            ui.status
        );
    }

    #[test]
    fn a_rule_has_no_undo_history() {
        let store = genre_fixture();
        let ctx = ctx_of(&store);
        let (mut ui, _) = ui_with_saved(&store, "undo-rule");
        open_playlist(&mut ui, &ctx, "electronic");
        ui.playlist_pane = Pane::Tracks;

        press(&mut ui, &ctx, "u");
        assert!(ui.status.contains("undo history"), "{}", ui.status);
    }

    /// Enter is for structure; the transport row is for sound. Two ways to
    /// start music would be two mechanisms for one idea (§9).
    #[test]
    fn enter_never_plays() {
        let store = genre_fixture();
        let ctx = ctx_of(&store);
        let (mut ui, _) = ui_with_saved(&store, "enter-structure");
        new_playlist(&mut ui, &ctx, "mix");
        flat_view(&mut ui);
        press(&mut ui, &ctx, "a");

        for (view, pane) in [
            (View::Tree, Pane::Tree),
            (View::Playlist, Pane::Tracks),
            (View::Queue, Pane::Tree),
        ] {
            ui.set_view(view);
            ui.playlist_pane = pane;
            handle_key(KeyEvent::from(KeyCode::Enter), &mut ui, &ctx);
            assert!(
                ui.playback.current.is_none(),
                "Enter started playing in {view:?}"
            );
        }
    }

    /// `x` used to mean "resume if playing, else play the selection" — two
    /// behaviours, the first of which is what `c` already does.
    #[test]
    fn play_starts_the_selection_even_while_something_is_playing() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        press(&mut ui, &ctx, "tab");

        start(&mut ui, &ctx);
        let first = ui.playback.current.expect("nothing started");
        press(&mut ui, &ctx, "j");
        start(&mut ui, &ctx);

        assert_ne!(
            ui.playback.current,
            Some(first),
            "`play` resumed instead of starting what the cursor was on"
        );
    }

    /// The queue is consumed as it plays, so playing from it takes the entry.
    #[test]
    fn playing_from_the_queue_consumes_the_entry() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        flat_view(&mut ui);
        press(&mut ui, &ctx, "e");
        let queued = ui.queue.len();
        assert!(queued > 0);

        ui.set_view(View::Queue);
        start(&mut ui, &ctx);
        assert_eq!(ui.queue.len(), queued - 1, "the entry was not consumed");
    }

    /// vim's `zR` and `zM`, which replaced snacks' `Z` and an alt-prefixed
    /// expand-all that nobody would have found.
    #[test]
    fn z_r_opens_every_fold_and_z_m_closes_them() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        let closed = ui.tree.rows(&ui.library).len();

        press(&mut ui, &ctx, "z R");
        assert!(ui.tree.rows(&ui.library).len() > closed);
        press(&mut ui, &ctx, "z M");
        assert_eq!(ui.tree.rows(&ui.library).len(), closed);
    }

    /// The graduated version, which is the reason the level exists at all.
    #[test]
    fn z_r_lowercase_opens_one_level_at_a_time() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        let artists = ui.tree.rows(&ui.library).len();

        press(&mut ui, &ctx, "z r");
        let albums = ui.tree.rows(&ui.library).len();
        press(&mut ui, &ctx, "z r");
        let tracks = ui.tree.rows(&ui.library).len();
        assert!(
            artists < albums && albums < tracks,
            "zr should add a level each time, got {artists} then {albums} then {tracks}"
        );

        press(&mut ui, &ctx, "z m");
        assert_eq!(ui.tree.rows(&ui.library).len(), albums);
    }

    /// `<leader>?` says what a key does; the guides say how to do the thing.
    /// Different questions, and the second is the one you cannot get to by
    /// pressing keys.
    #[test]
    fn view_eight_shows_a_guide_beside_the_list() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);

        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "view 7");
        assert_eq!(ui.view(), View::Guide);

        let out = render(&ui, &ctx, 96, 18);
        assert!(out.contains("7:guide"), "{out}");
        // Both panes: the titles, and the first guide's text.
        assert!(out.contains("Moving around"), "{out}");
        assert!(out.contains("The library tree"), "{out}");
        // The opening line, because that is what the pane shows by definition.
        // A word from further down is hostage to how long the sections above
        // it happen to be.
        assert!(
            out.contains("goes straight to a view"),
            "the guide body is missing:\n{out}"
        );
    }

    #[test]
    fn choosing_a_guide_shows_it_and_starts_at_the_top() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        ui.set_view(View::Guide);

        press(&mut ui, &ctx, "j");
        handle_key(KeyEvent::from(KeyCode::Enter), &mut ui, &ctx);
        assert_eq!(ui.guide_pane, Pane::Tracks, "Enter did not move into it");
        let out = render(&ui, &ctx, 96, 18);
        assert!(out.contains("The library tree"), "{out}");

        // Scroll, then pick a different guide: it starts at its own top
        // rather than wherever the last one had been left.
        press(&mut ui, &ctx, "3 j");
        assert_eq!(ui.guide_scroll, 3);
        let _ = render(&ui, &ctx, 96, 18);
        execute(&mut ui, &ctx, Command::PaneLeft);
        press(&mut ui, &ctx, "j");
        assert_eq!(ui.guide_scroll, 0, "the new guide kept the old scroll");
    }

    /// The cursor's range is a deliberate over-estimate, so `G` must land on
    /// the last screenful rather than scrolling past the text into nothing.
    #[test]
    fn g_reaches_the_end_of_a_guide() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        ui.set_view(View::Guide);
        ui.guide_pane = Pane::Tracks;
        // The cursor's range comes from what was last drawn, so draw first —
        // as the event loop does before it ever sees a keypress.
        let _ = render(&ui, &ctx, 56, 10);

        press(&mut ui, &ctx, "G");
        // A narrow, short pane: prose wraps to far more lines than the source
        // has, and only a few fit. That is where an under-estimated range
        // leaves the end out of reach — a tall pane hides the bug, because
        // the clamp rescues it.
        let out = render(&ui, &ctx, 56, 10);
        // The guide's last word, which is where it wraps to whatever the pane
        // is — comparing a whole wrapped line would only test my arithmetic
        // about the width.
        let first = crate::guides::body(&crate::guides::GUIDES[0], &bind::defaults());
        let last_word = crate::guides::lines(&first)
            .iter()
            .rev()
            .find(|l| !l.trim().is_empty())
            .and_then(|l| l.split_whitespace().next_back())
            .expect("the guide is empty");
        assert!(out.contains(last_word), "the end is unreachable:\n{out}");
    }

    /// `G` then `k` has to move. It did not: the range was a guess wide of
    /// what was on screen, so the cursor sat tens of rows past the end and
    /// `k` walked back through phantom rows before anything happened.
    #[test]
    fn k_moves_back_up_immediately_after_g() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        ui.set_view(View::Guide);
        ui.guide_pane = Pane::Tracks;
        let _ = render(&ui, &ctx, 56, 10);

        press(&mut ui, &ctx, "G");
        let bottom = ui.guide_scroll;
        assert!(bottom > 0, "`G` did not move");

        press(&mut ui, &ctx, "k");
        assert_eq!(ui.guide_scroll, bottom - 1, "`k` did nothing after `G`");

        // And what is drawn actually changes, not just the number.
        let after = render(&ui, &ctx, 56, 10);
        press(&mut ui, &ctx, "G");
        assert_ne!(after, render(&ui, &ctx, 56, 10), "the pane did not scroll");
    }

    #[test]
    fn tab_swaps_the_two_panes_of_view_three() {
        let store = genre_fixture();
        let ctx = ctx_of(&store);
        let (mut ui, _) = ui_with_saved(&store, "panes");
        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "view 3");
        assert_eq!(ui.playlist_pane, Pane::Tree, "the list has focus first");

        handle_key(KeyEvent::from(KeyCode::Tab), &mut ui, &ctx);
        assert_eq!(ui.playlist_pane, Pane::Tracks);
        execute(&mut ui, &ctx, Command::PaneLeft);
        assert_eq!(ui.playlist_pane, Pane::Tree);
    }

    /// `j` moves within whichever pane has focus, so the two cursors are
    /// independent — the same as view 1.
    #[test]
    fn each_pane_of_view_three_has_its_own_cursor() {
        let store = genre_fixture();
        let ctx = ctx_of(&store);
        let (mut ui, _) = ui_with_saved(&store, "panes-cursor");

        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "playlist open electronic");
        assert_eq!(ui.playlist_pane, Pane::Tracks, "opening puts you in it");

        press(&mut ui, &ctx, "j");
        assert_eq!((ui.playlist_sel, ui.playlists_sel), (1, 0));

        execute(&mut ui, &ctx, Command::PaneLeft);
        press(&mut ui, &ctx, "j");
        assert_eq!((ui.playlist_sel, ui.playlists_sel), (1, 1));
    }

    /// Adding means adding to the one you picked, so there has to *be* one —
    /// and the refusal names the way to start one rather than inventing a file.
    #[test]
    fn adding_with_nothing_open_names_the_remedy() {
        let store = genre_fixture();
        let ctx = ctx_of(&store);
        let (mut ui, _) = ui_with_saved(&store, "add-nothing-open");
        flat_view(&mut ui);

        execute(
            &mut ui,
            &ctx,
            Command::Add {
                target: crate::cmd::AddTarget::Playlist,
                path: None,
            },
        );
        assert!(ui.playlist.is_empty());
        assert!(ui.status.contains(":playlist new"), "{}", ui.status);
    }

    /// An edit is written through, the same rule ratings and plays follow:
    /// losing what you meant is worse than the cost of a write.
    ///
    /// **Written to the log rather than to a file** (#118), so this survives
    /// being opened on another machine — which the `.m3u8` it replaced did
    /// not, because the file named locations.
    #[test]
    fn an_edit_is_written_through_immediately() {
        let store = genre_fixture();
        let ctx = ctx_of(&store);
        let (mut ui, _dir) = ui_with_saved(&store, "write-through");

        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "playlist new roadtrip");
        let named = crate::model::id::Id::<crate::model::entity::Collection>::of_name("roadtrip");
        assert!(
            ui.listened.collections.contains_key(&named),
            "a new playlist is named at once: {}",
            ui.status
        );
        assert!(
            ui.listened.collections[&named].ordered,
            "a playlist is an *ordered* collection"
        );
        assert_eq!(filed(&ui, "roadtrip"), 0);

        flat_view(&mut ui);
        execute(
            &mut ui,
            &ctx,
            Command::Add {
                target: crate::cmd::AddTarget::Playlist,
                path: None,
            },
        );
        assert_eq!(filed(&ui, "roadtrip"), 1, "{}", ui.status);

        ui.set_view(View::Playlist);
        ui.playlist_pane = Pane::Tracks;
        execute(&mut ui, &ctx, Command::Remove);
        assert_eq!(filed(&ui, "roadtrip"), 0, "the removal was not written");
    }

    #[test]
    fn a_new_playlist_will_not_shadow_an_existing_name() {
        let store = genre_fixture();
        let ctx = ctx_of(&store);
        let (mut ui, _) = ui_with_saved(&store, "new-clash");

        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "playlist new electronic");
        assert!(ui.status.contains("already exists"), "{}", ui.status);
    }

    #[test]
    fn tab_completes_smart_playlist_names() {
        let store = genre_fixture();
        let ctx = ctx_of(&store);
        let mut ui = with_playlists(&store);

        // The name completes after the action.
        press(&mut ui, &ctx, ":");
        for c in "playlist open e".chars() {
            handle_key(KeyEvent::from(KeyCode::Char(c)), &mut ui, &ctx);
        }
        tab(&mut ui, &ctx);
        assert_eq!(typed(&ui), "playlist open electronic ");

        // And the actions complete before it: what can be done, before what to
        // do it to.
        press(&mut ui, &ctx, "escape");
        press(&mut ui, &ctx, ":");
        for c in "playlist sa".chars() {
            handle_key(KeyEvent::from(KeyCode::Char(c)), &mut ui, &ctx);
        }
        tab(&mut ui, &ctx);
        assert_eq!(typed(&ui), "playlist save ");
    }

    /// §9's M6 criterion: every default binding must actually fire. A binding
    /// that parses but resolves to nothing is exactly the failure this catches.
    #[test]
    fn every_default_binding_resolves_and_runs() {
        let store = fixture();
        let ctx = ctx_of(&store);

        for line in crate::cmd::bind::DEFAULTS {
            let Command::Bind {
                ctx: bctx,
                key,
                cmds,
            } = crate::cmd::parse::command(line).unwrap()
            else {
                panic!("{line:?} is not a bind")
            };

            let mut ui = ui_of(&store, true);
            // The binding must be reachable through lookup from somewhere the
            // user can actually be — a view, or a mode.
            ui.set_view(match bctx {
                crate::cmd::Context::Common | crate::cmd::Context::Transport => View::Tree,
                // **The `View`, not a `ViewId`** — since #284 the queue has no
                // number, and a context still has to name somewhere the keys
                // can be.
                crate::cmd::Context::Library => View::Tree,
                crate::cmd::Context::Playlist => View::Playlist,
                crate::cmd::Context::Queue => View::Queue,
                crate::cmd::Context::Guide => View::Guide,
                crate::cmd::Context::Info => View::Info,
                crate::cmd::Context::Settings => View::Settings,
                crate::cmd::Context::Mixer => View::Mixer,
            });
            if bctx == crate::cmd::Context::Transport {
                ui.mode = crate::cmd::Mode::Transport;
            }
            // The table holds resolved keys; the default string says
            // `<leader>`. Resolving here is what makes them comparable.
            let key = crate::cmd::keys::resolve_leader(&key, ui.leader);
            let found = crate::cmd::bind::lookup(&ui.bindings, ui.context(), &key);
            assert_eq!(found, Some(cmds.as_slice()), "{line:?} did not resolve");

            // And running it must not panic, whatever the view state.
            for cmd in cmds {
                execute(&mut ui, &ctx, cmd);
            }
        }
    }

    #[test]
    fn gt_steps_through_the_views_and_wraps() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);

        // **Three tabs, not five** (#97): `sorted` was `library` drawn flat
        // and `scope` was a picker, so neither was ever a set of its own.
        press(&mut ui, &ctx, "g t");
        assert_eq!(ui.view(), View::Playlist);
        press(&mut ui, &ctx, "g T");
        assert_eq!(ui.view(), View::Tree);

        // Wrapping, so you can always get anywhere with one key. A full lap
        // from where it starts, counted from `ALL` rather than a literal — so
        // adding or removing a view does not silently turn this into a test of
        // something else, which is what it just caught.
        for _ in 0..View::ALL.len() {
            press(&mut ui, &ctx, "g t");
        }
        assert_eq!(ui.view(), View::Tree);
    }

    /// `1gt` is view 1 while `gt` is "next" — the count changes the meaning,
    /// which is why a count is `Option` rather than defaulting to 1.
    #[test]
    fn a_count_before_gt_selects_a_view_directly() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);

        press(&mut ui, &ctx, "3");
        press(&mut ui, &ctx, "g t");
        assert_eq!(ui.view(), View::Playlist);

        press(&mut ui, &ctx, "1");
        press(&mut ui, &ctx, "g t");
        assert_eq!(ui.view(), View::Tree, "1gt must mean view 1, not next");
    }

    #[test]
    fn g_tab_returns_to_the_previous_view() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);

        press(&mut ui, &ctx, "3");
        press(&mut ui, &ctx, "g t");
        assert_eq!(ui.view(), View::Playlist);
        press(&mut ui, &ctx, "g tab");
        assert_eq!(ui.view(), View::Tree);
        // And back again — it is an alt-tab, not a one-way trip.
        press(&mut ui, &ctx, "g tab");
        assert_eq!(ui.view(), View::Playlist);
    }

    /// `]b`/`[b` are the bracket spelling of `gt`/`gT` (#272). Both live.
    #[test]
    fn bracket_b_steps_the_view_both_ways() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);

        // The instrument: cycling is only observable if there is more than one
        // view to cycle between, and `ALL` is what `forward` walks.
        assert!(
            View::ALL.len() > 1,
            "one view cannot be cycled; this test would pass on any key"
        );

        let first = ui.view();
        press(&mut ui, &ctx, "] b");
        assert_ne!(ui.view(), first, "]b did not move");
        press(&mut ui, &ctx, "[ b");
        assert_eq!(ui.view(), first, "[b is not ]b's inverse");
    }

    /// **The count is the whole reason these are their own commands.** `3gt` is
    /// view 3 and `3]b` is three views forward, which is vim in both cases —
    /// nvim's `gt` takes an absolute count, unimpaired's `]b` a repeat.
    ///
    /// Reusing `view-next` for `]b` would have made `3]b` mean view 3, and
    /// nothing would have failed: the view would still be a legal one.
    #[test]
    fn a_count_before_bracket_b_repeats_rather_than_selecting() {
        let store = fixture();
        let ctx = ctx_of(&store);

        let mut stepped = ui_of(&store, true);
        press(&mut stepped, &ctx, "3");
        press(&mut stepped, &ctx, "] b");

        let mut selected = ui_of(&store, true);
        press(&mut selected, &ctx, "3");
        press(&mut selected, &ctx, "g t");

        // The instrument, and deliberately not through `execute`: three views
        // along must *be* a different view from view 3, or the two assertions
        // below would agree no matter which meaning the code implemented.
        assert_ne!(
            View::ALL[3],
            View::Playlist,
            "ALL is ordered so that three-along and view-3 coincide; \
             this test can no longer tell a repeat from a selection"
        );
        assert_eq!(
            stepped.view(),
            View::ALL[3],
            "3]b must be three views along from the first"
        );
        assert_eq!(
            selected.view(),
            View::Playlist,
            "3gt must still mean view 3"
        );
    }

    /// A count larger than the number of views wraps — `999]b` is a held
    /// digit, not a bug report.
    ///
    /// **The `usize::MAX` case must not start from the first view.** Tests run
    /// in release, where `i + n` wraps silently instead of panicking, and from
    /// index 0 the wrapped answer coincides with the right one — so
    /// `Tree.forward(usize::MAX)` is green against a `forward` with the `n %
    /// len` guard taken out, and proves nothing. From a non-zero index the two
    /// differ, which is what makes the guard observable at all. Written down
    /// because that is how the first version of this test was written, and it
    /// survived the sabotage §13 asks for.
    #[test]
    fn a_count_past_the_end_wraps() {
        let n = View::ALL.len();
        assert!(n > 1, "wrapping is not observable with one view");
        assert_eq!(View::Tree.forward(n), View::Tree, "a full turn is identity");
        assert_eq!(View::Tree.forward(n + 1), View::Tree.forward(1));
        assert_eq!(View::Tree.back(n + 1), View::Tree.back(1));

        // The instrument: the case below only discriminates from a non-zero
        // index, and `Playlist` is index 1 in `ALL`.
        assert_eq!(
            View::ALL[1],
            View::Playlist,
            "ALL reordered; this needs a view at a non-zero index"
        );
        assert_eq!(
            View::Playlist.forward(usize::MAX),
            View::Playlist.forward(usize::MAX % n),
            "a huge count must reduce before the add, not wrap after it"
        );
    }

    #[test]
    fn the_command_line_runs_a_command() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);

        press(&mut ui, &ctx, ":");
        assert!(ui.prompt.is_some(), "colon should open the prompt");
        type_line(&mut ui, &ctx, "view 3");
        assert!(ui.prompt.is_none(), "prompt should close on enter");
        assert_eq!(ui.view(), View::Playlist);
    }

    #[test]
    fn a_bad_command_line_reports_rather_than_dying() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "frobnicate");
        assert!(ui.status.contains("frobnicate"), "{}", ui.status);
    }

    #[test]
    fn escape_abandons_the_prompt() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        press(&mut ui, &ctx, ":");
        handle_key(KeyEvent::from(KeyCode::Char('q')), &mut ui, &ctx);
        handle_key(KeyEvent::from(KeyCode::Esc), &mut ui, &ctx);
        assert!(ui.prompt.is_none());
        assert!(!ui.quit, "the q went into the prompt, not to the binding");
    }

    /// A rebinding through `:bind` must take effect immediately.
    #[test]
    fn rebinding_at_runtime_takes_effect() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);

        // `j` moves down by default.
        press(&mut ui, &ctx, "j");
        assert_eq!(ui.tree.selected, 1);

        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "bind common j top");
        press(&mut ui, &ctx, "j");
        assert_eq!(ui.tree.selected, 0, "rebinding did not take");

        // And unbinding leaves the key inert.
        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "unbind common j");
        press(&mut ui, &ctx, "k");
        press(&mut ui, &ctx, "j");
        assert_eq!(ui.tree.selected, 0);
    }

    #[test]
    fn a_context_binding_only_applies_to_its_view() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "bind queue j bottom");

        // In the tree, j still steps down.
        press(&mut ui, &ctx, "j");
        assert_eq!(ui.tree.selected, 1);
    }

    #[test]
    fn search_moves_the_cursor_and_n_repeats() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        flat_view(&mut ui);

        press(&mut ui, &ctx, "/");
        type_line(&mut ui, &ctx, "years");
        let first = ui.sorted;
        let track = ui.library.sorted()[first];
        assert_eq!(
            Listing::listed(lib_of(&store), track).unwrap().title,
            "Years"
        );

        // `n` with a single match wraps back to it rather than losing it.
        press(&mut ui, &ctx, "n");
        assert_eq!(ui.sorted, first);
    }

    #[test]
    fn a_search_with_no_match_says_so() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        flat_view(&mut ui);
        press(&mut ui, &ctx, "/");
        type_line(&mut ui, &ctx, "zzzznotthere");
        assert!(ui.status.contains("no match"), "{}", ui.status);
    }

    #[test]
    fn add_from_the_tree_takes_the_whole_selection() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);

        // Artist row selected: `y` adds everything under it — to the open
        // playlist, since adding means adding to the one you picked.
        ui.data_dir = Some(scratch("add-tree"));
        new_playlist(&mut ui, &ctx, "mix");
        ui.set_view(View::Tree);
        let expected = ui.tree.tracks_for(&ui.library).len();
        press(&mut ui, &ctx, "a");
        assert_eq!(ui.playlist.len(), expected);
        assert!(expected > 1, "the fixture should have a multi-track artist");

        press(&mut ui, &ctx, "e");
        assert_eq!(ui.queue.len(), expected);
    }

    #[test]
    fn remove_deletes_from_the_playlist_only() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        ui.data_dir = Some(scratch("remove-only"));
        new_playlist(&mut ui, &ctx, "mix");
        ui.set_view(View::Tree);
        press(&mut ui, &ctx, "a");
        let before = ui.playlist.len();

        ui.set_view(View::Playlist);
        ui.playlist_pane = Pane::Tracks;
        press(&mut ui, &ctx, "d d");
        assert_eq!(ui.playlist.len(), before - 1);

        // In the tree there is no list to remove from, and it must say so rather
        // than deleting something else — the playlist is untouched.
        ui.set_view(View::Tree);
        press(&mut ui, &ctx, "d d");
        assert!(ui.status.contains("projection"), "{}", ui.status);
        assert_eq!(
            ui.playlist.len(),
            before - 1,
            "dd in the tree edited the playlist"
        );
    }

    #[test]
    fn toggles_go_through_the_settings_layer() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);

        press(&mut ui, &ctx, "s");
        assert!(ui.playback.shuffle);
        press(&mut ui, &ctx, "r");
        assert!(ui.playback.repeat);
        press(&mut ui, &ctx, "m");
        assert_eq!(ui.playback.scope, crate::next::Scope::Outer);

        // And `:set` reaches the same state.
        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "set shuffle=false");
        assert!(!ui.playback.shuffle);
    }

    /// The keymap listing survived view 7's deletion (#47) — as a guide, and
    /// generated, so a `:bind` shows up in it without anything being kept in
    /// step by hand.
    #[test]
    fn the_index_guide_lists_the_live_keymap() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        ui.set_view(View::Guide);
        ui.guide_sel = crate::guides::GUIDES
            .iter()
            .position(|g| g.title == "Index")
            .expect("an index guide");
        ui.guide_pane = Pane::Tracks;

        let out = render(&ui, &ctx, 100, 24);
        assert!(out.contains("common"), "no context heading:\n{out}");
        assert!(
            out.contains("7:guide"),
            "the tab strip should end at 7:\n{out}"
        );

        // A binding made now must appear, which a checked-in file could not
        // do. Asserted on the guide's body rather than on the frame: the
        // listing is far longer than a pane, and where a given key lands in it
        // is not this test's business.
        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "bind common \"g z q\" quit");
        let index = &crate::guides::GUIDES[ui.guide_sel];
        let body = crate::guides::body(index, &ui.bindings);
        assert!(
            body.contains("g z q"),
            "a new binding is missing from the index"
        );
    }

    /// **The line takes the second row, and the status stays** — #425. It replaced the
    /// status line, so typing a command hid what was playing for as long as you typed.
    #[test]
    fn the_prompt_takes_the_message_row_and_the_status_stays() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        press(&mut ui, &ctx, ":");
        for c in "vol 50%".chars() {
            handle_key(KeyEvent::from(KeyCode::Char(c)), &mut ui, &ctx);
        }
        let out = render(&ui, &ctx, 100, 10);
        let last = out.lines().last().unwrap_or_default();
        assert!(
            last.starts_with(":vol 50%"),
            "the line is not the last row:\n{out}"
        );
        assert!(out.contains("7 tracks"), "the status went:\n{out}");
    }
    // ---- catalogs --------------------------------------------------------

    /// A fixture with two saved views.
    ///
    /// It split by directory once (#94 took that away), then by catalog table
    /// in the config. Both are gone: a catalog was a saved view with a second
    /// name, and a saved view is a fact (#119).
    fn catalog_ui(store: &Scan) -> Ui {
        let mut ui = ui_with_history(store, "views");
        for (name, source) in [
            ("paak", r#"album="Malibu""#),
            ("va", r#"album="YouTube Sessions""#),
        ] {
            let id = crate::model::id::Id::<crate::model::entity::View>::of_name(name);
            {
                let named = name.to_string();
                let src = source.to_string();
                record(&mut ui, 100, move |log| {
                    log.save_view(100, id, &named, &src)
                });
            }
        }
        ui
    }

    /// `:view saved="<name>"` — what `:catalog <name>` used to be.
    fn select_view(ui: &mut Ui, ctx: &Context<'_>, name: &str) {
        execute(
            ui,
            ctx,
            Command::Compose(crate::cmd::ViewTerm::Compose(
                crate::model::view::Op::Or,
                Box::new(crate::view::What::Saved(name.to_string())),
                true,
            )),
        );
    }

    /// **#28's missing cell, from the line.**
    ///
    /// A persistent narrowing had nowhere to live: catalogs unioned because
    /// they were catalogs, so a `not christmas` catalog would have *widened*
    /// the library. `-` is the cell.
    #[test]
    fn a_view_can_exclude() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        let all = ui.library.len();
        assert!(all > 1);

        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, r#"view -artist="Anderson .Paak""#);
        let narrowed = ui.library.len();
        assert!(
            narrowed < all,
            "excluding widened or did nothing: {narrowed} of {all}"
        );

        // And it is a term, so it comes off again.
        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "view drop 2");
        assert_eq!(
            ui.library.len(),
            all,
            "dropping the exclusion did not undo it"
        );
    }

    /// **The three operators are one verb**, and the stack reads back as it
    /// was typed.
    #[test]
    fn the_composed_view_is_shown_as_it_was_written() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);

        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, r#"view artist="Anderson .Paak""#);
        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "view &duration>1");

        assert_eq!(
            ui.composed.label(),
            r#"artist="Anderson .Paak" &duration>1"#,
            "the stack did not read back as it was typed"
        );
    }

    /// A bare number still switches views, because #97 has not removed them.
    #[test]
    fn a_number_still_means_the_numbered_view() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "view 3");
        assert_eq!(
            ui.view(),
            View::Playlist,
            "`:view 3` stopped switching views"
        );
        assert!(ui.composed.is_empty(), "and it composed something instead");
    }

    #[test]
    fn switching_catalogs_narrows_the_library() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = catalog_ui(&store);
        let everything = ui.library.len();

        select_view(&mut ui, &ctx, "paak");
        assert!(ui.library.len() < everything, "library did not narrow");
        for at in ui
            .library
            .sorted()
            .iter()
            .filter_map(|id| Listing::playable(lib_of(&store), *id).map(|p| p.locator))
        {
            assert!(at.starts_with("/m/paak"), "{at:?} leaked in");
        }
    }

    /// The whole point: shuffle must not cross a catalog boundary. §5 builds
    /// its pool from the library, so this is really a test that nothing has
    /// started building pools from the Scan instead.
    #[test]
    fn playback_stays_inside_the_active_catalog() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = catalog_ui(&store);
        select_view(&mut ui, &ctx, "paak");

        ui.playback.shuffle = true;
        ui.playback.repeat = true;
        ui.playback.current = ui.library.sorted().first().copied();

        for _ in 0..40 {
            advance(&mut ui, &ctx, true);
            let Some(id) = ui.playback.current else { break };
            let path = Listing::playable(lib_of(&store), id).unwrap().locator;
            assert!(
                path.starts_with("/m/paak"),
                "shuffle escaped the catalog to {path:?}"
            );
        }
    }

    /// Playlists are explicit choices and must cross catalogs.
    #[test]
    fn a_playlist_still_plays_tracks_outside_the_active_catalog() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = catalog_ui(&store);

        // Queue something from the "va" catalog while "paak" is active.
        let l = lib_of(&store);
        let va = Listing::rows(l)
            .into_iter()
            .find(|id| Listing::playable(l, *id).is_some_and(|p| p.locator.starts_with("/m/va")))
            .unwrap();
        ui.playlist.push(va);
        select_view(&mut ui, &ctx, "paak");

        assert_eq!(ui.playlist.len(), 1, "the playlist was filtered");
        ui.set_view(View::Playlist);
        ui.playlist_pane = Pane::Tracks;
        start(&mut ui, &ctx);
        assert_eq!(
            ui.playback.current,
            Some(va),
            "a playlist entry outside the catalog must still play"
        );
    }

    #[test]
    fn the_queue_also_crosses_catalogs() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = catalog_ui(&store);
        let l = lib_of(&store);
        let va = Listing::rows(l)
            .into_iter()
            .find(|id| Listing::playable(l, *id).is_some_and(|p| p.locator.starts_with("/m/va")))
            .unwrap();
        ui.queue.push_back(va);
        select_view(&mut ui, &ctx, "paak");
        assert_eq!(ui.queue.len(), 1);

        ui.playback.current = ui.library.sorted().first().copied();
        advance(&mut ui, &ctx, true);
        assert_eq!(ui.playback.current, Some(va), "the queue was skipped");
    }

    /// **A name nothing defines applies and reports, where a catalog name was
    /// refused** — and the change is the point, not a regression.
    ///
    /// A catalog was a closed set in the config, so a bad name could be
    /// checked at the moment it was typed. A saved view is **late bound**: it
    /// may be defined by the time you look again, and refusing the term would
    /// mean the reference could never be repaired from the line. So the term
    /// goes on, the result is empty, and the *reason* is said — which is the
    /// one thing an empty library cannot say for itself.
    #[test]
    fn an_unknown_view_name_is_reported_rather_than_refused() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = catalog_ui(&store);
        select_view(&mut ui, &ctx, "nosuch");
        assert!(ui.status.contains("nosuch"), "{}", ui.status);
        assert!(
            !ui.status.contains("0 tracks"),
            "the count said what only the reason can: {}",
            ui.status
        );
        assert_eq!(ui.library.len(), 0);
    }

    #[test]
    fn the_status_line_says_what_the_view_is() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = catalog_ui(&store);
        select_view(&mut ui, &ctx, "paak");
        ui.status.clear();
        let out = render(&ui, &ctx, 110, 10);
        assert!(out.contains(r#"saved="paak""#), "{out}");
    }

    /// **A rebuilt list leaves the cursor in bounds, and on the same row where it can.**
    ///
    /// This asserted `ui.sorted == 0`, and its own comment said why: "the old row may not
    /// exist any more; leaving the cursor there would index past the end". The intent was
    /// *in bounds*; zero was the blunt way to be sure of it, and it pinned the bluntness
    /// rather than the intent.
    ///
    /// That mattered once a librarian change started rebuilding the list: rating a track
    /// sent the cursor to the top, and so did a play being counted halfway through one —
    /// with nobody touching the keyboard.
    #[test]
    fn a_rebuilt_list_leaves_the_cursor_in_bounds() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = catalog_ui(&store);
        flat_view(&mut ui);
        // Through the setter, because view 2's cursor is a mark and the index is its hint —
        // assigning the index alone says nothing about where the cursor is (#261).
        let last = ui.library.sorted().len() - 1;
        point_sorted_at(&mut ui, last);

        select_view(&mut ui, &ctx, "paak");
        assert!(
            sorted_cursor(&ui) < ui.library.sorted().len(),
            "the cursor is past the end of the narrowed list"
        );
    }

    /// **The cursor comes back to the same row, not merely to somewhere in bounds** — #261.
    ///
    /// `a_rebuilt_list_leaves_the_cursor_in_bounds` next door cannot tell the mark being found
    /// from the index being clamped: both land inside the list, and clamping was the old
    /// fallback. This is the claim the mark exists for — a rebuild that moves the row still
    /// leaves the cursor on it.
    #[test]
    fn view_two_comes_back_to_the_row_it_was_on() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = catalog_ui(&store);
        flat_view(&mut ui);

        let before = ui.library.sorted().to_vec();
        // **A row the narrowing keeps, whose index it changes** — row 0 would be clamped to
        // correctly by accident. Which saved view moves one is the fixture's business, and
        // hard-coding it is one tag change from a vacuous test.
        let (view, was_at, row) = ["paak", "va"]
            .into_iter()
            .find_map(|name| {
                let mut narrowed = catalog_ui(&store);
                flat_view(&mut narrowed);
                select_view(&mut narrowed, &ctx, name);
                let kept = narrowed.library.sorted().to_vec();
                before.iter().enumerate().find_map(|(at, r)| {
                    kept.iter()
                        .position(|k| k == r)
                        .is_some_and(|k| k != at)
                        .then_some((name, at, *r))
                })
            })
            .expect("no saved view moves a row it keeps");

        point_sorted_at(&mut ui, was_at);
        select_view(&mut ui, &ctx, view);

        let now = ui.library.sorted().to_vec();
        let expected = now
            .iter()
            .position(|r| *r == row)
            .expect("the row is still in the list");
        // The instrument: if it did not move, a clamp and the mark agree and nothing below
        // distinguishes them.
        assert_ne!(
            expected, was_at,
            "the row did not move, so this proves nothing"
        );
        assert_eq!(
            sorted_cursor(&ui),
            expected,
            "the cursor left the row it was on"
        );
    }

    /// **A refold keeps the cursor where the person left it.**
    ///
    /// The bug, from using it: in the tree, the cursor jumped to the top of the list by
    /// itself. `rebuild_library` reset it, which was invisible while only a `:view` change
    /// caused one — and every librarian change causes one now, including the play this
    /// program counts halfway through a track.
    ///
    /// `folds` had been keyed on the ident path from the start, "so expansion survives a
    /// re-sort or a rescan". The cursor is the same question and was answered differently.
    #[test]
    fn a_refold_leaves_the_cursor_where_it_was() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        expand_to_tracks(&mut ui, &store);

        // Somewhere that is not the top, and not the end either.
        press(&mut ui, &ctx, "j");
        press(&mut ui, &ctx, "j");
        let was = ui.tree.selected;
        assert!(was > 0, "the premise: the cursor is not at the top");
        let on = ui.tree.mark(&ui.library);
        assert!(on.is_some(), "and it is on a row");

        // What a rating, a play, or another client's edit now does.
        refresh_library(&mut ui, &ctx);

        assert_eq!(
            ui.tree.selected, was,
            "a refold moved the cursor, so the list jumps under the person reading it"
        );
        assert_eq!(
            ui.tree.mark(&ui.library),
            on,
            "and it is on the same row, which is the claim that survives a re-sort"
        );
    }

    /// **The one row that is not a slower `gt`** — #277.
    ///
    /// The numbered strip already names the views, so a picker over them is
    /// mostly a longer way to press `gt`. `library, flat` is the exception and
    /// the justification: views 1 and 2 are one library drawn two ways, the strip
    /// has a single tab for both, and no number key reaches the flat one — it is
    /// `:view 2` if you know, and a row here if you do not.
    #[test]
    fn the_view_picker_reaches_the_flat_drawing() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);

        // The instrument: the strip shows one tab for views 1 and 2, so the row
        // below is naming something the strip cannot.
        let strip = render(&ui, &ctx, 110, 6);
        assert!(strip.contains("1:library"), "no strip:\n{strip}");
        assert!(
            !strip.contains("2:"),
            "the strip already names view 2; this picker adds nothing:\n{strip}"
        );

        press(&mut ui, &ctx, "<leader> f v");
        let picker = ui.picker.as_ref().expect("no picker");
        assert_eq!(picker.source, crate::ui::picker::Source::Views);
        let names: Vec<&str> = picker.shown.iter().map(|c| c.label.as_str()).collect();
        assert!(names.contains(&"library, flat"), "{names:?}");
        // `6` is absent on purpose: a row that opens another picker is a
        // corridor rather than a choice.
        assert!(!names.iter().any(|n| n.contains("filter")), "{names:?}");

        // Choosing it goes through `Command::View`, so it sets the grouping the
        // way `:view 2` does rather than only changing the view.
        assert!(!ui.levels().is_flat(), "already flat; nothing to change");
        let at = picker
            .shown
            .iter()
            .position(|c| c.label == "library, flat")
            .expect("the row is shown");
        for _ in 0..at {
            press(&mut ui, &ctx, "down");
        }
        press(&mut ui, &ctx, "enter");
        assert_eq!(ui.view(), View::Tree, "did not reach the library");
        assert!(
            ui.levels().is_flat(),
            "the picker changed the view without the drawing — it is not going \
             through `Command::View`"
        );
    }

    /// **`<leader>` and a number go to that view** — #420, and the digit still counts.
    #[test]
    fn the_leader_and_a_number_go_to_that_view() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        ui.set_view(View::Tree);
        assert!(
            !ui.levels().is_flat(),
            "already flat; `2` would prove nothing"
        );

        press(&mut ui, &ctx, "<leader> 3");
        assert_eq!(ui.view(), View::Playlist);
        press(&mut ui, &ctx, "<leader> 8");
        assert_eq!(ui.view(), View::Info);
        // Through `Command::View`, so `2` is the flat drawing and not only view 1.
        press(&mut ui, &ctx, "<leader> 2");
        assert_eq!(ui.view(), View::Tree);
        assert!(
            ui.levels().is_flat(),
            "`<leader>2` reached the library but not flat"
        );

        // **And a bare digit is still a count**, which is what the leader was for.
        let from = ui.sorted;
        assert!(
            ui.library.sorted().len() > from + 2,
            "too few rows to move two"
        );
        press(&mut ui, &ctx, "2 j");
        assert_eq!(ui.view(), View::Tree, "a bare digit changed the view");
        assert!(ui.levels().is_flat(), "a bare digit changed the drawing");
        assert_eq!(ui.sorted, from + 2, "`2j` did not move two rows");
    }

    /// **The view picker shows each view's key, read from the table** — #420.
    ///
    /// vimtracker's view picker documents its keys and cannot drift from them, because it
    /// looks each one up. Unbinding one is how this shows it looks rather than knows.
    #[test]
    fn the_view_picker_shows_each_views_key_from_the_table() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        let detail_of = |ui: &mut Ui, label: &str| {
            press(ui, &ctx, "<leader> <leader>");
            let picker = ui
                .picker
                .as_ref()
                .expect("`<leader><leader>` opened no picker");
            assert_eq!(picker.source, crate::ui::picker::Source::Views);
            let detail = picker
                .shown
                .iter()
                .find(|c| c.label == label)
                .map(|c| c.detail.clone())
                .unwrap_or_else(|| panic!("no {label:?} row"));
            press(ui, &ctx, "escape");
            detail
        };

        assert_eq!(detail_of(&mut ui, "playlist"), "space 3");
        assert_eq!(
            detail_of(&mut ui, "library, flat"),
            "space 2 · one row a track"
        );

        type_line(&mut ui, &ctx, ":unbind common \"space 3\"");
        assert_eq!(
            detail_of(&mut ui, "playlist"),
            "view 3",
            "the row still names a key that no longer goes there"
        );
    }

    /// **A short list opens on the list, on where you are** — #421.
    ///
    /// `j`/`k` move, a number and `enter` pick by position, any other letter starts a
    /// search with itself, and `escape` goes back out of the search before it closes.
    #[test]
    fn the_view_picker_opens_on_the_list_and_on_where_you_are() {
        use crate::ui::picker::Focus;
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        ui.set_view(View::Playlist);

        press(&mut ui, &ctx, "<leader> <leader>");
        let p = ui.picker.as_ref().expect("no picker");
        assert_eq!(p.focus, Focus::List);
        let under = p.under_cursor().expect("a row").label.clone();
        assert_eq!(
            under, "playlist",
            "it opened on {under:?}, not where you are"
        );
        assert!(p.shown.iter().filter(|c| c.current).count() == 1);

        // `j` moves rather than typing.
        press(&mut ui, &ctx, "j");
        let p = ui.picker.as_ref().unwrap();
        assert!(p.input.is_empty(), "`j` was typed: {:?}", p.input);
        assert_ne!(p.under_cursor().unwrap().label, "playlist");

        // A letter that is not a key starts a search with itself; escape undoes it.
        press(&mut ui, &ctx, "i");
        let p = ui.picker.as_ref().unwrap();
        assert_eq!((p.focus, p.input.as_str()), (Focus::Search, "i"));
        press(&mut ui, &ctx, "escape");
        let p = ui
            .picker
            .as_ref()
            .expect("escape out of the search closed the picker");
        assert_eq!((p.focus, p.input.as_str()), (Focus::List, ""));

        // **A view's number picks it**, as `<leader>7` does: `7` is the guide though it is
        // the fourth row, and a number no view has picks nothing.
        press(&mut ui, &ctx, "9 enter");
        assert!(ui.picker.is_some(), "`9` chose something");
        press(&mut ui, &ctx, "7 enter");
        assert!(ui.picker.is_none());
        assert_eq!(ui.view(), View::Guide);

        press(&mut ui, &ctx, "<leader> <leader>");
        press(&mut ui, &ctx, "escape");
        assert!(ui.picker.is_none(), "escape on the list did not close it");
    }

    /// **What the picker draws: the number, the current mark, and the letters matched** —
    /// #421. The hits are a colour, so they are read off the buffer's styles.
    #[test]
    fn the_picker_draws_numbers_the_current_mark_and_the_matched_letters() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        ui.set_view(View::Playlist);
        press(&mut ui, &ctx, "<leader> <leader>");

        let out = render(&ui, &ctx, 110, 30);
        let row = out
            .lines()
            .find(|l| l.contains("playlist") && l.contains('•'))
            .unwrap_or_else(|| panic!("no marked playlist row:\n{out}"));
        assert!(row.contains("  3 • playlist"), "{row}");
        assert!(
            out.contains("  7   guide"),
            "the guide is numbered by position:\n{out}"
        );
        assert!(
            !out.lines().any(|l| l.contains("• library")),
            "a second row is marked:\n{out}"
        );

        // Search for `guid`: those four letters of `guide` are drawn as a match, and the
        // `e` after them is not.
        press(&mut ui, &ctx, "/ g u i d");
        let mut terminal = Terminal::new(TestBackend::new(110, 30)).unwrap();
        terminal.draw(|f| draw(f, &ui, &ctx)).unwrap();
        let buf = terminal.backend().buffer().clone();
        let hit = ui.theme.get(theme::Role::SearchMatch).fg.expect("a colour");
        let (x, y) = (0..buf.area.height)
            .find_map(|y| {
                let line: String = (0..buf.area.width).map(|x| buf[(x, y)].symbol()).collect();
                // The picker's row, not the tab strip's `7:guide`.
                line.contains("space 7")
                    .then(|| line.find("guide"))
                    .flatten()
                    .map(|at| (line[..at].chars().count() as u16, y))
            })
            .expect("no guide row");
        let fg = |dx: u16| buf[(x + dx, y)].fg;
        assert_eq!(
            [fg(0), fg(1), fg(2), fg(3)],
            [hit; 4],
            "the match was not drawn"
        );
        assert_ne!(fg(4), hit, "the `e` was drawn as matched");
    }

    /// **`:set` with a key and no value picks one, opened on the value it has** — #422.
    #[test]
    fn set_with_no_value_picks_from_the_settings_values() {
        use crate::cmd::ReplayGainMode;
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        assert_eq!(
            ui.replaygain,
            ReplayGainMode::Auto,
            "the fixture moved the default"
        );

        type_line(&mut ui, &ctx, ":set replaygain");
        let p = ui
            .picker
            .as_ref()
            .expect("`:set replaygain` opened no picker");
        let labels: Vec<&str> = p.shown.iter().map(|c| c.label.as_str()).collect();
        assert_eq!(labels, ["off", "track", "album", "auto"]);
        assert_eq!(
            p.under_cursor().map(|c| (c.label.as_str(), c.current)),
            Some(("auto", true)),
            "it did not open on the value it has"
        );
        assert!(p.title().starts_with("replaygain · "), "{}", p.title());

        // Up one is `album`; choosing it is `:set replaygain=album`.
        press(&mut ui, &ctx, "k enter");
        assert!(ui.picker.is_none());
        assert_eq!(ui.replaygain, ReplayGainMode::Album);

        // And a switch offers on and off, marking the one it is.
        type_line(&mut ui, &ctx, ":set album_headers");
        let p = ui.picker.as_ref().expect("no picker for a switch");
        let marked: Vec<&str> = p
            .shown
            .iter()
            .filter(|c| c.current)
            .map(|c| c.label.as_str())
            .collect();
        assert_eq!(marked, [if ui.album_headers { "on" } else { "off" }]);
    }

    /// **A number has nothing to pick from, so the line opens on it** — what vim's
    /// `:set scrolloff=` completes to, ready to edit.
    #[test]
    fn set_with_no_value_on_a_number_opens_the_line_on_it() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        ui.which_key_delay = Duration::from_millis(450);

        type_line(&mut ui, &ctx, ":set which_key_delay");
        assert!(ui.picker.is_none(), "a number opened a picker");
        let prompt = ui.prompt.as_ref().expect("the line did not open");
        assert_eq!(prompt.buffer, "set which_key_delay=450");
    }

    /// **The engine's knobs are read from what it said** — #422 over #419. A picker on
    /// routing marks the mixer's routing, and each mixer knob reads in its own unit: speed
    /// and faders in percent, a band in dB, a killed band as far down as the knob goes.
    #[test]
    fn the_mixers_knobs_read_from_the_mixing_the_engine_said() {
        use crate::audio::mixing::{Deck, Eq, Mixing};
        use crate::cmd::param::{DeckKnob, Knob, Reading};
        let store = fixture();
        let deck = Deck {
            playing: false,
            at: None,
            length: None,
            rate: 1.0,
            fader: 1.0,
            pfl: false,
            grid: None,
            sync: false,
            keylock: false,
            armed: false,
            recording: None,
            marks: Default::default(),
            trim: 0.0,
            eq: crate::audio::mixing::Eq::flat(),
            filter: 0.0,
        };
        let noted = Noted::default();
        *noted.3.lock().unwrap() = Some(Mixing {
            mode: crate::audio::Mode::Listen,
            speed: 1.04,
            tempo: None,
            eq: Eq {
                low: 1.0,
                mid: 0.0,
                high: 0.5,
            },
            filter: -0.25,
            pfl: true,
            cue_mix: 0.8,
            routing: crate::audio::Routing::Split,
            outputs: 2,
            recording: false,
            decks: [
                deck,
                Deck {
                    fader: 0.3,
                    rate: 0.98,
                    ..deck
                },
            ],
        });
        let ctx = Context {
            library: lib_of(&store),
            player: Some(&noted),
            gapless: None,
        };
        let ui = ui_of(&store, true);
        let now = |k| reading::now(&ui, &ctx, k);

        assert_eq!(
            now(Knob::Setting(SettingKey::Routing)),
            Some(Reading::Choice("split"))
        );
        assert_eq!(
            now(Knob::Setting(SettingKey::CueMix)),
            Some(Reading::Number(80.0))
        );
        assert_eq!(now(Knob::Speed), Some(Reading::Number(4.0)));
        assert_eq!(now(Knob::Tempo), Some(Reading::Off));
        assert_eq!(
            now(Knob::Eq(crate::audio::Band::Low)),
            Some(Reading::Number(0.0))
        );
        // **A band reads as where its knob is** (#458): killed is fully left, and half the
        // gain — −6.02 dB — is −√(6.02/26) of the way, −48.1, worked out by hand.
        assert_eq!(
            now(Knob::Eq(crate::audio::Band::Mid)),
            Some(Reading::Number(-100.0))
        );
        assert_eq!(
            now(Knob::Eq(crate::audio::Band::High)),
            Some(Reading::Number(-48.1))
        );
        assert_eq!(now(Knob::Filter), Some(Reading::Number(-25.0)));
        assert_eq!(now(Knob::Pfl), Some(Reading::Switch(true)));
        assert_eq!(
            now(Knob::Deck(crate::audio::deck::DeckId::A, DeckKnob::Fader)),
            Some(Reading::Number(100.0))
        );
        assert_eq!(
            now(Knob::Deck(crate::audio::deck::DeckId::B, DeckKnob::Fader)),
            Some(Reading::Number(30.0))
        );
        assert_eq!(
            now(Knob::Deck(crate::audio::deck::DeckId::B, DeckKnob::Speed)),
            Some(Reading::Number(-2.0))
        );

        let mut ui = ui;
        type_line(&mut ui, &ctx, ":set routing");
        let p = ui.picker.as_ref().expect("no picker");
        assert_eq!(p.under_cursor().map(|c| c.label.as_str()), Some("split"));
    }

    /// Put view 5's cursor on `key`, by pressing `j` — so the cursor really moves there.
    fn onto_setting(ui: &mut Ui, ctx: &Context<'_>, key: SettingKey) {
        press(ui, ctx, "<leader> 5 g g");
        let at = settings::KNOBS
            .iter()
            .position(|(k, _)| *k == key)
            .expect("not listed");
        for _ in 0..at {
            press(ui, ctx, "j");
        }
        assert_eq!(
            settings::knob_at(ui.settings_sel),
            Some(crate::cmd::param::Knob::Setting(key))
        );
    }

    /// **Every setting is listed, with what it is set to** — #423.
    #[test]
    fn the_settings_view_lists_every_setting_with_its_value() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        press(&mut ui, &ctx, "<leader> 5");
        assert_eq!(ui.view(), View::Settings);

        // **Every key, by the enum rather than by the list**, so a setting added to
        // `SettingKey` and not to the view fails here.
        assert_eq!(settings::KNOBS.len(), SettingKey::ALL.len());
        let out = render(&ui, &ctx, 120, 30);
        for key in SettingKey::ALL {
            assert!(
                out.contains(key.name()),
                "{} is not listed:\n{out}",
                key.name()
            );
        }
        assert!(out.contains("5:settings"), "no tab:\n{out}");
        let row = |name: &str| {
            out.lines()
                .find(|l| l.contains(&format!(" {name} ")))
                .unwrap_or_else(|| panic!("no {name} row"))
                .to_string()
        };
        ui.which_key_delay = Duration::from_millis(450);
        let out = render(&ui, &ctx, 120, 30);
        assert!(
            out.lines()
                .any(|l| l.contains(" which_key_delay ") && l.contains("450ms")),
            "{out}"
        );
        assert!(row("replaygain").contains("auto"), "{}", row("replaygain"));
    }

    /// **The keys edit the field under the cursor**, each as the `:set` it is — #423.
    #[test]
    fn the_settings_keys_edit_the_field_under_the_cursor() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        let delay = |ui: &Ui| ui.which_key_delay.as_millis();

        onto_setting(&mut ui, &ctx, SettingKey::WhichKeyDelay);
        assert_eq!(delay(&ui), 300, "the fixture moved the default");
        press(&mut ui, &ctx, "=");
        assert_eq!(delay(&ui), 350, "`=` is a nudge of 50");
        press(&mut ui, &ctx, "3 -");
        assert_eq!(delay(&ui), 200, "a count multiplies the nudge");
        press(&mut ui, &ctx, "+");
        assert_eq!(delay(&ui), 450, "`+` is a jump of 250");
        press(&mut ui, &ctx, "x");
        assert_eq!(delay(&ui), 300, "`x` is the default");

        // A switch flips, and the cursor's row is the one that moves.
        onto_setting(&mut ui, &ctx, SettingKey::AlbumHeaders);
        let was = ui.album_headers;
        press(&mut ui, &ctx, "=");
        assert_eq!(ui.album_headers, !was);
        assert_eq!(delay(&ui), 300, "it stepped the wrong field");

        // `K` picks from a list; `enter` types.
        onto_setting(&mut ui, &ctx, SettingKey::ReplayGain);
        press(&mut ui, &ctx, "K");
        assert_eq!(
            ui.picker.as_ref().map(|p| p.source),
            Some(crate::ui::picker::Source::Values(
                crate::cmd::param::Knob::Setting(SettingKey::ReplayGain)
            ))
        );
        // `enter` on a list has nothing to type, so it picks too (#466).
        press(&mut ui, &ctx, "escape enter");
        assert!(ui.picker.is_some(), "enter on a list did not pick");
        assert!(ui.prompt.is_none(), "enter on a list opened the line");
        press(&mut ui, &ctx, "escape");

        // **`i` types a number in place** (#466): digits into the field, shown there with a
        // cursor, `enter` sets it as `:set` would, and `escape` leaves it as it was.
        onto_setting(&mut ui, &ctx, SettingKey::WhichKeyDelay);
        press(&mut ui, &ctx, "i 4");
        let out = render(&ui, &ctx, 120, 30);
        assert!(
            out.contains("4_"),
            "what is typed is not in the field:\n{out}"
        );
        assert!(ui.prompt.is_none(), "`i` opened the line");
        press(&mut ui, &ctx, "x 5 0 enter");
        assert_eq!(
            delay(&ui),
            450,
            "`i 4 5 0 enter` is 450 — and `x` is not a binding here"
        );
        press(&mut ui, &ctx, "i 7 escape");
        assert_eq!(delay(&ui), 450, "escape kept what was typed");
        press(&mut ui, &ctx, "i 1 2 backspace 5 enter");
        assert_eq!(delay(&ui), 15, "backspace did not take the 2 back");

        // What this view cannot read has nothing to step from, and says so.
        onto_setting(&mut ui, &ctx, SettingKey::ResampleQuality);
        press(&mut ui, &ctx, "=");
        assert!(ui.status.contains("nothing to step from"), "{}", ui.status);

        // **And only here**: `=` elsewhere is not a field edit.
        press(&mut ui, &ctx, "<leader> 1");
        let headers = ui.album_headers;
        type_line(&mut ui, &ctx, ":step +");
        assert_eq!(ui.album_headers, headers);
        assert!(ui.status.contains("no field here"), "{}", ui.status);
    }

    /// **A value left at its default is dim; a changed one is not** — vimtracker's rule,
    /// read off the buffer's styles because a dim value draws the same characters.
    #[test]
    fn a_changed_setting_stands_out_from_its_default() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        press(&mut ui, &ctx, "<leader> 5");
        let value_fg = |ui: &Ui| {
            let mut terminal = Terminal::new(TestBackend::new(120, 30)).unwrap();
            terminal.draw(|f| draw(f, ui, &ctx)).unwrap();
            let buf = terminal.backend().buffer().clone();
            (0..buf.area.height)
                .find_map(|y| {
                    let line: String = (0..buf.area.width).map(|x| buf[(x, y)].symbol()).collect();
                    let at = line.find(" relative_numbers ")?;
                    // The value starts after the name column and its gap.
                    let name = line[at..].trim_start();
                    let skip =
                        line[..at].chars().count() + 1 + name.find("off").or(name.find("on"))?;
                    Some(buf[(skip as u16, y)].fg)
                })
                .expect("no relative_numbers row")
        };
        let dim = ui.theme.get(theme::Role::StatusDim).fg;
        let text = ui.theme.get(theme::Role::StatusText).fg;
        assert_ne!(
            dim, text,
            "the theme draws dim and plain alike; nothing to tell apart"
        );
        assert!(!ui.relative_numbers, "the fixture changed the default");
        assert_eq!(value_fg(&ui), dim.unwrap_or_default());
        ui.relative_numbers = true;
        assert_eq!(value_fg(&ui), text.unwrap_or_default());
    }

    /// A mixing for the mixer's tests: deck a playing half a minute into five, deck b empty
    /// with its fader at 30%, the player 4% fast with its mid killed, and recording.
    fn a_mixing() -> crate::audio::mixing::Mixing {
        use crate::audio::mixing::{Deck, Eq, Mixing};
        let idle = Deck {
            playing: false,
            at: None,
            length: None,
            rate: 1.0,
            fader: 1.0,
            pfl: false,
            grid: None,
            sync: false,
            keylock: false,
            armed: false,
            recording: None,
            marks: Default::default(),
            trim: 0.0,
            eq: crate::audio::mixing::Eq::flat(),
            filter: 0.0,
        };
        Mixing {
            // **Mixing**, since most of what these tests draw is a deck (#453).
            mode: crate::audio::Mode::Dj,
            speed: 1.04,
            tempo: None,
            eq: Eq {
                low: 1.0,
                mid: 0.0,
                high: 1.0,
            },
            filter: 0.0,
            pfl: false,
            cue_mix: 0.5,
            routing: crate::audio::Routing::Combined,
            outputs: 2,
            recording: true,
            decks: [
                Deck {
                    playing: true,
                    at: Some(30.0),
                    length: Some(300.0),
                    ..idle
                },
                Deck { fader: 0.3, ..idle },
            ],
        }
    }

    /// **The mixer draws each strip from what the engine said** — #424.
    #[test]
    fn the_mixer_draws_each_strip_from_what_the_engine_said() {
        let store = fixture();
        let noted = Noted::default();
        *noted.3.lock().unwrap() = Some(a_mixing());
        let ctx = Context {
            library: lib_of(&store),
            player: Some(&noted),
            gapless: None,
        };
        let mut ui = ui_of(&store, true);
        press(&mut ui, &ctx, "<leader> 4");
        assert_eq!(ui.view(), View::Mixer);
        let line = |out: &str, label: &str, value: &str| {
            out.lines().any(|l| {
                let words: Vec<&str> = l.split_whitespace().collect();
                words.windows(2).any(|w| w[0] == label && w[1] == value)
            })
        };

        // **Listening: the player, and no deck** (#453); the recorder in the status line.
        noted.3.lock().unwrap().as_mut().unwrap().mode = crate::audio::Mode::Listen;
        follow_the_meters(&mut ui, &ctx);
        let out = render(&ui, &ctx, 130, 30);
        for want in ["4:mixer", "player", "[● rec]"] {
            assert!(out.contains(want), "{want:?} missing:\n{out}");
        }
        assert!(!out.contains("deck a") && !out.contains(" DJ "), "{out}");
        // **The outputs are the settings' now** (#465): no strip for them in the mixer.
        assert!(
            !out.contains("routing") && !out.contains("outputs"),
            "{out}"
        );
        assert!(line(&out, "speed", "4%"), "the player's speed:\n{out}");
        assert!(line(&out, "mid", "kill"), "a killed mid:\n{out}");

        // **Mixing: the two decks, and no player**, the badge saying so.
        noted.3.lock().unwrap().as_mut().unwrap().mode = crate::audio::Mode::Dj;
        follow_the_meters(&mut ui, &ctx);
        let out = render(&ui, &ctx, 130, 30);
        for want in ["deck a", "deck b", "▶ 0:30 / 5:00", "· empty", " DJ "] {
            assert!(out.contains(want), "{want:?} missing:\n{out}");
        }
        assert!(
            !out.contains("player"),
            "the player strip while mixing:\n{out}"
        );
        // **Deck a's clock is on deck a's strip, and only there** — by column, because a
        // strip drawing the wrong deck draws the same text. (The status line has it too.)
        let column = |needle: &str| {
            out.lines()
                .find_map(|l| l.find(needle).map(|at| l[..at].chars().count()))
                .unwrap_or_else(|| panic!("no {needle:?}"))
        };
        let clock = column("▶ 0:30 / 5:00");
        assert!(
            column("deck a") < clock && clock < column("deck b"),
            "deck a's clock is not under deck a:\n{out}"
        );
        assert!(line(&out, "fader", "30%"), "deck b's fader:\n{out}");

        // **And with nothing said**, it says so rather than drawing zeros.
        let silent = Noted::default();
        let ctx = Context {
            library: lib_of(&store),
            player: Some(&silent),
            gapless: None,
        };
        let out = render(&ui, &ctx, 130, 30);
        assert!(out.contains("nothing has said what the mixer is"), "{out}");
    }

    /// **A deck's line names its track and its key** — #464, the key in its spelling and on
    /// the Camelot wheel, from any of the library's notations: open key's `1m` is `Am`.
    #[test]
    fn a_decks_line_names_its_track_and_key() {
        assert_eq!(
            named("Morse Code", Some("Roni Size"), Some("Am")),
            "Morse Code — Roni Size · Am 8A"
        );
        assert_eq!(named("X", None, Some("1m")), named("X", None, Some("Am")));
        assert_eq!(
            named("X", None, Some("not a key")),
            "X",
            "a key not parsed is left out"
        );
    }

    /// **The deck's strip names what is on it, above its clock** — #464: a recording from
    /// this library on deck a is named on deck a's strip, by column, and not on deck b's.
    #[test]
    fn a_decks_strip_names_what_is_on_it() {
        let store = fixture();
        let noted = Noted::default();
        let ctx = Context {
            library: lib_of(&store),
            player: Some(&noted),
            gapless: None,
        };
        let rows: &dyn crate::model::rows::Listing = ctx.library;
        let first = rows.rows()[0];
        let title = rows.listed(first).unwrap().listed().title.to_string();
        let recording = recording_of(&ctx, first).expect("a recording");
        let mut mixing = a_mixing();
        mixing.decks[0].recording = Some(recording);
        *noted.3.lock().unwrap() = Some(mixing);
        let mut ui = ui_of(&store, true);
        press(&mut ui, &ctx, "<leader> 4");
        follow_the_meters(&mut ui, &ctx);
        let out = render(&ui, &ctx, 130, 34);
        let lines: Vec<&str> = out.lines().collect();
        let column = |needle: &str| {
            lines
                .iter()
                .find_map(|l| l.find(needle).map(|at| l[..at].chars().count()))
                .unwrap_or_else(|| panic!("no {needle:?}:\n{out}"))
        };
        let row = |needle: &str| lines.iter().position(|l| l.contains(needle)).unwrap();
        let named = column(&title);
        assert!(
            named < column("deck b"),
            "deck a's track named under deck b:\n{out}"
        );
        assert!(
            row(&title) < row("▶ 0:30 / 5:00"),
            "not above the clock:\n{out}"
        );
        assert_eq!(out.matches(&title).count(), 1, "named twice:\n{out}");
    }

    /// **The picker's list moves as every list does** — #493. A hundred rows, opened on the
    /// list: `^n`/`^p`, `j`/`k` with a count, `gg`, `G` and `10G`, `^d`/`^u` recentred, `^f`/`^b`
    /// a page less two, and `zt`/`zz`/`zb` putting the cursor's row where they say. Each answer
    /// is worked out from the picker's height as drawn, read once and checked to be a real page,
    /// and the first visible row is read off the screen — the row at the top of the list — not
    /// asked of the scroll that put it there.
    #[test]
    fn the_pickers_list_moves_as_every_list_does() {
        use crate::ui::picker::{Candidate, Focus, Picker};
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        let rows: Vec<Candidate> = (0..100)
            .map(|i| Candidate::runs(format!("row r{i:03}"), Command::Top))
            .collect();
        let mut picker = Picker::among("rows", rows);
        picker.focus = Focus::List;
        picker.opened_on = Focus::List;
        ui.picker = Some(picker);
        refresh_picker(&mut ui, &ctx);
        let screen = |ui: &Ui| render(ui, &ctx, 140, 50);
        let at = |ui: &Ui| ui.picker.as_ref().expect("open").selected;
        // The first row drawn, read off the screen.
        let top = |ui: &Ui| {
            let out = screen(ui);
            let first = out
                .lines()
                .find_map(|l| l.find(" r0").map(|i| l[i + 2..i + 5].to_string()))
                .unwrap_or_else(|| panic!("no rows drawn:\n{out}"));
            first.parse::<usize>().expect("a row number")
        };
        assert_eq!(top(&ui), 0);
        let room = ui.picker.as_ref().unwrap().scroll.height.get();
        assert!(room >= 10, "a page of {room} is no page");

        press(&mut ui, &ctx, "^n ^n");
        assert_eq!(at(&ui), 2);
        press(&mut ui, &ctx, "^p");
        assert_eq!(at(&ui), 1);
        press(&mut ui, &ctx, "j 3 j k");
        assert_eq!(at(&ui), 4);
        press(&mut ui, &ctx, "G");
        assert_eq!(at(&ui), 99);
        assert_eq!(
            top(&ui),
            100 - room,
            "G scrolled the least that shows the last row"
        );
        press(&mut ui, &ctx, "g g");
        assert_eq!(at(&ui), 0);
        press(&mut ui, &ctx, "1 0 G");
        assert_eq!(at(&ui), 9);

        press(&mut ui, &ctx, "^d");
        let half = room / 2;
        assert_eq!(at(&ui), 9 + half, "^d moved half a page");
        assert_eq!(top(&ui), 9 + half - half, "and recentred");
        press(&mut ui, &ctx, "^u");
        assert_eq!(at(&ui), 9);

        press(&mut ui, &ctx, "^f");
        assert_eq!(at(&ui), 9 + room - 2, "a page, less two rows of overlap");
        press(&mut ui, &ctx, "^b");
        assert_eq!(at(&ui), 9);

        press(&mut ui, &ctx, "4 0 G z t");
        assert_eq!(top(&ui), 39, "zt");
        press(&mut ui, &ctx, "z b");
        assert_eq!(top(&ui), 39 + 1 - room, "zb");
        press(&mut ui, &ctx, "z z");
        assert_eq!(top(&ui), 39 - room / 2, "zz");
        assert_eq!(at(&ui), 39, "placing moved the cursor");

        // **Anything that is not a motion is typing**, a chord that came to nothing included.
        press(&mut ui, &ctx, "g r");
        let p = ui.picker.as_ref().unwrap();
        assert_eq!((p.focus, p.input.as_str()), (Focus::Search, "gr"));
        // **And in the search, the control keys still move.**
        press(&mut ui, &ctx, "backspace backspace ^d");
        let p = ui.picker.as_ref().unwrap();
        assert_eq!((p.focus, p.input.as_str()), (Focus::Search, ""));
        assert_eq!(at(&ui), half, "^d in the search");
        press(&mut ui, &ctx, "^n");
        assert_eq!(at(&ui), half + 1, "^n in the search");
    }

    /// **`<leader>fm` lists what mixes with the playing deck, and `enter` loads it onto the other
    /// one** — #488. Deck a plays A minor at 124 with deck b free. The answer is written out by
    /// hand — the same key nearest in tempo first, then the relative major, then a fifth — and
    /// the four tracks that must not be there each fail for one reason: too far in tempo, a key
    /// off the wheel's neighbours, no key at all, and the playing track itself. The load is
    /// checked against the row's own locator, read from the listing.
    #[test]
    fn the_mixes_picker_finds_what_mixes_and_loads_it_onto_the_free_deck() {
        use crate::model::key::Key;
        use crate::model::spine::Bpm;
        let mut store = Scan::new();
        let tracks = [
            ("Playing", Some("Am"), Some("124")),
            ("Same Key Near", Some("Am"), Some("125")),
            ("Same Key", Some("Am"), Some("122")),
            ("Relative", Some("C"), Some("124")),
            ("Fifth", Some("Em"), Some("126")),
            // A semitone under, 6% slow: taken up to 124 on a deck without key lock it sounds
            // in A minor, and on one with it stays in G♯ minor, which does not mix.
            ("Semitone Down", Some("G#m"), Some("117")),
            ("Far Tempo", Some("Am"), Some("100")),
            ("Wrong Key", Some("F#m"), Some("124")),
            ("No Key", None, Some("124")),
        ];
        for (n, (title, key, bpm)) in tracks.iter().enumerate() {
            store.upsert(identified(Track {
                path: PathBuf::from(format!("/m/mix/{n}.flac")),
                artist: Some("Someone".into()),
                album: Some("Mixes".into()),
                title: Some((*title).into()),
                tracknumber: Some(n as u32 + 1),
                duration: Duration::from_secs(300),
                key: key.and_then(Key::parse),
                bpm: bpm.and_then(Bpm::parse),
                ..Default::default()
            }));
        }
        let noted = Noted::default();
        let ctx = Context {
            library: lib_of(&store),
            player: Some(&noted),
            gapless: None,
        };
        let rows: &dyn Listing = ctx.library;
        let titled = |title: &str| {
            rows.rows()
                .into_iter()
                .find(|id| rows.listed(*id).is_some_and(|s| s.listed().title == title))
                .unwrap_or_else(|| panic!("no {title}"))
        };
        let mut mixing = a_mixing();
        mixing.decks[0].recording = recording_of(&ctx, titled("Playing"));
        mixing.decks[0].rate = 1.0;
        *noted.3.lock().unwrap() = Some(mixing.clone());
        let mut ui = ui_of(&store, true);

        press(&mut ui, &ctx, "<leader> f m");
        let picker = ui.picker.as_ref().expect("the picker opened");
        let shown: Vec<String> = picker
            .shown
            .iter()
            .map(|c| {
                tracks
                    .iter()
                    .map(|t| t.0)
                    .filter(|t| c.label.contains(t))
                    .max_by_key(|t| t.len())
                    .expect("a row is one of the tracks")
                    .to_string()
            })
            .collect();
        assert_eq!(
            shown,
            [
                "Same Key Near",
                "Same Key",
                "Semitone Down",
                "Relative",
                "Fifth"
            ],
            "not what mixes, or not best first"
        );
        assert!(ui.status.contains("deck b"), "{}", ui.status);

        press(&mut ui, &ctx, "enter");
        let locator = rows
            .playable(titled("Same Key Near"))
            .expect("held")
            .locator;
        assert_eq!(
            noted.asked(),
            [format!("load deck b {locator} force=false")]
        );
        assert!(ui.picker.is_none());

        // **Key lock on the free deck keeps a track in its own key**, so the one a semitone
        // under no longer mixes — and the rest still do, so the list is not merely empty.
        mixing.decks[1].keylock = true;
        *noted.3.lock().unwrap() = Some(mixing.clone());
        press(&mut ui, &ctx, "<leader> f m");
        let labels: Vec<String> = ui
            .picker
            .as_ref()
            .expect("opened")
            .shown
            .iter()
            .map(|c| c.label.clone())
            .collect();
        assert_eq!(labels.len(), 4, "{labels:?}");
        assert!(
            !labels.iter().any(|l| l.contains("Semitone Down")),
            "{labels:?}"
        );
        press(&mut ui, &ctx, "escape");

        // **Both decks playing leaves nothing free**, which is said rather than opened empty.
        mixing.decks[1].playing = true;
        *noted.3.lock().unwrap() = Some(mixing);
        press(&mut ui, &ctx, "<leader> f m");
        assert!(ui.picker.is_none(), "opened with nowhere to load");
        assert!(ui.status.contains("both decks"), "{}", ui.status);
    }

    /// **The decks mirror, their meters meeting in the middle** — #465. Deck a's fader is just
    /// outside its meter at its right edge — five cells in from its border — and deck b's is
    /// the mirror, five in from its left border. Read off the bottom row inside the boxes,
    /// where both faders are filled (deck a's at unity, deck b's at 30%) and the meters,
    /// with nothing played, are empty.
    #[test]
    fn the_decks_mirror_with_their_faders_outside_their_meters() {
        let store = fixture();
        let noted = Noted::default();
        *noted.3.lock().unwrap() = Some(a_mixing());
        let ctx = Context {
            library: lib_of(&store),
            player: Some(&noted),
            gapless: None,
        };
        let mut ui = ui_of(&store, true);
        press(&mut ui, &ctx, "<leader> 4");
        follow_the_meters(&mut ui, &ctx);
        let out = render(&ui, &ctx, 130, 30);
        let lines: Vec<Vec<char>> = out.lines().map(|l| l.chars().collect()).collect();
        // The last row inside the boxes: the one above their bottom borders.
        let bottom = lines.iter().rposition(|l| l.contains(&'╰')).unwrap() - 1;
        let row = &lines[bottom];
        let borders: Vec<usize> = (0..row.len()).filter(|i| row[*i] == '│').collect();
        assert!(borders.len() >= 4, "two boxes side by side:\n{out}");
        let (a_right, b_left) = (borders[1], borders[2]);
        assert_eq!(b_left, a_right + 1, "the boxes do not meet:\n{out}");
        let filled = |c: char| c != ' ';
        assert!(
            filled(row[a_right - 5]),
            "deck a's fader is not outside its meter:\n{out}"
        );
        assert!(
            filled(row[b_left + 5]),
            "deck b's fader is not mirrored:\n{out}"
        );
        // And the meters between them are the inner edge: empty, nothing having played.
        for at in [a_right - 3, a_right - 1, b_left + 1, b_left + 3] {
            assert_eq!(
                row[at], ' ',
                "a meter cell at {at} is not where the meter is:\n{out}"
            );
        }
    }

    /// **Each deck says its tempo heard and where it is in its bar** — #450. Deck a: a 128
    /// grid at +2%, synced, 31.0375 s in — beat 66.21 by hand, so the third of its bar, in
    /// bar 17 — heard at 130.56. Deck b: loaded with no grid and waiting for the beat. Each
    /// read off its own strip by column.
    #[test]
    fn each_deck_says_its_tempo_and_where_it_is_in_its_bar() {
        let store = fixture();
        let noted = Noted::default();
        let mut mixing = a_mixing();
        mixing.decks[0].rate = 1.02;
        mixing.decks[0].at = Some(31.0375);
        mixing.decks[0].sync = true;
        mixing.decks[0].grid = Some(crate::audio::deck::Grid {
            bpm_milli: 128_000,
            first_beat_us: 0,
            bar_phase: 0,
            analyser: 1,
        });
        mixing.decks[1].at = Some(0.0);
        mixing.decks[1].length = Some(200.0);
        mixing.decks[1].armed = true;
        *noted.3.lock().unwrap() = Some(mixing);
        let ctx = Context {
            library: lib_of(&store),
            player: Some(&noted),
            gapless: None,
        };
        let mut ui = ui_of(&store, true);
        press(&mut ui, &ctx, "<leader> 4");
        follow_the_meters(&mut ui, &ctx);
        let out = render(&ui, &ctx, 150, 30);
        let column = |needle: &str| {
            out.lines()
                .find_map(|l| l.find(needle).map(|at| l[..at].chars().count()))
                .unwrap_or_else(|| panic!("no {needle:?}:\n{out}"))
        };
        let (a, b) = (column("deck a"), column("deck b"));
        for (want, under) in [
            ("130.6 bpm  ○ ○ ● ○  bar 17  sync", a),
            ("◌ 0:00 / 3:20  waiting for the beat", b),
            ("no beat grid", b),
        ] {
            let at = column(want);
            assert!(
                at > under.saturating_sub(4) && at < under + 20,
                "{want:?} at column {at}, its strip at {under}:\n{out}"
            );
        }
        assert_eq!(
            out.matches(" bpm").count(),
            1,
            "deck b drew a tempo:\n{out}"
        );
    }

    /// **Each strip's meter on its own strip, and the program's down the right** — #426.
    ///
    /// Deck a playing at half scale and deck b silent; the program louder on the left. Driven
    /// to a steady state through the same `Meterboard::update` the loop calls, then read off
    /// the screen by column, because a bar on the wrong strip draws the same blocks.
    #[test]
    fn the_mixer_draws_each_meter_where_it_belongs() {
        use crate::audio::meter::{Level, Meters};
        let store = fixture();
        let noted = Noted::default();
        *noted.3.lock().unwrap() = Some(a_mixing());
        let ctx = Context {
            library: lib_of(&store),
            player: Some(&noted),
            gapless: None,
        };
        let mut ui = ui_of(&store, true);
        press(&mut ui, &ctx, "<leader> 4");
        follow_the_meters(&mut ui, &ctx);
        let read = Meters {
            decks: [
                Level {
                    peak: [0.5; 2],
                    rms: [0.5; 2],
                },
                Level::default(),
            ],
            program: Level {
                peak: [1.0, 0.25],
                rms: [0.7, 0.1],
            },
            ..Meters::default()
        };
        for _ in 0..40 {
            ui.meter_board.update(&read, Duration::from_millis(100));
        }
        let (w, h) = (130u16, 34u16);
        let out = render(&ui, &ctx, w, h);
        let lines: Vec<Vec<char>> = out.lines().map(|l| l.chars().collect()).collect();
        let at = |x: usize, y: usize| lines.get(y).and_then(|l| l.get(x)).copied().unwrap_or(' ');
        let column = |needle: &str| {
            out.lines()
                .find_map(|l| l.find(needle).map(|i| l[..i].chars().count()))
                .unwrap_or_else(|| panic!("no {needle:?}:\n{out}"))
        };
        let solid = |from: usize, to: usize| {
            (0..lines.len())
                .flat_map(|y| (from..to).map(move |x| (x, y)))
                .filter(|(x, y)| at(*x, *y) == '█')
                .count()
        };

        // The main column: the last thirteen, named, with its bars' letters under them.
        let main = usize::from(w) - usize::from(meter::MAIN_WIDTH);
        assert!(out.contains("L  R  C"), "no main column:\n{out}");
        let (left, right) = (solid(main + 5, main + 7), solid(main + 8, main + 10));
        assert!(
            left > right && right > 0,
            "program left {left}, right {right}:\n{out}"
        );

        // Deck a's strip has a bar and deck b's has none — counted in each strip's meter, the
        // cells just inside its right border, because a fader's bar is solid blocks too.
        let b = column("deck b");
        let width = usize::from(meter::STRIP_WIDTH);
        // Each box's right border is the cell before the next box's corner, two before its title.
        let (a_edge, b_edge) = (b - 3, main - 1);
        assert!(
            solid(a_edge - width, a_edge) > 0,
            "deck a has no bar:\n{out}"
        );
        assert_eq!(
            solid(b_edge - width, b_edge),
            0,
            "deck b drew a bar it does not have:\n{out}"
        );
    }

    /// **A deck's waveform, on its own strip, with the playhead under it** — #426. Deck a holds
    /// a track loud for its first half and is a tenth of the way in; deck b holds nothing.
    /// In text first, as every test terminal is; then as images, which are placeholders on
    /// screen and one transmission off it, and none the second frame.
    /// **Two decks in time tick together** — #468. Deck a: a 120 grid at its own speed, on beat
    /// 10 (5 s in). Deck b: a 125 grid slowed to 0.96 — 120 heard — on its own beat 10 (4.8 s
    /// in). In the room's time both tick every half second from the playhead, so every tick of
    /// one has a tick of the other within a column. The instrument is deck b half a beat on,
    /// whose ticks must then fall between deck a's — so "together" is not two empty rows.
    #[test]
    fn two_decks_in_time_tick_together() {
        let ticks = |b_at: f64| -> (Vec<usize>, Vec<usize>) {
            let store = fixture();
            let noted = Noted::default();
            let mut mixing = a_mixing();
            let grid = |bpm: u32| crate::audio::deck::Grid {
                bpm_milli: bpm * 1000,
                first_beat_us: 0,
                bar_phase: 0,
                analyser: 1,
            };
            mixing.decks[0].at = Some(5.0);
            mixing.decks[0].grid = Some(grid(120));
            mixing.decks[1].at = Some(b_at);
            mixing.decks[1].length = Some(200.0);
            mixing.decks[1].rate = 0.96;
            mixing.decks[1].grid = Some(grid(125));
            *noted.3.lock().unwrap() = Some(mixing);
            for d in 0..2 {
                noted.5.lock().unwrap()[d] = Some((0..20_000).map(|_| 128).collect());
            }
            let ctx = Context {
                library: lib_of(&store),
                player: Some(&noted),
                gapless: None,
            };
            let mut ui = ui_of(&store, false);
            press(&mut ui, &ctx, "<leader> 4");
            follow_the_meters(&mut ui, &ctx);
            let out = render(&ui, &ctx, 130, 40);
            // **The tick rows by where they are** — the third and fourth inside the view, deck
            // a's under its waveform and deck b's over its own — not by the `╋`, which a deck
            // on a beat draws as the beat (#477).
            let lines: Vec<&str> = out.lines().collect();
            let top = lines
                .iter()
                .position(|l| l.contains("in time"))
                .unwrap_or_else(|| panic!("no in-time view:\n{out}"));
            let rows: Vec<Vec<char>> = lines[top + 3..top + 5]
                .iter()
                .map(|l| l.chars().collect())
                .collect();
            assert!(
                rows.iter()
                    .all(|r| r.iter().any(|c| matches!(c, '╋' | '┃' | '│'))),
                "two tick rows:\n{out}"
            );
            let of = |row: &Vec<char>| -> Vec<usize> {
                (0..row.len())
                    .filter(|i| matches!(row[*i], '│' | '┃'))
                    .collect()
            };
            // Inside the view: drop its borders, the first and last of each row's ticks.
            let inside = |mut t: Vec<usize>| {
                t.retain(|c| *c > 0);
                t.pop();
                t.remove(0);
                t
            };
            (inside(of(&rows[0])), inside(of(&rows[1])))
        };
        let near = |c: usize, others: &[usize]| others.iter().any(|o| o.abs_diff(c) <= 1);
        let (a, b) = ticks(4.8);
        assert!(a.len() >= 6, "deck a ticks: {a:?}");
        assert!(
            a.iter().all(|c| near(*c, &b)),
            "in time, apart: {a:?} {b:?}"
        );
        let (a, b) = ticks(4.8 + 0.24);
        assert!(a.len() >= 6 && b.len() >= 6, "{a:?} {b:?}");
        assert!(
            a.iter().all(|c| !b.contains(c)),
            "half a beat apart, together: {a:?} {b:?}"
        );
    }

    /// **A hot cue is its letter on the ruler, where it is** — #467. Deck a is at 0:30 of 5:00
    /// with a mark `a` at 2:30: the playhead's `▲` a tenth of the way along the ruler and the
    /// `a` half way, so the `a` is four times as far past the `▲` as the `▲` is from the start.
    #[test]
    fn a_hot_cue_is_its_letter_on_the_ruler() {
        let store = fixture();
        let noted = Noted::default();
        let mut mixing = a_mixing();
        mixing.decks[0].marks[0] = Some(150.0);
        *noted.3.lock().unwrap() = Some(mixing);
        noted.5.lock().unwrap()[0] = Some((0..512).map(|_| 128).collect());
        let ctx = Context {
            library: lib_of(&store),
            player: Some(&noted),
            gapless: None,
        };
        let mut ui = ui_of(&store, false);
        press(&mut ui, &ctx, "<leader> 4");
        follow_the_meters(&mut ui, &ctx);
        let out = render(&ui, &ctx, 130, 34);
        let ruler: Vec<char> = out
            .lines()
            .find(|l| l.contains('▲'))
            .unwrap()
            .chars()
            .collect();
        let start = ruler.iter().position(|c| *c == '·').unwrap();
        let mark = ruler.iter().position(|c| *c == '▲').unwrap();
        let cue = ruler
            .iter()
            .position(|c| *c == 'a')
            .unwrap_or_else(|| panic!("no hot cue on the ruler:\n{out}"));
        // The ruler's length, counted along it, and the column half of it is.
        let columns = ruler[start..]
            .iter()
            .take_while(|c| **c == '·' || **c == '▲' || c.is_ascii_lowercase())
            .count();
        assert_eq!(
            mark - start,
            columns / 10,
            "the playhead is not a tenth of the way"
        );
        assert_eq!(cue - start, columns / 2, "the cue is not half way:\n{out}");
    }

    #[test]
    fn a_decks_waveform_is_on_its_strip_with_the_playhead_under_it() {
        let store = fixture();
        let noted = Noted::default();
        *noted.3.lock().unwrap() = Some(a_mixing());
        let half: crate::audio::deck::Overview =
            (0..512).map(|i| if i < 256 { 255 } else { 0 }).collect();
        noted.5.lock().unwrap()[0] = Some(half);
        let ctx = Context {
            library: lib_of(&store),
            player: Some(&noted),
            gapless: None,
        };
        let mut ui = ui_of(&store, true);
        press(&mut ui, &ctx, "<leader> 4");
        follow_the_meters(&mut ui, &ctx);

        let out = render(&ui, &ctx, 130, 34);
        assert_eq!(out.matches('▲').count(), 1, "one ruler, on deck a:\n{out}");
        // Positions in characters, not bytes: the borders are several bytes each.
        let column_of =
            |line: &str, needle: &str| line.find(needle).map(|at| line[..at].chars().count());
        let ruler: Vec<char> = out
            .lines()
            .find(|l| l.contains('▲'))
            .unwrap()
            .chars()
            .collect();
        let (a, b) = (
            out.lines().find_map(|l| column_of(l, "deck a")).unwrap(),
            out.lines().find_map(|l| column_of(l, "deck b")).unwrap(),
        );
        let mark = ruler.iter().position(|c| *c == '▲').unwrap();
        assert!(
            a < mark && mark < b,
            "the ruler is not under deck a:\n{out}"
        );
        // A tenth of the way along the ruler, as 0:30 is of 5:00.
        let dots_before = ruler[..mark]
            .iter()
            .rev()
            .take_while(|c| **c == '·')
            .count();
        let dots_after = ruler[mark + 1..].iter().take_while(|c| **c == '·').count();
        let columns = dots_before + dots_after + 1;
        assert_eq!(
            dots_before,
            columns / 10,
            "{}",
            ruler.iter().collect::<String>()
        );
        // Above the ruler, full for the first half of its width and empty for the second.
        let lines: Vec<&str> = out.lines().collect();
        let at = lines.iter().position(|l| l.contains('▲')).unwrap();
        let wave: Vec<char> = lines[at - 1].chars().collect();
        let start = mark - dots_before;
        assert_eq!(wave[start], '█', "{}", lines[at - 1]);
        assert_eq!(wave[start + columns - 1], ' ', "{}", lines[at - 1]);

        // **As images**: placeholders where the blocks were, and the picture sent once.
        ui.graphics = true;
        let out = render(&ui, &ctx, 130, 34);
        assert!(
            out.contains(graphics::PLACEHOLDER),
            "no placeholders:\n{out}"
        );
        // Deck a's part of the row: the strips are boxes side by side, so between its borders
        // — the first box, mixing (#453).
        let lines: Vec<&str> = out.lines().collect();
        // Only the waveform's own columns: the fader beside it is drawn in blocks too (#465).
        let deck_a: String = lines[at - 1]
            .split('│')
            .nth(1)
            .unwrap_or_default()
            .chars()
            .take(columns + 2)
            .collect();
        assert!(
            !deck_a.contains('█') && deck_a.contains(graphics::PLACEHOLDER),
            "the text waveform is still drawn where the image goes:\n{out}"
        );
        // **The placeholder's colour is the image's id**: it is how the terminal knows which
        // picture a cell is part of, so a placeholder in any other colour shows nothing.
        let mut terminal = Terminal::new(TestBackend::new(130, 34)).unwrap();
        terminal.draw(|f| draw(f, &ui, &ctx)).unwrap();
        let buf = terminal.backend().buffer().clone();
        let placed: Vec<_> = buf
            .content()
            .iter()
            .filter(|c| c.symbol().starts_with(graphics::PLACEHOLDER))
            .map(|c| c.fg)
            .collect();
        assert!(!placed.is_empty());
        assert!(
            placed.iter().all(|fg| *fg == graphics::id_color(0x42_00)),
            "a placeholder is not in deck a's image colour"
        );
        let mut sent = Vec::new();
        ui.pictures.borrow_mut().send(&mut sent).unwrap();
        let sent = String::from_utf8(sent).unwrap();
        assert!(
            sent.contains(&format!("i={}", 0x42_00)),
            "deck a's image was not sent"
        );
        assert!(
            !sent.contains(&format!("i={}", 0x42_01)),
            "deck b's was, with nothing on it"
        );
        let _ = render(&ui, &ctx, 130, 34);
        assert!(
            !ui.pictures.borrow().pending(),
            "the same waveform was asked for twice"
        );
    }

    /// **The meters are asked for while the mixer is on screen, and only then** — #426.
    #[test]
    fn the_meters_are_asked_for_only_while_the_mixer_shows() {
        let store = fixture();
        let noted = Noted::default();
        let ctx = Context {
            library: lib_of(&store),
            player: Some(&noted),
            gapless: None,
        };
        let mut ui = ui_of(&store, true);
        let meters = |n: &Noted| {
            n.asked()
                .into_iter()
                .filter(|a| a.starts_with("meters"))
                .collect::<Vec<_>>()
        };
        follow_the_meters(&mut ui, &ctx);
        assert!(meters(&noted).is_empty(), "asked off the mixer");
        press(&mut ui, &ctx, "<leader> 4");
        follow_the_meters(&mut ui, &ctx);
        follow_the_meters(&mut ui, &ctx);
        assert_eq!(meters(&noted), ["meters on"], "asked once, on arriving");
        // **And what is read moves the board** — the loop is the meters' one reader.
        *noted.4.lock().unwrap() = Some(crate::audio::meter::Meters {
            program: crate::audio::meter::Level {
                peak: [0.5, 0.0],
                rms: [0.3, 0.0],
            },
            ..Default::default()
        });
        follow_the_meters(&mut ui, &ctx);
        let moved = ui.meter_board.program.sides;
        assert!(moved[0].peak.now > -7.0, "{moved:?}");
        assert_eq!(moved[1].peak.now, crate::audio::meter::FLOOR_DB);
        assert!(
            ui.tick(Instant::now()) < Duration::from_millis(50),
            "the tick did not quicken"
        );
        press(&mut ui, &ctx, "<leader> 1");
        follow_the_meters(&mut ui, &ctx);
        assert_eq!(meters(&noted), ["meters on", "meters off"]);
        assert_eq!(ui.tick(Instant::now()), Duration::from_millis(200));
    }

    /// **The mixer's fields take the settings' keys, and `h`/`l` cross the strips** — #424.
    #[test]
    fn the_mixers_keys_edit_the_field_under_the_cursor() {
        let store = fixture();
        let noted = Noted::default();
        *noted.3.lock().unwrap() = Some(a_mixing());
        let ctx = Context {
            library: lib_of(&store),
            player: Some(&noted),
            gapless: None,
        };
        let mut ui = ui_of(&store, true);
        follow_the_meters(&mut ui, &ctx);
        press(&mut ui, &ctx, "<leader> 4 g g");
        // Mixing (#453), so the first strip is deck a, and its first field where it is (#467).
        let a = crate::audio::deck::DeckId::A;
        assert_eq!(
            mixer::knob_at(ui.live, ui.mixer_sel),
            Some(crate::cmd::param::Knob::Deck(
                a,
                crate::cmd::param::DeckKnob::Position
            ))
        );
        // **The waveform's field jogs** (#467): a beat a nudge, a bar a jump, from the engine.
        let before = noted.asked().len();
        press(&mut ui, &ctx, "= _");
        assert_eq!(
            noted.asked()[before..],
            [
                "deck a Jog(1.0)".to_string(),
                "deck a Jog(-4.0)".to_string()
            ]
        );
        // **And hot cues are marks on it**: `m a` sets one, `' a` goes there, on this deck.
        let before = noted.asked().len();
        press(&mut ui, &ctx, "m a ' a");
        assert_eq!(
            noted.asked()[before..],
            [
                "deck a Mark('a')".to_string(),
                "deck a Recall('a')".to_string()
            ]
        );

        // One strip right is deck b, on its first row; its fader is the seventh.
        press(&mut ui, &ctx, "l");
        assert_eq!(
            mixer::knob_at(ui.live, ui.mixer_sel),
            Some(crate::cmd::param::Knob::Deck(
                crate::audio::deck::DeckId::B,
                crate::cmd::param::DeckKnob::Position
            ))
        );
        press(&mut ui, &ctx, "j j j j j j");
        assert_eq!(
            mixer::knob_at(ui.live, ui.mixer_sel),
            Some(crate::cmd::param::Knob::Deck(
                crate::audio::deck::DeckId::B,
                crate::cmd::param::DeckKnob::Fader
            ))
        );
        let before = noted.asked().len();
        press(&mut ui, &ctx, "=");
        let asked = noted.asked();
        assert_eq!(
            asked[before..],
            ["deck b Fader(Absolute(0.31))".to_string()],
            "`=` on deck b's fader at 30% is not 31%"
        );
        // **`i` types into it** (#466): `75` and enter is three quarters, the deck's own verb.
        let before = noted.asked().len();
        press(&mut ui, &ctx, "i 7 5 enter");
        assert_eq!(
            noted.asked()[before..],
            ["deck b Fader(Absolute(0.75))".to_string()],
            "`i 75 enter` on deck b's fader"
        );
        // **`dd` takes it to nothing** (#460): a fader, to silence — not `x`'s unity.
        let before = noted.asked().len();
        press(&mut ui, &ctx, "d d");
        assert_eq!(
            noted.asked()[before..],
            ["deck b Fader(Absolute(0.0))".to_string()],
            "`dd` on deck b's fader"
        );
        // `h` back to deck a keeps the row.
        press(&mut ui, &ctx, "h");
        // (Its fader, the sixth row of each deck.)
        assert_eq!(
            mixer::knob_at(ui.live, ui.mixer_sel),
            Some(crate::cmd::param::Knob::Deck(
                crate::audio::deck::DeckId::A,
                crate::cmd::param::DeckKnob::Fader
            ))
        );
    }

    /// **The mode is a badge, and a notice is on the second row** — #425. Pinned with its
    /// styles, because the badge is a colour behind the word and that is not a character.
    #[test]
    fn the_status_is_a_badge_and_a_notice_has_a_row_of_its_own() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        ui.notify("a notice");
        assert_eq!(
            pin(&ui, &ctx, 60, 10, 8..10, 40),
            " NORMAL  7 tracks  4 artists  4 albums\n\
             aaaaaaaa\n\
             a notice\n\
             bbbbbbbb\n\
             a Style::new().blue().bg(Color::Reset).bold().reversed()\n\
             b Style::new().yellow().bg(Color::Reset)\n"
        );
        // Transport mode's badge, in the mode's colour; the notice has not moved.
        execute(&mut ui, &ctx, Command::Mode(crate::cmd::Mode::Transport));
        assert_eq!(
            pin(&ui, &ctx, 60, 10, 8..9, 11),
            " TRANSPORT\n\
             aaaaaaaaaaa\n\
             a Style::new().magenta().bg(Color::Reset).bold().reversed()\n"
        );
    }

    /// **One window style: rounded** — #425. The transport panel's double line is the one
    /// exception, and it is what makes that panel read as a mode.
    #[test]
    fn every_pane_and_popup_has_rounded_corners() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        for keys in [
            "<leader> 1",
            "<leader> 3",
            "<leader> 5",
            "<leader> 7",
            "<leader> <leader>",
        ] {
            press(&mut ui, &ctx, keys);
            let out = render(&ui, &ctx, 110, 30);
            assert!(out.contains('╭'), "no rounded corner after {keys}:\n{out}");
            assert!(!out.contains('┌'), "a square corner after {keys}:\n{out}");
        }
    }

    /// **`2gt` and `:view 2` are one thing** — #280, and the assertion that was
    /// missing.
    ///
    /// A digit carries more than a view: `1` and `2` are one library drawn two
    /// ways. `ViewNext` reached `switch_view` directly, so `2gt` moved the view
    /// and left the drawing — landing on view 1 and **looking like it had done
    /// nothing**, because the grouped tree is what you were already on. Every
    /// existing test asserted the view, which was the half that was right.
    #[test]
    fn a_number_means_the_same_thing_typed_or_pressed() {
        let store = fixture();
        let ctx = ctx_of(&store);

        // The instrument: the default is grouped, so "flat" below is a change
        // that something has to make.
        let fresh = ui_of(&store, true);
        assert!(!fresh.levels().is_flat(), "the fixture starts flat");
        drop(fresh);

        let mut pressed = ui_of(&store, true);
        press(&mut pressed, &ctx, "2");
        press(&mut pressed, &ctx, "g t");

        let mut typed = ui_of(&store, true);
        press(&mut typed, &ctx, ":");
        type_line(&mut typed, &ctx, "view 2");

        // The claim: the two spellings agree, on both halves of what `2` means.
        assert_eq!(
            (pressed.view(), pressed.levels().is_flat()),
            (typed.view(), typed.levels().is_flat()),
            "`2gt` and `:view 2` disagree"
        );
        // And in case they ever agree on the *wrong* answer, which the equality
        // above would not notice.
        assert_eq!(pressed.view(), View::Tree, "2 is the library");
        assert!(pressed.levels().is_flat(), "2 is the flat drawing");
    }

    /// `6` is a picker rather than a view, and `<count>gt` has to mean that too.
    #[test]
    fn six_gt_opens_the_picker_like_view_six_does() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = catalog_ui(&store);

        // The instrument: nothing is open, so the picker below is a change.
        assert!(ui.picker.is_none(), "a picker is already open");

        press(&mut ui, &ctx, "6");
        press(&mut ui, &ctx, "g t");
        let picker = ui.picker.as_ref().expect("6gt did not open the picker");
        assert_eq!(picker.source, crate::ui::picker::Source::Groups);
        assert_ne!(ui.view(), View::Info, "6gt moved the view as well");
    }

    /// **View 6 was a list and is the picker** (#97, #119). `6` opens it.
    #[test]
    fn six_opens_the_groups_picker() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = catalog_ui(&store);

        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "view 6");
        let picker = ui.picker.as_ref().expect("no picker");
        assert_eq!(picker.source, crate::ui::picker::Source::Groups);
        let names: Vec<&str> = picker.shown.iter().map(|c| c.label.as_str()).collect();
        assert!(
            names.contains(&"paak") && names.contains(&"va"),
            "{names:?}"
        );
    }
    // ---- album headers (#7) ----------------------------------------------

    /// Divider rows only. The pane border is also drawn with `─`, so a naive
    /// substring search matches the frame itself.
    fn dividers(out: &str) -> Vec<String> {
        out.lines()
            .filter(|l| {
                let body = l.trim_start_matches(['│', ' ']);
                body.starts_with("──") && !l.starts_with(['┌', '└'])
            })
            .map(|l| l.trim().to_string())
            .collect()
    }

    /// Dividers are drawn, but the cursor still counts tracks — the whole
    /// point of keeping the two coordinate systems apart.
    #[test]
    fn dividers_do_not_shift_the_cursor() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        flat_view(&mut ui);

        // Moving down N times must land on the (N+1)th *track*, however many
        // dividers were drawn above it.
        for _ in 0..3 {
            press(&mut ui, &ctx, "j");
        }
        assert_eq!(ui.sorted, 3);
        let expected = ui.library.sorted()[3];
        assert_eq!(ui.selected_track(&ctx), Some(expected));
    }

    #[test]
    fn the_sorted_view_is_divided_by_album() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        flat_view(&mut ui);
        let out = render(&ui, &ctx, 100, 24);
        let found = dividers(&out);
        assert!(!found.is_empty(), "no divider drawn:\n{out}");
        // The fixture spans several artists, so headers name them.
        assert!(
            found.iter().any(|d| d.contains("Malibu")),
            "{found:?}\n{out}"
        );
    }

    #[test]
    fn dividers_can_be_turned_off() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        flat_view(&mut ui);

        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "set album_headers=false");
        let out = render(&ui, &ctx, 100, 24);
        assert!(
            dividers(&out).is_empty(),
            "dividers survived being turned off: {:?}\n{out}",
            dividers(&out)
        );
    }

    /// Every track must still be reachable with the dividers in place.
    #[test]
    fn every_track_is_still_selectable() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        flat_view(&mut ui);

        let total = ui.library.sorted().len();
        let mut seen = Vec::new();
        for _ in 0..total {
            seen.push(ui.selected_track(&ctx).expect("a divider was selectable"));
            press(&mut ui, &ctx, "j");
        }
        assert_eq!(seen.len(), total);
        assert_eq!(seen, ui.library.sorted(), "order or reachability changed");
    }

    #[test]
    fn the_playlist_is_not_divided() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        // Add tracks from several albums.
        for id in ui.library.sorted().to_vec() {
            ui.playlist.push(id);
        }
        ui.set_view(View::Playlist);
        let out = render(&ui, &ctx, 100, 24);
        // A playlist is a deliberate ordering; a header would imply a grouping
        // that is not there.
        assert!(
            dividers(&out).is_empty(),
            "the playlist was divided:\n{out}"
        );
    }
    // ---- counts and chords (#6) ------------------------------------------

    #[test]
    fn a_count_multiplies_a_motion() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        flat_view(&mut ui);

        press(&mut ui, &ctx, "3");
        press(&mut ui, &ctx, "j");
        assert_eq!(ui.sorted, 3);

        press(&mut ui, &ctx, "2");
        press(&mut ui, &ctx, "k");
        assert_eq!(ui.sorted, 1);
    }

    #[test]
    fn a_multi_digit_count_accumulates() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        flat_view(&mut ui);
        let len = ui.library.sorted().len();

        for c in "12".chars() {
            press(&mut ui, &ctx, &c.to_string());
        }
        press(&mut ui, &ctx, "j");
        // Clamped at the end rather than running off it.
        assert_eq!(ui.sorted, (12).min(len - 1));
    }

    /// `0` continues a count but may never start one — in vim it is a motion
    /// of its own, and here it would otherwise swallow the keypress.
    #[test]
    fn zero_cannot_start_a_count() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        flat_view(&mut ui);

        press(&mut ui, &ctx, "0");
        assert_eq!(ui.count, None, "0 started a count");

        // But it extends one.
        press(&mut ui, &ctx, "1");
        press(&mut ui, &ctx, "0");
        assert_eq!(ui.count, Some(10));
    }

    #[test]
    fn count_g_goes_to_that_row_and_bare_g_goes_to_the_end() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        flat_view(&mut ui);
        let len = ui.library.sorted().len();

        press(&mut ui, &ctx, "3");
        press(&mut ui, &ctx, "G");
        assert_eq!(ui.sorted, 2, "counts are 1-based, as in vim");

        press(&mut ui, &ctx, "G");
        assert_eq!(ui.sorted, len - 1);

        press(&mut ui, &ctx, "g g");
        assert_eq!(ui.sorted, 0);
    }

    #[test]
    fn a_count_is_consumed_by_the_command_it_precedes() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        flat_view(&mut ui);

        press(&mut ui, &ctx, "3");
        press(&mut ui, &ctx, "j");
        assert_eq!(ui.count, None, "the count outlived its command");

        // So the next motion is a single step, not another three.
        press(&mut ui, &ctx, "j");
        assert_eq!(ui.sorted, 4);
    }

    /// A half-typed chord must show itself, or it feels like a dropped key.
    #[test]
    fn a_pending_chord_is_visible_and_abandonable() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);

        handle_key(KeyEvent::from(KeyCode::Char('g')), &mut ui, &ctx);
        assert_eq!(ui.pending.len(), 1);
        assert_eq!(ui.pending_label().as_deref(), Some("g"));
        assert!(render(&ui, &ctx, 100, 10).contains(" g"), "not shown");

        // An unmatched follow-up clears rather than firing something random.
        handle_key(KeyEvent::from(KeyCode::Char('q')), &mut ui, &ctx);
        assert!(ui.pending.is_empty());
        assert!(!ui.quit, "the q leaked to its own binding");
        assert_eq!(ui.pending_label(), None);
    }

    /// The bug this replaced: a completed chord left its indicator behind for
    /// ever, hiding the now-playing line.
    #[test]
    fn a_completed_chord_leaves_no_indicator() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        flat_view(&mut ui);

        press(&mut ui, &ctx, "g g");
        assert_eq!(ui.pending_label(), None, "the chord left a trace");

        let out = render(&ui, &ctx, 100, 10);
        assert!(!out.contains("  g "), "a stale `g` is still drawn:\n{out}");
        // And the normal indicators are back.
        assert!(
            out.contains("7 tracks"),
            "the summary did not return:\n{out}"
        );
        assert!(
            out.contains("[all]"),
            "the mode flags did not return:\n{out}"
        );
    }

    /// A bare count had no indicator at all before, because the digit branch
    /// returned early without touching anything.
    #[test]
    fn a_bare_count_is_shown() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        press(&mut ui, &ctx, "1");
        press(&mut ui, &ctx, "2");
        assert_eq!(ui.pending_label().as_deref(), Some("12"));
        assert!(render(&ui, &ctx, 100, 10).contains("12"));

        // Consumed by the motion it precedes.
        press(&mut ui, &ctx, "j");
        assert_eq!(ui.pending_label(), None);
    }

    #[test]
    fn a_count_shows_beside_a_pending_chord() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        press(&mut ui, &ctx, "4");
        handle_key(KeyEvent::from(KeyCode::Char('g')), &mut ui, &ctx);
        assert_eq!(ui.pending_label().as_deref(), Some("4g"));
    }

    /// An exact match must win over being a prefix of something longer, or `G`
    /// would wait to see whether a `G x` binding was meant.
    #[test]
    fn an_exact_match_fires_immediately() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        flat_view(&mut ui);

        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "bind common \"G x\" top");

        press(&mut ui, &ctx, "G");
        assert!(ui.pending.is_empty(), "G waited instead of firing");
        assert_eq!(ui.sorted, ui.library.sorted().len() - 1);
    }

    #[test]
    fn chords_can_be_bound_at_runtime() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        flat_view(&mut ui);

        press(&mut ui, &ctx, ":");
        // `w` is unbound, so it can start a chord.
        type_line(&mut ui, &ctx, "bind common \"w w\" bottom");
        press(&mut ui, &ctx, "w w");
        assert_eq!(ui.sorted, ui.library.sorted().len() - 1);
    }

    /// Binding a chord onto an already-bound key makes the chord unreachable:
    /// the shorter binding is an exact match and fires first. Worth pinning,
    /// because it looks like the chord simply does not work.
    #[test]
    fn a_chord_cannot_extend_an_already_bound_key() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        flat_view(&mut ui);

        // `u` is undo by default.
        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "bind common \"u u\" bottom");
        press(&mut ui, &ctx, "u u");
        assert_eq!(ui.sorted, 0, "the chord fired despite `u` being bound");

        // Freeing the key makes the chord reachable.
        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "unbind common u");
        press(&mut ui, &ctx, "u u");
        assert_eq!(ui.sorted, ui.library.sorted().len() - 1);
    }

    #[test]
    fn the_relative_gutter_counts_tracks_not_rows() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        flat_view(&mut ui);
        ui.relative_numbers = true;
        press(&mut ui, &ctx, "j");

        let out = render(&ui, &ctx, 100, 24);
        // The cursor row shows its absolute position, others their distance —
        // and dividers must not be counted, or `3j` would not be three away.
        assert!(
            out.contains(" 2  "),
            "no absolute number on the cursor row:\n{out}"
        );
        assert!(out.contains("  1 "), "no relative distance:\n{out}");
    }

    #[test]
    fn the_gutter_is_off_by_default() {
        let store = fixture();
        let ui = ui_of(&store, true);
        assert!(!ui.relative_numbers, "the gutter must be opt-in");
    }
    // ---- pane navigation (#5) --------------------------------------------

    /// `l` is `activate`: it opens a node and, at a track, plays it — the
    /// same key snacks binds to `confirm`. `h` closes, walking up when the row
    /// is already shut, which is how you get out without a notion of "level".
    #[test]
    fn l_and_h_fold_at_every_level() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        let closed = ui.tree.rows(&ui.library).len();

        press(&mut ui, &ctx, "l");
        let with_albums = ui.tree.rows(&ui.library).len();
        assert!(with_albums > closed, "`l` did not open the artist");

        // Down onto an album and open that too: tracks appear inline, which
        // is the whole point of one pane.
        press(&mut ui, &ctx, "j");
        press(&mut ui, &ctx, "l");
        assert!(
            ui.tree.rows(&ui.library).len() > with_albums,
            "`l` did not open the album"
        );

        // `h` closes the album we are on.
        press(&mut ui, &ctx, "h");
        assert_eq!(ui.tree.rows(&ui.library).len(), with_albums);

        // Already closed, so `h` closes the parent and moves to it.
        press(&mut ui, &ctx, "h");
        assert_eq!(ui.tree.rows(&ui.library).len(), closed);
        assert_eq!(ui.tree.selected, 0, "the cursor did not follow up");
    }

    /// At a track there is nothing left to open, so `l` plays it — snacks
    /// binds `l` to `confirm`, and confirming a leaf is doing the thing.
    #[test]
    fn l_on_a_track_plays_it() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        expand_to_tracks(&mut ui, &store);
        press(&mut ui, &ctx, "j");
        press(&mut ui, &ctx, "j");

        assert!(ui.playback.current.is_none());
        press(&mut ui, &ctx, "l");
        assert!(ui.playback.current.is_some(), "`l` did not play the track");
    }

    /// A count survives the `in <pane>` wrapper, so `2 in tracks down` moves
    /// two rows in the pane you are not standing in.
    #[test]
    fn a_count_passes_through_the_pane_wrapper() {
        let store = genre_fixture();
        let ctx = ctx_of(&store);
        let (mut ui, _) = ui_with_saved(&store, "in-count");
        new_playlist(&mut ui, &ctx, "mix");
        for id in Listing::rows(lib_of(&store)) {
            ui.playlist.push(id);
        }
        ui.playlist_pane = Pane::Tree;

        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "in tracks down");
        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "in tracks down");
        assert_eq!(ui.playlist_sel, 2, "the count was dropped by `in`");
        assert_eq!(ui.playlist_pane, Pane::Tree);
    }

    /// `in <pane>` aims a command at view 3's other pane without moving focus.
    /// The library tree has one pane now, so it is not a target.
    #[test]
    fn the_in_wrapper_is_expressible_on_the_command_line() {
        let store = genre_fixture();
        let ctx = ctx_of(&store);
        let (mut ui, _) = ui_with_saved(&store, "in-wrapper");
        new_playlist(&mut ui, &ctx, "mix");
        for id in Listing::rows(lib_of(&store)) {
            ui.playlist.push(id);
        }
        ui.playlist_pane = Pane::Tree;

        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "in tracks bottom");
        assert_eq!(ui.playlist_sel, ui.playlist.len() - 1, "it did not reach");
        assert_eq!(ui.playlist_pane, Pane::Tree, "focus moved");
    }

    #[test]
    fn pane_commands_do_nothing_in_a_single_pane_view() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        flat_view(&mut ui);
        ui.sorted = 1;

        // No panes here, so these must not disturb anything.
        press(&mut ui, &ctx, "h");
        press(&mut ui, &ctx, "l");
        press(&mut ui, &ctx, "^j");
        assert_eq!(ui.sorted, 1);
    }
    // ---- completion (#4) --------------------------------------------------

    fn typed(ui: &Ui) -> String {
        ui.prompt
            .as_ref()
            .map(|p| p.buffer.clone())
            .unwrap_or_default()
    }

    fn tab(ui: &mut Ui, ctx: &Context<'_>) {
        handle_key(KeyEvent::from(KeyCode::Tab), ui, ctx);
    }

    /// What the completion menu is highlighting, read back off the rendered
    /// buffer rather than out of `prompt.selected`.
    ///
    /// A selection that state agrees on but the screen does not show is not a
    /// selection, and it is the failure that matters here: the menu scrolls,
    /// so cycling can move the choice out of view.
    fn rendered_selection(ui: &Ui, ctx: &Context<'_>, w: u16, h: u16) -> Option<String> {
        let mut terminal = Terminal::new(ratatui::backend::TestBackend::new(w, h)).unwrap();
        terminal.draw(|f| draw(f, ui, ctx)).unwrap();
        let buf = terminal.backend().buffer().clone();
        let want = ui.theme.get(theme::Role::CompletionSelected);
        let mut out = String::new();
        for y in 0..buf.area.height {
            for x in 0..buf.area.width {
                let cell = &buf[(x, y)];
                if Some(cell.fg) == want.fg
                    && Some(cell.bg) == want.bg
                    && cell.modifier.contains(ratatui::style::Modifier::BOLD)
                {
                    out.push_str(cell.symbol());
                }
            }
        }
        (!out.is_empty()).then_some(out)
    }

    /// `C-n` and `C-p` walk the menu, and the walk is visible.
    #[test]
    fn ctrl_n_and_ctrl_p_move_the_highlighted_candidate() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);

        press(&mut ui, &ctx, ":");
        tab(&mut ui, &ctx);
        let candidates = ui.prompt.as_ref().unwrap().candidates().to_vec();
        assert!(candidates.len() > 3, "need a menu to walk");

        // The menu opens on the first candidate, because `C-y` would take it.
        assert_eq!(
            rendered_selection(&ui, &ctx, 100, 20).as_deref(),
            Some(candidates[0].as_str()),
            "an opened menu must show what C-y would accept"
        );

        press(&mut ui, &ctx, "^n");
        assert_eq!(
            rendered_selection(&ui, &ctx, 100, 20).as_deref(),
            Some(candidates[1].as_str())
        );
        press(&mut ui, &ctx, "^p");
        assert_eq!(
            rendered_selection(&ui, &ctx, 100, 20).as_deref(),
            Some(candidates[0].as_str())
        );
        // Wrapping backwards off the front lands on the last.
        press(&mut ui, &ctx, "^p");
        assert_eq!(
            rendered_selection(&ui, &ctx, 100, 20).as_deref(),
            Some(candidates.last().unwrap().as_str())
        );
    }

    /// The loudness a tagged file would report, as the library hands it over.
    fn tagged(
        gain: Option<f32>,
        peak: Option<f32>,
        album: Option<f32>,
    ) -> Option<crate::model::rows::Loudness> {
        Some(crate::model::rows::Loudness {
            track_db: gain,
            track_peak: peak,
            album_db: album,
            album_peak: None,
        })
    }

    /// A ReplayGain figure is decibels; the player multiplies by a linear
    /// gain. -6 dB is half the amplitude.
    #[test]
    fn replaygain_decibels_become_a_linear_gain() {
        let store = fixture();
        let mut ui = ui_of(&store, true);
        ui.replaygain = crate::cmd::ReplayGainMode::Track;

        let track = tagged(Some(-6.0206), None, None);
        assert!((replay_gain(&ui, track) - 0.5).abs() < 1e-3);

        let quiet = tagged(Some(6.0206), None, None);
        assert!((replay_gain(&ui, quiet) - 2.0).abs() < 1e-3);
    }

    /// A positive gain on a quiet master is exactly where clipping happens,
    /// and the peak tag is there to prevent it. Being a decibel under the
    /// target is better than being over full scale.
    #[test]
    fn a_known_peak_caps_the_gain() {
        let store = fixture();
        let mut ui = ui_of(&store, true);
        ui.replaygain = crate::cmd::ReplayGainMode::Track;

        // +6 dB wanted, but the file already peaks at 0.8: 1/0.8 = 1.25 is
        // all that fits.
        let track = tagged(Some(6.0206), Some(0.8), None);
        assert!((replay_gain(&ui, track) - 1.25).abs() < 1e-3);

        // A cut is never capped — it cannot clip.
        let cut = tagged(Some(-6.0206), Some(0.99), None);
        assert!((replay_gain(&ui, cut) - 0.5).abs() < 1e-3);
    }

    /// `auto` follows the play order: shuffling jumps between masters so each
    /// track's own level is what matters, while playing an album in order
    /// should keep the album's internal balance.
    #[test]
    fn auto_follows_the_play_order() {
        let store = fixture();
        let mut ui = ui_of(&store, true);
        ui.replaygain = crate::cmd::ReplayGainMode::Auto;
        let track = tagged(Some(-6.0206), None, Some(-12.041));

        ui.playback.shuffle = false;
        assert!(
            (replay_gain(&ui, track) - 0.25).abs() < 1e-3,
            "in order, the album gain should win"
        );

        ui.playback.shuffle = true;
        assert!(
            (replay_gain(&ui, track) - 0.5).abs() < 1e-3,
            "shuffled, the track gain should win"
        );
    }

    /// Off means off, and an untagged file is left alone — so turning this on
    /// changes nothing until something has actually been tagged.
    #[test]
    fn untagged_and_disabled_both_play_at_unity() {
        let store = fixture();
        let mut ui = ui_of(&store, true);
        let track = tagged(Some(-6.0206), None, None);

        ui.replaygain = crate::cmd::ReplayGainMode::Off;
        assert_eq!(replay_gain(&ui, track), 1.0);

        ui.replaygain = crate::cmd::ReplayGainMode::Track;
        assert_eq!(replay_gain(&ui, None), 1.0, "an untagged file is unity");
    }

    /// Album mode falls back to the track figure rather than giving up: a file
    /// tagged by a track-only scan should still be normalised.
    #[test]
    fn album_mode_falls_back_to_the_track_figure() {
        let store = fixture();
        let mut ui = ui_of(&store, true);
        ui.replaygain = crate::cmd::ReplayGainMode::Album;
        let track = tagged(Some(-6.0206), None, None);
        assert!((replay_gain(&ui, track) - 0.5).abs() < 1e-3);
    }

    /// Silence has no decibel value, and a log that printed `-inf dB` or
    /// `NaN` for a muted track would be worse than one that said so.
    #[test]
    fn a_gain_renders_as_decibels_or_says_silent() {
        assert_eq!(db_label(0.0), "silent");
        assert_eq!(db_label(-1.0), "silent");
        assert_eq!(db_label(1.0), "+0.0 dB");
        assert_eq!(db_label(0.5), "-6.0 dB");
        assert_eq!(db_label(2.0), "+6.0 dB");
    }

    fn saved_with(shuffle: bool, aaa: &str, rng: u64) -> crate::session::Session {
        crate::session::Session {
            version: 1,
            open_playlist: None,
            view: None,
            current: None,
            position_secs: 0.0,
            modes: crate::session::Modes {
                shuffle,
                repeat: true,
                repeat_current: false,
                continue_playing: true,
                scope: aaa.into(),
                replaygain: "album".into(),
                active: "library".into(),
                rng_state: rng,
            },
        }
    }

    /// The precedence rule: if you wrote it in `config.toml` you meant it, and
    /// anything the config does not mention remembers what you last did.
    ///
    /// The failure this prevents is the confusing one — editing the config and
    /// seeing no effect, because a stale session file silently outranks it.
    #[test]
    fn the_config_wins_where_it_speaks_and_the_session_fills_the_rest() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);

        // The config spoke about shuffle, and set it on.
        ui.playback.shuffle = true;
        let fixed = std::collections::HashSet::from([SettingKey::Shuffle]);

        // The session remembers shuffle off and scope album.
        restore_session(&mut ui, &ctx, &saved_with(false, "album", 7), &fixed);

        assert!(ui.playback.shuffle, "the config named shuffle and lost");
        assert_eq!(
            ui.playback.scope,
            crate::next::Scope::Inner,
            "the config was silent on scope, so the session should win"
        );
        assert!(ui.playback.repeat, "likewise repeat");
    }

    /// **A launch is a new shuffle, not the last one again** — #320.
    ///
    /// This test used to assert the opposite: that the seed came back, so the order did.
    /// It did, every launch, and that was the bug. The mode is restored; the order is new.
    #[test]
    fn a_launch_restores_shuffle_but_not_its_order() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let saved = saved_with(true, "all", 0xdead_beef);

        let mut first = ui_of(&store, true);
        restore_session(&mut first, &ctx, &saved, &Default::default());
        let mut second = ui_of(&store, true);
        restore_session(&mut second, &ctx, &saved, &Default::default());

        assert!(first.playback.shuffle, "the mode is still restored");
        assert_ne!(
            first.playback.rng_state, 0xdead_beef,
            "the saved seed came back, so the order did"
        );
        assert_ne!(
            first.playback.rng_state, second.playback.rng_state,
            "two launches from one session drew the same seed"
        );
    }

    /// A round trip through capture must not change anything, or resuming
    /// twice would drift.
    #[test]
    fn capture_then_restore_is_a_fixed_point() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);

        let ids: Vec<CopyId> = Listing::rows(lib_of(&store)).into_iter().take(3).collect();
        // **A list far longer than the pane**, which is the shape the queue has in practice:
        // "up next" is the whole projection, not a playlist. The fixture holds seven rows, so
        // they go round until there are enough of them.
        for id in ids.iter().cycle().take(200) {
            ui.queue.push_back(*id);
        }
        let queued = ui.queue.entries().count();
        assert!(queued > 100, "only {queued} queued");
        ui.playback.current = Some(ids[0]);
        ui.playback.shuffle = true;
        ui.playback.rng_state = 99;
        ui.replaygain = crate::cmd::ReplayGainMode::Track;

        let first = capture_session(&ui, &ctx);
        let mut fresh = ui_of(&store, true);
        restore_session(&mut fresh, &ctx, &first, &Default::default());
        let second = capture_session(&fresh, &ctx);

        // **The queue is not part of it** — #321. Two hundred went in; none come back.
        assert!(fresh.queue.is_empty(), "a queue came back from the session");
        assert_eq!(first.current, second.current);
        // **Every mode but the seed**, which a launch draws fresh on purpose (#320) — so
        // it is the one field that must *not* be a fixed point.
        let modes = |s: &crate::session::Session| crate::session::Modes {
            rng_state: 0,
            ..s.modes.clone()
        };
        assert_eq!(modes(&first), modes(&second));
        assert!(
            first.modes.shuffle && first.modes.replaygain == "track",
            "the instrument: the modes compared are the ones set above, not defaults"
        );
    }

    /// **An attached view says why it paused** — #319, the other half of #318.
    ///
    /// The engine publishes a departed device on `engine`. A real engine, in process, publishes
    /// it to a real `Remote`, and the status line is read at the end: everything between is the
    /// path that was missing. A `playback` event goes first and is the instrument — the cache
    /// moving proves the reader was attached and subscribed — and it must produce no device
    /// message of its own. A shutdown notice goes in too, and must not become one either.
    #[test]
    fn an_attached_view_says_which_device_left() {
        use gmuse_engine::engine::{Answers, Identity, serve};
        use gmuse_proto::{Call, Event, RpcError, Topic};

        struct Bare;
        impl Answers for Bare {
            fn stream_generation(&self) -> u32 {
                1
            }
            fn now_ns(&self) -> i64 {
                0
            }
            fn call(&self, request: Call) -> Result<serde_json::Value, RpcError> {
                Err(RpcError::method_not_found(request.method()))
            }
        }

        let dir = std::env::temp_dir().join(format!("gmuse-319-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let socket = dir.join("engine.sock");
        let engine = serve(
            &socket,
            Identity::new(48_000, vec![]),
            std::sync::Arc::new(Bare),
        )
        .expect("an engine in process");
        let client = std::sync::Arc::new(
            gmuse_client::Client::connect(&socket, "view", "0").expect("connect"),
        );
        let remote =
            crate::ui::remote_transport::Remote::attach(client).expect("attach to the engine");

        let store = fixture();
        let ctx = Context {
            library: lib_of(&store),
            player: Some(&remote),
            gapless: None,
        };
        let mut ui = ui_of(&store, true);

        // The instrument: a `playback` event reaches the cache, so the reader is subscribed.
        engine.publish(&Event::new(
            Topic::Playback,
            serde_json::json!({ "state": "playing" }),
        ));
        let deadline = Instant::now() + Duration::from_secs(5);
        while transport::Transport::state(&remote) != crate::audio::State::Playing {
            assert!(
                Instant::now() < deadline,
                "the reader never heard `playback`"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        drain_notices(&mut ui, &ctx);
        assert!(
            !ui.status.contains("disconnected"),
            "a playback event said a device left: {:?}",
            ui.status
        );

        engine.publish(&Event::new(
            Topic::Engine,
            serde_json::json!({ "stopping": true, "reason": "engine.shutdown" }),
        ));
        engine.publish(&Event::new(
            Topic::Engine,
            serde_json::json!({ "device_gone": "AirPods Pro", "paused": true }),
        ));
        while !ui.status.contains("disconnected") {
            assert!(
                Instant::now() < deadline,
                "no device message: {:?}",
                ui.status
            );
            drain_notices(&mut ui, &ctx);
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(ui.status, "paused: AirPods Pro disconnected");
        // **Taken, not read**: a notice shown is gone, or every tick would say it again.
        assert!(
            transport::Transport::notices(&remote).is_empty(),
            "a notice outlived being shown"
        );
        drop(engine);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// **Attaching to a running engine restores nothing about playback** — #219,
    /// and this is the property the milestone is for.
    ///
    /// A session file says where *some earlier launch* left off. Acting on it
    /// against an engine that is mid-track means loading over what is playing,
    /// seeking it, and pausing it — three commands that between them destroy
    /// exactly what attaching was supposed to preserve.
    ///
    /// The settings still come back: those are this view's own.
    #[test]
    fn an_attached_view_restores_its_own_state_and_leaves_playback_alone() {
        let store = fixture();
        let library = lib_of(&store);
        let row = Listing::rows(library)[0];
        let engine_is_playing = Listing::recording_of(library, row).expect("identified");

        // The engine is playing the first row. The session remembers the second.
        let other = Listing::rows(library)[1];
        let engine = Elsewhere(std::sync::Mutex::new(Some(engine_is_playing)));
        let ctx = Context {
            library,
            player: Some(&engine),
            gapless: None,
        };
        let mut ui = ui_of(&store, true);

        let mut saved = saved_with(true, "inner", 2);
        saved.current = Some(crate::session::Playing {
            recording: Listing::recording_of(library, other).expect("identified"),
            copy: None,
        });
        saved.position_secs = 42.5;

        restore_session(&mut ui, &ctx, &saved, &Default::default());

        assert_eq!(
            ui.playback.current,
            Some(row),
            "what the engine is playing, not what the file remembered"
        );
        assert!(
            !ui.resuming,
            "nothing was loaded, so there is no seek to wait for"
        );
        assert!(ui.playback.shuffle, "its own settings came back");
        assert_eq!(ui.playback.scope, crate::next::Scope::Inner);
    }

    /// **Every closure `record` takes only appends** — #236, and this is the
    /// property [`propose`] stands on.
    ///
    /// `propose` runs the closure against a throwaway `Instance` and sends what it
    /// appended. That is exact only while the closures are pure producers: one
    /// that *read* the log before deciding — "rate this unless it is already
    /// rated" — would read an empty scratch instance and propose the wrong thing,
    /// silently, on the attached path only.
    ///
    /// So the vocabulary is fixed here rather than trusted. A closure calling
    /// something new fails this, and the question it asks is whether the new
    /// method reads. The companion is
    /// `gmuse_library`'s `an_append_says_the_same_thing_whatever_the_log_holds`,
    /// which is what establishes that these particular methods do not.
    #[test]
    fn the_closures_record_takes_only_ever_append() {
        /// What an `Instance` method on this list is: one or more `append`s and no
        /// read of what is already there.
        const PURE: &[&str] = &[
            "rate",
            "play_maybe",
            "name_collection",
            "add_to_collection",
            "remove_from_collection",
            "save_view",
            "froze",
            "save_rule",
            "drop_rule",
            "assert_concept",
            "retract_concept",
            // Only reached from tests, which build their own facts directly.
            "append_fact",
            "merge",
        ];

        let text = std::fs::read_to_string("src/ui/mod.rs").expect("src/ui/mod.rs");
        let mut found = 0;
        let mut strangers = Vec::new();
        for (at, _) in text.match_indices("record(") {
            // Skip the definitions and the unrelated `undo.record`.
            let before = &text[at.saturating_sub(20)..at];
            if before.ends_with("fn ") || before.ends_with("undo.") || before.ends_with('_') {
                continue;
            }
            // The closure body runs to the matching paren of this call.
            let rest = &text[at + "record(".len()..];
            let mut depth = 1usize;
            let mut end = 0;
            for (i, c) in rest.char_indices() {
                match c {
                    '(' => depth += 1,
                    ')' => {
                        depth -= 1;
                        if depth == 0 {
                            end = i;
                            break;
                        }
                    }
                    _ => {}
                }
            }
            let body = &rest[..end];
            if !body.contains("log.") {
                continue;
            }
            found += 1;
            for (m, _) in body.match_indices("log.") {
                let name: String = body[m + 4..]
                    .chars()
                    .take_while(|c| c.is_alphanumeric() || *c == '_')
                    .collect();
                if !PURE.contains(&name.as_str()) {
                    strangers.push(name);
                }
            }
        }
        assert!(found >= 10, "the call sites were not found: {found}");
        assert!(
            strangers.is_empty(),
            "these are called inside a `record` closure and are not known to be \
             pure appends, so `propose` may be harvesting the wrong facts: {strangers:?}"
        );
    }

    /// **Neither door, and it says so rather than dropping the fact** — #236.
    ///
    /// `record` tries the desk's appender, then the engine. A reading desk with no
    /// engine is the one shape that can do neither — reachable from a test, and
    /// from a launch where `attach` connected for playback and the second
    /// connection failed, which `main` warns about and does not treat as fatal.
    ///
    /// It must be loud. A rating that silently vanished is the failure worth
    /// making noise about, and the round trip that replaces this refusal in the
    /// ordinary case is `a_view_that_cannot_append_proposes_a_rating_and_reads_it_back`.
    #[test]
    fn with_no_appender_and_no_engine_a_fact_is_refused_out_loud() {
        let store = fixture();
        let mut ui = ui_of(&store, true);
        ui.data_dir = Some(std::env::temp_dir().join("gmuse-attached-no-append"));
        let device = crate::model::id::Id::derived(b"attached");
        ui.desk = crate::librarian::Desk::read_only(
            Default::default(),
            device,
            0,
            std::env::temp_dir().join("gmuse-attached-no-append"),
        )
        .into_enquiries();
        assert!(
            ui.desk.appender().is_none(),
            "a reading desk is the thing being tested"
        );
        assert!(ui.engine.is_none(), "and there is nowhere else to send it");

        record(&mut ui, 100, move |log| {
            log.rate(100, Id::derived(b"x"), Some(5));
        });
        assert!(
            ui.status.contains("nowhere to record"),
            "it said so: {:?}",
            ui.status
        );

        // **And the other side of the branch**, or the assertion above would pass
        // on a `record` that refused unconditionally.
        let mut local = ui_of(&store, true);
        local.data_dir = ui.data_dir.clone();
        record(&mut local, 100, move |log| {
            log.rate(100, Id::derived(b"x"), Some(5));
        });
        assert!(
            local.status.is_empty(),
            "a local view records without saying anything: {:?}",
            local.status
        );
    }

    /// Restoring loads the track, which emits `Loaded` — a save point — while
    /// the position is still 0, because the seek that follows has not been
    /// processed yet. Saving there would overwrite the very position being
    /// resumed, and it would look like resumption simply did not work.
    #[test]
    fn resuming_does_not_immediately_save_over_the_position_it_restored() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);

        let dir = std::env::temp_dir().join("gmuse-session-resume-guard");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("session.toml");
        ui.session_path = Some(path.clone());

        let id = Listing::rows(lib_of(&store))[0];
        let mut saved = saved_with(false, "all", 0);
        saved.current = Some(crate::session::Playing {
            recording: recording_of(&ctx, id).unwrap(),
            copy: None,
        });
        saved.position_secs = 42.5;

        restore_session(&mut ui, &ctx, &saved, &Default::default());
        assert!(ui.resuming, "the guard was not raised");

        save_session(&mut ui, &ctx);
        assert!(
            !path.exists(),
            "the restored position was overwritten before its seek landed"
        );

        // Once the resumed track's own `Loaded` has gone by, saving resumes.
        ui.resuming = false;
        save_session(&mut ui, &ctx);
        assert!(path.exists(), "saving never restarted");
    }

    /// **A session names what it was playing, and which copy** — #112.
    ///
    /// It stored paths, which was the only durable thing to hand when a
    /// `CopyId` was the alternative. A recording id survives a rename, a
    /// move, and being carried to another machine; a path survives none of
    /// them.
    #[test]
    fn a_session_round_trips_through_identities() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        let id = Listing::rows(lib_of(&store))[0];
        ui.playback.current = Some(id);
        // **`current` is the row and `playing` is the file** (#155). A row is
        // an appearance; what a decoder holds open is a copy of one.
        ui.playback.playing = lib_of(&store).shown_copy(id);
        let saved = capture_session(&ui, &ctx);
        let playing = saved.current.as_ref().expect("nothing was playing");
        assert_eq!(playing.recording, recording_of(&ctx, id).unwrap());
        assert_eq!(
            playing.copy, ui.playback.playing,
            "the session forgot which copy was open"
        );

        let mut back = ui_of(&store, true);
        restore_session(&mut back, &ctx, &saved, &Default::default());
        assert_eq!(back.playback.current, Some(id));
    }

    /// A track that has moved or gone is skipped, not an error — a library
    /// reorganised between sessions must not stop the player starting.
    #[test]
    fn tracks_that_have_gone_are_skipped() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);

        let mut saved = saved_with(false, "all", 0);
        // Identities nothing here holds — the shape of a session carried from
        // another machine, or one whose files have been deleted.
        saved.current = Some(crate::session::Playing {
            recording: Id::derived(b"gone-c"),
            copy: None,
        });
        restore_session(&mut ui, &ctx, &saved, &Default::default());

        assert_eq!(ui.playback.current, None);
        assert!(ui.status.contains("gone"), "no notice: {:?}", ui.status);
    }

    /// The template reaches the status line from the config, and a bad one is
    /// a reported problem rather than something the renderer discovers.
    #[test]
    fn the_now_playing_template_comes_from_the_config() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);

        let loaded = crate::config::parse_text(
            r#"
            [format]
            now_playing = "{title} :: {file_under}"
            "#,
        );
        assert!(loaded.errors.is_empty(), "{:?}", loaded.errors);
        ui.now_playing = loaded.now_playing;

        let id = Listing::rows(lib_of(&store))[0];
        ui.playback.current = Some(id);
        let row = Listing::listed(lib_of(&store), id).expect("a row");

        let out = render(&ui, &ctx, 120, 20);
        assert!(
            out.contains(&format!("{} :: {}", row.title, row.file_under)),
            "the configured template was not used:\n{out}"
        );
    }

    #[test]
    fn a_bad_template_is_a_config_error_and_leaves_the_default() {
        let loaded = crate::config::parse_text(
            r#"
            [format]
            now_playing = "{nosuchfield}"
            "#,
        );
        assert_eq!(loaded.errors.len(), 1, "{:?}", loaded.errors);
        assert_eq!(loaded.errors[0].where_, "format.now_playing");
        assert!(loaded.errors[0].message.contains("nosuchfield"));
        assert_eq!(
            loaded.now_playing,
            crate::query::format::Template::default(),
            "a rejected template should leave the default in place"
        );
    }

    /// `:filter` narrows the library, and clearing it restores everything.
    #[test]
    fn a_filter_narrows_the_library_and_clears() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        let all = ui.library.len();
        assert!(all > 2);

        let l = lib_of(&store);
        let first = Listing::listed(l, Listing::rows(l)[0])
            .and_then(|r| r.artist)
            .expect("a credited row")
            .to_string();
        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, &format!("filter artist=\"{first}\""));
        let narrowed = ui.library.len();
        assert!(narrowed > 0 && narrowed < all, "{narrowed} of {all}");

        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "filter");
        assert_eq!(ui.library.len(), all, "clearing should restore everything");
    }

    /// §7's combining rule: active catalogs union, the filter intersects. The
    /// failure to avoid is a filter that quietly widens the library past the
    /// catalogs, or catalogs that stop narrowing once a filter is set.
    #[test]
    fn a_filter_intersects_the_active_catalogs() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);

        // A filter that matches everything must not add tracks the catalogs
        // excluded, and must not remove any they included.
        let before = ui.library.len();
        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "filter duration>=0");
        assert_eq!(
            ui.library.len(),
            before,
            "an all-matching filter changed the set"
        );

        // And one that matches nothing empties it.
        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "filter year>9999");
        assert_eq!(ui.library.len(), 0);
    }

    /// Playlists and the queue hold `CopyId`s straight into the `Scan` and
    /// must survive a filter — crossing boundaries is the point of them.
    #[test]
    fn a_filter_leaves_the_playlist_and_queue_alone() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);

        let ids: Vec<CopyId> = Listing::rows(lib_of(&store)).into_iter().take(3).collect();
        for id in &ids {
            ui.queue.push_back(*id);
            ui.playlist.push(*id);
        }

        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "filter year>9999");
        assert_eq!(
            ui.library.len(),
            0,
            "the filter should have emptied the library"
        );
        assert_eq!(ui.queue.len(), 3, "the queue was filtered");
        assert_eq!(ui.playlist.len(), 3, "the playlist was filtered");
    }

    /// A bad expression is a reported problem, not a panic or a silent no-op.
    #[test]
    fn a_bad_filter_expression_says_so() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        let before = ui.library.len();

        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "filter nosuchfield=1");
        assert!(ui.status.contains("nosuchfield"), "{:?}", ui.status);
        assert_eq!(ui.library.len(), before, "a bad filter changed the library");
    }

    /// **Saved views union, which is what `+` is** — the rule §7 settled and
    /// the reason `:catalog folk pop` gave you both rather than nothing.
    ///
    /// It was `active_catalogs` once. #94 dissolved the operator, #119 the
    /// noun, and what is left is one term joined to another.
    #[test]
    fn saved_views_union() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_with_history(&store, "union");
        for (name, source) in [("none", "year>9999"), ("all_of_them", "duration>=0")] {
            let id = crate::model::id::Id::<crate::model::entity::View>::of_name(name);
            record(&mut ui, 100, move |log| {
                log.save_view(100, id, name, source)
            });
        }

        select_view(&mut ui, &ctx, "none");
        assert_eq!(ui.library.len(), 0, "a predicate view should apply");

        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, r#"view +saved="all_of_them""#);
        assert!(
            !ui.library.is_empty(),
            "a union with an empty view should not empty the library"
        );
    }

    // **`view_six_lists_and_toggles_saved_views` lived here and is gone**
    // (#97). It asserted a checkbox list in a tab; `6` opens the picker now,
    // which `six_opens_the_groups_picker` covers. The checkbox was
    // `active_catalogs` wearing a third name, and the term it toggled is what
    // `:view +saved="x"` says out loud.

    /// A play is counted once, however long the track is left running, and
    /// only after enough of it has been heard.
    #[test]
    fn a_play_is_counted_once_and_only_when_earned() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);

        ui.data_dir = Some(scratch("history-ui"));
        // **The device is ours in this test.** Attached, the engine counts and this must not
        // — which the test below asserts.
        ui.plays_here = true;

        let l = lib_of(&store);
        let id = Listing::rows(l)[0];
        let row = Listing::listed(l, id).expect("a row");
        let length = std::time::Duration::from_millis(row.duration_ms);
        let half = length / 2;
        let full = length;
        ui.playback.current = Some(id);

        // Too early: a skip is not a play.
        record_play_if_earned(&mut ui, &ctx, Duration::from_secs(1));
        assert_eq!(
            play_count(&ui, Listing::recording_of(lib_of(&store), id)),
            0,
            "counted a skip"
        );

        record_play_if_earned(&mut ui, &ctx, half);
        assert_eq!(
            play_count(&ui, Listing::recording_of(lib_of(&store), id)),
            1
        );

        // Still playing, later in the same track: it must not count again.
        record_play_if_earned(&mut ui, &ctx, full);
        assert_eq!(
            play_count(&ui, Listing::recording_of(lib_of(&store), id)),
            1,
            "the same track was counted twice"
        );

        // A different track becoming audible clears the guard, so the next one
        // can earn its own play.
        ui.counted_current = false;
        record_play_if_earned(&mut ui, &ctx, full);
        assert_eq!(
            play_count(&ui, Listing::recording_of(lib_of(&store), id)),
            2
        );
    }

    /// A change is durable because a record was appended, and reading the log
    /// **A fresh view counts nothing until it is told the device is ours.**
    ///
    /// The direction of the default is the claim: a forgotten wiring loses a play, which is a
    /// missing number; the other default invents one, and a play count is the thing in this
    /// library that cannot be rebuilt.
    #[test]
    fn a_view_does_not_count_plays_until_it_is_told_to() {
        let store = fixture();
        let ui = ui_of(&store, true);
        assert!(
            !ui.plays_here,
            "a fresh view counts plays, so an attached one double-counts every track"
        );
    }

    /// **An attached view counts no plays** — #257, and the direction of the default is the
    /// point.
    ///
    /// The engine counts its own now, so a view doing it too would count every track twice —
    /// and a play count is the one thing in this library that cannot be rebuilt. `plays_here`
    /// defaults to `false` so a forgotten wiring loses a play rather than inventing one.
    ///
    /// Asserted against the *same* position that counts one in the test above, so this cannot
    /// pass because nothing was earned.
    #[test]
    fn an_attached_view_leaves_the_counting_to_the_engine() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        ui.data_dir = Some(scratch("history-attached"));

        let l = lib_of(&store);
        let id = Listing::rows(l)[0];
        let row = Listing::listed(l, id).expect("a row");
        let length = std::time::Duration::from_millis(row.duration_ms);
        ui.playback.current = Some(id);

        // The instrument: this position *does* earn a play when the device is ours.
        ui.plays_here = true;
        record_play_if_earned(&mut ui, &ctx, length);
        assert_eq!(
            play_count(&ui, Listing::recording_of(lib_of(&store), id)),
            1,
            "the position does not earn a play at all, so the check below proves nothing"
        );

        // Attached, and starting over: the same position must count nothing.
        let mut ui = ui_of(&store, true);
        ui.data_dir = Some(scratch("history-attached-2"));
        ui.playback.current = Some(id);
        ui.plays_here = false;
        record_play_if_earned(&mut ui, &ctx, length);
        assert_eq!(
            play_count(&ui, Listing::recording_of(lib_of(&store), id)),
            0,
            "an attached view counted a play the engine is also counting"
        );
    }

    /// back must reproduce it.
    #[test]
    fn a_change_is_appended_and_folds_back() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_with_history(&store, "history-append");
        ui.plays_here = true;
        let dir = ui.data_dir.clone().unwrap();
        let l = lib_of(&store);
        let id = Listing::rows(l)[0];
        let row = Listing::listed(l, id).expect("a row");
        let length = std::time::Duration::from_millis(row.duration_ms);
        ui.playback.current = Some(id);
        record_play_if_earned(&mut ui, &ctx, length);

        // The old base is never written. Nothing rewrites a whole file, which
        // is what lets two machines share a directory.
        assert!(
            !dir.join("history.toml").exists(),
            "recording must not rewrite a base"
        );

        let device = crate::model::id::Id::derived(b"test");
        let (back, damage) = crate::model::instance::Instance::open(&dir, device, 0);
        assert!(damage.is_empty());
        let recording = Listing::recording_of(lib_of(&store), id).unwrap();
        assert_eq!(
            back.catalogue().plays.get(&recording).copied(),
            Some(1),
            "the play was on disk, under the recording's id"
        );
    }

    /// With nowhere to record — the default until a directory is set — nothing
    /// is counted and nothing is written.
    #[test]
    fn without_a_history_path_nothing_is_recorded() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        let id = Listing::rows(lib_of(&store))[0];
        ui.playback.current = Some(id);
        record_play_if_earned(&mut ui, &ctx, Duration::from_secs(9999));
        assert!(ui.listened.plays.is_empty());
        assert_eq!(ui.desk.current().library.record_count, 0);
    }

    /// **The bug this whole model exists to end.** A file is renumbered, and
    /// its rating is still there — with no `moved` event, no repair pass, and
    /// nothing having noticed the rename at all.
    #[test]
    fn a_rename_cannot_strand_a_rating() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_with_history(&store, "rename");
        let l = lib_of(&store);
        let id = Listing::rows(l)[0];
        let moved_from =
            std::path::PathBuf::from(Listing::playable(l, id).expect("held here").locator);
        ui.playback.current = Some(id);
        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "rate 4");
        assert_eq!(
            stars(&ui, Listing::recording_of(lib_of(&store), id)),
            Some(4)
        );

        // The same audio, renumbered on disk — which is exactly what stranded
        // a four-star rating when history was keyed by path.
        let mut renamed = crate::operations::scan::Holdings::new();
        let moved = store.get(&moved_from).expect("the file").clone();
        renamed.take(
            moved_from.with_file_name("99 renumbered.mp3"),
            moved.mtime,
            moved.size,
            store.tag_at(&moved_from).expect("its tags").clone(),
        );

        // **Same audio, same row.** The id is derived from the bytes, so the
        // rename does not even produce a different one to follow.
        assert_eq!(
            stars(&ui, Listing::recording_of(lib_of(&renamed), id)),
            Some(4),
            "the rating did not follow the audio across a rename"
        );
    }

    /// A clean directory of its own, so tests never see each other's files.
    ///
    /// Uniquely suffixed: tests run in parallel, and two sharing a name raced
    /// between one's `remove_dir_all` and the other's `create_dir_all`.
    fn scratch(name: &str) -> PathBuf {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static N: AtomicUsize = AtomicUsize::new(0);
        let n = N.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("gmuse-ui-{name}-{n}"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn ui_with_history(store: &Scan, name: &str) -> Ui {
        let mut ui = ui_of(store, true);
        let dir = scratch(name);
        let device = crate::model::id::Id::derived(b"test");
        // The desk needs the directory, not just `ui`: flushing is the
        // librarian's, so a desk opened without one records nothing.
        ui.desk = crate::librarian::Desk::open(
            crate::model::instance::Instance::new(device),
            crate::operations::scan::Holdings::default(),
            device,
            0,
            Some(dir.clone()),
        )
        .into_enquiries();
        ui.data_dir = Some(dir);
        ui
    }

    /// **Authorship decides the affordance, and the refusal says why** —
    /// #96.
    ///
    /// An earlier draft said a view is editable when the translation is
    /// unambiguous. That is too permissive: `year>=2015` translates perfectly
    /// well — assert a year — and adding a recording to it must absolutely not
    /// rewrite a release date.
    #[test]
    fn only_an_authored_view_can_be_added_to() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_with_history(&store, "add-to-view");
        ui.set_view(View::Tree);

        let add = |ui: &mut Ui, ctx: &Context<'_>| {
            execute(
                ui,
                ctx,
                Command::Add {
                    target: crate::cmd::AddTarget::View,
                    path: None,
                },
            );
        };

        // Nothing composed: there is no claim to write.
        add(&mut ui, &ctx);
        assert!(ui.status.contains("no fact to write"), "{}", ui.status);

        // **Observed.** Nothing anybody asserts about a duration.
        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "view duration>60");
        add(&mut ui, &ctx);
        assert!(ui.status.contains("observed"), "{}", ui.status);

        // **Correctable, and this is the case the draft got wrong.** A year
        // translates to a fact and must not be written by adding.
        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "view year>=2015");
        add(&mut ui, &ctx);
        assert!(ui.status.contains("read off the world"), "{}", ui.status);

        // **Authored**, and the confirmation names the *fact*, not the list.
        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, r#"view genre="techno""#);
        add(&mut ui, &ctx);
        assert!(ui.status.contains("assign genre techno"), "{}", ui.status);
        assert!(
            !ui.status.contains("add to"),
            "the confirmation hid what it would write: {}",
            ui.status
        );
    }

    /// **And an authored view is actually written to** — the affordance is
    /// not a sentence about a write that never happens.
    ///
    /// #96 says a non-editable view offers no control at all; the corollary is
    /// that an editable one offers a real one. A control that names a fact and
    /// then does nothing is the failure this issue is against, worn as a
    /// success.
    #[test]
    fn adding_to_an_authored_view_writes_the_fact() {
        use crate::model::facet::Described;

        let store = fixture();
        let mut ui = ui_with_history(&store, "add-writes");

        // Seed one row so `genre="techno"` is a view with something in it —
        // otherwise narrowing to an authored view empties the very list the
        // rows would be selected from.
        let seeded = {
            let ctx = ctx_of(&store);
            crate::model::rows::Listing::recording_of(
                ctx.library,
                crate::model::rows::Listing::rows(ctx.library)[0],
            )
            .expect("a fixture row is a recording")
        };
        ui.desk
            .appender()
            .expect("a test desk appends")
            .say(move |log| {
                log.assert_concept(
                    1,
                    Described::Recording(seeded),
                    "genre",
                    "techno",
                    crate::model::reference::Source::TagVariant,
                    crate::model::ingest::Confidence::Matched,
                );
            });
        ui.desk.settled();
        refresh_listened(&mut ui);
        // The librarian is what a facet comparison reads, so the seed has to
        // go through a refold — which is what `main` does on `Stop::Refold`.
        let ctx = refolded(&store, &ui);
        flat_view(&mut ui);

        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, r#"view genre="techno""#);
        execute(
            &mut ui,
            &ctx,
            Command::Add {
                target: crate::cmd::AddTarget::View,
                path: None,
            },
        );

        assert!(ui.status.contains("assign genre techno"), "{}", ui.status);
        let manual = ui.listened.assertions.keys().any(|(subject, _, basis)| {
            *subject == Described::Recording(seeded)
                && *basis == crate::model::reference::Source::Manual
        });
        assert!(
            manual,
            "the affordance named a fact and wrote nothing: {}",
            ui.status
        );
    }

    /// **The way into a view is the register** — `yy` there, `p` here.
    ///
    /// `add-view` could only reach rows already in the view, because the view is what
    /// the cursor walks — so adding to `in="Dance"` re-asserted a membership every row
    /// already had, and the row you actually wanted filed was somewhere else. vim's
    /// answer is the register, and `p` into a composed view is `add-view` of what it
    /// holds.
    #[test]
    fn p_into_a_crate_view_files_the_register() {
        let store = fixture();
        let mut ui = ui_with_history(&store, "put-into-view");
        flat_view(&mut ui);

        // A crate holding one artist, made the way one is made today.
        let ctx = ctx_of(&store);
        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, r#"view artist="Anderson .Paak""#);
        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "collect Paak");
        let ctx = refolded(&store, &ui);
        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "view");

        // A row of somebody else, yanked from the whole library.
        let all = ui.library.sorted().to_vec();
        let stranger = all
            .iter()
            .position(|id| {
                Listing::listed(ctx.library, *id)
                    .is_some_and(|slip| slip.listed().file_under != "Anderson .Paak")
            })
            .expect("a row by somebody other than Paak");
        let yanked = all[stranger];
        set_cursor(&mut ui, stranger);
        press(&mut ui, &ctx, "y y");
        assert_eq!(ui.register, vec![yanked], "{}", ui.status);

        // **The instrument**: the crate view does not hold it, so there is something to put.
        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, r#"view in="Paak""#);
        let before = ui.library.len();
        assert!(before > 0, "the crate is empty: {}", ui.status);
        assert!(
            !ui.library.sorted().contains(&yanked),
            "the yanked row is already in the crate"
        );

        press(&mut ui, &ctx, "p");
        assert!(
            ui.status.contains("put in the Paak collection 1"),
            "{}",
            ui.status
        );
        assert_eq!(
            ui.stop,
            Some(Stop::Refold),
            "the view was not asked to refold"
        );

        // After the refold `main` does, the view holds it.
        let ctx = refolded(&store, &ui);
        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, r#"view in="Paak""#);
        assert_eq!(ui.library.len(), before + 1, "{}", ui.status);
        assert!(
            ui.library.sorted().contains(&yanked),
            "the put row is not in the crate"
        );
    }

    /// **`dd` takes a row out of a crate by retracting the entry, and `p` is the undo.**
    ///
    /// The retraction names the key the entry *has*, not the key a fresh one would get:
    /// the crate here was filled by `:collect`, which spreads no keys for a set, but the
    /// 6,311 entries the folder pass seeded are not all at that key and a `dd` that
    /// missed them would report a removal it did not make.
    #[test]
    fn dd_in_a_crate_view_retracts_the_entry_and_p_puts_it_back() {
        let store = fixture();
        let mut ui = ui_with_history(&store, "dd-in-view");
        flat_view(&mut ui);

        let ctx = ctx_of(&store);
        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, r#"view artist="Anderson .Paak""#);
        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "collect Paak");
        let ctx = refolded(&store, &ui);
        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, r#"view in="Paak""#);
        let before = ui.library.len();
        assert!(before >= 1, "the crate is empty: {}", ui.status);
        set_cursor(&mut ui, 0);
        let gone = ui.library.sorted()[0];

        press(&mut ui, &ctx, "d d");
        assert!(
            ui.status.contains("took out of the Paak collection 1"),
            "{}",
            ui.status
        );
        assert_eq!(ui.register, vec![gone], "dd did not cut into the register");

        let ctx = refolded(&store, &ui);
        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, r#"view in="Paak""#);
        assert_eq!(ui.library.len(), before - 1, "the entry was not retracted");
        assert!(!ui.library.sorted().contains(&gone));

        // And back, which is what makes `dd` safe to press.
        press(&mut ui, &ctx, "p");
        let ctx = refolded(&store, &ui);
        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, r#"view in="Paak""#);
        assert_eq!(ui.library.len(), before, "p did not put it back");
    }

    /// **`dd` out of a concept view rules the concept out, and says so.**
    ///
    /// Not a delete — `query-language.md` §4: the log merges by union, so a deleted
    /// assertion returns on the next sync. `ConceptRetracted` by a person shadows it and
    /// outranks the import that made it (#96).
    #[test]
    fn dd_in_a_genre_view_rules_the_concept_out() {
        use crate::model::facet::Described;

        let store = fixture();
        let mut ui = ui_with_history(&store, "dd-genre");
        let seeded = {
            let ctx = ctx_of(&store);
            Listing::recording_of(ctx.library, Listing::rows(ctx.library)[0])
                .expect("a fixture row is a recording")
        };
        ui.desk
            .appender()
            .expect("a test desk appends")
            .say(move |log| {
                log.assert_concept(
                    1,
                    Described::Recording(seeded),
                    "genre",
                    "techno",
                    crate::model::reference::Source::TagVariant,
                    crate::model::ingest::Confidence::Matched,
                );
            });
        ui.desk.settled();
        refresh_listened(&mut ui);
        let ctx = refolded(&store, &ui);
        flat_view(&mut ui);

        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, r#"view genre="techno""#);
        assert_eq!(
            ui.library.len(),
            1,
            "the seed is not in the view: {}",
            ui.status
        );
        set_cursor(&mut ui, 0);

        press(&mut ui, &ctx, "d d");
        assert!(
            ui.status.contains("ruled out genre techno for 1"),
            "{}",
            ui.status
        );

        let ctx = refolded(&store, &ui);
        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, r#"view genre="techno""#);
        assert_eq!(ui.library.len(), 0, "the concept was not ruled out");
    }

    /// **The refusals are `add-view`'s, said the other way round** — and the library
    /// itself, with nothing composed, has no list to put into or take out of.
    #[test]
    fn p_and_dd_in_the_tree_refuse_by_name() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_with_history(&store, "tree-refusals");
        flat_view(&mut ui);
        set_cursor(&mut ui, 0);
        press(&mut ui, &ctx, "y y");
        assert!(!ui.register.is_empty(), "nothing yanked: {}", ui.status);

        press(&mut ui, &ctx, "p");
        assert!(ui.status.contains("projection"), "{}", ui.status);
        press(&mut ui, &ctx, "d d");
        assert!(ui.status.contains("projection"), "{}", ui.status);

        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "view year>=2015");
        press(&mut ui, &ctx, "d d");
        assert!(
            ui.status.contains("not by removing"),
            "a correctable field was not refused by name: {}",
            ui.status
        );
        press(&mut ui, &ctx, "p");
        assert!(ui.status.contains("not by adding"), "{}", ui.status);
    }

    /// **`yy` on a node yanks everything under it**, as `a` and `e` already read the tree.
    #[test]
    fn yy_on_an_artist_node_yanks_the_artist() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        ui.set_view(View::Tree);
        let under = ui.tree.tracks_for(&ui.library).len();
        assert!(under > 1, "the cursor is not on a multi-track node");

        press(&mut ui, &ctx, "y y");
        assert_eq!(ui.register.len(), under, "{}", ui.status);
    }

    /// **A bare `:view` takes the whole composition apart, crates included.**
    ///
    /// It called `clear_predicates`, which is `:filter`'s clear and keeps `in=` and
    /// `saved=` by design — so `:view in="Dance"` then `:view` drew Dance again while
    /// saying `view: all`. The existing tests of the clear only ever composed a `Where`
    /// term, which is the one it did drop.
    #[test]
    fn a_bare_view_clears_a_crate_term_too() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        let everything = ui.library.len();

        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, r#"view in="Paak""#);
        assert!(
            !ui.composed.is_empty(),
            "the instrument: nothing was composed"
        );
        assert_ne!(
            ui.library.len(),
            everything,
            "in= did not narrow: {}",
            ui.status
        );

        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "view");
        assert!(
            ui.composed.is_empty(),
            "the crate term survived: {}",
            ui.composed.label()
        );
        assert_eq!(ui.library.len(), everything, "{}", ui.status);
        assert!(ui.status.starts_with("view: all"), "{}", ui.status);
    }

    /// **Dropping a term that is not there says so**, rather than redrawing the same
    /// list under a message that reads as success.
    #[test]
    fn dropping_a_term_that_is_not_there_says_so() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);

        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, r#"view in="Paak""#);
        let label = ui.composed.label();

        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "view drop 2");
        assert!(ui.status.contains("no term 2"), "{}", ui.status);
        assert_eq!(ui.composed.label(), label, "something was dropped anyway");

        // The one that is there goes.
        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "view drop 1");
        assert!(ui.composed.is_empty(), "{}", ui.status);

        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "view drop 1");
        assert!(ui.status.contains("nothing composed"), "{}", ui.status);
    }

    /// **A level with nothing to climb is refused by name** — #79.
    ///
    /// The hierarchy is curated separately from the concepts, so asking for
    /// `genre@1` before any narrower-of edge exists is the ordinary mistake —
    /// and it would draw *exactly* the tree `genre` draws. A grouping that
    /// silently does nothing is the failure this project keeps naming.
    #[test]
    fn a_hierarchy_level_with_no_hierarchy_says_so() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);

        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "view levels genre@1,album");
        assert!(ui.status.contains("no hierarchy yet"), "{}", ui.status);
        assert_eq!(
            ui.levels(),
            crate::shelf::Levels::default(),
            "it was applied anyway"
        );
    }

    /// **Many-valued dimensions do not sum, and the count says so** —
    /// `domain-model.md` §5, #79.
    #[test]
    fn a_multi_valued_grouping_says_its_count_is_not_a_partition() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);

        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "view levels genre,album");
        assert!(ui.status.contains("do not sum"), "{}", ui.status);
    }

    /// **`q` does not quit; `:q` does.**
    ///
    /// cmus binds `q`, and a single unmodified letter beside `n` and `p` is
    /// one slip from ending a session. The session is restored next launch so
    /// nothing is lost, but that is not the same as nothing having happened.
    #[test]
    fn quitting_takes_a_colon() {
        let store = fixture();
        let ctx = ctx_of(&store);

        let mut ui = ui_of(&store, true);
        press(&mut ui, &ctx, "q");
        assert!(!ui.quit, "a single keystroke ended the session");

        // And in transport, whose keymap is closed and where `q` also was.
        execute(&mut ui, &ctx, Command::Mode(crate::cmd::Mode::Transport));
        press(&mut ui, &ctx, "q");
        assert!(!ui.quit, "transport still quits on a keystroke");
        press(&mut ui, &ctx, "escape");

        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "q");
        assert!(ui.quit, "`:q` did not quit");
    }

    /// **`K` over a row opens the panel on its recording** — #126.
    ///
    /// Not on the copy. The row is the bytes, and almost everything worth
    /// reading is about the performance.
    #[test]
    fn k_looks_up_the_row_under_the_cursor() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        flat_view(&mut ui);

        let copy = ui.selected_track(&ctx).expect("a row under the cursor");
        press(&mut ui, &ctx, "K");
        assert_eq!(ui.view(), View::Info);
        assert_eq!(
            ui.focus.last().copied(),
            Some(crate::model::focus::Focus::Recording(
                crate::model::rows::Listing::recording_of(ctx.library, copy).expect("a recording")
            )),
            "it opened on the copy rather than the performance"
        );

        // And it draws what the library says, not an empty frame.
        let out = render(&ui, &ctx, 90, 24);
        assert!(out.contains("recording"), "{out}");
        assert!(
            out.contains("said about it") || out.contains("where it sits"),
            "{out}"
        );
    }

    /// **The panel draws a window, and the cursor stays in it** — the K-over-an-artist lag.
    ///
    /// `draw_info` built a `ListItem` for every line of the page and let the widget pick
    /// the offset; an artist with 9,400 history rows was 9,400 `format!`s a frame. It
    /// draws a screenful now, which means the offset is `Scroll::window`'s — and a window
    /// that forgot to scroll would draw the head with the cursor somewhere below the pane.
    #[test]
    fn the_panel_scrolls_over_a_window() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        flat_view(&mut ui);
        let copy = ui.selected_track(&ctx).expect("a row under the cursor");
        let recording =
            crate::model::rows::Listing::recording_of(ctx.library, copy).expect("a recording");

        // A page longer than any screen: many facts about one recording.
        ui.desk
            .appender()
            .expect("a test desk appends")
            .say(move |log| {
                for n in 0..80 {
                    log.rate(1_000 + n, recording, Some((n % 5) as u8 + 1));
                }
            });
        ui.desk.settled();
        // The history section is folded by default; the long page is behind it.
        ui.info_folded.remove(crate::model::about::FACTS);
        press(&mut ui, &ctx, "K");
        assert_eq!(ui.view(), View::Info);
        let total = current_len(&ui, &ctx);
        assert!(
            total > 60,
            "only {total} lines — the page is not longer than a screen"
        );

        // The head line, exactly as it is drawn: the title, then the kind.
        let head = {
            let about = info_about(&ui, &ctx).expect("a page");
            format!("  {}   {}", about.title, about.kind)
        };

        // At the top: the head is on screen and the cursor is visible.
        let out = render(&ui, &ctx, 90, 14);
        assert!(
            out.contains(&head),
            "the head is not drawn at the top:\n{out}"
        );
        assert!(
            highlighted(&ui, &ctx, 90, 14).is_some(),
            "no selection is visible at the top"
        );

        // At the bottom: the window moved, so the head is gone and the cursor is still in view.
        press(&mut ui, &ctx, "G");
        assert_eq!(ui.info_sel + 1, total, "`G` did not reach the last line");
        let out = render(&ui, &ctx, 90, 14);
        assert!(
            !out.contains(&head),
            "the head is still drawn with the cursor at the end — the window did not scroll:\n{out}"
        );
        assert!(
            highlighted(&ui, &ctx, 90, 14).is_some(),
            "the cursor scrolled out of the window:\n{out}"
        );

        // And back: `gg` scrolls up again, which a rule that only ever scrolls down would not.
        press(&mut ui, &ctx, "g g");
        let out = render(&ui, &ctx, 90, 14);
        assert!(
            out.contains(&head),
            "scrolling back did not redraw the head:\n{out}"
        );
    }

    /// **`K` over an artist row opens the artist**, not the first track under it.
    ///
    /// The cursor was resolved through `selected_track`, which is `x`'s question — a
    /// closed album plays from the top — and answered `K` over Aphex Twin with the page
    /// of whatever track happened to be first. The artist's own page was reachable only
    /// as `:info artist "…"`.
    #[test]
    fn k_on_an_artist_row_opens_the_artist() {
        use crate::model::focus::Focus;
        use crate::ui::tree::Row;

        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        ui.set_view(View::Tree);
        let Some(Row::Artist { display, .. }) = ui.tree.here(&ui.library) else {
            panic!("the cursor is not on an artist row");
        };

        press(&mut ui, &ctx, "K");
        assert_eq!(ui.view(), View::Info, "{}", ui.status);
        assert!(
            matches!(ui.focus.last(), Some(Focus::Artist(_))),
            "it opened {:?} rather than the artist",
            ui.focus.last()
        );
        let about = info_about(&ui, &ctx).expect("a page");
        assert_eq!(about.title, display, "it opened a different artist");
    }

    /// **`K` over an album row opens its release group**, reached through the record the
    /// first track is on — a title is not an identity and cannot be looked up.
    #[test]
    fn k_on_an_album_row_opens_its_release_group() {
        use crate::model::focus::Focus;
        use crate::ui::tree::Row;

        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        ui.set_view(View::Tree);
        // Open the artist and step onto its first album.
        press(&mut ui, &ctx, "o");
        press(&mut ui, &ctx, "j");
        let Some(Row::Album { display, .. }) = ui.tree.here(&ui.library) else {
            panic!(
                "the cursor is not on an album row: {:?}",
                ui.tree.here(&ui.library)
            );
        };

        press(&mut ui, &ctx, "K");
        assert_eq!(ui.view(), View::Info, "{}", ui.status);
        assert!(
            matches!(ui.focus.last(), Some(Focus::ReleaseGroup(_))),
            "it opened {:?} rather than the record",
            ui.focus.last()
        );
        let about = info_about(&ui, &ctx).expect("a page");
        assert_eq!(about.title, display, "it opened a different record");
    }

    /// **A node is what its level says it is.** The tree's `Artist` row is the outer key,
    /// and under `levels genre,album` that is a concept — so `K` opens the concept.
    #[test]
    fn k_on_a_genre_node_opens_the_concept() {
        use crate::model::facet::Described;
        use crate::model::focus::Focus;
        use crate::ui::tree::Row;

        let store = fixture();
        let mut ui = ui_with_history(&store, "k-genre");
        // The fixture says no genre of anything, so one is said here — otherwise the only
        // node is the stand-in and the test could not tell a concept page from nothing.
        let seeded = {
            let ctx = ctx_of(&store);
            Listing::recording_of(ctx.library, Listing::rows(ctx.library)[0])
                .expect("a fixture row is a recording")
        };
        ui.desk
            .appender()
            .expect("a test desk appends")
            .say(move |log| {
                log.assert_concept(
                    1,
                    Described::Recording(seeded),
                    "genre",
                    "techno",
                    crate::model::reference::Source::Manual,
                    crate::model::ingest::Confidence::Confirmed,
                );
            });
        ui.desk.settled();
        refresh_listened(&mut ui);
        let ctx = refolded(&store, &ui);
        ui.set_view(View::Tree);
        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "view levels genre,album");
        assert!(
            ui.library.artist_count() > 1,
            "no genre node beside the stand-in: {}",
            ui.status
        );

        // **The stand-in first.** Rows with no genre sit under "Nothing said", which is
        // a node and not a term, and `K` there has to say so rather than look one up.
        let is_stand_in = |ui: &Ui| {
            matches!(ui.tree.here(&ui.library), Some(Row::Artist { display, .. })
                if display == crate::model::tree::NOTHING_SAID)
        };
        if is_stand_in(&ui) {
            press(&mut ui, &ctx, "K");
            assert_ne!(ui.view(), View::Info, "it opened a page for the stand-in");
            assert!(ui.status.contains("nothing is said"), "{}", ui.status);
            press(&mut ui, &ctx, "j");
        }
        assert!(
            !is_stand_in(&ui) && matches!(ui.tree.here(&ui.library), Some(Row::Artist { .. })),
            "the cursor is not on a genre node: {:?}",
            ui.tree.here(&ui.library)
        );

        press(&mut ui, &ctx, "K");
        assert_eq!(ui.view(), View::Info, "{}", ui.status);
        assert!(
            matches!(ui.focus.last(), Some(Focus::Concept(_))),
            "it opened {:?} rather than the concept",
            ui.focus.last()
        );
    }

    /// **A level the library has no page for is refused by name**, rather than `K`
    /// quietly opening a track instead.
    #[test]
    fn k_on_a_year_node_says_a_year_has_no_page() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        ui.set_view(View::Tree);
        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "view levels year,album");

        press(&mut ui, &ctx, "K");
        assert_ne!(ui.view(), View::Info, "it opened something anyway");
        assert!(ui.status.contains("has no page"), "{}", ui.status);
    }

    /// Put the tree's cursor on the artist node called `name`.
    fn onto_artist(ui: &mut Ui, ctx: &Context<'_>, name: &str) {
        use crate::ui::tree::Row;
        ui.set_view(View::Tree);
        ui.set_levels(crate::shelf::Levels::default());
        rebuild_library(ui, ctx);
        press(ui, ctx, "g g");
        for _ in 0..200 {
            if matches!(ui.tree.here(&ui.library), Some(Row::Artist { display, .. }) if display == name)
            {
                return;
            }
            press(ui, ctx, "j");
        }
        panic!("no artist row called {name:?}");
    }

    /// The `filed in` rows on the open page: `(label, crate name)`.
    fn filed_in(ui: &Ui, ctx: &Context<'_>) -> Vec<(String, String)> {
        use crate::model::about::Row;
        use crate::model::focus::Focus;
        let about = info_about(ui, ctx).expect("a page");
        about
            .sections
            .iter()
            .filter(|s| s.title == "filed in")
            .flat_map(|s| &s.rows)
            .filter_map(|r| match r {
                Row::Link {
                    label,
                    name,
                    to: Focus::Collection(_),
                } => Some((label.clone(), name.clone())),
                _ => None,
            })
            .collect()
    }

    /// **An artist's page says which crates hold how many of their recordings.**
    ///
    /// One recording is in a crate or not; an artist is in one to the extent their
    /// recordings are, and a tick would be a lie in either direction. The fraction is the
    /// section, and the section is where filing an artist is seen.
    #[test]
    fn the_artist_page_says_which_crates_hold_how_many() {
        let store = fixture();
        let mut ui = ui_with_history(&store, "filed-fraction");
        let ctx = ctx_of(&store);

        // One of Paak's tracks into a crate, from the flat list.
        flat_view(&mut ui);
        let all = ui.library.sorted().to_vec();
        let paak = all
            .iter()
            .position(|id| {
                Listing::listed(ctx.library, *id)
                    .is_some_and(|slip| slip.listed().file_under == "Anderson .Paak")
            })
            .expect("a Paak row");
        set_cursor(&mut ui, paak);
        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "file Half");
        assert!(
            ui.status.contains("filed 1 recording in Half — new crate"),
            "{}",
            ui.status
        );

        let ctx = refolded(&store, &ui);
        onto_artist(&mut ui, &ctx, "Anderson .Paak");
        let of = ui.tree.tracks_for(&ui.library).len();
        assert!(
            of > 1,
            "the instrument: Paak has one track, so no fraction can show"
        );
        press(&mut ui, &ctx, "K");
        assert_eq!(ui.view(), View::Info, "{}", ui.status);
        let filed = filed_in(&ui, &ctx);
        assert_eq!(
            filed,
            vec![(format!("1 of {of}"), "Half".to_string())],
            "the page did not say how much of the artist is filed"
        );
    }

    /// **Filing into a crate refolds once it is in the fold, not before** — #326.
    ///
    /// Locally the write lands in this view's fold, so it refolds to show it. Attached, it
    /// was proposed, and the engine's `library` event is what refolds: refolding straight
    /// away read a fold without the crate and then paid again when the event came. The
    /// local half is the instrument — the same gesture must be seen to ask for a refold.
    #[test]
    fn a_proposed_filing_leaves_the_refold_to_the_engine() {
        let store = fixture();
        let ctx = ctx_of(&store);

        let mut local = ui_with_history(&store, "file-local");
        onto_artist(&mut local, &ctx, "Anderson .Paak");
        file_into(&mut local, &ctx, "Fresh");
        assert_eq!(local.stop, Some(Stop::Refold), "{}", local.status);

        let mut attached = ui_with_history(&store, "file-attached");
        let dir = attached.data_dir.clone().expect("a data dir");
        attached.desk = crate::librarian::Desk::read_only(
            Default::default(),
            crate::model::id::Id::derived(b"attached"),
            0,
            dir,
        )
        .into_enquiries();
        onto_artist(&mut attached, &ctx, "Anderson .Paak");
        file_into(&mut attached, &ctx, "Fresh");
        assert_eq!(
            attached.stop, None,
            "refolded before the engine said it landed"
        );
    }

    /// **`a` in the panel files what the page stands for into a picked crate**, and a name
    /// nobody has used makes one.
    #[test]
    fn a_in_the_panel_files_the_page_into_a_picked_crate() {
        let store = fixture();
        let mut ui = ui_with_history(&store, "panel-file");
        let ctx = ctx_of(&store);
        onto_artist(&mut ui, &ctx, "Anderson .Paak");
        let of = ui.tree.tracks_for(&ui.library).len();
        press(&mut ui, &ctx, "K");
        assert_eq!(ui.view(), View::Info, "{}", ui.status);
        assert!(filed_in(&ui, &ctx).is_empty(), "already filed somewhere");

        press(&mut ui, &ctx, "a");
        let picker = ui.picker.as_ref().expect("no picker opened");
        assert!(picker.title().starts_with("file in"), "{}", picker.title());
        // Nothing exists yet, so the typed name is the only candidate, and it is new.
        type_line(&mut ui, &ctx, "Fresh");
        assert!(ui.picker.is_none(), "the pick did not close the picker");
        assert!(
            ui.status
                .contains("filed Anderson .Paak in Fresh — new crate")
                && ui.status.contains(&format!("({of} recording")),
            "{}",
            ui.status
        );

        // The page shows it once the fold does — `main` refolds on `Stop::Refold` and
        // `refresh_library` drops the page cache — and the crate holds the artist.
        assert_eq!(ui.stop, Some(Stop::Refold), "nothing asked for a refold");
        let ctx = refolded(&store, &ui);
        refresh_library(&mut ui, &ctx);
        assert_eq!(
            filed_in(&ui, &ctx),
            vec![(format!("{of} of {of}"), "Fresh".to_string())]
        );
        press(&mut ui, &ctx, "escape");
        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, r#"view in="Fresh""#);
        assert_eq!(ui.library.len(), of, "{}", ui.status);

        // **And an existing crate is offered, not re-made.** The second pick names the
        // same crate; the status says nothing about it being new.
        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "view");
        onto_artist(&mut ui, &ctx, "Anderson .Paak");
        press(&mut ui, &ctx, "K");
        press(&mut ui, &ctx, "a");
        let offered: Vec<String> = ui
            .picker
            .as_ref()
            .expect("no picker")
            .shown
            .iter()
            // The kind is the category now (#421), and the count the detail.
            .map(|c| {
                format!(
                    "{} · {} · {}",
                    c.label,
                    c.category.as_deref().unwrap_or(""),
                    c.detail
                )
            })
            .collect();
        assert!(
            offered
                .iter()
                .any(|o| o == &format!("Fresh · crate · {of}")),
            "the crate was not offered with its count: {offered:?}"
        );
        type_line(&mut ui, &ctx, "Fresh");
        assert!(!ui.status.contains("new crate"), "{}", ui.status);
    }

    /// **`dd` on a `filed in` row takes the page's subject out of that crate** — every
    /// recording it covers, by the key each entry has.
    #[test]
    fn dd_on_a_filed_in_row_unfiles_the_page() {
        let store = fixture();
        let mut ui = ui_with_history(&store, "panel-unfile");
        let ctx = ctx_of(&store);
        onto_artist(&mut ui, &ctx, "Anderson .Paak");
        let of = ui.tree.tracks_for(&ui.library).len();
        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "file Box");
        let ctx = refolded(&store, &ui);
        onto_artist(&mut ui, &ctx, "Anderson .Paak");
        press(&mut ui, &ctx, "K");
        assert_eq!(
            filed_in(&ui, &ctx).len(),
            1,
            "the instrument: nothing to unfile"
        );

        // Onto the filed-in row.
        let about = info_about(&ui, &ctx).expect("a page");
        let at = info_lines(&ui, &about)
            .iter()
            .position(|l| {
                matches!(
                    l,
                    InfoLine::Row(crate::model::about::Row::Link {
                        to: crate::model::focus::Focus::Collection(_),
                        ..
                    })
                )
            })
            .expect("no filed-in row");
        ui.info_sel = at;
        press(&mut ui, &ctx, "d d");
        assert!(
            ui.status.contains("took Anderson .Paak out of Box")
                && ui.status.contains(&format!("({of} recording")),
            "{}",
            ui.status
        );

        assert_eq!(ui.stop, Some(Stop::Refold), "nothing asked for a refold");
        let ctx = refolded(&store, &ui);
        refresh_library(&mut ui, &ctx);
        assert!(
            filed_in(&ui, &ctx).is_empty(),
            "the page still shows the crate"
        );
        press(&mut ui, &ctx, "escape");
        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, r#"view in="Box""#);
        assert_eq!(
            ui.library.len(),
            0,
            "the crate still holds the artist: {}",
            ui.status
        );
    }

    /// **Only a filing can be unfiled**, and the other rows say what they are.
    #[test]
    fn dd_in_the_panel_refuses_rows_that_are_not_filings() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_with_history(&store, "panel-dd-refuse");
        flat_view(&mut ui);
        press(&mut ui, &ctx, "K");
        let about = info_about(&ui, &ctx).expect("a page");
        let lines = info_lines(&ui, &about);

        let header = lines
            .iter()
            .position(|l| matches!(l, InfoLine::Header { .. }))
            .expect("a heading");
        ui.info_sel = header;
        press(&mut ui, &ctx, "d d");
        assert!(ui.status.contains("not a heading"), "{}", ui.status);

        let fact = lines
            .iter()
            .position(|l| matches!(l, InfoLine::Row(crate::model::about::Row::Fact { .. })))
            .expect("a fact");
        ui.info_sel = fact;
        press(&mut ui, &ctx, "d d");
        assert!(ui.status.contains("only a `filed in` row"), "{}", ui.status);
    }

    /// **`:file` from the tree files the node**, the same rows `a` and `e` read — and a
    /// playlist is not a crate.
    #[test]
    fn file_from_the_tree_files_the_node_and_refuses_a_playlist() {
        let store = fixture();
        let mut ui = ui_with_history(&store, "tree-file");
        let ctx = ctx_of(&store);
        onto_artist(&mut ui, &ctx, "Anderson .Paak");
        let of = ui.tree.tracks_for(&ui.library).len();

        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "file Tree");
        assert!(
            ui.status
                .contains(&format!("filed {of} recordings in Tree — new crate")),
            "{}",
            ui.status
        );
        // **Written, not only said.** A status line naming a fact is the cheapest thing
        // to get right; the crate holding the rows is the claim.
        let ctx = refolded(&store, &ui);
        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, r#"view in="Tree""#);
        assert_eq!(
            ui.library.len(),
            of,
            "the crate does not hold the node: {}",
            ui.status
        );
        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "view");

        new_playlist(&mut ui, &ctx, "mix");
        onto_artist(&mut ui, &ctx, "Anderson .Paak");
        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "file mix");
        assert!(ui.status.contains("is a playlist"), "{}", ui.status);
    }

    /// **Enter follows, `^o` comes back, and the trail says where you are** —
    /// #127. The step that makes it a browser rather than a page.
    #[test]
    fn following_a_link_pushes_and_coming_back_pops() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        flat_view(&mut ui);
        press(&mut ui, &ctx, "K");
        let started = ui.focus.clone();
        assert_eq!(started.len(), 1);

        // Down to the first row that goes somewhere, and follow it.
        let about = info_about(&ui, &ctx).expect("a focus");
        let at = info_lines(&ui, &about)
            .iter()
            .position(|l| matches!(l, InfoLine::Row(crate::model::about::Row::Link { .. })))
            .expect("no link on the page");
        ui.info_sel = at;
        press(&mut ui, &ctx, "enter");
        assert_eq!(ui.focus.len(), 2, "enter did not follow");
        assert_eq!(
            ui.info_sel, 0,
            "the cursor kept a position from the last page"
        );

        press(&mut ui, &ctx, "^o");
        assert_eq!(ui.focus, started, "^o did not come back");
    }

    /// **`^o` past the beginning leaves the panel** — the way in is the way
    /// out.
    #[test]
    fn coming_back_past_the_first_step_closes_the_panel() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        flat_view(&mut ui);
        press(&mut ui, &ctx, "K");
        assert_eq!(ui.view(), View::Info);

        press(&mut ui, &ctx, "^o");
        assert_eq!(ui.view(), View::Tree, "it stayed on an empty panel");
        assert!(ui.focus.is_empty());
    }

    /// **A row with nothing to follow says so**, rather than reading as a
    /// broken link.
    #[test]
    fn enter_on_a_fact_says_there_is_nothing_to_follow() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        flat_view(&mut ui);
        press(&mut ui, &ctx, "K");

        let about = info_about(&ui, &ctx).expect("a focus");
        let at = info_lines(&ui, &about)
            .iter()
            .position(|l| matches!(l, InfoLine::Row(crate::model::about::Row::Fact { .. })))
            .expect("no fact on the page");
        ui.info_sel = at;
        let deep = ui.focus.len();
        press(&mut ui, &ctx, "enter");
        assert_eq!(ui.focus.len(), deep, "a fact was followed");
        assert!(ui.status.contains("nothing to follow"), "{}", ui.status);
    }

    /// **Enter on a header folds it**, and the fold is by name — so it holds
    /// as the reader walks around rather than resetting per page.
    #[test]
    fn enter_on_a_section_header_folds_it() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        flat_view(&mut ui);
        press(&mut ui, &ctx, "K");

        ui.info_sel = 0;
        let about = info_about(&ui, &ctx).expect("a focus");
        let first = about.sections[0].title.to_string();
        let open = info_lines(&ui, &about).len();

        press(&mut ui, &ctx, "enter");
        assert!(ui.info_folded.contains(&first), "nothing folded");
        assert!(info_lines(&ui, &about).len() < open);

        press(&mut ui, &ctx, "enter");
        assert!(!ui.info_folded.contains(&first), "it did not unfold again");
        // **The fact log stays folded**, because it started that way (#128) —
        // this is about the section under the cursor, not about the set.
        assert!(ui.info_folded.contains(crate::model::about::FACTS));
    }

    /// **A cycle is ordinary and must be survivable, not prevented** — a
    /// recording leads to a genre which leads back to the recording, and
    /// there is nothing wrong with that.
    #[test]
    fn walking_in_a_circle_is_allowed_and_bounded() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        flat_view(&mut ui);
        press(&mut ui, &ctx, "K");
        let here = *ui.focus.last().expect("a focus");

        for _ in 0..(DEEPEST * 2) {
            ui.focus.push(here);
            if ui.focus.len() > DEEPEST {
                ui.focus.remove(0);
            }
        }
        assert!(ui.focus.len() <= DEEPEST, "the path grew without bound");
        // And the trail still says something rather than running off the line.
        let trail = breadcrumb(&ui, &ctx);
        assert!(
            trail.contains("more"),
            "a long path was not elided: {trail}"
        );
    }

    #[test]
    fn info_reaches_a_thing_by_name() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);

        // An artist, by part of the name — nobody types the whole credit.
        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, r#"info artist="Ferrell""#);
        assert_eq!(ui.view(), View::Info, "{}", ui.status);
        assert!(
            matches!(ui.focus.last(), Some(crate::model::focus::Focus::Artist(_))),
            "{:?}",
            ui.focus
        );
        let out = render(&ui, &ctx, 90, 20);
        assert!(out.contains("Ferrell"), "{out}");
    }

    /// **It does not choose — it offers** (#130). Looking at candidates and
    /// picking one is what a picker is, and #119's rule is that nothing
    /// guesses on your behalf.
    #[test]
    fn a_name_matching_several_offers_the_choice() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);

        // Every fixture artist contains an "a" somewhere.
        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, r#"info artist="a""#);
        assert_ne!(ui.view(), View::Info, "it picked one");

        let picker = ui.picker.as_ref().expect("no picker offered");
        assert!(picker.shown.len() > 1, "{:?}", picker.shown);
        assert!(
            picker.shown.iter().all(|c| matches!(
                c.chosen,
                crate::ui::picker::Chosen::Run(Command::Info(Some(crate::cmd::Named::Exactly(_))))
            )),
            "the candidates do not lead anywhere"
        );
        assert!(picker.title().contains("artist"), "{}", picker.title());
    }

    /// **Picking one opens the panel on it** — the point of offering.
    #[test]
    fn picking_from_the_offer_looks_at_what_was_picked() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, r#"info artist="a""#);

        let wanted = match ui.picker.as_ref().expect("a picker").shown[0].chosen {
            crate::ui::picker::Chosen::Run(Command::Info(Some(crate::cmd::Named::Exactly(
                focus,
            )))) => focus,
            ref other => panic!("not a focus: {other:?}"),
        };
        press(&mut ui, &ctx, "enter");
        assert!(ui.picker.is_none(), "the picker stayed open");
        assert_eq!(ui.view(), View::Info);
        assert_eq!(ui.focus.last(), Some(&wanted));
    }

    /// **A handed-over set has no predicate half.** These are not rows, so
    /// reading part of the input as a filter would silently drop it.
    #[test]
    fn typing_in_the_offer_narrows_by_name_alone() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, r#"info artist="a""#);

        let all = ui.picker.as_ref().expect("a picker").shown.len();
        for c in "ferrell".chars() {
            press(&mut ui, &ctx, &c.to_string());
        }
        let picker = ui.picker.as_ref().expect("still open");
        assert!(picker.predicate.is_none(), "{:?}", picker.predicate);
        assert!(picker.shown.len() < all, "typing narrowed nothing");
    }

    /// A name nothing answers to says so rather than opening an empty page.
    #[test]
    fn a_name_nothing_matches_says_nothing_by_that_name() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, r#"info artist="Ozric Tentacles""#);
        assert!(ui.status.contains("no artist called"), "{}", ui.status);
        assert_ne!(ui.view(), View::Info);
    }

    /// **A saved view is a definition, not a thing** — what it names has a
    /// page; the name does not. #96 said the same about adding to one.
    #[test]
    fn a_saved_view_is_not_something_to_look_up() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, r#"info saved="mornings""#);
        assert!(ui.status.contains("definition"), "{}", ui.status);
    }

    /// `:info` with no argument is the row under the cursor — what `K` does.
    #[test]
    fn info_with_no_argument_is_the_row_under_the_cursor() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        flat_view(&mut ui);
        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "info");
        assert_eq!(ui.view(), View::Info);
        assert!(matches!(
            ui.focus.last(),
            Some(crate::model::focus::Focus::Recording(_))
        ));
    }

    /// **Enter accepts the match you are looking at**, as in vim.
    ///
    /// `incsearch` has already moved the cursor to it, and running the search
    /// again from there jumped one past — so `/bur` previewed the first Burial
    /// and `Enter` took you to the second. `n` is how you go to the next one.
    #[test]
    fn enter_keeps_the_match_the_preview_landed_on() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        flat_view(&mut ui);

        press(&mut ui, &ctx, "/");
        for c in "the".chars() {
            press(&mut ui, &ctx, &c.to_string());
        }
        let previewed = current_cursor(&ui);
        press(&mut ui, &ctx, "enter");
        assert_eq!(
            current_cursor(&ui),
            previewed,
            "enter jumped past the match it was showing"
        );

        // And the search is remembered, so `n` still goes to the next.
        press(&mut ui, &ctx, "n");
        assert_ne!(current_cursor(&ui), previewed, "`n` did not advance");
    }

    /// **The tree paints what a search matched**, like every other list.
    ///
    /// `list::highlighted` says in its own doc that it is one helper "so the
    /// tree and the flat lists highlight", and the tree was the one that never
    /// called it — so `/` moved the cursor and left you to work out why.
    #[test]
    fn the_tree_paints_the_match() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);

        // An artist row, so the match is on the tree's own label rather than
        // on a track line — which is the half that was never painted.
        //
        // **A needle matching more than one row**, because the selected row is
        // painted end to end by the selection style and its match cannot show
        // through — which `list::highlighted` says of itself. One match, on
        // the row the cursor just moved to, would paint nothing and prove
        // nothing.
        press(&mut ui, &ctx, "/");
        for c in "artist".chars() {
            press(&mut ui, &ctx, &c.to_string());
        }
        press(&mut ui, &ctx, "enter");

        let painted = |ui: &Ui| {
            let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(60, 12))
                .expect("a terminal");
            term.draw(|f| draw(f, ui, &ctx)).expect("a frame");
            let buf = term.backend().buffer().clone();
            (0..12u16)
                .flat_map(|y| (0..60u16).map(move |x| (x, y)))
                // **Yellow *and* bold**, which is what `SearchMatch` is.
                // Yellow alone also means a status notice, and the `/` sigil
                // is one — so the looser test counted the prompt.
                .filter(|(x, y)| {
                    let style = buf[(*x, *y)].style();
                    style.fg == Some(ratatui::style::Color::Yellow)
                        && style.add_modifier.contains(ratatui::style::Modifier::BOLD)
                })
                .count()
        };
        assert!(
            painted(&ui) >= "artist".len(),
            "the tree did not paint the match"
        );
        press(&mut ui, &ctx, "escape");
        assert_eq!(painted(&ui), 0, "`<Esc>` should have cleared it");
    }

    /// **`/` searches the whole library and opens the way to what it finds** —
    /// #131.
    ///
    /// A closed fold still holds its rows, exactly as a closed fold in vim
    /// still holds its lines. `/malibu` with the artists shut used to report
    /// no match, because the album row it wanted did not exist yet.
    #[test]
    fn search_finds_what_a_fold_was_hiding_and_opens_it() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);

        let shown = |ui: &Ui| {
            ui.tree
                .rows(&ui.library)
                .iter()
                .map(|r| r.label().trim().to_string())
                .collect::<Vec<_>>()
        };
        assert!(
            !shown(&ui).iter().any(|r| r.contains("Malibu")),
            "the fixture should start with the albums shut"
        );

        press(&mut ui, &ctx, "/");
        for c in "malibu".chars() {
            press(&mut ui, &ctx, &c.to_string());
        }
        press(&mut ui, &ctx, "enter");

        assert!(
            shown(&ui).iter().any(|r| r.contains("Malibu")),
            "the fold was not opened: {:?}",
            shown(&ui)
        );
        assert!(
            shown(&ui)[ui.tree.selected].contains("Malibu"),
            "the cursor is not on the match: {:?}",
            shown(&ui)
        );
    }

    /// **Abandoning puts the folds back too.** "The search never happened"
    /// has to include what it opened, or `/` is a way to unfold the library
    /// by accident and `<Esc>` a way to find out afterwards.
    #[test]
    fn abandoning_a_search_closes_what_it_opened() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        let before = ui.tree.rows(&ui.library).len();

        press(&mut ui, &ctx, "/");
        for c in "malibu".chars() {
            press(&mut ui, &ctx, &c.to_string());
        }
        assert!(
            ui.tree.rows(&ui.library).len() > before,
            "the preview did not open anything"
        );

        press(&mut ui, &ctx, "escape");
        assert_eq!(
            ui.tree.rows(&ui.library).len(),
            before,
            "the folds stayed open after the search was abandoned"
        );
    }

    /// **The tree is three levels whatever it groups by** (#97), so revealing
    /// is the same operation for `[genre, album]` as for `[artist, album]`.
    #[test]
    fn search_reveals_under_whatever_the_levels_are() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "view levels genre,album");

        press(&mut ui, &ctx, "/");
        for c in "malibu".chars() {
            press(&mut ui, &ctx, &c.to_string());
        }
        press(&mut ui, &ctx, "enter");

        let shown: Vec<String> = ui
            .tree
            .rows(&ui.library)
            .iter()
            .map(|r| r.label().trim().to_string())
            .collect();
        assert!(
            shown.iter().any(|r| r.contains("Malibu")),
            "grouped by genre, the fold was not opened: {shown:?}"
        );
    }

    /// **In the tree a track is searched by its title alone** — #131.
    ///
    /// A flat list has to search the artist and album too, because a row there
    /// is the only place they appear. The tree puts them on the rows *above*,
    /// so searching them again means `/malibu` matches the album row and every
    /// track under it, and `n` walks rows that matched for a reason nothing on
    /// them shows.
    #[test]
    fn the_tree_searches_a_track_by_its_title() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        press(&mut ui, &ctx, "z");
        press(&mut ui, &ctx, "R");

        press(&mut ui, &ctx, "/");
        for c in "malibu".chars() {
            press(&mut ui, &ctx, &c.to_string());
        }
        press(&mut ui, &ctx, "enter");

        let here = |ui: &Ui| {
            ui.tree.rows(&ui.library)[ui.tree.selected]
                .label()
                .trim()
                .to_string()
        };
        let landed = here(&ui);
        assert!(landed.contains("Malibu"), "{landed}");

        // The album's tracks are not matches: `n` comes back to the one row.
        press(&mut ui, &ctx, "n");
        assert_eq!(here(&ui), landed, "`n` walked into the album's tracks");

        // And a title still finds its track.
        press(&mut ui, &ctx, "/");
        for c in "waters".chars() {
            press(&mut ui, &ctx, &c.to_string());
        }
        press(&mut ui, &ctx, "enter");
        assert!(
            ui.status.is_empty(),
            "a title should still be findable: {}",
            ui.status
        );
    }

    /// **`n` walks the tree's matches and `?` goes the other way** — #261.
    ///
    /// Both went untested while `/` was a haystack the view kept, and both survived their
    /// mutation when the search moved to `Browsing::find`: a search that always started from
    /// the head and one that ignored the direction still passed everything else.
    #[test]
    fn n_walks_the_trees_matches_and_a_question_mark_turns_round() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        press(&mut ui, &ctx, "z");
        press(&mut ui, &ctx, "R");

        let here = |ui: &Ui| ui.tree.selected;
        let search = |ui: &mut Ui, ctx: &Context<'_>, key: &str, text: &str| {
            press(ui, ctx, key);
            for c in text.chars() {
                press(ui, ctx, &c.to_string());
            }
            press(ui, ctx, "enter");
        };

        // A word on more than one line, so "the next one" is a different line.
        search(&mut ui, &ctx, "/", "a");
        let first = here(&ui);
        press(&mut ui, &ctx, "n");
        let second = here(&ui);
        assert_ne!(
            first, second,
            "`n` did not move on from {first}; the search restarts from the head"
        );

        // **And `?` goes back**, which a forward search that wrapped would also do — so this
        // asserts it lands exactly where `n` came from rather than merely somewhere earlier.
        press(&mut ui, &ctx, "N");
        assert_eq!(
            here(&ui),
            first,
            "`N` from {second} did not come back to {first}"
        );
    }

    /// **A flat list still searches all three**, because a row there is the
    /// only place the artist and the album appear.
    #[test]
    fn a_flat_list_still_searches_the_artist_and_album() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        flat_view(&mut ui);

        press(&mut ui, &ctx, "/");
        for c in "malibu".chars() {
            press(&mut ui, &ctx, &c.to_string());
        }
        press(&mut ui, &ctx, "enter");
        assert!(
            ui.status.is_empty(),
            "an album should be findable in a flat list: {}",
            ui.status
        );
    }

    /// **`/` works in the info panel** — a fact log is exactly the sort of
    /// thing you want to search.
    #[test]
    fn the_info_panel_can_be_searched() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        flat_view(&mut ui);
        press(&mut ui, &ctx, "K");
        assert_eq!(ui.view(), View::Info);

        let before = ui.info_sel;
        press(&mut ui, &ctx, "/");
        for c in "copies".chars() {
            press(&mut ui, &ctx, &c.to_string());
        }
        press(&mut ui, &ctx, "enter");
        assert!(ui.status.is_empty(), "{}", ui.status);
        assert_ne!(ui.info_sel, before, "the cursor did not move to the match");
    }

    /// **`escape` leaves it the way you came in.**
    #[test]
    fn escape_returns_to_the_view_you_were_on() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        flat_view(&mut ui);

        press(&mut ui, &ctx, "K");
        assert_eq!(ui.view(), View::Info);
        press(&mut ui, &ctx, "escape");
        assert_eq!(ui.view(), View::Tree, "escape did not go back");
    }

    /// **The panel reached with no focus says how to point it at something**,
    /// rather than drawing an empty page that reads as "nothing is known".
    #[test]
    fn the_panel_with_nothing_in_focus_says_so() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        switch_view(&mut ui, View::Info);

        let out = render(&ui, &ctx, 90, 24);
        assert!(out.contains("nothing in focus"), "{out}");
    }

    /// **A section folds, and the fold is remembered by name** — so it
    /// survives following a link (#127) rather than resetting per page.
    #[test]
    fn a_section_folds_away_and_takes_its_rows_with_it() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        flat_view(&mut ui);
        press(&mut ui, &ctx, "K");

        let about = info_about(&ui, &ctx).expect("a focus");
        let open = info_lines(&ui, &about).len();
        ui.info_folded.insert("where it sits".to_string());
        let shut = info_lines(&ui, &about).len();
        assert!(
            shut < open,
            "folding a section changed nothing: {open} -> {shut}"
        );
    }

    /// **`K` inside the panel does not re-open it**, so it cannot quietly
    /// throw away where you have navigated to (#127).
    #[test]
    fn looking_up_again_from_inside_the_panel_does_nothing() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        flat_view(&mut ui);
        press(&mut ui, &ctx, "K");

        let was = ui.focus.clone();
        ui.focus.push(crate::model::focus::Focus::Artist(
            crate::model::id::Id::from_uuid(uuid::Uuid::from_u128(7)),
        ));
        press(&mut ui, &ctx, "K");
        assert_ne!(ui.focus, was, "K re-opened and lost where the reader was");
    }

    /// **`:edit` stops the loop rather than shelling out under the draw** —
    /// #99.
    ///
    /// The editor wants the terminal and the loop owns it, so the command's
    /// whole job is to ask `main` to step outside. Anything that took the
    /// screen from inside `execute` would be drawing over a subprocess.
    #[test]
    fn edit_hands_the_terminal_back_before_the_editor_runs() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);

        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "edit");
        assert_eq!(ui.stop, Some(Stop::Edit));
    }

    /// **`A or B` refuses rather than choosing** — #96.
    ///
    /// Adding to a union has no single answer, and picking one silently is
    /// the kind of guess this project refuses everywhere else.
    #[test]
    fn adding_to_a_union_is_ambiguous_and_says_so() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_with_history(&store, "add-ambiguous");
        ui.set_view(View::Tree);

        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, r#"view genre="techno""#);
        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, r#"view +genre="house""#);
        execute(
            &mut ui,
            &ctx,
            Command::Add {
                target: crate::cmd::AddTarget::View,
                path: None,
            },
        );
        assert!(ui.status.contains("ambiguous"), "{}", ui.status);
        assert!(
            ui.status.contains("add to one of them"),
            "the refusal did not say what to do instead: {}",
            ui.status
        );
    }

    /// **What #273 asked for, and it needed no new surface.** `<leader>K` puts
    /// the info panel beside the list and the keys stay in the list.
    ///
    /// The issue was written expecting a *pane* — a second surface drawing a
    /// shorter `About` — and warned that the thing to avoid was a second
    /// builder. #275 gave windows their own view and #276 made the focus follow
    /// the cursor, which between them already **are** a live detail pane; so
    /// there is one keystroke here and no second renderer to keep in step.
    ///
    /// The subset assertion the issue asked for is therefore moot rather than
    /// skipped: the pane and view 8 are the same view, so there is nothing that
    /// could disagree.
    #[test]
    fn leader_i_puts_the_panel_beside_the_list_and_leaves_the_keys() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);

        // The instrument: one window, no panel, so everything below is a change.
        assert!(!ui.windows.is_split(), "already split");
        assert!(
            !ui.windows.all().iter().any(|w| w.view == View::Info),
            "the panel is already open"
        );

        press(&mut ui, &ctx, "<leader> K");
        assert_eq!(ui.windows.count(), 2, "did not split: {}", ui.status);
        assert_ne!(ui.view(), View::Info, "the keys went into the panel");
        assert!(
            ui.windows.all().iter().any(|w| w.view == View::Info),
            "no panel in either window"
        );

        // Both on screen, and the panel is already about the row under the
        // cursor — #276 tracking on the same keystroke that opened it.
        let out = render(&ui, &ctx, 100, 16);
        assert!(out.contains("library"), "no list:\n{out}");
        assert!(out.contains("info"), "no panel:\n{out}");
        assert!(
            ui.focus.last().is_some(),
            "the panel opened with nothing in focus"
        );
    }

    /// Closing keeps the **list**, not the panel: `^w o` keeps whatever has the
    /// keys, so the toggle has to move them before it closes.
    #[test]
    fn leader_i_again_closes_it_and_keeps_the_list() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);

        press(&mut ui, &ctx, "<leader> K");
        // Put the keys in the panel, which is the case that would go wrong.
        press(&mut ui, &ctx, "^w w");
        assert_eq!(ui.view(), View::Info, "the keys are not in the panel");

        press(&mut ui, &ctx, "<leader> K");
        assert!(!ui.windows.is_split(), "still split: {}", ui.status);
        assert_ne!(
            ui.view(),
            View::Info,
            "closing kept the panel and threw away the list"
        );
    }

    /// **The tail is reserved, and the earlier columns give way** — #282.
    ///
    /// A pure test of the budget, because the budget is the guarantee: every row
    /// kind clips its columns to these numbers, so a tail that always has room
    /// is what keeps a claim's source on screen. The row tests below are what
    /// show the numbers are actually used.
    #[test]
    fn the_columns_reserve_room_for_the_tail() {
        // Wide is exactly what it always was, so view 8 full-screen is untouched.
        let wide = Cols::of(120);
        assert_eq!((wide.label, wide.value), (14, 22), "wide changed");

        let narrow = Cols::of(38);
        // The instrument: narrow has to actually differ, or this test is two
        // assertions about one case.
        assert_ne!(
            (narrow.label, narrow.value),
            (wide.label, wide.value),
            "38 columns is not narrow enough to make anything give way"
        );
        assert!(narrow.value < wide.value, "the value did not give way");

        // The claim: whatever the width, the tail keeps enough to say who.
        for inner in 10..=200 {
            let c = Cols::of(inner);
            assert!(
                c.tail >= Cols::TAIL_MIN,
                "at {inner} the tail is {} — a source would vanish",
                c.tail
            );
            // And a label stays readable rather than being clipped to nothing.
            assert!(
                c.label >= Cols::LABEL_MIN,
                "at {inner} the label is {}",
                c.label
            );
        }
    }

    /// **`artist="Anderson` is a query that means something else** — #282.
    ///
    /// The last column used to run off the edge with nothing to say it had, so a
    /// clipped query read as a complete one. Beside a list the panel gets half the
    /// screen, which is why this is the ordinary case rather than a corner.
    #[test]
    fn a_narrow_panel_elides_the_tail_instead_of_cutting_it() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);

        press(&mut ui, &ctx, "K");
        // The instrument: wide, the whole query is there — so there is something
        // for the narrow case to lose, and it is not simply absent.
        let wide = render(&ui, &ctx, 160, 14);
        assert!(
            wide.contains(r#"artist="Anderson .Paak""#),
            "no full query on the wide page; nothing to elide:\n{wide}"
        );

        press(&mut ui, &ctx, "g tab");
        press(&mut ui, &ctx, "<leader> K");
        let narrow = render(&ui, &ctx, 80, 14);

        // The claim: elided, and visibly so.
        assert!(
            narrow.contains('…'),
            "nothing is marked as elided:\n{narrow}"
        );
        assert!(
            !narrow.contains(r#"artist="Anderson .Paak""#),
            "the panel is not actually narrow here:\n{narrow}"
        );
        // And the elision is in the query rather than somewhere else on the page.
        assert!(
            narrow
                .lines()
                .any(|l| l.contains("artist=") && l.contains('…')),
            "the query was cut rather than elided:\n{narrow}"
        );
    }

    /// **The spine cache must not outlive the folds it was walked for** — #285.
    ///
    /// `spine` is the whole cost of moving in the tree, so it is cached on a
    /// fingerprint of the folds. The risk a cache brings is staleness, and here
    /// staleness means the row count is wrong after opening a fold — which
    /// shows up as motions that stop short of the bottom rather than as
    /// anything that looks like a cache.
    ///
    /// The fingerprint is order-independent because the fold sets are
    /// `HashSet`s; a hash that depended on iteration order would miss a hit it
    /// should have had, intermittently, which no test would catch reliably.
    /// This checks the direction that matters: a change must never *miss*.
    #[test]
    fn opening_a_fold_is_seen_through_the_spine_cache() {
        let store = many_artists(40);
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);

        let shut = ui.tree.total(&ui.library);
        // The instrument: the count is asked for twice with nothing changed, so
        // the second answer is a cache hit and has to agree with the first.
        assert_eq!(
            shut,
            ui.tree.total(&ui.library),
            "the cache disagrees with itself"
        );
        assert!(shut > 1, "one row cannot show a fold opening");

        // **One fold, by hand.** `zR` moves the fold *level*, which the
        // fingerprint hashes separately — so a fingerprint that ignored the
        // hand-opened set entirely would still notice `zR` and this test would
        // pass against it. Opening a single node is what goes into that set.
        press(&mut ui, &ctx, "o");
        let open = ui.tree.total(&ui.library);
        assert!(
            open > shut,
            "opening one fold did not grow the tree: {shut} then {open} — \
             the spine was served from a cache the folds had moved past"
        );

        press(&mut ui, &ctx, "o");
        assert_eq!(
            ui.tree.total(&ui.library),
            shut,
            "closing it again did not come back to where it started"
        );

        // And the level, which is the other half of what a fold state is.
        press(&mut ui, &ctx, "z R");
        assert!(ui.tree.total(&ui.library) > open, "zR saw nothing");
    }

    /// **Asking for the page twice gives the same page, not a copy of it** —
    /// #285.
    ///
    /// Five callers ask, and two run on every keystroke in the panel:
    /// `current_len` to count the rows and `draw_info` to draw them. The cache
    /// made the *build* happen once and then handed out a deep clone of every
    /// section, row and string anyway — 22 µs a hand-out on a substantial page,
    /// which is why a bigger page felt heavier.
    ///
    /// **`Rc::ptr_eq` rather than a timing bound**, because the claim is exact:
    /// one allocation, shared. A timing test would measure the machine, and an
    /// equality test on the contents would pass for a copy.
    #[test]
    fn the_page_is_handed_out_rather_than_copied() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);

        press(&mut ui, &ctx, "K");
        assert_eq!(ui.view(), View::Info, "K did not open the panel");

        let first = info_about(&ui, &ctx).expect("a page");
        let again = info_about(&ui, &ctx).expect("a page");
        // The instrument: there is something on the page, so "same pointer" is
        // not two empty pages agreeing.
        assert!(
            !first.sections.is_empty(),
            "the page is empty; sharing it proves nothing"
        );
        assert!(
            std::rc::Rc::ptr_eq(&first, &again),
            "the page was rebuilt or copied between two asks for the same focus"
        );

        // And a different focus is a different page, or the cache would be
        // serving the wrong one.
        press(&mut ui, &ctx, "g tab");
        press(&mut ui, &ctx, "j");
        press(&mut ui, &ctx, "K");
        let moved = info_about(&ui, &ctx).expect("a page");
        assert!(
            !std::rc::Rc::ptr_eq(&first, &moved),
            "a new focus was served the old page"
        );
    }

    /// **Every key already in the queue is applied before the next draw** —
    /// #290.
    ///
    /// The loop took one key per turn and drew after it, so spamming `j` asked
    /// for a full redraw per keystroke. With the info panel open each of those
    /// redraws changes half the screen, and the cursor falls behind the
    /// keyboard — the draws queue and the input queues behind them.
    ///
    /// The loop's input path had no test before this, because crossterm's queue
    /// is global; `poll` and `read` are parameters so a queue can be scripted.
    #[test]
    fn a_turn_of_the_loop_applies_every_key_already_waiting() {
        // Enough rows that five `j` presses can move five rows — `fixture()`
        // collapses to four, which is what the instrument below caught.
        let store = many_artists(40);
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        ui.set_view(View::Tree);

        let down = KeyEvent::new(KeyCode::Char('j'), KeyModifiers::NONE);
        // A `RefCell`, because both closures reach the same queue.
        let queued = std::cell::RefCell::new(vec![down; 5]);
        let at = ui.tree.selected;

        drain_input(
            &mut ui,
            &ctx,
            |_| Ok(!queued.borrow().is_empty()),
            || Ok(Event::Key(queued.borrow_mut().pop().expect("polled first"))),
            Duration::ZERO,
        )
        .expect("the scripted queue does not fail");

        // The instrument: five `j` presses can actually move five rows here, or
        // "it applied all five" is a cursor that hit the bottom.
        assert!(
            ui.tree.total(&ui.library) > at + 5,
            "the fixture has fewer than five rows below the cursor"
        );
        assert_eq!(
            ui.tree.selected,
            at + 5,
            "one turn of the loop applied {} of 5 queued keys — the rest wait \
             behind a draw nobody needed",
            ui.tree.selected - at
        );
    }

    /// And it stops at a key that wants the screen, rather than applying the
    /// next one to a state nobody has seen.
    #[test]
    fn draining_stops_when_a_key_opens_the_prompt() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        ui.set_view(View::Tree);

        // `:` opens the prompt; the `j` behind it must not be typed into it.
        let queued = std::cell::RefCell::new(vec![
            KeyEvent::new(KeyCode::Char('j'), KeyModifiers::NONE),
            KeyEvent::new(KeyCode::Char(':'), KeyModifiers::NONE),
        ]);
        drain_input(
            &mut ui,
            &ctx,
            |_| Ok(!queued.borrow().is_empty()),
            || Ok(Event::Key(queued.borrow_mut().pop().expect("polled first"))),
            Duration::ZERO,
        )
        .expect("the scripted queue does not fail");

        assert!(ui.prompt.is_some(), "`:` did not open the prompt");
        assert_eq!(
            queued.borrow().len(),
            1,
            "it kept draining past the prompt opening"
        );
        assert_eq!(
            ui.prompt.as_ref().map(|p| p.buffer.as_str()),
            Some(""),
            "the queued key was typed into the prompt"
        );
    }

    /// **What the info window costs a keystroke** — #285, `just bench-panel`.
    ///
    /// #276 made the focus follow the cursor, and two things turned that into a
    /// lag you could feel with the panel open:
    ///
    /// - `track_focus` ran on **every key**, not every movement. Anything at all
    ///   re-asked the library what the row under the cursor was about.
    /// - Asking that calls `page(at, 1)`, which flattened the whole visible tree
    ///   to keep one line.
    ///
    /// **A ratio, not a wall clock**, for the reason `shelf_perf` gives: a
    /// budget in milliseconds measures the machine, and this runs beside six
    /// hundred other tests. The claim is that **a key that moves nothing costs
    /// the same whether the panel is open or shut** — which is what the guard
    /// makes true, and what its absence makes false by three orders of
    /// magnitude.
    #[test]
    fn the_info_window_costs_a_still_cursor_nothing() {
        use std::time::Instant;
        let store = many_artists(2000);
        let ctx = ctx_of(&store);

        let idle = |open: bool| {
            let mut ui = ui_of(&store, true);
            ui.playback.current = ui.library.sorted().first().copied();
            if open {
                press(&mut ui, &ctx, "<leader> K");
                assert!(
                    ui.windows.all().iter().any(|w| w.view == View::Info),
                    "the panel did not open, so this measures nothing"
                );
            }
            let _ = render(&ui, &ctx, 100, 30);
            // `x` plays; it moves no cursor, which is the whole point.
            //
            // **The least contended of twelve**, not a mean: `just ci` runs this
            // beside eight hundred other tests, and a hiccup landing in one side
            // of a ratio and not the other is what made three benches in this
            // suite fail at random (#288).
            (0..12)
                .map(|_| {
                    let t = Instant::now();
                    for _ in 0..50 {
                        press(&mut ui, &ctx, "x");
                    }
                    t.elapsed() / 50
                })
                .min()
                .expect("twelve runs")
        };

        let shut = idle(false);
        let open = idle(true);
        eprintln!(
            "\n  a key that moves nothing\n    panel shut: {shut:>10.1?}\n    panel open: {open:>10.1?}\n"
        );

        // The instrument: the shut case has to be doing *something*, or "open is
        // no worse than shut" is two numbers near zero agreeing.
        assert!(
            shut > std::time::Duration::from_nanos(50),
            "the baseline is {shut:?} — this measures nothing"
        );
        assert!(
            open < shut * 5,
            "a still cursor costs {open:?} with the panel open against {shut:?} \
             shut — the focus is being re-resolved on keys that move nothing"
        );
    }

    /// **What #281 is for**: `:info` on something reaches past the cursor, and
    /// the library walks to it.
    #[test]
    fn a_navigation_walks_the_library_to_what_it_named() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);

        // Somewhere other than the top, so "it moved" is not "it was already
        // there". The instrument is that this cursor is genuinely elsewhere.
        press(&mut ui, &ctx, "G");
        let away = ui.tree.selected;
        assert!(away > 0, "the fixture tree has one row; nothing to move to");
        let walks = ui.relocations.get();

        // Name a thing the cursor is not on, through the door `:info` uses.
        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, r#"info artist="Anderson .Paak""#);
        assert_eq!(
            ui.view(),
            View::Info,
            "the panel did not open: {}",
            ui.status
        );
        assert!(
            ui.relocations.get() > walks,
            "the navigation did not relocate anything"
        );

        // And it went to what was named, not merely somewhere.
        assert_ne!(
            ui.tree.selected, away,
            "the library did not move to what was named"
        );
        let here = ui.tree.here(&ui.library).expect("a row under the cursor");
        assert!(
            format!("{here:?}").contains("Anderson"),
            "it moved somewhere else: {here:?}"
        );
    }

    /// **And the cursor drifting does not** — the rule `just bench-reveal`
    /// produced, and the reason relocation is not wired into `track_focus`.
    ///
    /// **Asserted on the counter, not on the cursor.** Relocating to a focus
    /// that came *from* the cursor walks to where the cursor already is, so it
    /// is behaviourally identity — the first version of this test asserted the
    /// cursor moved by exactly one row and stayed green with relocation wired
    /// into `track_focus`, which is the thing the measurement forbids. What
    /// differs is the 1.3 ms, and a count is what makes that observable (§13,
    /// 2026-09-24).
    #[test]
    fn moving_the_cursor_does_not_relocate_anything() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);

        // The panel beside the list, so the focus is tracking (#276).
        press(&mut ui, &ctx, "<leader> K");
        press(&mut ui, &ctx, "j");
        let before = *ui.focus.last().expect("a focus");
        let walks = ui.relocations.get();

        press(&mut ui, &ctx, "j");
        // The instrument: the focus really did change, so there was something
        // that *could* have triggered a relocation.
        assert_ne!(
            *ui.focus.last().expect("a focus"),
            before,
            "the focus did not move; nothing could have relocated"
        );
        // The claim.
        assert_eq!(
            ui.relocations.get(),
            walks,
            "a cursor move relocated a projection — that is a flatten per `j`"
        );
    }

    /// **What #276 is for**: the panel beside a list follows the cursor (§3).
    ///
    /// The focus was only ever set by `K`, a link, or the picker — so an info
    /// window beside the library showed whatever you last asked about, however
    /// far the cursor had since moved.
    #[test]
    fn the_panel_beside_a_list_follows_the_cursor() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);

        // The panel in one window, the library in the other.
        press(&mut ui, &ctx, "K");
        assert_eq!(ui.view(), View::Info, "K did not open the panel");
        press(&mut ui, &ctx, "^w v");
        assert_eq!(ui.windows.count(), 2, "no split: {}", ui.status);
        // Put the keys in the window that is *not* the panel.
        if ui.view() == View::Info {
            press(&mut ui, &ctx, "^w w");
        }
        assert_ne!(ui.view(), View::Info, "both windows are the panel");

        // **The instrument does not go through the focus.** Asking `under_cursor`
        // directly says what the row is about whether or not anything follows
        // it — so "the two rows differ" and "the panel followed" stay separate
        // claims. Comparing two focuses instead made a broken `track_focus` fail
        // with the instrument's message, blaming the fixture (§13).
        let on_row = |ui: &Ui| match under_cursor(ui, &ctx) {
            Ok((crate::model::about::Found::One(f), _, _)) => f,
            other => panic!("the cursor is not on one thing: {:?}", other.map(|t| t.1)),
        };

        let row_before = on_row(&ui);
        press(&mut ui, &ctx, "j");
        press(&mut ui, &ctx, "j");
        let row_after = on_row(&ui);
        assert_ne!(
            row_before, row_after,
            "the cursor did not reach a different thing; nothing to follow"
        );

        // The claim.
        assert_eq!(
            ui.focus.last(),
            Some(&row_after),
            "the panel did not follow the cursor"
        );
        // And the path is replaced, not pushed: a cursor move is a new question.
        assert_eq!(ui.focus.len(), 1, "moving the cursor grew the jump list");
    }

    /// **Nothing follows anything while the panel is not on screen.** Resolving
    /// what a row is about reads the library, and `j` must not pay for a panel
    /// nobody is looking at (§3's expensive direction, kept cheap).
    #[test]
    fn the_focus_does_not_track_when_no_window_shows_the_panel() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);

        press(&mut ui, &ctx, "K");
        let asked = *ui.focus.last().expect("a focus");
        // Back to the library, one window, panel gone from the screen.
        press(&mut ui, &ctx, "g tab");
        assert_ne!(ui.view(), View::Info, "still in the panel");

        press(&mut ui, &ctx, "j");
        press(&mut ui, &ctx, "j");
        assert_eq!(
            *ui.focus.last().expect("a focus"),
            asked,
            "the focus tracked the cursor with no panel to show it"
        );
    }

    /// `K` with the panel already open elsewhere is a question asked of *that*
    /// window — switching this one too would cover the list it was about.
    #[test]
    fn k_does_not_take_a_second_window_for_the_panel() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);

        press(&mut ui, &ctx, "K");
        press(&mut ui, &ctx, "^w v");
        if ui.view() == View::Info {
            press(&mut ui, &ctx, "^w w");
        }
        let was = ui.view();
        // The instrument: this window is showing something else, so "it did not
        // change" is a claim with content.
        assert_ne!(was, View::Info, "this window is already the panel");

        press(&mut ui, &ctx, "K");
        assert_eq!(ui.view(), was, "K took the window the list was in");
        assert_eq!(
            ui.windows
                .all()
                .iter()
                .filter(|w| w.view == View::Info)
                .count(),
            1,
            "the panel is in two windows at once"
        );
    }

    /// **One tree between two windows, so a second grouping is refused** — #279.
    ///
    /// It used to be taken and ignored: `ui.library` is built for
    /// `Windows::grouping()`, so the second window kept drawing the first's
    /// rows. Typing `:view levels year,album` and still looking at
    /// artist/album is the kind of wrong that never announces itself.
    #[test]
    fn a_second_grouping_is_refused_rather_than_silently_ignored() {
        let store = fixture();
        let ctx = ctx_of(&store);

        // **The instrument, in its own `Ui`**: with one window this grouping is
        // accepted, so the refusal below is about the second window and not
        // about the grouping being illegal.
        let mut alone = ui_of(&store, true);
        alone.set_view(View::Tree);
        press(&mut alone, &ctx, ":");
        type_line(&mut alone, &ctx, "view levels year,album");
        let wanted = alone.levels();
        assert!(
            !wanted.is_flat(),
            "the grouping was refused on its own merits"
        );

        // Two windows, both on the grouped tree.
        let mut ui = ui_of(&store, true);
        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "view 3");
        press(&mut ui, &ctx, "^w v");
        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "view 1");
        press(&mut ui, &ctx, "^w w");
        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "view 1");
        assert!(
            ui.windows
                .all()
                .iter()
                .all(|w| w.view == View::Tree && !w.levels.is_flat()),
            "both windows are not on a grouped tree: {:?}",
            ui.windows.all()
        );
        let before = ui.levels();

        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "view levels year,album");

        assert_eq!(ui.levels(), before, "the second grouping was taken");
        assert!(
            ui.status.contains("other window"),
            "it was refused without saying why: {}",
            ui.status
        );
    }

    /// **What #275 is for**: the tree grouped on one side and flat on the other.
    ///
    /// Unsayable before, because `levels` was one field for both halves — so the
    /// two windows could differ only in which view they were on. This is the
    /// first layout that needs a window to own its own projection state.
    #[test]
    fn two_windows_can_group_the_same_view_differently() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);

        // Somewhere else to split with, then split.
        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "view 3");
        press(&mut ui, &ctx, "^w v");
        assert_eq!(ui.windows.count(), 2, "no split: {}", ui.status);

        // The instrument: both windows start on the same grouping, so a test
        // that never changed one would see them agree and prove nothing.
        assert_eq!(
            ui.windows.all()[0].levels,
            ui.windows.all()[1].levels,
            "the windows already differ before anything asked them to"
        );

        // This window flat, the other grouped. **`:view 2`, not `2gt`** — those
        // are documented as the same and are not, which is #280; only this one
        // sets the grouping.
        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "view 2");
        assert_eq!(ui.view(), View::Tree);
        assert!(ui.levels().is_flat(), "`:view 2` did not go flat");

        press(&mut ui, &ctx, "^w w");
        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "view 1");
        assert_eq!(ui.view(), View::Tree);
        assert!(!ui.levels().is_flat(), "`:view 1` did not group");

        // Both on the tree, grouped differently — the claim.
        let [a, b] = [ui.windows.all()[0], ui.windows.all()[1]];
        assert_eq!((a.view, b.view), (View::Tree, View::Tree));
        assert_ne!(
            a.levels.is_flat(),
            b.levels.is_flat(),
            "the two windows share one grouping"
        );

        // And both are drawn: the flat half lists tracks, the grouped half shows
        // an album row to open.
        let out = render(&ui, &ctx, 160, 20);
        assert!(out.contains("library"), "no library pane:\n{out}");
    }

    /// The shared projection is built for the window that **wants** a grouping,
    /// not for whichever window has the keys (#275, #279).
    ///
    /// This was a focus-order bug by construction: a flat window asks for no
    /// grouping, so focusing the flat half of a grouped-beside-flat split
    /// rebuilt the projection ungrouped and left the other window drawing a tree
    /// with nothing to group by.
    #[test]
    fn the_projection_is_grouped_for_whichever_window_wants_it() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);

        let grouped = ui.windows.focused().levels;
        // The instrument: the default is a grouping, so "flat" below is a change.
        assert!(
            !grouped.is_flat(),
            "the fixture starts flat; nothing to lose"
        );

        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "view 3");
        press(&mut ui, &ctx, "^w v");
        // Window 1 is the tree, grouped. Focus this one and make it flat.
        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "view 2");
        assert!(ui.levels().is_flat(), "this window is not flat");

        // The other window is still grouped, so the projection must be too —
        // even though the keys are in the flat one.
        assert_eq!(
            ui.windows.grouping(),
            grouped,
            "the projection followed the focused window and ungrouped the other"
        );
    }

    /// **A split shows two lists at once, and the keys go to the focused
    /// one** — #97's last item.
    ///
    /// `g<Tab>` moves *between* two things; this is for digging in one while
    /// collecting into the other, which is the case it does not cover.
    #[test]
    fn a_split_shows_two_panes_and_the_keys_go_to_the_focused_one() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);

        // Nothing to split with yet: the new window starts on where you were.
        press(&mut ui, &ctx, "^w v");
        assert!(!ui.windows.is_split(), "{}", ui.status);
        assert!(ui.status.contains("g<Tab>"), "{}", ui.status);

        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "view 3");
        assert_eq!(ui.view(), View::Playlist);
        press(&mut ui, &ctx, "^w v");
        assert_eq!(ui.windows.count(), 2, "no split");
        assert_eq!(ui.windows.axis(), Axis::Vertical);
        assert_eq!(
            ui.windows.all()[1].view,
            View::Tree,
            "the new window is where you were"
        );

        // **The windows stay where they are and the focus moves** (#275). It used
        // to swap the two views, so the focused one was always drawn first and
        // `^w w` shuffled the screen; now the layout order is `all()`'s order.
        press(&mut ui, &ctx, "^w w");
        assert_eq!(ui.view(), View::Tree, "focus did not move");
        assert!(ui.windows.has_focus(1), "focus is not on the second window");
        assert_eq!(
            ui.windows.all()[0].view,
            View::Playlist,
            "the windows swapped instead of the focus moving"
        );
        press(&mut ui, &ctx, "^w w");
        assert_eq!(ui.view(), View::Playlist, "focus did not move back");

        // Both windows are drawn, and only one is focused.
        let out = render(&ui, &ctx, 120, 20);
        assert!(out.contains("playlist"), "{out}");
        assert!(out.contains("library"), "{out}");

        press(&mut ui, &ctx, "^w o");
        assert!(!ui.windows.is_split());
        assert_eq!(ui.view(), View::Playlist, "closing moved what was focused");
    }

    /// **Views 1 and 2 are one set drawn two ways, and `levels` says which**
    /// — #97's first sentence, made true.
    ///
    /// They could disagree before: the view was a mode and `levels` did not
    /// exist. Now the number key sets the value and the drawing follows, so
    /// there is one answer to "how is this grouped" rather than two that have
    /// to be kept in step.
    #[test]
    fn the_number_keys_set_levels_and_the_drawing_follows() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        let tracks = ui.library.len();

        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "view 2");
        assert_eq!(ui.view(), View::Tree, "2 is the library view drawn flat");
        assert!(ui.levels().is_flat(), "view 2 is `levels: flat`");
        assert_eq!(ui.library.len(), tracks, "the set changed");

        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "view 1");
        assert_eq!(ui.view(), View::Tree);
        assert!(!ui.levels().is_flat());

        // And the other direction: saying the value picks the drawing.
        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "view levels flat");
        assert!(ui.levels().is_flat(), "{}", ui.status);
        assert_eq!(ui.view(), View::Tree);
        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "view levels genre,album");
        assert_eq!(ui.view(), View::Tree);
        assert!(!ui.levels().is_flat());
    }

    /// **`levels` is a field on the view, settable in place** — #97.
    ///
    /// Views 1 and 2 were one set drawn two ways, and the way was hardcoded.
    /// Saying it out loud is what makes `genre` a grouping at all.
    #[test]
    fn levels_regroup_the_same_set_in_place() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        let tracks = ui.library.len();
        let artists = ui.library.artist_count();

        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "view levels genre,album");
        assert_eq!(
            ui.library.len(),
            tracks,
            "regrouping changed membership: {}",
            ui.status
        );
        assert_ne!(
            ui.library.artist_count(),
            artists,
            "the tree did not regroup"
        );
        assert!(
            ui.status.contains("a track may be in several"),
            "{}",
            ui.status
        );

        // And back, because it is a value rather than a mode.
        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "view levels");
        assert_eq!(ui.library.artist_count(), artists);
        assert_eq!(ui.library.len(), tracks);
    }

    /// **The picker: bare text is a needle, and it goes rather than plays.**
    ///
    /// #54. `/` is vim's in-list search and moves the cursor inside what you
    /// are looking at; this searches everything and takes you there, which is
    /// a different act — vim has both.
    #[test]
    fn the_picker_finds_a_track_and_goes_to_it() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);

        press(&mut ui, &ctx, "space f f");
        assert!(
            ui.picker.is_some(),
            "the picker did not open: {}",
            ui.status
        );
        let all = ui.picker.as_ref().unwrap().shown.len();
        assert!(all > 1, "an empty needle should list everything");

        // A bare word is a needle — the thing §7 refuses on the `:` line and
        // this surface exists to allow.
        for c in "waters".chars() {
            press(&mut ui, &ctx, &c.to_string());
        }
        let p = ui.picker.as_ref().unwrap();
        assert!(
            p.shown.len() < all,
            "the needle did not narrow: {}",
            p.input
        );
        assert!(
            p.shown[0].label.to_lowercase().contains("waters"),
            "{:?}",
            p.shown[0].label
        );
        assert_eq!(p.title(), "tracks · fuzzy: waters");

        // **Enter goes, it does not play.** `gp` and `x` are already different
        // keys, so the picker keeps the distinction.
        press(&mut ui, &ctx, "enter");
        assert!(ui.picker.is_none(), "the picker stayed open");
        assert_eq!(ui.view(), View::Tree);
        assert!(ui.levels().is_flat(), "a picked track lands in a flat list");
        assert!(
            ui.playback.current.is_none(),
            "enter played something it was only asked to go to"
        );
    }

    /// A predicate narrows, and the title says so — which is the whole licence
    /// for splitting one input into two languages without a separator.
    #[test]
    fn the_picker_takes_a_filter_and_a_needle_together() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);

        press(&mut ui, &ctx, "space f f");
        // Typed a key at a time, through the real keymap — `press` has no name
        // for a literal space, so the predicate here carries none.
        for c in r#"album="Malibu""#.chars() {
            press(&mut ui, &ctx, &c.to_string());
        }
        let p = ui.picker.as_ref().unwrap();
        assert_eq!(p.predicate.as_deref(), Some(r#"album="Malibu""#));
        assert!(p.needle.is_empty());
        assert!(p.title().contains("filter:"), "{}", p.title());
        assert!(!p.shown.is_empty() && p.shown.len() < ui.library.len());

        // And the two halves compose: the filter narrows, the needle ranks.
        press(&mut ui, &ctx, "space");
        for c in "bird".chars() {
            press(&mut ui, &ctx, &c.to_string());
        }
        let p = ui.picker.as_ref().unwrap();
        assert_eq!(p.needle, "bird");
        assert!(p.title().contains("fuzzy: bird"), "{}", p.title());
    }

    /// **Groups are a second picker, not a merged list** (#119). "Is this a
    /// list somebody made or a rule that recomputes" is what you most need to
    /// know before choosing one, and merging would hide it.
    #[test]
    fn the_picker_browses_collections_and_saved_views() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_with_history(&store, "picker-groups");

        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, r#"view artist="Anderson .Paak""#);
        let narrowed = ui.library.len();
        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "collect Paak");
        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "view save paak");

        // The refold `main` does on `Stop::Refold` (#120) — a collection
        // written this session is not in the librarian's fold until then.
        let ctx = refolded(&store, &ui);
        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "view");
        press(&mut ui, &ctx, "space f g");

        let p = ui.picker.as_ref().expect("no picker");
        // Said by the category since #421, which is what the right-hand column draws.
        let kinds: Vec<&str> = p
            .shown
            .iter()
            .filter_map(|c| c.category.as_deref())
            .collect();
        assert!(
            kinds.iter().any(|d| d.starts_with("collection")),
            "{kinds:?}"
        );
        assert!(
            kinds.iter().any(|d| d.starts_with("saved view")),
            "{kinds:?}"
        );

        // Choosing one sets the view to it — the collection, which is first because the
        // collections come before the saved views, and as a collection (#421): the row runs
        // `:view in=…`, so the view says so.
        let first = p.shown[0].clone();
        assert_eq!(first.category.as_deref(), Some("collection"), "{first:?}");
        press(&mut ui, &ctx, "enter");
        assert!(ui.picker.is_none());
        assert_eq!(ui.library.len(), narrowed, "{}", ui.status);
        assert_eq!(
            ui.composed.label(),
            format!("in={:?}", first.label),
            "{}",
            ui.status
        );
    }

    /// **A saved view is a fact, and it is recalled by name** — #119.
    ///
    /// The pair the design turns on: `:collect` writes a *list*, `:view save`
    /// writes a *definition*. A definition stays current as the library
    /// changes; a list stays put. Freezing one into the other is `:collect`,
    /// and it only goes that way.
    #[test]
    fn a_saved_view_is_a_fact_and_comes_back_by_name() {
        use crate::model::entity::View as ViewEntity;
        use crate::model::id::Id;

        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_with_history(&store, "save-view");
        let everything = ui.library.len();

        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, r#"view artist="Anderson .Paak""#);
        let narrowed = ui.library.len();
        assert!(narrowed < everything, "the view did not narrow");

        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "view save paak");
        let id = Id::<ViewEntity>::of_name("paak");
        assert_eq!(
            ui.listened.views.get(&id).map(|v| v.source.as_str()),
            Some(r#"artist="Anderson .Paak""#),
            "the source line is what is stored, so it round-trips"
        );

        // Clear, then recall it by name.
        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "view");
        assert_eq!(ui.library.len(), everything);

        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, r#"view saved="paak""#);
        assert_eq!(ui.library.len(), narrowed, "the saved view did not resolve");
    }

    /// **A name nothing defines is said out loud**, because an empty library
    /// looks exactly like a query that matched nothing.
    #[test]
    fn a_view_naming_one_that_is_gone_is_reported() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_with_history(&store, "missing-view");

        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, r#"view saved="nope""#);
        assert!(ui.status.contains("no saved view"), "{}", ui.status);
    }

    /// **A bare word names nothing**, and the error says the three ways to
    /// name something rather than leaving somebody to guess which was meant.
    ///
    /// The rule this follows is already in `filter.rs`: `any` is an explicit
    /// pseudo-field "so 'search everything' is explicit rather than a bare
    /// word with implicit meaning".
    #[test]
    fn a_bare_word_is_refused_and_says_how_to_name_things() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_with_history(&store, "bare-word");
        let everything = ui.library.len();

        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "view jazz");
        for spelling in ["in=", "saved=", "genre="] {
            assert!(ui.status.contains(spelling), "{}", ui.status);
        }
        assert_eq!(ui.library.len(), everything, "a refused term still applied");
    }

    /// **A frozen view remembers what it was frozen from, and re-freezing
    /// says what changed** — #95's whole point.
    ///
    /// Without the recorded source, "this crate was `rating>=4`, in March" is
    /// unanswerable, drift is invisible, and re-freezing is a retype rather
    /// than a keystroke.
    #[test]
    fn re_freezing_re_runs_the_source_and_reports_the_drift() {
        use crate::model::entity::Collection;
        use crate::model::id::Id;

        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_with_history(&store, "freeze-drift");

        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "view rating>=4");
        assert_eq!(ui.library.len(), 0, "nothing is rated yet");

        // Nothing to freeze yet, so say so rather than writing an empty crate.
        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "freeze good");
        assert!(ui.status.contains("nothing to collect"), "{}", ui.status);

        // Rate one, freeze, and the source is recorded.
        let id = Listing::rows(lib_of(&store))[0];
        ui.playback.current = Some(id);
        execute(
            &mut ui,
            &ctx,
            Command::Rate(crate::cmd::RateSpec::Set(5), crate::cmd::RateWhat::Playing),
        );
        rebuild_library(&mut ui, &ctx);
        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "freeze good");

        let crate_id = Id::<Collection>::of_name("good");
        assert_eq!(
            ui.listened.collections[&crate_id].from.as_deref(),
            Some("rating>=4"),
            "the query was not recorded"
        );
        let filed = |ui: &Ui| {
            ui.listened
                .entries
                .iter()
                .filter(|(c, _, _)| *c == crate_id)
                .count()
        };
        assert_eq!(filed(&ui), 1);

        // **Re-freezing from a different view re-runs the recorded source**,
        // not what is on screen — the one thing recording it exists to stop.
        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "view");
        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "freeze good");
        assert!(ui.status.contains("up to date"), "{}", ui.status);
        assert_eq!(filed(&ui), 1, "the whole library was frozen into it");

        // Rate a second, and the drift is reported rather than counted.
        let second = Listing::rows(lib_of(&store))[1];
        ui.playback.current = Some(second);
        execute(
            &mut ui,
            &ctx,
            Command::Rate(crate::cmd::RateSpec::Set(4), crate::cmd::RateWhat::Playing),
        );
        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "freeze good");
        assert!(ui.status.contains("+1 −0"), "{}", ui.status);
        assert_eq!(filed(&ui), 2);
    }

    /// **The write the model never had** — #118.
    ///
    /// Collections have been facts since #92 and nothing in the player could
    /// make one: `add_to_collection` had callers only in tests, so the Dance
    /// collection had to be seeded by a tool pass that read a folder. Now a
    /// view is filed from the line, and nothing about it reads a path.
    #[test]
    fn a_view_is_collected_into_facts() {
        use crate::model::entity::Collection;
        use crate::model::id::Id;

        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_with_history(&store, "collect");
        let everything = ui.library.len();

        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, r#"view artist="Anderson .Paak""#);
        let narrowed = ui.library.len();
        assert!(narrowed < everything, "the view did not narrow");

        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "collect Paak");

        let id = Id::<Collection>::of_name("Paak");
        let held: Vec<_> = ui
            .listened
            .entries
            .iter()
            .filter(|(c, _, _)| *c == id)
            .collect();
        assert!(!held.is_empty(), "nothing was filed");
        assert_eq!(
            ui.listened.collections.get(&id).map(|c| c.name.as_str()),
            Some("Paak"),
            "the collection was filed and never named"
        );

        // **A set, so it is unordered** — a filter has no running order and
        // inventing one would be worse than having none.
        assert!(
            !ui.listened.collections[&id].ordered,
            "a filter has no running order and one was invented for it"
        );

        // **Entries are recordings, and the view yields copies.** Filing is
        // idempotent because entries are row existence, so saying it twice is
        // the same rows.
        let before = held.len();
        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "collect Paak");
        assert_eq!(
            ui.listened
                .entries
                .iter()
                .filter(|(c, _, _)| *c == id)
                .count(),
            before,
            "collecting the same view twice filed it twice"
        );
    }

    /// **The loop hands back a reason, and that is the whole mechanism** —
    /// #120.
    ///
    /// The librarian is owned by `main` and lent to the loop for its life, so
    /// nothing inside could rebuild it. Two things were stuck behind that:
    /// `:rescan` was a stub that notified and did nothing, and a fact the UI
    /// wrote was invisible to any reader going through `Listing`.
    ///
    /// `view::Fresh` patched the second by overlaying the fold. This asserts
    /// the thing that replaced it: a command that changes what the librarian
    /// would say **asks to be refolded**, rather than the reader being taught
    /// where else to look.
    #[test]
    fn a_command_that_changes_the_fold_asks_for_one() {
        let store = fixture();
        let ctx = ctx_of(&store);

        // Writing facts a `Listing` reader answers from.
        let mut ui = ui_with_history(&store, "refold-collect");
        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "collect Paak");
        assert_eq!(ui.stop, Some(Stop::Refold));

        // And the disk, which is the older half of the same problem.
        let mut ui = ui_with_history(&store, "refold-rescan");
        execute(&mut ui, &ctx, Command::Rescan);
        assert_eq!(
            ui.stop,
            Some(Stop::Rescan),
            "`:rescan` is a stub again — it notified and did nothing for a \
             whole milestone because the loop could only ever stop"
        );

        // **Rating does not.** It is read from `Env::listened`, which is the
        // live log, so nothing about the librarian's fold changes — and a
        // refold on every keystroke-ish edit would be a whole-library rebuild
        // for an answer that was already right.
        let mut ui = ui_with_history(&store, "refold-rate");
        let id = Listing::rows(lib_of(&store))[0];
        ui.playback.current = Some(id);
        execute(
            &mut ui,
            &ctx,
            Command::Rate(crate::cmd::RateSpec::Set(4), crate::cmd::RateWhat::Playing),
        );
        assert_eq!(
            ui.stop, None,
            "a rating asked for a refold it does not need"
        );
    }

    /// **A collection is reachable as a catalog the moment it exists**, which
    /// is the loop #90 and #94 left open: the Dance catalog was a collection
    /// the player could read and could not write.
    #[test]
    fn a_collected_view_can_be_selected_as_a_catalog() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_with_history(&store, "collect-catalog");
        let everything = ui.library.len();

        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, r#"view artist="Anderson .Paak""#);
        let wanted = ui.library.len();
        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "collect Paak");

        // **The refold, which is what `main` does on `Stop::Refold`** (#120).
        // A catalog resolves membership through `Listing`, and the fixture's
        // librarian was folded before any of this was written.
        assert_eq!(ui.stop, Some(Stop::Refold), "nothing asked for a refold");
        let ctx = refolded(&store, &ui);

        // Back to everything — a bare `:view` is the clear — then select the
        // collection by name.
        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "view");
        assert_eq!(ui.library.len(), everything, "the view did not clear");

        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, r#"view in="Paak""#);
        refresh_library(&mut ui, &ctx);
        assert_eq!(
            ui.library.len(),
            wanted,
            "the collection did not hold what was collected into it"
        );
    }

    /// What the library says about a recording, after a change.
    ///
    /// Takes the identity rather than a store and an index, which is the shape
    /// the seam is moving to anyway — and keeps the `Scan` count in this file
    /// falling rather than rising.
    fn stars(ui: &Ui, recording: Option<Recording2>) -> Option<u8> {
        ui.listened.ratings.get(&recording?).copied()
    }

    fn play_count(ui: &Ui, recording: Option<Recording2>) -> u32 {
        recording
            .and_then(|r| ui.listened.plays.get(&r).copied())
            .unwrap_or(0)
    }

    /// `:rate` acts on what is playing — you rate a song you are hearing.
    #[test]
    fn rating_applies_to_the_playing_track() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_with_history(&store, "playing");

        let ids: Vec<CopyId> = Listing::rows(lib_of(&store));
        let (playing, selected) = (ids[0], ids[1]);
        ui.playback.current = Some(playing);
        flat_view(&mut ui);
        ui.sorted = ui
            .library
            .sorted()
            .iter()
            .position(|id| *id == selected)
            .unwrap();

        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "rate 5");

        assert_eq!(
            stars(&ui, Listing::recording_of(lib_of(&store), playing)),
            Some(5)
        );
        assert!(
            stars(&ui, Listing::recording_of(lib_of(&store), selected)).is_none(),
            "it rated the selection instead of what was playing"
        );
    }

    /// With nothing playing it falls back to the cursor, so browsing and
    /// rating works too.
    #[test]
    fn rating_falls_back_to_the_selection() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_with_history(&store, "selection");
        ui.playback.current = None;
        flat_view(&mut ui);
        ui.sorted = 0;
        let under_cursor = ui.library.sorted()[0];

        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "rate 3");
        assert_eq!(
            stars(&ui, Listing::recording_of(lib_of(&store), under_cursor)),
            Some(3)
        );
    }

    /// A rating is written straight away — it is a judgement, and losing it to
    /// a crash would be worse than losing a play count.
    #[test]
    fn a_rating_is_saved_immediately() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_with_history(&store, "rating-saved");
        let dir = ui.data_dir.clone().unwrap();
        let id = Listing::rows(lib_of(&store))[0];
        ui.playback.current = Some(id);

        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "rate 4");

        let device = crate::model::id::Id::derived(b"test");
        let (back, _) = crate::model::instance::Instance::open(&dir, device, 0);
        let recording = Listing::recording_of(lib_of(&store), id).unwrap();
        assert_eq!(back.catalogue().ratings.get(&recording).copied(), Some(4));
    }

    /// Clearing is an event too, and `none` must fold back to unrated rather
    /// than to nought stars — §13 keeps those different questions.
    #[test]
    fn clearing_a_rating_folds_back_to_unrated() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_with_history(&store, "rating-cleared");
        let dir = ui.data_dir.clone().unwrap();
        let id = Listing::rows(lib_of(&store))[0];
        ui.playback.current = Some(id);

        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "rate 4");
        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "rate none");

        let device = crate::model::id::Id::derived(b"test");
        let (back, _) = crate::model::instance::Instance::open(&dir, device, 0);
        let recording = Listing::recording_of(lib_of(&store), id).unwrap();
        assert_eq!(
            back.catalogue().ratings.get(&recording).copied(),
            None,
            "the later `rate none` did not win"
        );
    }

    /// **A rating follows the relink**, which the scanner's own answer cannot.
    ///
    /// The scanner's answer mints from the tags, so a file pointed at another
    /// recording still reports the id its tags imply, and a rating would go to
    /// the song it used to be. Reachable only where a relink carries no merge
    /// — a correction between two already-named recordings — because the fold
    /// redirects a rating through a merge where there is one.
    #[test]
    fn rating_a_relinked_file_rates_what_it_is_now() {
        use crate::facts::{Fact, Record};
        use crate::model::basis::Basis;

        let store = fixture();
        let l = lib_of(&store);
        let id = Listing::rows(l)[0];
        // **A row is an appearance** (#155), so the copy behind it is asked
        // for — this test rebinds that copy, which is what a relink does.
        let encoding = l.shown_copy(id).expect("the fixture fills it");
        let audio = l.encodings.encodings[&encoding].audio;
        let was = crate::model::id::Id::<Recording>::of_basis(&Basis::Audio(audio));
        let now = crate::model::id::Id::<Recording>::of_basis(&Basis::MusicBrainz(
            uuid::Uuid::from_u128(0xca11),
        ));

        // Somebody identified it: the file holds a different recording now.
        //
        // **Three facts, because a relink moves the appearance too** (#155).
        // The file says which performance it holds and the slot it fills says
        // which performance sits there; moving only the first leaves the row
        // naming the song the file used to be. `Proposal::Identified` emits
        // all three, and this test builds them by hand, so it builds all three.
        let slot = l.placed_at(encoding).expect("the fixture places its copy");
        let placed = &l.spine.tracks[&slot];
        let mut clock = crate::model::clock::HybridClock::new(crate::model::id::Id::derived(b"t"));
        let relink: std::collections::BTreeSet<Record> = [
            Fact::RecordingIdentified {
                recording: now,
                basis: Basis::MusicBrainz(uuid::Uuid::from_u128(0xca11)),
            },
            Fact::EncodingBound {
                encoding,
                from: Some(was),
                to: now,
            },
            Fact::TrackPlaced {
                track: slot,
                medium: placed.medium.id(),
                recording: now,
                position: placed.position,
                title_on_release: None,
            },
        ]
        .into_iter()
        .map(|fact| Record {
            stamp: clock.stamp(100),
            fact,
        })
        .collect();

        let library: &'static _ = Box::leak(Box::new(crate::bridge::imported(
            &store,
            &relink,
            crate::model::id::Id::derived(b"test"),
            200,
        )));
        let ctx = Context {
            library,
            player: None,
            gapless: None,
        };
        let mut ui = ui_with_history(&store, "rate-relinked");
        let dir = ui.data_dir.clone().unwrap();
        ui.playback.current = Some(id);

        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "rate 4");

        let (back, _) =
            crate::model::instance::Instance::open(&dir, crate::model::id::Id::derived(b"test"), 0);
        let cat = back.catalogue();
        assert_eq!(
            cat.ratings.get(&now),
            Some(&4),
            "the rating went to the old song"
        );
        assert_eq!(cat.ratings.get(&was), None);
    }

    /// `:rate none` clears, and `:rate 0` is refused rather than doing it
    /// silently — one rule for zero across both languages.
    #[test]
    fn rate_none_clears_and_rate_zero_is_refused() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_with_history(&store, "clear");
        let id = Listing::rows(lib_of(&store))[0];
        ui.playback.current = Some(id);

        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "rate 4");
        assert_eq!(
            stars(&ui, Listing::recording_of(lib_of(&store), id)),
            Some(4)
        );

        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "rate 0");
        assert_eq!(
            stars(&ui, Listing::recording_of(lib_of(&store), id)),
            Some(4),
            "`rate 0` should have been refused, not silently cleared"
        );
        assert!(ui.status.contains("rate none"), "{:?}", ui.status);

        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "rate none");
        assert_eq!(stars(&ui, Listing::recording_of(lib_of(&store), id)), None);
    }

    /// A bare `:rate` reports rather than changing anything.
    #[test]
    fn a_bare_rate_reports_the_current_rating() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_with_history(&store, "report");
        let id = Listing::rows(lib_of(&store))[0];
        ui.playback.current = Some(id);

        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "rate");
        assert!(ui.status.contains("unrated"), "{:?}", ui.status);

        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "rate 2");
        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "rate");
        assert!(ui.status.contains("2/5"), "{:?}", ui.status);
        assert_eq!(
            stars(&ui, Listing::recording_of(lib_of(&store), id)),
            Some(2),
            "reporting changed the rating"
        );
    }

    /// The arrows drive the menu too. Not the primary binding, but a menu
    /// that ignores them reads as broken — and since candidates run down the
    /// columns, `Down` is genuinely the next candidate.
    #[test]
    fn the_arrows_move_the_menu_like_ctrl_n_and_ctrl_p() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);

        press(&mut ui, &ctx, ":");
        tab(&mut ui, &ctx);
        let candidates = ui.prompt.as_ref().unwrap().candidates().to_vec();

        handle_key(KeyEvent::from(KeyCode::Down), &mut ui, &ctx);
        assert_eq!(
            rendered_selection(&ui, &ctx, 100, 20).as_deref(),
            Some(candidates[1].as_str())
        );
        handle_key(KeyEvent::from(KeyCode::Up), &mut ui, &ctx);
        assert_eq!(
            rendered_selection(&ui, &ctx, 100, 20).as_deref(),
            Some(candidates[0].as_str())
        );
        // Wrapping, the same as C-p.
        handle_key(KeyEvent::from(KeyCode::Up), &mut ui, &ctx);
        assert_eq!(
            rendered_selection(&ui, &ctx, 100, 20).as_deref(),
            Some(candidates.last().unwrap().as_str())
        );
        // And the line was not typed into.
        assert_eq!(ui.prompt.as_ref().unwrap().buffer, "");
    }

    /// A chord is not a keystroke. With no menu open, the keys that drive one
    /// must do nothing at all — before this they typed their own letters, so
    /// `C-n` `C-p` `C-y` on an empty `:` line left "npy" in the buffer.
    #[test]
    fn the_menu_chords_are_not_typed_into_the_line() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);

        press(&mut ui, &ctx, ":");
        for k in ["^n", "^p", "^y", "^a"] {
            press(&mut ui, &ctx, k);
        }
        handle_key(KeyEvent::from(KeyCode::Down), &mut ui, &ctx);
        handle_key(KeyEvent::from(KeyCode::Up), &mut ui, &ctx);

        let prompt = ui.prompt.as_ref().expect("the line should still be open");
        assert_eq!(prompt.buffer, "", "a chord was typed into the line");
    }

    /// Cycling past the bottom of a capped menu must scroll it, or the choice
    /// moves somewhere the user cannot see.
    #[test]
    fn the_menu_scrolls_to_keep_the_selection_visible() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);

        press(&mut ui, &ctx, ":");
        tab(&mut ui, &ctx);
        let candidates = ui.prompt.as_ref().unwrap().candidates().to_vec();
        // Narrow, so the 63 verbs need far more rows than the menu can show.
        let (w, h) = (24u16, 24u16);

        for (n, expected) in candidates.iter().enumerate() {
            if n > 0 {
                press(&mut ui, &ctx, "^n");
            }
            assert_eq!(
                rendered_selection(&ui, &ctx, w, h).as_deref(),
                Some(expected.as_str()),
                "candidate {n} ({expected}) was selected but not on screen"
            );
        }
    }

    /// `C-y` replaces the word being typed and closes the menu.
    #[test]
    fn ctrl_y_accepts_the_highlighted_candidate() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);

        press(&mut ui, &ctx, ":");
        tab(&mut ui, &ctx);
        let second = ui.prompt.as_ref().unwrap().candidates()[1].clone();

        press(&mut ui, &ctx, "^n");
        press(&mut ui, &ctx, "^y");

        let prompt = ui.prompt.as_ref().expect("the line should still be open");
        assert_eq!(prompt.buffer, format!("{second} "));
        assert!(
            prompt.candidates().is_empty(),
            "the menu should be dismissed"
        );
        assert_eq!(rendered_selection(&ui, &ctx, 100, 20), None);
    }

    /// `C-y` straight after `Tab` takes the first candidate — and the menu
    /// says so, rather than leaving the key's effect to be discovered.
    #[test]
    fn ctrl_y_without_moving_takes_the_highlighted_first_candidate() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);

        press(&mut ui, &ctx, ":");
        tab(&mut ui, &ctx);
        let first = ui.prompt.as_ref().unwrap().candidates()[0].clone();
        assert_eq!(
            rendered_selection(&ui, &ctx, 100, 20).as_deref(),
            Some(first.as_str()),
            "the candidate C-y would take must be visibly highlighted"
        );

        press(&mut ui, &ctx, "^y");
        assert_eq!(ui.prompt.as_ref().unwrap().buffer, format!("{first} "));
    }

    /// `C-y` on a `set key=value` completion replaces the value, not the whole
    /// word — the split is inside the word rather than at a space.
    #[test]
    fn ctrl_y_completes_the_value_half_of_a_setting() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);

        press(&mut ui, &ctx, ":");
        for c in "set scope=".chars() {
            handle_key(KeyEvent::from(KeyCode::Char(c)), &mut ui, &ctx);
        }
        tab(&mut ui, &ctx);
        let first = ui.prompt.as_ref().unwrap().candidates()[0].clone();

        press(&mut ui, &ctx, "^y");
        assert_eq!(
            ui.prompt.as_ref().unwrap().buffer,
            format!("set scope={first} ")
        );
    }

    /// Esc closes the menu first and the line second, so dismissing a list of
    /// possibilities does not throw away what has been typed.
    #[test]
    fn esc_dismisses_the_menu_before_the_line() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);

        press(&mut ui, &ctx, ":");
        for c in "sea".chars() {
            handle_key(KeyEvent::from(KeyCode::Char(c)), &mut ui, &ctx);
        }
        tab(&mut ui, &ctx);
        let typed = ui.prompt.as_ref().unwrap().buffer.clone();
        assert!(!ui.prompt.as_ref().unwrap().candidates().is_empty());

        handle_key(KeyEvent::from(KeyCode::Esc), &mut ui, &ctx);
        let prompt = ui.prompt.as_ref().expect("the line should survive");
        assert!(prompt.candidates().is_empty(), "the menu should be gone");
        assert_eq!(prompt.buffer, typed, "the line should be untouched");

        handle_key(KeyEvent::from(KeyCode::Esc), &mut ui, &ctx);
        assert!(ui.prompt.is_none(), "a second Esc should close the line");
    }

    /// With a menu open Tab cycles it, as vim's wildmenu does — re-completing
    /// would be a no-op against an unchanged candidate set.
    #[test]
    fn tab_cycles_once_the_menu_is_open() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);

        press(&mut ui, &ctx, ":");
        tab(&mut ui, &ctx);
        let candidates = ui.prompt.as_ref().unwrap().candidates().to_vec();

        tab(&mut ui, &ctx);
        assert_eq!(
            rendered_selection(&ui, &ctx, 100, 20).as_deref(),
            Some(candidates[1].as_str())
        );
        tab(&mut ui, &ctx);
        assert_eq!(
            rendered_selection(&ui, &ctx, 100, 20).as_deref(),
            Some(candidates[2].as_str())
        );
    }

    /// Typing dismisses the menu, so the keys that drive it stop applying and
    /// go back to being text.
    #[test]
    fn narrowing_moves_the_selection_to_the_top() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);

        press(&mut ui, &ctx, ":");
        tab(&mut ui, &ctx);
        press(&mut ui, &ctx, "^n");
        assert!(rendered_selection(&ui, &ctx, 100, 20).is_some());

        // Typing narrows rather than dismissing, so the selection moves back
        // to the top of whatever survived rather than pointing at a candidate
        // that is no longer there.
        handle_key(KeyEvent::from(KeyCode::Char('s')), &mut ui, &ctx);
        let prompt = ui.prompt.as_ref().unwrap();
        assert_eq!(prompt.buffer, "s");
        assert_eq!(prompt.selected, 0, "a stale selection survived");
        let first = prompt.candidates()[0].clone();
        assert_eq!(
            rendered_selection(&ui, &ctx, 100, 20).as_deref(),
            Some(first.as_str())
        );
    }

    #[test]
    fn tab_completes_a_verb() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);

        press(&mut ui, &ctx, ":");
        for c in "qui".chars() {
            handle_key(KeyEvent::from(KeyCode::Char(c)), &mut ui, &ctx);
        }
        tab(&mut ui, &ctx);
        assert_eq!(typed(&ui), "quit ");
        // And it did not run: Tab completes, Enter commits.
        assert!(!ui.quit);
    }

    #[test]
    fn tab_lists_the_options_when_ambiguous() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);

        press(&mut ui, &ctx, ":");
        for c in "pan".chars() {
            handle_key(KeyEvent::from(KeyCode::Char(c)), &mut ui, &ctx);
        }
        tab(&mut ui, &ctx);
        assert_eq!(typed(&ui), "pane-", "extended past the divergence");

        let out = render(&ui, &ctx, 100, 20);
        assert!(out.contains("pane-next"), "{out}");
        assert!(out.contains("pane-left"), "{out}");
        assert!(out.contains("completions"), "no menu drawn:\n{out}");
    }

    /// `:` then Tab is the "what can I even type" case, and 63 verbs joined
    /// into a status line was useless.
    #[test]
    fn tab_on_an_empty_line_shows_a_menu() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);

        press(&mut ui, &ctx, ":");
        tab(&mut ui, &ctx);

        let count = ui.prompt.as_ref().unwrap().candidates().len();
        assert_eq!(count, crate::cmd::parse::VERBS.len());

        // Narrow, so the vocabulary cannot fit however small it gets — the
        // cap is what is under test, not how many verbs there happen to be.
        let out = render(&ui, &ctx, 60, 20);
        // Derived, not spelled out: a hardcoded count breaks whenever the
        // vocabulary changes, which says nothing about the menu.
        let title = format!("{} completions", crate::cmd::parse::VERBS.len());
        assert!(out.contains(&title), "{out}");
        // Laid out in columns, so several verbs share a line. Derived, like
        // the count: naming a verb made this fail when another was added and
        // pushed that one into the hidden remainder.
        let first = crate::cmd::parse::VERBS[0];
        assert!(out.contains(first), "{first} missing:\n{out}");
        assert!(
            out.lines().any(|l| l.matches("  ").count() > 1),
            "not in columns:\n{out}"
        );
        // Capped, with the remainder counted rather than silently dropped.
        assert!(out.contains("more"), "no overflow notice:\n{out}");
    }

    /// The two-step the report described: `c` extends, then Tab lists.
    #[test]
    fn extending_then_listing_is_two_presses() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);

        press(&mut ui, &ctx, ":");
        for c in "sea".chars() {
            handle_key(KeyEvent::from(KeyCode::Char(c)), &mut ui, &ctx);
        }
        tab(&mut ui, &ctx);
        // `search`, `search-next` and `search-prev` agree this far.
        assert_eq!(typed(&ui), "search");

        tab(&mut ui, &ctx);
        let candidates = &ui.prompt.as_ref().unwrap().candidates();
        assert!(candidates.contains(&"search".to_string()), "{candidates:?}");
        assert!(
            candidates.contains(&"search-next".to_string()),
            "{candidates:?}"
        );
    }

    #[test]
    fn typing_narrows_the_menu() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);

        press(&mut ui, &ctx, ":");
        tab(&mut ui, &ctx);
        let all = ui.prompt.as_ref().unwrap().candidates().len();
        assert!(all > 10);

        handle_key(KeyEvent::from(KeyCode::Char('s')), &mut ui, &ctx);
        let narrowed: Vec<String> = ui.prompt.as_ref().unwrap().candidates().to_vec();
        assert!(
            narrowed.len() < all && !narrowed.is_empty(),
            "typing should narrow, not dismiss: {narrowed:?}"
        );
        assert!(
            narrowed.iter().all(|c| c.starts_with('s')),
            "everything left should match what was typed: {narrowed:?}"
        );
        assert!(render(&ui, &ctx, 100, 20).contains("completions"));
    }

    /// The line is never rewritten by filtering. `Tab` is the only key that
    /// edits what you typed; narrowing the list must not silently complete it.
    #[test]
    fn narrowing_never_rewrites_the_line() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);

        press(&mut ui, &ctx, ":");
        tab(&mut ui, &ctx);
        // "sea" leaves search, search-next and search-prev — a common prefix
        // of "search", which `Tab` would apply and typing must not.
        for c in "sea".chars() {
            handle_key(KeyEvent::from(KeyCode::Char(c)), &mut ui, &ctx);
        }
        assert_eq!(ui.prompt.as_ref().unwrap().buffer, "sea");
        assert!(ui.prompt.as_ref().unwrap().candidates().len() >= 3);
    }

    /// Typing past the last match leaves the menu **open**, saying so. A list
    /// that vanished would read as a swallowed keystroke.
    #[test]
    fn no_matches_keeps_the_menu_open_and_says_so() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);

        press(&mut ui, &ctx, ":");
        tab(&mut ui, &ctx);
        for c in "zzz".chars() {
            handle_key(KeyEvent::from(KeyCode::Char(c)), &mut ui, &ctx);
        }
        let prompt = ui.prompt.as_ref().unwrap();
        assert!(
            prompt.menu.is_some(),
            "the menu closed instead of saying so"
        );
        assert!(prompt.candidates().is_empty());

        let out = render(&ui, &ctx, 100, 20);
        assert!(out.contains("no matches"), "{out}");

        // And the line is still executable — `:seek +30` has no candidates for
        // its argument either, and must still run.
        assert_eq!(prompt.buffer, "zzz");
    }

    /// `set key=value` is one word whose halves complete against different
    /// things, so filtering has to make the same split inside the word that
    /// completion does — otherwise typing a value narrows against verbs.
    #[test]
    fn narrowing_works_inside_a_setting_value() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);

        press(&mut ui, &ctx, ":");
        for c in "set replaygain=a".chars() {
            handle_key(KeyEvent::from(KeyCode::Char(c)), &mut ui, &ctx);
        }
        tab(&mut ui, &ctx);
        let all: Vec<String> = ui.prompt.as_ref().unwrap().candidates().to_vec();
        // Tab extended to the common prefix of album/auto first.
        assert_eq!(ui.prompt.as_ref().unwrap().buffer, "set replaygain=a");
        assert_eq!(all, vec!["album", "auto"]);

        handle_key(KeyEvent::from(KeyCode::Char('l')), &mut ui, &ctx);
        let narrowed: Vec<String> = ui.prompt.as_ref().unwrap().candidates().to_vec();
        assert_eq!(
            narrowed,
            vec!["album".to_string()],
            "narrowed against verbs instead of the value half?"
        );

        handle_key(KeyEvent::from(KeyCode::Char('b')), &mut ui, &ctx);
        assert_eq!(
            ui.prompt.as_ref().unwrap().candidates(),
            ["album".to_string()]
        );
        assert_eq!(ui.prompt.as_ref().unwrap().buffer, "set replaygain=alb");
    }

    /// Backspace widens the list again. This is the payoff of deriving the
    /// candidates from the buffer: there is nothing to undo.
    #[test]
    fn backspace_brings_the_candidates_back() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);

        press(&mut ui, &ctx, ":");
        tab(&mut ui, &ctx);
        let all = ui.prompt.as_ref().unwrap().candidates().len();

        for c in "zzz".chars() {
            handle_key(KeyEvent::from(KeyCode::Char(c)), &mut ui, &ctx);
        }
        assert!(ui.prompt.as_ref().unwrap().candidates().is_empty());

        for _ in 0..3 {
            handle_key(KeyEvent::from(KeyCode::Backspace), &mut ui, &ctx);
        }
        assert_eq!(
            ui.prompt.as_ref().unwrap().candidates().len(),
            all,
            "backspacing back to an empty line should offer everything again"
        );
    }

    #[test]
    fn a_unique_completion_shows_no_menu() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);

        press(&mut ui, &ctx, ":");
        for c in "qui".chars() {
            handle_key(KeyEvent::from(KeyCode::Char(c)), &mut ui, &ctx);
        }
        tab(&mut ui, &ctx);
        assert_eq!(typed(&ui), "quit ");
        // A menu of one would be noise: it is already applied.
        assert!(ui.prompt.as_ref().unwrap().candidates().is_empty());
    }

    #[test]
    fn the_menu_is_capped_and_says_how_many_were_hidden() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);

        press(&mut ui, &ctx, ":");
        tab(&mut ui, &ctx);
        // Narrow, so every verb needs its own row and they cannot all fit.
        let out = render(&ui, &ctx, 30, 20);
        assert!(out.contains("more"), "no overflow notice:\n{out}");
    }

    /// Completion has to see the catalogs the application actually has.
    #[test]
    fn tab_completes_a_catalog_name() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = catalog_ui(&store);

        press(&mut ui, &ctx, ":");
        for c in "catalog pa".chars() {
            handle_key(KeyEvent::from(KeyCode::Char(c)), &mut ui, &ctx);
        }
        tab(&mut ui, &ctx);
        assert_eq!(typed(&ui), "catalog paak ");
    }

    #[test]
    fn tab_completes_a_setting_value_after_the_equals() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);

        press(&mut ui, &ctx, ":");
        for c in "set scope=ou".chars() {
            handle_key(KeyEvent::from(KeyCode::Char(c)), &mut ui, &ctx);
        }
        tab(&mut ui, &ctx);
        assert_eq!(typed(&ui), "set scope=outer");

        // And the completed line still parses and runs.
        handle_key(KeyEvent::from(KeyCode::Enter), &mut ui, &ctx);
        assert_eq!(ui.playback.scope, crate::next::Scope::Outer);
    }

    #[test]
    fn tab_completes_a_nested_command_after_bind() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);

        press(&mut ui, &ctx, ":");
        // `pau`, not `pla`: `play` and `playlist` share a prefix, so `pla`
        // completes to the common stem and this would stop testing that a
        // *unique* match appends its space.
        for c in "bind common Z pau".chars() {
            handle_key(KeyEvent::from(KeyCode::Char(c)), &mut ui, &ctx);
        }
        tab(&mut ui, &ctx);
        assert_eq!(typed(&ui), "bind common Z pause ");
    }

    #[test]
    fn tab_says_so_when_nothing_matches() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);

        press(&mut ui, &ctx, ":");
        for c in "frobni".chars() {
            handle_key(KeyEvent::from(KeyCode::Char(c)), &mut ui, &ctx);
        }
        tab(&mut ui, &ctx);
        // The typed text survives: completion must never eat what you wrote.
        assert_eq!(typed(&ui), "frobni");
        assert!(ui.status.contains("no completion"), "{}", ui.status);
    }

    #[test]
    fn tab_does_nothing_in_the_search_prompt() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);

        press(&mut ui, &ctx, "/");
        for c in "bur".chars() {
            handle_key(KeyEvent::from(KeyCode::Char(c)), &mut ui, &ctx);
        }
        tab(&mut ui, &ctx);
        // There is no closed vocabulary to complete a search against.
        assert_eq!(typed(&ui), "bur");
    }
    /// Rows as `(text, any cell bold)`.
    ///
    /// Cells are indexed by character, not byte — the `│` border alone is
    /// three bytes in UTF-8, so a `str::find` offset is not a column.
    fn rows_with_bold(ui: &Ui, ctx: &Context<'_>, w: u16, h: u16) -> Vec<(String, bool)> {
        use ratatui::style::Modifier;
        let mut terminal = Terminal::new(ratatui::backend::TestBackend::new(w, h)).unwrap();
        terminal.draw(|f| draw(f, ui, ctx)).unwrap();
        let buf = terminal.backend().buffer().clone();
        (0..buf.area.height)
            .map(|y| {
                let text: String = (0..buf.area.width)
                    .map(|x| buf[(x, y)].symbol().to_string())
                    .collect();
                let bold =
                    (0..buf.area.width).any(|x| buf[(x, y)].modifier.contains(Modifier::BOLD));
                (text.trim_end().to_string(), bold)
            })
            .collect()
    }

    /// Spotting what is playing without reading the status bar — the point of
    /// the whole thing during a long listen.
    #[test]
    fn the_playing_track_is_marked_in_the_list() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        flat_view(&mut ui);

        let playing = ui.library.sorted()[2];
        ui.playback.current = Some(playing);
        // Cursor elsewhere, so the mark cannot be the selection highlight.
        ui.sorted = 0;

        let title = Listing::listed(lib_of(&store), playing)
            .unwrap()
            .title
            .to_string();
        let rows = rows_with_bold(&ui, &ctx, 90, 20);
        let row = rows
            .iter()
            .find(|(text, _)| text.contains(&title))
            .unwrap_or_else(|| panic!("the playing track was not drawn:\n{rows:#?}"));
        assert!(row.1, "the playing track is not emphasised: {:?}", row.0);
    }

    /// Counted rather than checked row by row, because the *selected* row is
    /// bold too — the selection style says so. What the mark adds is one more
    /// emphasised track, and that is what this measures.
    #[test]
    fn nothing_playing_means_no_extra_emphasis() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        flat_view(&mut ui);
        ui.sorted = 0;

        let bold_tracks = |ui: &Ui| {
            rows_with_bold(ui, &ctx, 90, 20)
                .into_iter()
                .filter(|(text, bold)| *bold && text.starts_with('│') && !text.contains("──"))
                .count()
        };

        ui.playback.current = None;
        assert_eq!(
            bold_tracks(&ui),
            1,
            "only the cursor row should be emphasised"
        );

        ui.playback.current = Some(ui.library.sorted()[2]);
        assert_eq!(
            bold_tracks(&ui),
            2,
            "the playing track should add exactly one more"
        );
    }

    /// A track can be in the library, a playlist and the queue at once, and
    /// should be marked wherever it appears.
    #[test]
    fn the_mark_follows_the_track_into_other_lists() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);

        let playing = ui.library.sorted()[1];
        ui.playlist.push(playing);
        ui.playback.current = Some(playing);
        ui.set_view(View::Playlist);

        let title = Listing::listed(lib_of(&store), playing)
            .unwrap()
            .title
            .to_string();
        let rows = rows_with_bold(&ui, &ctx, 90, 12);
        let row = rows
            .iter()
            .find(|(text, _)| text.contains(&title))
            .expect("not drawn in the playlist");
        assert!(row.1, "not marked in the playlist: {:?}", row.0);
    }
    /// Colours of the row the cursor is on, as actually rendered.
    fn cursor_row_colours(
        ui: &Ui,
        ctx: &Context<'_>,
        needle: &str,
    ) -> (ratatui::style::Color, ratatui::style::Color) {
        let mut terminal = Terminal::new(ratatui::backend::TestBackend::new(90, 20)).unwrap();
        terminal.draw(|f| draw(f, ui, ctx)).unwrap();
        let buf = terminal.backend().buffer().clone();
        for y in 0..buf.area.height {
            let text: String = (0..buf.area.width)
                .map(|x| buf[(x, y)].symbol().to_string())
                .collect();
            if text.contains(needle) {
                // A cell inside the title, not the border.
                let x = (0..buf.area.width)
                    .find(|x| buf[(*x, y)].symbol() != " " && buf[(*x, y)].symbol() != "│")
                    .unwrap_or(1);
                let cell = &buf[(x, y)];
                return (cell.fg, cell.bg);
            }
        }
        panic!("row containing {needle:?} was not drawn");
    }

    /// The cursor landing on the playing track must not hide which track is
    /// playing — the selection colour would otherwise mask it.
    #[test]
    fn the_cursor_keeps_the_playing_colour() {
        use ratatui::style::Color;
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        flat_view(&mut ui);

        let playing = ui.library.sorted()[1];
        let title = Listing::listed(lib_of(&store), playing)
            .unwrap()
            .title
            .to_string();
        ui.playback.current = Some(playing);

        // Cursor elsewhere: ordinary selection colour on that other row.
        ui.sorted = 0;
        let other = Listing::listed(lib_of(&store), ui.library.sorted()[0])
            .expect("a row")
            .title
            .to_string();
        let (fg, bg) = cursor_row_colours(&ui, &ctx, &other);
        assert_eq!(fg, Color::Magenta, "the normal selection changed");

        // Cursor on the playing track: green kept, surface kept.
        ui.sorted = 1;
        let (fg2, bg2) = cursor_row_colours(&ui, &ctx, &title);
        assert_eq!(fg2, Color::Green, "the cursor masked the playing mark");
        assert_eq!(bg2, bg, "the selection surface should be unchanged");
    }

    /// **The album grouping is computed once, not once a frame** — #295.
    ///
    /// Finding album boundaries reads every row, and view 2's list is the library: measured on
    /// 7,289 rows it was **731ms a frame**, against 41ns through the cache and 13.7µs for the
    /// same frame with the dividers off. The windowing #261 added covers what a list *formats*,
    /// not what it *groups*.
    #[test]
    fn a_second_frame_reuses_the_album_grouping() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        flat_view(&mut ui);
        assert!(
            ui.album_headers,
            "the dividers are what costs, so they must be on"
        );

        // **The instrument**: nothing has grouped yet, so "the same list came back" below
        // cannot hold for the wrong reason for ever.
        assert!(
            ui.grouped.borrow().is_none(),
            "something had already grouped before the first frame"
        );

        let mut terminal = Terminal::new(ratatui::backend::TestBackend::new(90, 20)).unwrap();
        terminal.draw(|f| draw(f, &ui, &ctx)).unwrap();
        let first = ui
            .grouped
            .borrow()
            .as_ref()
            .map(|(_, rows)| std::rc::Rc::clone(rows))
            .expect("the first frame did not group anything");

        // **The second instrument, computed from the rows and not from the cache.** Dividers
        // were really inserted, so the branch under test is the expensive one rather than the
        // `else` that maps ids straight through — which would make the claim below trivial.
        assert!(
            first.len() > ui.library.sorted().len(),
            "no dividers were built, so this is not the grouped path: {} rows for {} tracks",
            first.len(),
            ui.library.sorted().len()
        );

        terminal.draw(|f| draw(f, &ui, &ctx)).unwrap();
        let second = ui
            .grouped
            .borrow()
            .as_ref()
            .map(|(_, rows)| std::rc::Rc::clone(rows))
            .expect("the second frame dropped the grouping");
        assert!(
            std::rc::Rc::ptr_eq(&first, &second),
            "the second frame grouped the whole list again"
        );
    }

    /// **A refold drops the grouping**, because its headers are names — #295.
    ///
    /// The dividers carry `file_under` and `album`, so a grouping kept across a refold would
    /// draw the names the library used to have. It goes out through the same door as
    /// [`Ui::about`] rather than at each of the places that cause one.
    #[test]
    fn a_refold_drops_the_album_grouping() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        flat_view(&mut ui);

        let mut terminal = Terminal::new(ratatui::backend::TestBackend::new(90, 20)).unwrap();
        terminal.draw(|f| draw(f, &ui, &ctx)).unwrap();
        // The instrument: there is something to drop, asserted before dropping it.
        assert!(
            ui.grouped.borrow().is_some(),
            "nothing was cached, so clearing it proves nothing"
        );

        refresh_library(&mut ui, &ctx);
        assert!(
            ui.grouped.borrow().is_none(),
            "the grouping survived a refold and can now draw stale names"
        );
    }

    /// A pane that is not focused still shows where its cursor is, dimmed —
    /// otherwise coming back to it is a guess. View 3 is the two-pane one now.
    #[test]
    fn an_unfocused_pane_keeps_its_dim_selection() {
        use ratatui::style::Color;
        let store = genre_fixture();
        let ctx = ctx_of(&store);
        let (mut ui, _) = ui_with_saved(&store, "dim-pane");
        new_playlist(&mut ui, &ctx, "mix");
        for id in Listing::rows(lib_of(&store)) {
            ui.playlist.push(id);
        }
        ui.set_view(View::Playlist);
        ui.playlist_pane = Pane::Tree;

        let title = Listing::listed(lib_of(&store), ui.playlist.entries()[0])
            .expect("a row")
            .title
            .to_string();
        let (fg, _) = cursor_row_colours(&ui, &ctx, &title);
        assert_ne!(fg, Color::Green, "an unfocused pane looked focused");
    }

    /// A list longer than the pane, so the cursor has somewhere to be other
    /// than the edge.
    fn tall_fixture(n: usize) -> Scan {
        let mut store = Scan::new();
        for i in 0..n {
            store.upsert(Track {
                path: PathBuf::from(format!("/m/tall/{i:03}.mp3")),
                artist: Some("Tall".into()),
                album: Some("Album".into()),
                title: Some(format!("Track {i:03}")),
                tracknumber: Some(i as u32 + 1),
                duration: Duration::from_secs(100),
                ..Default::default()
            });
        }
        store
    }

    /// `G` then `k` used to drag the whole view up with the cursor pinned to
    /// the bottom line, because a fresh `ListState` starts at offset zero and
    /// ratatui then scrolls the least it can to reach the selection.
    #[test]
    fn k_after_g_walks_up_the_page_rather_than_dragging_the_view() {
        let store = tall_fixture(40);
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        flat_view(&mut ui);
        ui.album_headers = false;

        press(&mut ui, &ctx, "G");
        let at_bottom = render(&ui, &ctx, 90, 12);
        assert!(at_bottom.contains("Track 039"), "G should reach the end");

        press(&mut ui, &ctx, "k");
        let after = render(&ui, &ctx, 90, 12);
        assert!(
            after.contains("Track 039"),
            "the last row scrolled off, so the cursor never left the bottom line:\n{after}"
        );
        assert!(after.contains("Track 038"), "and the cursor is on 038");
    }

    /// The other direction still works, which is what made the bug hard to
    /// see: from the top the view only starts moving once the cursor reaches
    /// the bottom, and that part was always right.
    #[test]
    fn j_from_the_top_fills_the_page_before_scrolling() {
        let store = tall_fixture(40);
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        flat_view(&mut ui);
        ui.album_headers = false;

        press(&mut ui, &ctx, "g g");
        press(&mut ui, &ctx, "j");
        let after = render(&ui, &ctx, 90, 12);
        assert!(
            after.contains("Track 000"),
            "one j should not have scrolled anything:\n{after}"
        );
    }

    /// Each list keeps its own place, or stepping to another view and back
    /// would land you somewhere you never scrolled to.
    #[test]
    fn each_view_remembers_its_own_scroll() {
        let store = tall_fixture(40);
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        flat_view(&mut ui);
        ui.album_headers = false;

        press(&mut ui, &ctx, "G");
        let _ = render(&ui, &ctx, 90, 12);

        ui.set_view(View::Queue);
        let queue = render(&ui, &ctx, 90, 12);
        assert!(!queue.contains("Track 039"), "the queue is empty:\n{queue}");

        flat_view(&mut ui);
        let back = render(&ui, &ctx, 90, 12);
        assert!(
            back.contains("Track 039"),
            "view 2 should still be where it was left:\n{back}"
        );
    }

    /// Remembering the offset means it can outlive the rows it referred to —
    /// a fold closing, a filter narrowing, `dd` on the last entry. ratatui
    /// clamps, and this says so rather than trusting it.
    #[test]
    fn a_scroll_left_past_the_end_of_a_shrunken_list_still_draws() {
        let store = tall_fixture(40);
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        flat_view(&mut ui);
        ui.album_headers = false;
        ui.sorted = 0;
        ui.sorted_scroll.scroll_to(9_999);

        let out = render(&ui, &ctx, 90, 12);
        assert!(
            out.contains("Track 000"),
            "a stale offset should clamp, not blank the pane:\n{out}"
        );
    }
    /// Its own store rather than the shared fixture: adding a row there moves
    /// every count and rendering assertion in the file, and this needs exactly
    /// two tracks to say what it means.
    fn marked_fixture() -> Scan {
        let mut store = Scan::new();
        store.upsert(Track {
            path: PathBuf::from("/m/loffler/01.mp3"),
            artist: Some("Christian Löffler".into()),
            album: Some("A Life ⧸ Young Alaska".into()),
            title: Some("Nothing Is Real".into()),
            tracknumber: Some(1),
            duration: Duration::from_secs(267),
            ..Default::default()
        });
        store.upsert(Track {
            path: PathBuf::from("/m/aaa/01.mp3"),
            artist: Some("Aaa Ordinary".into()),
            album: Some("Plain".into()),
            title: Some("First".into()),
            tracknumber: Some(1),
            duration: Duration::from_secs(100),
            ..Default::default()
        });
        store
    }

    /// The whole point, end to end: `/` finds him without the umlaut, and
    /// spelled out the way German spells it when the key is missing.
    #[test]
    fn search_finds_an_umlaut_however_it_is_typed() {
        let store = marked_fixture();
        let ctx = ctx_of(&store);

        for typed in ["loffler", "loeffler", "löffler", "Loffler"] {
            let mut ui = ui_of(&store, true);
            flat_view(&mut ui);
            ui.sorted = 0;
            press(&mut ui, &ctx, "/");
            type_line(&mut ui, &ctx, typed);

            let landed = ui.library.sorted()[ui.sorted];
            let artist = Listing::listed(lib_of(&store), landed).map(|r| r.file_under.to_string());
            assert_eq!(
                artist.as_deref(),
                Some("Christian Löffler"),
                "/{typed} landed somewhere else"
            );
        }
    }

    /// The tag holds `/`; the filename holds `⧸`, because Windows forbids the
    /// first. Searching has to put them back together.
    #[test]
    fn search_crosses_the_fullwidth_stand_ins() {
        let store = marked_fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        flat_view(&mut ui);
        ui.sorted = 0;

        press(&mut ui, &ctx, "/");
        type_line(&mut ui, &ctx, "a life / young");

        let landed = ui.library.sorted()[ui.sorted];
        assert_eq!(
            Listing::listed(lib_of(&store), landed).and_then(|r| r.album_if_named),
            Some("A Life ⧸ Young Alaska".to_owned())
        );
    }

    /// Folding must not quietly become fuzzy matching — a real miss still
    /// misses, and says so.
    #[test]
    fn a_search_that_should_miss_still_misses() {
        let store = marked_fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        flat_view(&mut ui);
        ui.sorted = 0;

        press(&mut ui, &ctx, "/");
        type_line(&mut ui, &ctx, "lieffler");
        assert_eq!(ui.sorted, 0, "nothing should have matched");
    }

    /// A library deep enough that a `zr` inserts many rows above the cursor.
    fn many_artists(n: usize) -> Scan {
        let mut store = Scan::new();
        for i in 0..n {
            for t in 1..=2u32 {
                store.upsert(Track {
                    path: PathBuf::from(format!("/m/{i:03}/{t}.mp3")),
                    artist: Some(format!("Artist {i:03}")),
                    album: Some(format!("Album {i:03}")),
                    title: Some(format!("Track {t}")),
                    tracknumber: Some(t),
                    duration: Duration::from_secs(100),
                    ..Default::default()
                });
            }
        }
        store
    }

    /// `zr` should open the tree *behind* the cursor: the row you are looking
    /// at stays where it is, and the new rows appear around it. Keeping the
    /// node without keeping the row makes the cursor jump down the screen by
    /// however many albums were inserted above it.
    ///
    /// Far enough down that the view is **already scrolled** — with the
    /// viewport at row zero the screen row and the list index are the same
    /// number, and a test cannot tell which one the code used.
    #[test]
    fn zr_holds_the_cursor_still_on_screen() {
        let store = many_artists(20);
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        ui.set_view(View::Tree);

        press(&mut ui, &ctx, "1 5 G");
        let before = render(&ui, &ctx, 90, 14);
        assert!(
            ui.tree_scroll.top() > 0,
            "the view should be scrolled:\n{before}"
        );
        let was = tree_cursor_row(&ui);

        press(&mut ui, &ctx, "z r");
        let after = render(&ui, &ctx, 90, 14);
        assert_eq!(
            tree_cursor_row(&ui),
            was,
            "the cursor moved down the screen as the tree opened:\nbefore:\n{before}\nafter:\n{after}"
        );
        assert!(
            after.contains("Artist 014"),
            "and it is still on the row it was on:\n{after}"
        );
    }

    /// Where the tree's cursor sits on screen, after the frame that decided
    /// it — ratatui clamps the offset at render, so reading it before would be
    /// reading a request rather than a result.
    fn tree_cursor_row(ui: &Ui) -> usize {
        ui.tree.selected.saturating_sub(ui.tree_scroll.top())
    }

    /// And the same coming back. Deep enough into the list that there *are*
    /// enough rows above the cursor to hold it where it was — near the top
    /// there are not, which is the next test.
    #[test]
    fn zm_holds_the_cursor_still_on_screen() {
        let store = many_artists(20);
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        ui.set_view(View::Tree);

        press(&mut ui, &ctx, "z r");
        press(&mut ui, &ctx, "3 0 G");
        let before = render(&ui, &ctx, 90, 14);
        let was = tree_cursor_row(&ui);

        press(&mut ui, &ctx, "z m");
        let after = render(&ui, &ctx, 90, 14);
        assert_eq!(
            tree_cursor_row(&ui),
            was,
            "the cursor moved as the tree closed:\nbefore:\n{before}\nafter:\n{after}"
        );
    }

    /// Near the top of the tree the request is impossible: collapsing leaves
    /// fewer rows above the cursor than the screen row it wants, and there is
    /// no negative offset. It rides as high as it can rather than scrolling
    /// past the start.
    #[test]
    fn zm_near_the_top_settles_for_the_top() {
        let store = many_artists(20);
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        ui.set_view(View::Tree);

        press(&mut ui, &ctx, "z r");
        press(&mut ui, &ctx, "1 0 G");
        let _ = render(&ui, &ctx, 90, 14);

        press(&mut ui, &ctx, "z m");
        let after = render(&ui, &ctx, 90, 14);
        assert_eq!(ui.tree_scroll.top(), 0, "should be showing the start");
        assert!(
            after.contains("Artist 000"),
            "and the first row with it:\n{after}"
        );
    }

    /// `zo` acts on the node under the cursor, so everything it changes is
    /// below — the row must not be dragged to compensate for nothing.
    #[test]
    fn zo_leaves_the_cursor_where_it_is() {
        let store = many_artists(20);
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        ui.set_view(View::Tree);

        press(&mut ui, &ctx, "1 5 G");
        let before = render(&ui, &ctx, 90, 14);
        let was = tree_cursor_row(&ui);

        press(&mut ui, &ctx, "z o");
        let after = render(&ui, &ctx, 90, 14);
        assert_eq!(
            tree_cursor_row(&ui),
            was,
            "nothing above the cursor changed, so nothing should have moved:\nbefore:\n{before}\nafter:\n{after}"
        );
    }

    /// The reason `levels()` exists rather than anchoring everything. `zc` on
    /// something already closed walks up to the parent, and the cursor should
    /// *move up the screen* to it — as it does in vim, and as `h` has always
    /// done here. Anchoring would drag the whole view down to keep the parent
    /// where the child had been.
    #[test]
    fn zc_walking_up_moves_the_cursor_rather_than_the_view() {
        let store = many_artists(20);
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        ui.set_view(View::Tree);

        press(&mut ui, &ctx, "z r");
        press(&mut ui, &ctx, "3 0 G");
        let before = render(&ui, &ctx, 90, 14);
        let was = tree_cursor_row(&ui);
        let top = ui.tree_scroll.top();

        // On a closed album, so `zc` closes the artist above it and moves there.
        press(&mut ui, &ctx, "z c");
        let after = render(&ui, &ctx, 90, 14);
        assert_eq!(
            ui.tree_scroll.top(),
            top,
            "the view should not have scrolled:\nbefore:\n{before}\nafter:\n{after}"
        );
        assert!(
            tree_cursor_row(&ui) < was,
            "the cursor should have walked up the screen, not stayed put"
        );
    }

    /// The point of the `~` filler. Collapsing near the *end* of the tree
    /// leaves fewer rows below the cursor than the pane can show, and without
    /// somewhere to put the shortfall the list stops scrolling and the cursor
    /// drops to the last line — however carefully the fold code held it.
    #[test]
    fn zm_near_the_end_holds_the_cursor_and_shows_filler() {
        let store = many_artists(20);
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        ui.set_view(View::Tree);

        // `G` then back up the page, so the cursor sits *high* on a view that
        // is scrolled a long way down. Collapsing from there wants a viewport
        // that runs past the end of the tree.
        press(&mut ui, &ctx, "z r");
        press(&mut ui, &ctx, "G");
        // A frame between the two, because the offset is a property of the
        // last render — which is exactly what makes `k` walk up the page
        // rather than drag the view.
        let _ = render(&ui, &ctx, 90, 14);
        press(&mut ui, &ctx, "5 k");
        let before = render(&ui, &ctx, 90, 14);
        let was = tree_cursor_row(&ui);

        press(&mut ui, &ctx, "z m");
        let after = render(&ui, &ctx, 90, 14);
        assert_eq!(
            tree_cursor_row(&ui),
            was,
            "the cursor slid down the screen as the tree ran out:\nbefore:\n{before}\nafter:\n{after}"
        );
        assert!(
            after.contains('~'),
            "and the shortfall should be drawn as filler:\n{after}"
        );
    }

    /// Filler is what is *past* the list, never instead of it: scrolling can
    /// leave the last row at the top but no further.
    #[test]
    fn a_pane_never_shows_only_filler() {
        let store = many_artists(20);
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        ui.set_view(View::Tree);
        ui.tree.selected = 19;
        ui.tree_scroll.scroll_to(9_999);

        let out = render(&ui, &ctx, 90, 14);
        assert!(
            out.contains("Artist 019"),
            "the last row should still be on screen:\n{out}"
        );
        assert!(
            !out.contains("Artist 018"),
            "and it should be at the top, with filler under it:\n{out}"
        );
    }

    /// A list shorter than its pane is the ordinary case, and it should look
    /// like vim rather than like a list with a lot of blank rows after it.
    #[test]
    fn a_short_list_fills_the_rest_of_the_pane() {
        let store = many_artists(2);
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        ui.set_view(View::Tree);

        let out = render(&ui, &ctx, 90, 14);
        assert!(out.contains('~'), "expected filler rows:\n{out}");
    }

    /// The clamp in `state_within` is not about what you see — ratatui scrolls
    /// back to the selection regardless — it is about not asking `pad_to_view`
    /// for ten thousand filler rows.
    #[test]
    fn a_stale_offset_is_clamped_before_it_pads_a_pane() {
        let scroll = Scroll::default();
        scroll.scroll_to(9_999);
        let state = scroll.state_within(Some(0), 20, 10);
        assert_eq!(state.offset(), 19, "the last row is as far as it may go");
        assert_eq!(scroll.top(), 19, "and the clamp is written back");
    }

    /// Pressing a prefix should say what can follow it, without being asked.
    #[test]
    fn a_prefix_key_offers_what_comes_next() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        ui.set_view(View::Tree);

        press(&mut ui, &ctx, "z");
        waited(&mut ui);
        let out = render(&ui, &ctx, 100, 20);
        // **Said as what they do** (#420), not as the command each one runs.
        for expect in [
            "o  open the fold",
            "r  open one more level",
            "M  close every fold",
        ] {
            assert!(out.contains(expect), "expected {expect:?} in:\n{out}");
        }
    }

    /// And the leader, which is the other prefix worth having one for.
    #[test]
    fn the_leader_offers_what_comes_next() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);

        press(&mut ui, &ctx, "<leader>");
        waited(&mut ui);
        // Tall enough for every key the leader leads to, so none is behind "… more".
        let drawn = render(&ui, &ctx, 100, 36);
        assert!(!drawn.contains("more   ^d ^u"), "{drawn}");
        // The keys are padded to one column, so a row reads `c      back…`; squeezed to
        // two spaces it reads the way the expectations below are written.
        let out = drawn
            .split("  ")
            .filter(|piece| !piece.trim().is_empty())
            .map(str::trim)
            .collect::<Vec<_>>()
            .join("  ");
        assert!(out.contains("c  back to the cue, or set it"), "{out}");
        assert!(out.contains("x  pause or play"), "{out}");
        assert!(out.contains("?  the keys that work here"), "{out}");
        // **And the views, by number** — #420. `view 3` is the command; what the
        // panel names is the view, so a person learns the position, not the syntax.
        assert!(out.contains("1  the library"), "{out}");
        // **And each deck, by its name** (#439): a prefix with that deck's verbs under it.
        assert!(out.contains("a  +8 more"), "{out}");
        assert!(out.contains("b  +8 more"), "{out}");
        assert!(out.contains("3  playlists"), "{out}");
    }

    /// It is derived, not stored, so a `:bind` shows up in it at once.
    #[test]
    fn a_new_binding_appears_in_the_panel_immediately() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        ui.set_view(View::Tree);

        press(&mut ui, &ctx, ":");
        type_line(&mut ui, &ctx, "bind common \"z 9\" quit");
        press(&mut ui, &ctx, "z");
        waited(&mut ui);
        let out = render(&ui, &ctx, 100, 20);
        assert!(out.contains("9  quit"), "{out}");
    }

    /// The delay itself, as a rule rather than as a rendering.
    #[test]
    fn the_popup_waits_and_then_is_due() {
        let start = Instant::now();
        let delay = Duration::from_millis(300);

        assert!(
            !which_key_due(Some(start), start, delay),
            "due the instant the prefix was pressed"
        );
        assert!(
            !which_key_due(Some(start), start + Duration::from_millis(299), delay),
            "due a millisecond early"
        );
        assert!(which_key_due(Some(start), start + delay, delay));
        assert!(
            !which_key_due(None, start + delay, delay),
            "due with no chord pending"
        );
        assert!(
            which_key_due(Some(start), start, Duration::ZERO),
            "a zero delay should restore the old behaviour exactly"
        );
    }

    /// The whole point: a chord typed at speed never draws the panel.
    #[test]
    fn a_chord_finished_before_the_delay_never_shows_the_panel() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        ui.set_view(View::Tree);

        press(&mut ui, &ctx, "z");
        assert!(
            !render(&ui, &ctx, 100, 20).contains("fold open"),
            "the panel appeared before its delay had passed"
        );
        press(&mut ui, &ctx, "a");
        assert!(ui.pending.is_empty(), "the chord did not complete");
    }

    /// which-key charges the delay once per chord, not once per key: going
    /// deeper redraws immediately. Held here by keeping the *first* key's
    /// instant, so this is really a test that the second key does not reset it.
    #[test]
    fn going_deeper_does_not_pay_the_delay_again() {
        let mut bindings = bind::defaults();
        // **The scratch chord has to stay unbound**, and `g q x` stopped being
        // so when `gq` became the queue panel (#274): a two-key prefix that is
        // *itself* a binding fires instead of going deeper, so the popup this
        // asserts on never appears and the failure reads as a which-key bug.
        // `g y` is free; if it ever is not, move this rather than the binding.
        let seq = crate::cmd::keys::parse_seq("g y x").expect("test keys");
        bindings.insert((crate::cmd::Context::Common, seq), vec![Command::Quit]);

        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        ui.bindings = bindings;
        ui.set_view(View::Tree);

        press(&mut ui, &ctx, "g");
        waited(&mut ui);
        let before = ui.pending_since.expect("a chord is pending");
        press(&mut ui, &ctx, "y");

        assert_eq!(
            ui.pending_since,
            Some(before),
            "the second key restarted the clock"
        );
        assert!(
            render(&ui, &ctx, 100, 20).contains("x  quit"),
            "going deeper made the popup wait again"
        );
    }

    /// The loop must not spin once the popup is up, and must not oversleep
    /// while it is waiting.
    #[test]
    fn the_tick_shortens_for_a_pending_prefix_and_no_further() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        let full = Duration::from_millis(200);

        let now = Instant::now();
        assert_eq!(ui.tick(now), full, "nothing pending, so the ordinary tick");

        press(&mut ui, &ctx, "z");
        let started = ui.pending_since.expect("a chord is pending");
        assert_eq!(
            ui.tick(started + Duration::from_millis(150)),
            Duration::from_millis(150),
            "it should wake exactly when the delay expires"
        );
        assert_eq!(
            ui.tick(started + Duration::from_millis(1)),
            full,
            "a delay longer than the tick should not stretch it"
        );
        assert_eq!(
            ui.tick(started + Duration::from_secs(9)),
            full,
            "a due popup should not spin the loop on a zero timeout"
        );
    }

    /// The complaint in #42: the rows past the cap were unreachable. `<leader>?`
    /// lists every key that works in the view, which is far more than the
    /// popup's ten-row cap holds.
    #[test]
    fn the_help_popup_scrolls_to_what_it_could_not_show() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        ui.set_view(View::Tree);

        press(&mut ui, &ctx, "<leader> ?");
        let first = render(&ui, &ctx, 80, 24);
        assert!(
            first.contains("^d ^u scroll"),
            "no scroll affordance on an overflowing popup:\n{first}"
        );
        assert_eq!(ui.help_scroll, 0, "it should open at the top");

        press(&mut ui, &ctx, "^d");
        assert!(
            ui.help.is_some(),
            "^d dismissed the popup instead of scrolling"
        );
        assert!(ui.help_scroll > 0, "^d did not scroll");
        let second = render(&ui, &ctx, 80, 24);
        assert_ne!(
            first, second,
            "the popup drew the same rows after scrolling"
        );

        press(&mut ui, &ctx, "^u");
        assert_eq!(ui.help_scroll, 0, "^u did not come back");
    }

    /// The exception is exactly as wide as the affordance: a popup that fits
    /// shows no hint and does not take the key either.
    ///
    /// What `^d` does *instead* here is what it has always done mid-chord —
    /// no binding continues a prefix with a control key, so `resolve` finds
    /// nothing and the chord is abandoned. That is unchanged, and the point of
    /// the test is that the popup does not quietly swallow the press on top of
    /// it.
    #[test]
    fn a_popup_that_fits_does_not_take_the_key() {
        let store = big_fixture(200);
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        flat_view(&mut ui);
        let _ = render(&ui, &ctx, 100, 24);

        // `d` has one continuation, so its popup cannot overflow.
        press(&mut ui, &ctx, "d");
        waited(&mut ui);
        let _ = render(&ui, &ctx, 100, 24);
        assert_eq!(ui.help_view.get().0, ui.help_view.get().1, "it overflowed");

        press(&mut ui, &ctx, "^d");
        assert_eq!(ui.help_scroll, 0, "a popup that fits scrolled");
        assert!(
            ui.pending.is_empty(),
            "the chord should have been abandoned"
        );
    }

    /// which-key's rule: the hint appears only when it is true (`view.lua:448`).
    /// A popup that fits advertises nothing, or the hint becomes furniture.
    #[test]
    fn a_popup_that_fits_offers_no_scroll_hint() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        ui.set_view(View::Tree);

        // `d` has one continuation, so it cannot overflow at any width.
        press(&mut ui, &ctx, "d");
        waited(&mut ui);
        let out = render(&ui, &ctx, 100, 24);
        assert!(out.contains("d  remove"), "the panel is not up:\n{out}");
        assert!(
            !out.contains("scroll"),
            "a popup that fits should not mention scrolling:\n{out}"
        );
    }

    /// Scrolling stops at the end rather than running off it, and the footer
    /// says which end you are at.
    #[test]
    fn the_popup_stops_at_its_end() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        ui.set_view(View::Tree);

        press(&mut ui, &ctx, "<leader> ?");
        let _ = render(&ui, &ctx, 80, 24);
        for _ in 0..40 {
            press(&mut ui, &ctx, "^d");
            let _ = render(&ui, &ctx, 80, 24);
        }
        let (visible, total) = ui.help_view.get();
        assert_eq!(
            ui.help_scroll,
            total - visible,
            "it scrolled past the last row"
        );
        assert!(
            render(&ui, &ctx, 80, 24).contains("… end"),
            "the footer should say there is nothing below"
        );
    }

    /// Going deeper into a chord shows a different list, so it opens at its
    /// top — otherwise the offset from the previous list lands somewhere
    /// arbitrary in this one.
    #[test]
    fn a_deeper_chord_opens_the_popup_at_its_top() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        ui.set_view(View::Tree);

        press(&mut ui, &ctx, "<leader> ?");
        let _ = render(&ui, &ctx, 80, 24);
        press(&mut ui, &ctx, "^d");
        assert!(ui.help_scroll > 0);

        // Any key dismisses the help; then a prefix opens the other popup.
        press(&mut ui, &ctx, "escape");
        press(&mut ui, &ctx, "z");
        assert_eq!(ui.help_scroll, 0, "the offset survived into a new popup");
    }

    // ---- transport mode (#33) ---------------------------------------------

    // ---- incremental search (#55) -----------------------------------------

    /// vim's `incsearch`: the cursor moves as you type, before anything is
    /// committed.
    #[test]
    fn the_search_runs_as_you_type() {
        let store = big_fixture(12);
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        flat_view(&mut ui);

        press(&mut ui, &ctx, "/");
        assert_eq!(ui.sorted, 0);
        for c in "track 0007".chars() {
            handle_key(KeyEvent::from(KeyCode::Char(c)), &mut ui, &ctx);
        }
        assert_eq!(ui.sorted, 6, "the cursor did not follow what was typed");
        assert!(ui.prompt.is_some(), "nothing was committed yet");
    }

    /// Each keystroke refines **one** search from where the prompt opened,
    /// rather than starting a fresh one from wherever the last landed — so
    /// backspacing walks back exactly where typing went.
    #[test]
    fn deleting_a_character_walks_the_search_back() {
        let store = big_fixture(12);
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        flat_view(&mut ui);

        press(&mut ui, &ctx, "/");
        for c in "track".chars() {
            handle_key(KeyEvent::from(KeyCode::Char(c)), &mut ui, &ctx);
        }
        // Wherever `/track` alone lands. vim searches from *past* the cursor,
        // so that is the second row rather than the first — the property here
        // is the round trip, not the index.
        let with_prefix = ui.sorted;

        for c in " 0009".chars() {
            handle_key(KeyEvent::from(KeyCode::Char(c)), &mut ui, &ctx);
        }
        assert_eq!(ui.sorted, 8, "the longer pattern did not move it");

        for _ in 0..5 {
            handle_key(KeyEvent::from(KeyCode::Backspace), &mut ui, &ctx);
        }
        assert_eq!(
            ui.sorted, with_prefix,
            "backspacing did not walk back to where typing had gone"
        );
    }

    /// **The preview must be undoable.** vim moves the view while you type and
    /// puts you back if you cancel; only `Enter` commits. Without this an
    /// abandoned search is an unintentional jump.
    #[test]
    fn escape_puts_the_cursor_back_where_the_search_started() {
        let store = big_fixture(12);
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        flat_view(&mut ui);
        ui.sorted = 3;

        press(&mut ui, &ctx, "/");
        for c in "track 0009".chars() {
            handle_key(KeyEvent::from(KeyCode::Char(c)), &mut ui, &ctx);
        }
        assert_eq!(ui.sorted, 8, "the preview did not move");

        handle_key(KeyEvent::from(KeyCode::Esc), &mut ui, &ctx);
        assert_eq!(ui.sorted, 3, "escape did not restore the cursor");
        assert!(ui.highlight.is_none(), "escape left the highlight up");
    }

    /// And `Enter` keeps it, which is the whole difference between the two.
    #[test]
    fn enter_commits_where_the_preview_landed() {
        let store = big_fixture(12);
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        flat_view(&mut ui);
        ui.sorted = 3;

        press(&mut ui, &ctx, "/");
        for c in "track 0009".chars() {
            handle_key(KeyEvent::from(KeyCode::Char(c)), &mut ui, &ctx);
        }
        handle_key(KeyEvent::from(KeyCode::Enter), &mut ui, &ctx);
        assert_eq!(ui.sorted, 8, "enter did not keep the match");
        assert!(ui.highlight.is_some(), "the match stopped being painted");
    }

    /// Painted where it matched, and `<Esc>` stops painting without losing the
    /// search — vim's `:nohlsearch`, which the local nvim puts on `<Esc>`.
    #[test]
    fn the_match_is_painted_and_escape_stops_painting_it() {
        use ratatui::style::Color;
        let store = big_fixture(12);
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        flat_view(&mut ui);

        press(&mut ui, &ctx, "/");
        for c in "rack".chars() {
            handle_key(KeyEvent::from(KeyCode::Char(c)), &mut ui, &ctx);
        }
        handle_key(KeyEvent::from(KeyCode::Enter), &mut ui, &ctx);

        let painted = |ui: &Ui| {
            let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(60, 12))
                .expect("a terminal");
            term.draw(|f| draw(f, ui, &ctx)).expect("a frame");
            let buf = term.backend().buffer().clone();
            (0..12u16)
                .flat_map(|y| (0..60u16).map(move |x| (x, y)))
                .filter(|(x, y)| buf[(*x, *y)].style().fg == Some(Color::Yellow))
                .count()
        };
        assert!(painted(&ui) >= 4, "the match was not painted");

        // `n` keeps it painted; `<Esc>` stops.
        press(&mut ui, &ctx, "n");
        assert!(painted(&ui) >= 4, "`n` should not clear the highlight");
        press(&mut ui, &ctx, "escape");
        assert_eq!(painted(&ui), 0, "`<Esc>` should have cleared it");
    }

    // ---- the up-next projection (#56) -------------------------------------

    /// View 4 shows what would play next, not just what was queued — the queue
    /// first, then the pool's own order, with a divider between them.
    /// **The claim the panel exists to make**: `gq` shows the programme without
    /// changing what you are looking at (#274).
    ///
    /// `assert_eq!(ui.view(), View::Tree)` alone would pass if `gq` were unbound,
    /// did nothing, or crashed before touching anything — an unchanged value is
    /// the weakest possible evidence. So the panel has to be shown to be *on
    /// screen*, beside the library it did not replace.
    #[test]
    fn gq_shows_the_programme_without_changing_the_projection() {
        let store = big_fixture(8);
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        ui.set_view(View::Tree);
        ui.playback.current = ui.library.sorted().first().copied();
        ui.queue.push_back(ui.library.sorted()[5]);

        let before = render(&ui, &ctx, 62, 20);
        assert!(
            !before.contains("up next"),
            "the panel is showing before `gq`, so this test proves nothing:\n{before}"
        );

        press(&mut ui, &ctx, "g q");
        let after = render(&ui, &ctx, 62, 20);

        // The instrument: the panel is actually drawn.
        assert!(
            after.contains("up next"),
            "`gq` did not draw the panel:\n{after}"
        );
        // And the claim: the projection is untouched, and still on screen.
        assert_eq!(ui.view(), View::Tree, "`gq` changed the active projection");
        assert!(
            after.contains("1:library"),
            "the library went away:\n{after}"
        );

        press(&mut ui, &ctx, "g q");
        assert!(
            !render(&ui, &ctx, 62, 20).contains("up next"),
            "`gq` does not hide it again"
        );
    }

    /// `]q`/`[q` move a cursor in the programme. **They are not transport** —
    /// `z` and `v` are next and previous track, and two vocabularies for one
    /// verb is what `transport-keymap-spec.md` §7 exists to prevent.
    #[test]
    fn bracket_q_moves_the_queue_cursor_and_plays_nothing() {
        let store = big_fixture(8);
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        ui.set_view(View::Tree);
        let first = ui.library.sorted().first().copied();
        ui.playback.current = first;

        // The instrument: there must be somewhere to move to, or a cursor that
        // stayed at 0 would look like success.
        assert!(
            up_next(&ui, &ctx).len() > 2,
            "the fixture has nothing to step through"
        );

        press(&mut ui, &ctx, "] q");
        press(&mut ui, &ctx, "] q");
        assert_eq!(ui.queue_sel, 2, "]q did not move the cursor");
        press(&mut ui, &ctx, "[ q");
        assert_eq!(ui.queue_sel, 1, "[q is not ]q's inverse");

        // And the claim: nothing played. The cursor moved, the deck did not.
        assert_eq!(
            ui.playback.current, first,
            "]q changed what is playing; that is `z`/`v`'s job"
        );
    }

    /// `]q` reaches into the queue window from the list, and **the window
    /// scrolls to keep the cursor visible**.
    ///
    /// This asserted that the panel and view 4 shared one cursor until #284
    /// retired the tab — with one placement there is nothing left to share, so
    /// what it checks now is the half that was always load-bearing: that the
    /// cursor reaches the renderer. It steps far enough to force a scroll and
    /// reads the rows actually drawn, because a test of `queue_sel` alone
    /// cannot fail while there is one field (§13).
    #[test]
    fn bracket_q_scrolls_the_queue_window_from_the_list() {
        let store = big_fixture(60);
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        ui.playback.current = ui.library.sorted().first().copied();
        press(&mut ui, &ctx, "g q");
        assert_ne!(ui.view(), View::Queue, "the keys went into the queue");

        let top = render(&ui, &ctx, 62, 24);
        // The instrument: the programme starts at the beginning, so a window
        // that ignored the cursor would keep showing exactly this.
        assert!(
            top.contains("Track 0002"),
            "the window starts elsewhere:\n{top}"
        );

        press(&mut ui, &ctx, "3");
        press(&mut ui, &ctx, "0");
        press(&mut ui, &ctx, "] q");
        assert_eq!(ui.queue_sel, 30, "30]q did not step thirty rows");

        let scrolled = render(&ui, &ctx, 62, 24);
        assert!(
            !scrolled.contains("Track 0002"),
            "the window did not scroll to the cursor:\n{scrolled}"
        );
    }

    /// The two caps, and they now live in two places — #284.
    ///
    /// **This started as a `render` test and was green against a broken cap.**
    /// At eight rows the evidence that the body survived was `One Artist`, which
    /// the panel's own rows also contain — so deleting the cap changed nothing
    /// the assertion could see. Both are asserted on pure functions instead.
    ///
    /// The twelve-row cap is the height a glance asks for and belongs to the
    /// queue. The half-extent cap belongs to `Windows`, because only a frame
    /// knows the extent — and asking a command for it is how the queue window
    /// came out zero rows tall the first time it was opened, `body_height`
    /// being a `Cell` that `draw` fills in.
    #[test]
    fn a_glance_is_capped_at_twelve_rows_and_at_half_the_body() {
        assert_eq!(queue_panel_height(60), 12, "the twelve-row cap");
        assert_eq!(queue_panel_height(1), 3, "the three-row floor");

        // The property rather than one more example: every row count lands
        // inside the caps. **No claim about the `u16` cast** — `clamp(3, 12)`
        // swallows every large value, so `rows as u16` returns the same answer
        // for every input and an assertion about the conversion could not fail.
        for rows in [0, 1, 11, 12, 13, 400, usize::MAX] {
            let h = queue_panel_height(rows);
            assert!((3..=12).contains(&h), "{rows} rows gave {h}");
        }

        // And the half-extent cap, on the type that applies it.
        let mut w = Windows::new(View::Tree, crate::shelf::Levels::default());
        w.split_sized(
            Axis::Horizontal,
            Window {
                view: View::Queue,
                levels: crate::shelf::Levels::default(),
                previous: View::Tree,
            },
            Some(12),
        );
        // The instrument: 12 fits in a tall body, so the short one below is the
        // cap doing something rather than the number being small anyway.
        assert_eq!(
            w.constraints(40),
            vec![Constraint::Min(1), Constraint::Length(12)],
            "a tall body should give the glance what it asked for"
        );
        assert_eq!(
            w.constraints(8),
            vec![Constraint::Min(1), Constraint::Length(4)],
            "half of an eight-row body"
        );
        // An even split ignores it, which is what `^w s` and `^w v` mean.
        let mut even = Windows::new(View::Tree, crate::shelf::Levels::default());
        even.split(
            Axis::Vertical,
            Window {
                view: View::Queue,
                levels: crate::shelf::Levels::default(),
                previous: View::Tree,
            },
        );
        assert_eq!(
            even.constraints(40),
            vec![Constraint::Percentage(50), Constraint::Percentage(50)]
        );
    }

    #[test]
    fn view_four_projects_the_pool_after_the_queue() {
        let store = big_fixture(8);
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        ui.set_view(View::Queue);
        ui.playback.current = ui.library.sorted().first().copied();
        ui.queue.push_back(ui.library.sorted()[5]);

        let out = render(&ui, &ctx, 62, 14);
        assert!(out.contains("up next"), "{out}");
        assert!(out.contains("── the pool, from here"), "no divider:\n{out}");
        // Seven rows follow the one queued: tracks 2..8 of eight.
        assert!(
            out.contains("Track 0002"),
            "the pool tail is missing:\n{out}"
        );
    }

    /// **A queued track does not move the pool cursor** (§5), so it genuinely
    /// plays twice — once from the queue and again when the pool reaches it.
    /// The projection shows that rather than hiding it, because hiding it
    /// would be showing a future that does not happen.
    #[test]
    fn a_queued_track_still_appears_in_the_tail() {
        let store = big_fixture(8);
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        ui.set_view(View::Queue);
        ui.playback.current = ui.library.sorted().first().copied();
        let sixth = ui.library.sorted()[5];
        ui.queue.push_back(sixth);

        let rows = up_next(&ui, &ctx);
        let times = rows.iter().filter(|(id, _)| *id == sixth).count();
        assert_eq!(times, 2, "queued once and reached once: {rows:?}");
        assert_eq!(rows[0].1, crate::next::Upcoming::Queued);
    }

    /// The cursor ranges over the whole projection, but only the queued rows
    /// can be edited — the pool's order has no seed that would yield "this
    /// permutation with one track moved", so an edit there has nowhere to go.
    #[test]
    fn a_projected_row_refuses_to_be_removed() {
        let store = big_fixture(8);
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        ui.set_view(View::Queue);
        ui.playback.current = ui.library.sorted().first().copied();
        ui.queue.push_back(ui.library.sorted()[5]);

        // Row 0 is queued and removable.
        ui.queue_sel = 0;
        press(&mut ui, &ctx, "d");
        press(&mut ui, &ctx, "d");
        assert_eq!(ui.queue.len(), 0, "a queued row should be removable");

        // Now everything is projection, and `dd` says so rather than eating a
        // row that was never the queue's.
        ui.queue_sel = 1;
        press(&mut ui, &ctx, "d");
        press(&mut ui, &ctx, "d");
        assert!(ui.status.contains("not a queued one"), "{}", ui.status);
    }

    /// `i` in, `escape` out, and the status line says which.    /// `i` in, `escape` out, and the status line says which.    /// `i` in, `escape` out, and the status line says which.
    #[test]
    fn transport_mode_is_entered_by_name_and_escape_leaves() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        ui.set_view(View::Tree);

        assert_eq!(ui.mode, crate::cmd::Mode::Normal);
        assert!(!render(&ui, &ctx, 100, 24).contains("TRANSPORT"));

        execute(&mut ui, &ctx, Command::Mode(crate::cmd::Mode::Transport));
        assert_eq!(ui.mode, crate::cmd::Mode::Transport);
        assert!(
            render(&ui, &ctx, 100, 24).contains("-- TRANSPORT --"),
            "a mode you cannot see is a mode you press the wrong key in"
        );

        press(&mut ui, &ctx, "escape");
        assert_eq!(ui.mode, crate::cmd::Mode::Normal);
    }

    /// **`{stars}` in the status line and the transport panel** — #327.
    ///
    /// Neither default names it, so a person who adds it to `format.now_playing` or
    /// `format.transport` is the case: both must be handed the rating, or the field draws
    /// as unrated forever. The unrated frame first, as the instrument.
    #[test]
    fn the_playing_lines_show_stars_when_their_template_asks() {
        let store = genre_fixture();
        let ctx = ctx_of(&store);
        let mut ui = with_playlists(&store);
        ui.set_view(View::Tree);
        ui.playback.current = ui.library.sorted().first().copied();
        ui.now_playing = crate::query::format::Template::parse("{title}[ {stars}]").unwrap();
        ui.transport_line = crate::query::format::Template::parse("{title}[ {stars}]").unwrap();
        let status = |screen: &str| screen.lines().last().unwrap_or_default().to_string();

        let before = render(&ui, &ctx, 84, 20);
        assert!(!before.contains('★'), "nothing is rated yet:\n{before}");
        execute(
            &mut ui,
            &ctx,
            Command::Rate(crate::cmd::RateSpec::Set(2), crate::cmd::RateWhat::Playing),
        );
        ui.status.clear();
        let after = render(&ui, &ctx, 84, 20);
        assert!(
            status(&after).contains("★★☆☆☆"),
            "the status line:\n{after}"
        );

        execute(&mut ui, &ctx, Command::Mode(crate::cmd::Mode::Transport));
        let panel = render(&ui, &ctx, 84, 20);
        let top = panel
            .lines()
            .position(|l| l.contains("╔ -- TRANSPORT --"))
            .expect("the panel is up");
        assert!(
            panel
                .lines()
                .nth(top + 1)
                .is_some_and(|l| l.contains("★★☆☆☆")),
            "the transport line:\n{panel}"
        );
    }

    /// The panel rises with the mode and is not there without it — which is
    /// the whole of why it is not the "something to watch" §1 refuses.
    #[test]
    fn the_transport_panel_rises_with_the_mode() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        ui.set_view(View::Tree);
        ui.playback.current = ui.library.sorted().first().copied();

        let browsing = render(&ui, &ctx, 84, 20);
        assert!(
            !browsing.contains("TRANSPORT"),
            "the panel is up while browsing:\n{browsing}"
        );

        execute(&mut ui, &ctx, Command::Mode(crate::cmd::Mode::Transport));
        let out = render(&ui, &ctx, 84, 20);
        assert!(
            out.contains("╔ -- TRANSPORT --"),
            "no panel in the mode:\n{out}"
        );
        assert!(out.contains("next  "), "it should say what is next:\n{out}");

        // Over the middle of the view, not along the bottom edge. A panel in
        // the bottom slot read as one more transient helper, and a mode you do
        // not notice is a mode you press navigation keys in.
        let row = out
            .lines()
            .position(|l| l.contains("╔ -- TRANSPORT --"))
            .expect("a top border");
        let rows = out.lines().count();
        assert!(
            row > 2 && row < rows - 4,
            "the panel is at row {row} of {rows}, which is not the middle"
        );

        press(&mut ui, &ctx, "escape");
        assert!(!render(&ui, &ctx, 84, 20).contains("╔ -- TRANSPORT --"));
    }

    /// Floating means it no longer competes with the bottom slot at all — and
    /// it **stays up while a prompt is open**, which the slot-based version
    /// could not do. Opening `:` does not leave the mode, so an indicator that
    /// vanished there would be missing at exactly the moment you are typing.
    #[test]
    fn the_panel_stays_up_while_a_prompt_is_open() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        ui.playback.current = ui.library.sorted().first().copied();
        execute(&mut ui, &ctx, Command::Mode(crate::cmd::Mode::Transport));
        assert!(render(&ui, &ctx, 84, 20).contains("-- TRANSPORT -- "));

        press(&mut ui, &ctx, ":");
        let out = render(&ui, &ctx, 84, 20);
        assert!(
            out.contains("╔ -- TRANSPORT --"),
            "the panel went when the prompt opened:\n{out}"
        );
    }

    /// A panel that filled the pane would not read as floating *over* it, so
    /// below the margin it does not draw at all. The status line still carries
    /// the indicator, which is the part that may never be lost.
    #[test]
    fn the_panel_yields_when_there_is_no_room_to_float() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        ui.set_view(View::Tree);
        execute(&mut ui, &ctx, Command::Mode(crate::cmd::Mode::Transport));

        for (w, h) in [(84u16, 8u16), (40, 20)] {
            let out = render(&ui, &ctx, w, h);
            assert!(!out.contains("╔"), "the panel drew at {w}x{h}:\n{out}");
            // The badge, which is the status line's now (#425).
            assert!(
                out.contains(" TRANSPORT "),
                "the indicator was lost at {w}x{h}:\n{out}"
            );
        }
    }

    /// The bar is a fraction of the pane, not of anything it invented.
    #[test]
    fn the_position_bar_fills_by_how_far_in_you_are() {
        let full = progress_bar(Duration::from_secs(50), Duration::from_secs(100), 10);
        assert_eq!(full.chars().filter(|c| *c == '━').count(), 5, "{full}");
        let start = progress_bar(Duration::ZERO, Duration::from_secs(100), 10);
        assert_eq!(start.chars().filter(|c| *c == '━').count(), 0, "{start}");
        let end = progress_bar(Duration::from_secs(100), Duration::from_secs(100), 10);
        assert_eq!(end.chars().filter(|c| *c == '━').count(), 10, "{end}");
        // A track with no duration must not divide by zero or overfill.
        let unknown = progress_bar(Duration::from_secs(9), Duration::ZERO, 10);
        assert_eq!(
            unknown.chars().filter(|c| *c == '━').count(),
            0,
            "{unknown}"
        );
        // Nor may a position past the end run off it.
        let over = progress_bar(Duration::from_secs(500), Duration::from_secs(100), 10);
        assert_eq!(over.chars().count(), 10, "{over}");
    }

    /// The indicator outranks a notice, because the four seconds after a
    /// message is exactly when you are least sure what the keyboard is doing.
    #[test]
    fn the_mode_shows_even_while_a_notice_is_up() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        execute(&mut ui, &ctx, Command::Mode(crate::cmd::Mode::Transport));
        ui.notify("something happened");

        let out = render(&ui, &ctx, 100, 24);
        assert!(out.contains("-- TRANSPORT --"), "{out}");
        assert!(out.contains("something happened"), "{out}");
    }

    /// **A mode is a keymap of its own, not a layer over the normal one.** If
    /// it fell through to `common`, `j` would still navigate in the mode where
    /// it is supposed to be volume — which is the whole thing the mode is for.
    #[test]
    fn transport_mode_does_not_inherit_navigation() {
        let store = big_fixture(50);
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        flat_view(&mut ui);

        press(&mut ui, &ctx, "j");
        assert_eq!(ui.sorted, 1, "j should navigate in normal mode");

        execute(&mut ui, &ctx, Command::Mode(crate::cmd::Mode::Transport));
        press(&mut ui, &ctx, "j");
        assert_eq!(ui.sorted, 1, "j navigated in transport mode");
        press(&mut ui, &ctx, "g");
        press(&mut ui, &ctx, "g");
        assert_eq!(ui.sorted, 1, "gg reached through from common");
    }

    /// The same letters, bare — one alphabet reached from two postures.
    ///
    /// **Every letter here must be bound, and that is asserted** — #229. The
    /// list used to carry `b`, which the bottom row now leaves deliberately
    /// unbound, and `assert_eq!(None, None)` is the §13 shape exactly: it would
    /// have gone on passing while proving nothing about the pair.
    #[test]
    fn the_transport_letters_are_bare_in_the_mode() {
        for (normal, in_mode) in [
            ("<leader> z", "z"),
            ("<leader> x", "x"),
            ("<leader> c", "c"),
            ("<leader> v", "v"),
        ] {
            let bindings = bind::defaults();
            let normal_key = crate::cmd::keys::parse_seq(normal).expect("test keys");
            let mode_key = crate::cmd::keys::parse_seq(in_mode).expect("test keys");
            let common = bind::lookup(&bindings, crate::cmd::Context::Common, &normal_key);
            assert!(
                common.is_some(),
                "{normal} is not bound, so the comparison below is vacuous"
            );
            assert_eq!(
                common,
                bind::lookup(&bindings, crate::cmd::Context::Transport, &mode_key),
                "{normal} and {in_mode} should be the same command"
            );
        }
    }

    /// A transport that writes down what it was asked for.
    ///
    /// **Module-level because two tests need the same witness** — #227's
    /// "browsing asks for nothing" and #228's "a release reaches only a
    /// momentary binding". Both assert an *absence*, and an absence is only
    /// worth anything if the same object can be seen to record a presence.
    #[derive(Default)]
    struct Noted(
        std::sync::Mutex<Vec<String>>,
        /// The playlist each `load` carried — #329.
        std::sync::Mutex<Vec<Option<Vec<Id<Recording>>>>>,
        /// What `volume` answers, unity when unset — #366.
        std::sync::Mutex<Option<f32>>,
        /// What `mixing` answers, nothing when unset — #422.
        std::sync::Mutex<Option<crate::audio::mixing::Mixing>>,
        /// What `meters` answers, nothing when unset — #426.
        std::sync::Mutex<Option<crate::audio::meter::Meters>>,
        /// What `deck_overview` answers for each deck — #426.
        std::sync::Mutex<[Option<crate::audio::deck::Overview>; 2]>,
        /// What `cpu_load` answers, nothing when unset — #486.
        std::sync::Mutex<Option<crate::audio::Load>>,
    );

    impl Noted {
        fn note(&self, what: &str) {
            self.0.lock().expect("noted").push(what.into());
        }
        fn asked(&self) -> Vec<String> {
            self.0.lock().expect("noted").clone()
        }
    }

    impl transport::Transport for Noted {
        fn mixing(&self) -> Option<crate::audio::mixing::Mixing> {
            self.3.lock().expect("noted").clone()
        }
        fn meters(&self) -> Option<crate::audio::meter::Meters> {
            *self.4.lock().expect("noted")
        }
        fn cpu_load(&self) -> Option<crate::audio::Load> {
            *self.6.lock().expect("noted")
        }
        fn want_meters(&self, on: bool) {
            self.note(if on { "meters on" } else { "meters off" });
        }
        fn deck_overview(
            &self,
            deck: crate::audio::deck::DeckId,
        ) -> Option<crate::audio::deck::Overview> {
            self.5.lock().expect("noted")[deck.index()].clone()
        }
        /// The same peaks stand for the detail: a test sets one list and reads it at the
        /// detail's fifty a second.
        fn deck_detail(
            &self,
            deck: crate::audio::deck::DeckId,
        ) -> Option<crate::audio::deck::Overview> {
            self.5.lock().expect("noted")[deck.index()].clone()
        }
        fn state(&self) -> crate::audio::State {
            crate::audio::State::Playing
        }
        fn position(&self) -> Duration {
            Duration::ZERO
        }
        fn play(&self) {
            self.note("play");
        }
        fn pause(&self) {
            self.note("pause");
        }
        fn toggle(&self) {
            self.note("toggle");
        }
        fn cue(&self) {
            self.note("cue");
        }
        fn cue_preview(&self) {
            self.note("cue-preview");
        }
        fn load(&self, what: transport::Loading) -> transport::Accepted {
            self.note("load");
            self.1.lock().expect("noted").push(what.playlist);
            transport::Accepted::Yes
        }
        fn seek(&self, _to: crate::audio::SeekTo) {
            self.note("seek");
        }
        fn set_speed(&self, _speed: f64) {
            self.note("speed");
        }
        fn set_band(&self, _band: Option<crate::audio::Band>, _gain: f32) {}
        fn set_filter(&self, _knob: f32) {}
        fn set_pfl(&self, _to: Option<bool>) {}
        fn record(&self, _on: bool) {}
        fn deck(
            &self,
            deck: crate::audio::deck::DeckId,
            verb: crate::cmd::DeckVerb,
        ) -> Result<(), String> {
            self.note(&format!("deck {} {verb:?}", deck.label()));
            Ok(())
        }
        fn load_deck(
            &self,
            deck: crate::audio::deck::DeckId,
            what: transport::Loading,
            force: bool,
        ) -> Result<(), String> {
            self.note(&format!(
                "load deck {} {} force={force}",
                deck.label(),
                what.source.path.display()
            ));
            Ok(())
        }
        fn volume(&self) -> f32 {
            self.2.lock().expect("noted").unwrap_or(1.0)
        }
        fn set_volume(&self, _position: f32) {
            self.note("set_volume");
        }
        fn step_volume(&self, by: f32) {
            self.note(&format!("step_volume {by:+.2}"));
        }
        fn underruns(&self) -> u32 {
            0
        }
        fn last_short_frames(&self) -> u32 {
            0
        }
    }

    /// **In process the view holds the tempo target; `:speed` ends it** — #407.
    ///
    /// A player in this process says it did not deal with a target (`set_tempo` is
    /// `false`), so the view keeps it and sets the sounding track's speed. The instrument is
    /// that the transport was asked for a speed at all: a target the view kept and never
    /// applied would pass the first assertion alone.
    #[test]
    fn in_process_the_view_holds_the_tempo_and_speed_ends_it() {
        let store = fixture();
        let noted = Noted::default();
        let ctx = Context {
            library: lib_of(&store),
            player: Some(&noted),
            gapless: None,
        };
        let mut ui = ui_of(&store, true);

        execute(&mut ui, &ctx, Command::Tempo(Some(128.0)));
        assert_eq!(ui.tempo, Some(128.0));
        assert!(
            noted.asked().contains(&"speed".to_string()),
            "no speed was set"
        );

        execute(&mut ui, &ctx, Command::Speed(2.0));
        assert_eq!(
            ui.tempo, None,
            "moving the pitch fader by hand kept the target"
        );
    }

    /// **In process, a splice the decoder let go of is offered again** — #388.
    ///
    /// `pending_next` is a track announced and never heard. Asked again, the view must hand
    /// back that one rather than resolve afresh, which from the queue would skip it. The
    /// instrument is that resolving afresh *would* have answered a different track here.
    #[test]
    fn a_dropped_splice_is_offered_again_in_process() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        expand_to_tracks(&mut ui, &store);
        let tracks = ui.tree.tracks_for(&ui.library);
        assert!(
            tracks.len() >= 2,
            "not enough tracks to tell two answers apart"
        );
        let path = |ui: &Ui, id| source_for(ui, &ctx, id).map(|(s, _)| s.path);

        ui.playback.current = Some(tracks[0]);
        let afresh = next::next_with_source(next_input(&ui)).map(|(id, _)| id);
        assert_ne!(
            afresh,
            Some(tracks[0]),
            "resolving afresh gives the dropped one anyway"
        );

        // Announced and still waiting for its join: a second ask wants the track after.
        ui.pending_next = Some(tracks[0]);
        let after = splice_next(&mut ui, &ctx).map(|s| s.path);
        assert_ne!(
            after,
            path(&ui, tracks[0]),
            "a splice still owed its join was offered again"
        );

        // Dropped by a seek, which the decoder said.
        ui.pending_next = None;
        ui.withdrawn = Some(tracks[0]);
        let offered = splice_next(&mut ui, &ctx).map(|s| s.path);
        assert!(offered.is_some(), "nothing was offered");
        assert_eq!(
            offered,
            path(&ui, tracks[0]),
            "a different track was spliced"
        );
        assert_eq!(
            ui.pending_next,
            Some(tracks[0]),
            "the re-offer is not owed its `Loaded`"
        );
    }

    /// **A transport whose playhead never moves**, so a seek that has not landed yet is the
    /// only kind there is — #391. `3z` is three presses inside one frame, and this is that
    /// frame held still.
    struct Stuck {
        at: Duration,
        asked: std::sync::Mutex<Vec<&'static str>>,
    }

    impl transport::Transport for Stuck {
        fn state(&self) -> crate::audio::State {
            crate::audio::State::Playing
        }
        fn position(&self) -> Duration {
            self.at
        }
        fn play(&self) {}
        fn pause(&self) {}
        fn toggle(&self) {}
        fn cue(&self) {}
        fn cue_preview(&self) {}
        fn load(&self, _what: transport::Loading) -> transport::Accepted {
            self.asked.lock().expect("asked").push("load");
            transport::Accepted::Yes
        }
        fn seek(&self, _to: crate::audio::SeekTo) {
            self.asked.lock().expect("asked").push("seek");
        }
        fn set_speed(&self, _speed: f64) {
            self.asked.lock().expect("asked").push("speed");
        }
        fn set_band(&self, _band: Option<crate::audio::Band>, _gain: f32) {}
        fn set_filter(&self, _knob: f32) {}
        fn set_pfl(&self, _to: Option<bool>) {}
        fn record(&self, _on: bool) {}
        fn deck(
            &self,
            _deck: crate::audio::deck::DeckId,
            _verb: crate::cmd::DeckVerb,
        ) -> Result<(), String> {
            Ok(())
        }
        fn load_deck(
            &self,
            _deck: crate::audio::deck::DeckId,
            _what: transport::Loading,
            _force: bool,
        ) -> Result<(), String> {
            Ok(())
        }
        fn volume(&self) -> f32 {
            1.0
        }
        fn set_volume(&self, _position: f32) {}
        fn underruns(&self) -> u32 {
            0
        }
        fn last_short_frames(&self) -> u32 {
            0
        }
    }

    /// **`2z` mid-track restarts once and goes back one, in process** — #391.
    ///
    /// The restart is one of the steps, as two presses would make it. Asked against a
    /// playhead that never moves, because that is the case the restart mark exists for: the
    /// stale position would otherwise restart twice. The same count from the top of the track
    /// is the instrument — two loads, so the pool had room to go back into and the restart is
    /// the only thing that differs.
    #[test]
    fn a_counted_prev_restarts_once_then_goes_back_in_process() {
        let store = fixture();
        let two_back = |at: Duration| {
            let stuck = Stuck {
                at,
                asked: Default::default(),
            };
            let ctx = Context {
                library: lib_of(&store),
                player: Some(&stuck),
                gapless: None,
            };
            let mut ui = ui_of(&store, true);
            // **From the end of the pool**, which is where `prev` with nothing playing goes,
            // so there is room behind it. Not counted: `loaded` is false, so it never asks
            // about the position.
            execute(&mut ui, &ctx, Command::Prev);
            assert!(ui.playback.current.is_some(), "nothing to go back from");
            stuck.asked.lock().expect("asked").clear();
            execute_counted(&mut ui, &ctx, Command::Prev, Some(2));
            stuck.asked.into_inner().expect("asked")
        };

        assert_eq!(
            two_back(Duration::ZERO),
            ["load", "load"],
            "from the top, two presses are two tracks back"
        );
        assert_eq!(
            two_back(Duration::from_secs(90)),
            ["seek", "load"],
            "mid-track, the first press is a restart and only the first"
        );
    }

    /// **A release reaches a momentary binding and nothing else** — #228.
    ///
    /// The narrow blast radius is the point: `is_press()` stays the door every
    /// other key comes through, so a keymap written for presses never sees an
    /// event that would fire it twice. This walks the release of a key bound to
    /// something ordinary and asserts it did nothing at all.
    ///
    /// **The second half is the instrument.** "Nothing happened" is the same
    /// observation as "the harness never ran", so the same call with the
    /// momentary key must be seen to do something.
    #[test]
    fn a_key_coming_up_only_reaches_a_momentary_binding() {
        use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyEventKind};

        let store = fixture();
        let noted = Noted::default();
        let ctx = Context {
            library: lib_of(&store),
            player: Some(&noted),
            gapless: None,
        };
        let mut ui = ui_of(&store, true);
        ui.hold_capable = true;
        // **Transport mode, because that is where the verb is a single key.**
        // `<leader> P` cannot be held at all — a release names one key, never a
        // sequence — so outside the mode it latches instead. Both are reachable;
        // only the bare one is holdable, and this is the holdable path.
        ui.mode = crate::cmd::Mode::Transport;

        // **Started first, and that is the whole test.** A release of an
        // ordinary key with nothing running proves nothing: the rule answers
        // `Ignore` to that whether or not the key was checked. The claim only
        // has teeth while a preview is up, where routing every release would
        // end it.
        execute(&mut ui, &ctx, Command::CuePreview);
        assert!(ui.previewing, "the preview never began");

        // `j` is bound here too, and to something that is not momentary.
        let mut down = KeyEvent::from(KeyCode::Char('j'));
        down.kind = KeyEventKind::Release;
        released(down, &mut ui, &ctx);
        assert!(
            ui.previewing,
            "a key that is not the preview key ended the preview by coming up"
        );
        assert_eq!(
            noted.asked(),
            vec!["cue-preview".to_string()],
            "an ordinary release reached the transport: {:?}",
            noted.asked()
        );
        let mut up = KeyEvent::from(KeyCode::Char('P'));
        up.kind = KeyEventKind::Release;
        released(up, &mut ui, &ctx);
        assert!(!ui.previewing, "the release did not end the preview");
        assert_eq!(
            noted.asked(),
            vec!["cue-preview".to_string(), "cue".to_string()],
            "a held preview is one preview and one snap back"
        );
    }

    /// **A volume key asks for a step, not for a level it worked out** — #366.
    ///
    /// Reported as "`<leader> -` does nothing, and `i` then `-` does nothing". The keys were
    /// bound; what they ran added the step to `p.volume()` and sent the sum, and an attached
    /// view's `volume` was the constant 1.0 — so every press asked for 95% and only the
    /// first one moved anything.
    ///
    /// `Noted` answers 1.0 for `volume`, which is the bug's own cache, and records the two
    /// writes under different names, so a view that resolved the step itself shows up here
    /// as `set_volume`. Pressed through the keymap, both postures, because both were
    /// reported.
    #[test]
    fn a_volume_key_sends_a_step_and_lets_the_transport_resolve_it() {
        let store = fixture();
        let noted = Noted::default();
        let ctx = Context {
            library: lib_of(&store),
            player: Some(&noted),
            gapless: None,
        };
        let mut ui = ui_of(&store, true);

        press(&mut ui, &ctx, "<leader> -");
        press(&mut ui, &ctx, "<leader> +");
        execute(&mut ui, &ctx, Command::Mode(crate::cmd::Mode::Transport));
        // **The instrument**: `i` really entered the mode, or the two presses below
        // would be resolved in the view's keymap and prove nothing about the mode's.
        assert_eq!(
            ui.mode,
            crate::cmd::Mode::Transport,
            "`i` did not enter transport mode"
        );
        press(&mut ui, &ctx, "-");
        press(&mut ui, &ctx, "-");

        assert_eq!(
            noted.asked(),
            vec![
                "step_volume -0.05".to_string(),
                "step_volume +0.05".to_string(),
                "step_volume -0.05".to_string(),
                "step_volume -0.05".to_string(),
            ],
            "a volume key resolved its own level instead of sending the step"
        );
    }

    /// **The volume label says what the transport says when it is drawn** — #366.
    ///
    /// It held `p.volume() * 100` read the instant the change was sent, which for an
    /// attached view is before the engine has answered — so the label showed the level
    /// the key had just left. Here the transport's answer changes *after* the key, the
    /// way a `params` event lands after the send, and the label must follow it.
    #[test]
    fn the_volume_label_follows_the_transport_after_the_key() {
        let store = fixture();
        let noted = Noted::default();
        let ctx = Context {
            library: lib_of(&store),
            player: Some(&noted),
            gapless: None,
        };
        let mut ui = ui_of(&store, true);

        press(&mut ui, &ctx, "<leader> -");
        // **The instrument**: at the keypress the transport still says unity, and the
        // label says so — the label is on, and it reads this transport.
        assert!(
            statusline::modes(&ui, &ctx).contains("[vol 100%]"),
            "no volume label after a volume key: {:?}",
            statusline::modes(&ui, &ctx)
        );

        // The engine answers.
        *noted.2.lock().expect("noted") = Some(0.40);
        assert!(
            statusline::modes(&ui, &ctx).contains("[vol 40%]"),
            "the label kept the level from before the engine answered: {:?}",
            statusline::modes(&ui, &ctx)
        );
    }

    /// **A macro key runs every command it was given** — #266.
    ///
    /// The claim `config.rs` has made since lists were added and never
    /// delivered: `o = ["add-queue", "next"]` bound two `Command::Bind`s with
    /// one key into a map, so the second replaced the first and `add-queue` was
    /// discarded without a word.
    ///
    /// **Pressed, not inspected.** The old test read the parse output and
    /// checked there were two commands in it; both were there and the feature
    /// still did not work, because what went wrong happened between parsing and
    /// the table. This goes through `:bind`, the keymap and `handle_key` — the
    /// path a person takes.
    ///
    /// **Both halves are asserted.** A macro that ran only its first command is
    /// as broken as one that ran only its last, and checking a single effect
    /// cannot tell the two apart.
    #[test]
    fn a_macro_key_runs_every_command_it_was_given() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        expand_to_tracks(&mut ui, &store);

        // Put the cursor on a track, so `add-queue` has something to take.
        while !matches!(
            ui.tree.rows(&ui.library).get(ui.tree.selected),
            Some(tree::Row::Track { .. })
        ) {
            press(&mut ui, &ctx, "j");
        }
        let was = ui.tree.selected;
        assert!(
            ui.queue.is_empty(),
            "the queue started with something in it"
        );

        let loaded = crate::config::parse_text(
            r#"
            [keys.library]
            "z 9" = ["add-queue", "down"]
            "#,
        );
        assert!(loaded.errors.is_empty(), "{:?}", loaded.errors);
        for cmd in loaded.commands {
            execute(&mut ui, &ctx, cmd);
        }

        ui.set_view(View::from_id(ViewId::Library));
        press(&mut ui, &ctx, "z 9");

        assert_eq!(
            ui.queue.len(),
            1,
            "the first command in the list did not run"
        );
        assert_eq!(
            ui.tree.selected,
            was + 1,
            "the second command in the list did not run"
        );
    }

    /// **A count belongs to the first command, not to each** — #266.
    ///
    /// `3o` with `o = ["down", "down"]` means three of what `o` does — so the
    /// count goes to the command it was typed in front of, and the rest of the
    /// list is what follows. Handing 3 to every command would move six rows
    /// instead of four, which is the kind of thing nobody notices until a macro
    /// does something six times.
    ///
    /// **Written because a mutation survived.** Passing `count` to every command
    /// rather than `count.take()` broke nothing in 596 tests: the rule was a
    /// sentence in a comment beside the loop, §13's fourth way to be green and
    /// wrong.
    ///
    /// The arithmetic is what makes it falsifiable: 3 + 1 and 3 + 3 are
    /// different numbers, where 1 + 1 and 3 + 3 would both just be "it moved".
    #[test]
    fn a_count_goes_to_the_first_command_of_a_macro() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        expand_to_tracks(&mut ui, &store);
        ui.set_view(View::from_id(ViewId::Library));

        // **Enough room for both answers to be reachable.** Four rows and six
        // rows both have to fit, or the wrong one clamps to the right one and
        // the test passes by accident.
        let rows = ui.tree.rows(&ui.library).len();
        assert!(rows > 6, "only {rows} rows — not enough to count across");

        let loaded = crate::config::parse_text(
            r#"
            [keys.library]
            "z 8" = ["down", "down"]
            "#,
        );
        assert!(loaded.errors.is_empty(), "{:?}", loaded.errors);
        for cmd in loaded.commands {
            execute(&mut ui, &ctx, cmd);
        }

        press(&mut ui, &ctx, "g g");
        let was = ui.tree.selected;
        press(&mut ui, &ctx, "3 z 8");
        assert_eq!(
            ui.tree.selected - was,
            4,
            "three downs then one down is four rows; giving the count to both \
             would be six"
        );
    }

    /// **The leader still plays what the cursor is on** — #229.
    ///
    /// `Enter` opens an album and an artist; it only reaches for sound on a
    /// track, where there is nothing left to open. So this is the one key that
    /// starts an album row, and losing it to the transport row was the part of
    /// #229 that the guides caught rather than the tests — every test that used
    /// it had been rewritten to ask for the command instead.
    #[test]
    fn the_leader_plays_what_the_cursor_is_on() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);

        // **One key for play** (#462): with nothing loaded, `<leader>x` plays the cursor's row.
        assert!(
            ui.playback.current.is_none(),
            "something was loaded already"
        );
        press(&mut ui, &ctx, "<leader> x");
        assert!(
            ui.playback.current.is_some(),
            "<leader>x with nothing loaded did not start anything"
        );
        // And `i` is no longer the way into transport mode: it types into a field.
        press(&mut ui, &ctx, "i");
        assert_eq!(
            ui.mode,
            crate::cmd::Mode::Normal,
            "`i` entered transport mode"
        );
    }

    /// **Mixing, `<leader>x` touches nothing** — #462: it would stop both decks on a slip of
    /// the hand. Nothing is sent to whoever plays, and the status line says what does. The
    /// instrument is the same key while listening, which does send its toggle.
    #[test]
    fn mixing_the_leader_x_touches_nothing() {
        let store = fixture();
        let noted = Noted::default();
        let mut mixing = a_mixing();
        mixing.mode = crate::audio::Mode::Listen;
        *noted.3.lock().unwrap() = Some(mixing);
        let ctx = Context {
            library: lib_of(&store),
            player: Some(&noted),
            gapless: None,
        };
        let mut ui = ui_of(&store, true);
        ui.playback.current = Some(ctx.library.rows()[0]);
        follow_the_meters(&mut ui, &ctx);
        let before = noted.asked().len();
        press(&mut ui, &ctx, "<leader> x");
        assert!(
            noted.asked().len() > before,
            "listening, <leader>x sent nothing"
        );

        noted.3.lock().unwrap().as_mut().unwrap().mode = crate::audio::Mode::Dj;
        follow_the_meters(&mut ui, &ctx);
        let before = noted.asked().len();
        press(&mut ui, &ctx, "<leader> x");
        assert!(
            noted.asked()[before..].is_empty(),
            "mixing, <leader>x reached the player: {:?}",
            &noted.asked()[before..]
        );
        assert!(
            ui.status.contains("<leader>a x"),
            "nothing said: {:?}",
            ui.status
        );
    }

    /// **`b` is reserved, and nothing crept onto it** — #229, §7.
    ///
    /// The row leaves one key free on purpose; eject is the candidate if
    /// anything claims it. Asserted because "unbound" is otherwise indis-
    /// tinguishable from "nobody looked".
    #[test]
    fn b_is_left_unbound_on_the_transport_row() {
        let bindings = bind::defaults();
        let b = crate::cmd::keys::parse_seq("b").expect("test keys");
        assert!(
            bind::lookup(&bindings, crate::cmd::Context::Transport, &b).is_none(),
            "something claimed the reserved key"
        );
        // The instrument: its neighbour on the same row is bound, so the lookup
        // is reaching the table at all.
        let v = crate::cmd::keys::parse_seq("v").expect("test keys");
        assert!(
            bind::lookup(&bindings, crate::cmd::Context::Transport, &v).is_some(),
            "no transport binding resolved, so the check above proves nothing"
        );
    }

    /// A closed keymap has to carry its own way out, or the mode is a trap.
    #[test]
    fn the_mode_carries_its_own_exit_and_its_own_help() {
        let bindings = bind::defaults();
        for key in ["escape", "?"] {
            let seq = crate::cmd::keys::parse_seq(key).expect("test keys");
            assert!(
                bind::lookup(&bindings, crate::cmd::Context::Transport, &seq).is_some(),
                "{key} is not bound in transport mode"
            );
        }
    }

    /// `<leader>?` lists what is reachable. In a mode nothing falls through,
    /// so listing `common` would be listing keys that do nothing.
    #[test]
    fn the_help_popup_in_a_mode_lists_only_the_mode() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        execute(&mut ui, &ctx, Command::Mode(crate::cmd::Mode::Transport));
        press(&mut ui, &ctx, "?");

        assert!(
            render(&ui, &ctx, 100, 24).contains("transport — keys that work here"),
            "the popup should name the mode, not the view it is over"
        );
        let rows = ui.help.as_ref().expect("no help popup");
        assert!(rows.iter().any(|r| r.starts_with("h  seek")), "{rows:?}");
        assert!(
            !rows.iter().any(|r| r.contains("down")),
            "navigation leaked into the mode's help: {rows:?}"
        );
    }

    /// vim's `50%`: a count and `%` goes that far into the track, and bare it
    /// means halfway. The count is read exactly as `12G` reads it.
    #[test]
    fn a_count_and_percent_seeks_into_the_track() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        execute(&mut ui, &ctx, Command::Mode(crate::cmd::Mode::Transport));

        // No player in tests, so this asserts the command resolves and runs
        // rather than where the audio went — the seek itself is the player's.
        let seq = crate::cmd::keys::parse_seq("%").expect("test keys");
        assert_eq!(
            bind::lookup(&ui.bindings, crate::cmd::Context::Transport, &seq),
            Some(&[Command::SeekPercent][..])
        );
        press(&mut ui, &ctx, "2");
        press(&mut ui, &ctx, "5");
        press(&mut ui, &ctx, "%");
        assert!(ui.count.is_none(), "the count outlived the command");
    }

    /// A part-typed chord belongs to the keymap it was started in.
    #[test]
    fn changing_mode_abandons_a_pending_chord() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        ui.set_view(View::Tree);

        press(&mut ui, &ctx, "z");
        assert!(!ui.pending.is_empty());
        execute(&mut ui, &ctx, Command::Mode(crate::cmd::Mode::Transport));
        assert!(ui.pending.is_empty(), "the chord survived the mode change");
    }

    /// Completing the chord takes it away again — it is a prompt, not a mode.
    #[test]
    fn the_panel_goes_when_the_chord_completes() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        ui.set_view(View::Tree);

        press(&mut ui, &ctx, "z");
        waited(&mut ui);
        assert!(render(&ui, &ctx, 100, 20).contains("open the fold"));
        press(&mut ui, &ctx, "a");
        assert!(
            !render(&ui, &ctx, 100, 20).contains("open the fold"),
            "the panel outlived the chord"
        );
    }

    /// A view's own binding hides the common one, exactly as `lookup` has it —
    /// offering both would be offering a key that does something else.
    #[test]
    fn the_panel_applies_context_shadowing() {
        use crate::cmd::bind::{Next, continuations};
        use crate::cmd::keys;

        let mut bindings = bind::defaults();
        let seq = keys::parse_seq("z o").expect("parses");
        bindings.insert((crate::cmd::Context::Queue, seq), vec![Command::Quit]);

        let under_z = keys::parse_seq("z").expect("parses");
        let rows = continuations(&bindings, crate::cmd::Context::Queue, &under_z);
        let o = rows
            .iter()
            .find(|(k, _)| k == "o")
            .expect("`o` should still be offered");
        assert_eq!(
            o.1,
            Next::Runs(&[Command::Quit][..]),
            "the queue's own wins"
        );
        assert_eq!(
            rows.iter().filter(|(k, _)| k == "o").count(),
            1,
            "and it must be offered once, not twice"
        );
    }

    /// A key bound on its own fires immediately, so anything extending it is
    /// unreachable — the panel must not advertise it as a prefix.
    #[test]
    fn a_key_bound_on_its_own_is_shown_as_what_it_runs() {
        use crate::cmd::bind::{Next, continuations};
        use crate::cmd::keys;

        let mut bindings = bind::defaults();
        bindings.insert(
            (
                crate::cmd::Context::Common,
                keys::parse_seq("z o x").unwrap(),
            ),
            vec![Command::Quit],
        );

        let rows = continuations(
            &bindings,
            crate::cmd::Context::Common,
            &keys::parse_seq("z").unwrap(),
        );
        let o = rows.iter().find(|(k, _)| k == "o").expect("`o` is bound");
        assert!(
            matches!(o.1, Next::Runs(_)),
            "`zo` fires on its own, so `zox` can never be reached: {:?}",
            o.1
        );
    }

    /// The question that started this: close everything **except** where I am.
    #[test]
    fn zx_closes_every_fold_but_the_one_the_cursor_is_in() {
        let store = many_artists(8);
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        ui.set_view(View::Tree);

        press(&mut ui, &ctx, "z R");
        let wide = ui.tree.rows(&ui.library).len();
        // Onto a track, three levels down.
        press(&mut ui, &ctx, "j j j");
        let on = ui.tree.rows(&ui.library)[ui.tree.selected].clone();
        assert!(
            matches!(on, tree::Row::Track { .. }),
            "expected a track: {on:?}"
        );

        press(&mut ui, &ctx, "z x");
        let rows = ui.tree.rows(&ui.library);
        assert!(rows.len() < wide, "nothing closed");
        assert_eq!(
            rows[ui.tree.selected], on,
            "the cursor should still be on the track it was on"
        );
        // 8 artists, one of them open with its one album open and that album's
        // 2 tracks — and nothing else.
        assert_eq!(
            rows.len(),
            8 + 1 + 2,
            "something else stayed open: {rows:?}"
        );
    }

    /// On an artist there is nothing to keep open, and `zx` is `zM`.
    #[test]
    fn zx_on_an_artist_is_a_plain_close_everything() {
        let store = many_artists(8);
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        ui.set_view(View::Tree);

        press(&mut ui, &ctx, "z R");
        press(&mut ui, &ctx, "z x");
        assert_eq!(ui.tree.rows(&ui.library).len(), 8);
    }

    /// It holds the row on screen, for the same reason `zm` does — closing
    /// everything around the cursor is the moment the cursor must not move.
    #[test]
    fn zx_holds_the_cursor_still_on_screen() {
        let store = many_artists(20);
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        ui.set_view(View::Tree);

        press(&mut ui, &ctx, "z R");
        press(&mut ui, &ctx, "G");
        let _ = render(&ui, &ctx, 90, 14);
        press(&mut ui, &ctx, "5 k");
        let before = render(&ui, &ctx, 90, 14);
        let was = tree_cursor_row(&ui);

        press(&mut ui, &ctx, "z x");
        let after = render(&ui, &ctx, 90, 14);
        assert_eq!(
            tree_cursor_row(&ui),
            was,
            "before:\n{before}\nafter:\n{after}"
        );
    }

    /// `zt` puts the cursor's row at the top of the pane, `zb` at the bottom,
    /// `zz` in the middle — measured by where the row actually lands.
    #[test]
    fn zt_zz_zb_place_the_cursor_row_in_the_pane() {
        let store = many_artists(30);
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        ui.set_view(View::Tree);

        press(&mut ui, &ctx, "1 5 G");
        let _ = render(&ui, &ctx, 90, 14);

        press(&mut ui, &ctx, "z t");
        let top = render(&ui, &ctx, 90, 14);
        assert_eq!(tree_cursor_row(&ui), 0, "zt should go to the top:\n{top}");

        // A 14-row terminal is one tab line, two status rows and an 11-row
        // body, whose borders leave nine rows of list.
        press(&mut ui, &ctx, "z b");
        let bottom = render(&ui, &ctx, 90, 14);
        assert_eq!(
            tree_cursor_row(&ui),
            8,
            "zb should go to the last visible row:\n{bottom}"
        );

        press(&mut ui, &ctx, "z z");
        let _ = render(&ui, &ctx, 90, 14);
        // The middle of nine rows is the fifth, row 4.
        assert_eq!(tree_cursor_row(&ui), 4, "zz should go to the middle");
    }

    /// `zt` near the end of a list has nothing below it to show. vim scrolls
    /// anyway and fills with `~`; without the filler this would be ignored.
    #[test]
    fn zt_on_the_last_row_scrolls_rather_than_being_ignored() {
        let store = many_artists(30);
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        ui.set_view(View::Tree);

        press(&mut ui, &ctx, "G");
        let _ = render(&ui, &ctx, 90, 14);
        press(&mut ui, &ctx, "z t");
        let out = render(&ui, &ctx, 90, 14);

        assert_eq!(tree_cursor_row(&ui), 0, "the last row should be at the top");
        assert!(out.contains('~'), "and the rest filler:\n{out}");
    }

    /// It works in the flat lists too, which is where a track index and a
    /// screen row stop being the same number.
    #[test]
    fn placing_works_in_the_sorted_list() {
        let store = many_artists(30);
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        flat_view(&mut ui);

        press(&mut ui, &ctx, "2 0 G");
        let _ = render(&ui, &ctx, 90, 14);
        press(&mut ui, &ctx, "z t");
        let out = render(&ui, &ctx, 90, 14);
        assert!(
            out.lines().nth(2).is_some_and(|l| l.contains("Track")),
            "the cursor's row should be the first one drawn:\n{out}"
        );
    }

    /// `gp` finds the playing track and opens whatever was hiding it, without
    /// disturbing the rest of the tree.
    #[test]
    fn g_p_reveals_the_playing_track() {
        let store = many_artists(8);
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        ui.set_view(View::Tree);

        // Play something three levels down, then close everything over it.
        press(&mut ui, &ctx, "z R");
        press(&mut ui, &ctx, "j j j");
        start(&mut ui, &ctx);
        let playing = ui.playback.current.expect("nothing started");
        press(&mut ui, &ctx, "z M");
        assert_eq!(ui.tree.rows(&ui.library).len(), 8, "all closed");

        press(&mut ui, &ctx, "g p");
        let rows = ui.tree.rows(&ui.library);
        assert!(
            matches!(&rows[ui.tree.selected], tree::Row::Track { id, .. } if *id == playing),
            "the cursor should be on the playing track: {:?}",
            rows.get(ui.tree.selected)
        );
        assert_eq!(
            rows.len(),
            8 + 1 + 2,
            "it should open the way to the track and nothing else: {rows:?}"
        );
    }

    /// And says so rather than moving somewhere arbitrary.
    #[test]
    fn g_p_with_nothing_playing_says_so() {
        let store = many_artists(4);
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        ui.set_view(View::Tree);

        press(&mut ui, &ctx, "g p");
        assert_eq!(ui.tree.selected, 0);
        assert!(render(&ui, &ctx, 90, 12).contains("nothing is playing"));
    }

    /// The arithmetic, directly. ratatui scrolls to keep the selection visible,
    /// so it quietly corrects an off-by-one in `zb` — which makes the mistake
    /// invisible in a rendered pane and visible only here.
    #[test]
    fn place_puts_the_row_at_the_edge_it_names() {
        let scroll = Scroll::default();
        // Ten visible rows, cursor on row 20.
        let _ = scroll.state_within(Some(20), 100, 10);

        scroll.place(crate::cmd::Place::Top);
        assert_eq!(scroll.top(), 20, "zt: the cursor's row is the first drawn");

        scroll.place(crate::cmd::Place::Bottom);
        assert_eq!(
            scroll.top(),
            11,
            "zb: rows 11..=20 fill the pane, so 20 is the last drawn"
        );

        scroll.place(crate::cmd::Place::Centre);
        assert_eq!(scroll.top(), 15, "zz: five rows above the cursor");
    }

    /// A pane nothing has drawn yet has no height to divide by.
    #[test]
    fn placing_before_the_first_frame_does_nothing() {
        let scroll = Scroll::default();
        for place in crate::cmd::Place::ALL {
            scroll.place(*place);
            assert_eq!(scroll.top(), 0);
        }
    }

    /// View 3's left pane is a short list that draws itself, so `zz` there has
    /// nothing to act on — and must not reach across and scroll the tracks.
    #[test]
    fn placing_in_the_playlist_pane_leaves_the_tracks_alone() {
        let store = many_artists(30);
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        ui.set_view(View::Playlist);
        for id in ui.library.sorted() {
            ui.playlist.push(*id);
        }

        // Scroll the right-hand pane, then move focus to the left one.
        ui.playlist_pane = Pane::Tracks;
        press(&mut ui, &ctx, "G");
        let _ = render(&ui, &ctx, 90, 14);
        let parked = ui.playlist_scroll.top();
        assert!(parked > 0, "the tracks should be scrolled to start with");

        ui.playlist_pane = Pane::Tree;
        press(&mut ui, &ctx, "z t");
        assert_eq!(
            ui.playlist_scroll.top(),
            parked,
            "the tracks moved while the cursor was in the other pane"
        );
    }

    /// The same in view 7. The open guide scrolls by its own mechanism, not a
    /// `Scroll`, so placing while focused there does nothing — but it must not
    /// move the list of guides instead.
    #[test]
    fn placing_in_an_open_guide_leaves_the_list_alone() {
        let store = many_artists(4);
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        ui.set_view(View::Guide);
        ui.guide_pane = Pane::Tree;

        press(&mut ui, &ctx, "G");
        let _ = render(&ui, &ctx, 60, 8);
        let parked = ui.guides_scroll.top();

        ui.guide_pane = Pane::Tracks;
        press(&mut ui, &ctx, "z t");
        assert_eq!(
            ui.guides_scroll.top(),
            parked,
            "the list of guides moved while the cursor was in the guide"
        );
    }

    /// The flat-list reading of #31: the album divider *is* the structure, so
    /// the same keys work in view 2 without a second concept.
    #[test]
    fn braces_step_album_to_album_in_the_sorted_list() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        flat_view(&mut ui);
        ui.sorted = 0;

        let l = lib_of(&store);
        let album_of = |ui: &Ui| {
            Listing::listed(l, ui.library.sorted()[ui.sorted]).map(|r| r.album.to_string())
        };
        let first = album_of(&ui);

        press(&mut ui, &ctx, "}");
        assert_ne!(album_of(&ui), first, "`}}` should have crossed a boundary");

        press(&mut ui, &ctx, "{");
        assert_eq!(album_of(&ui), first, "`{{` should have come back");
        assert_eq!(ui.sorted, 0, "and to the album's first track, not its last");
    }

    /// `]]` steps by artist, which in a compilation is a coarser boundary than
    /// the album — the two must not collapse into the same motion.
    #[test]
    fn brackets_step_artist_to_artist() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        flat_view(&mut ui);
        ui.sorted = 0;

        let artist_of = |ui: &Ui| {
            Listing::listed(lib_of(&store), ui.library.sorted()[ui.sorted])
                .map(|r| r.file_under.to_string())
        };
        let first = artist_of(&ui);
        press(&mut ui, &ctx, "] ]");
        assert_ne!(artist_of(&ui), first);
    }

    /// `-` goes to the top of the run you are in, and only then out of it.
    #[test]
    fn minus_climbs_to_the_start_of_the_album_then_out_of_it() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        flat_view(&mut ui);

        // Onto the second track of an album that has more than one.
        press(&mut ui, &ctx, "}");
        let start = ui.sorted;
        press(&mut ui, &ctx, "j");
        assert!(
            ui.sorted > start,
            "the fixture needs a multi-track album here"
        );

        press(&mut ui, &ctx, "-");
        assert_eq!(
            ui.sorted, start,
            "`-` should climb to the album's first track"
        );

        press(&mut ui, &ctx, "-");
        assert!(ui.sorted < start, "and then out to the album above");
    }

    /// `]z` is the far end of the run — the thing `G` cannot give you without
    /// leaving the album entirely.
    #[test]
    fn group_end_reaches_the_last_track_of_the_run() {
        // `many_artists` gives every album exactly two tracks, so landing one
        // row late is a row that is still inside an album — which is what
        // makes an off-by-one visible here and invisible in `fixture`.
        let store = many_artists(5);
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        flat_view(&mut ui);
        ui.sorted = 0;

        let album_of = |ui: &Ui| {
            Listing::listed(lib_of(&store), ui.library.sorted()[ui.sorted])
                .map(|r| r.album.to_string())
        };

        press(&mut ui, &ctx, "] z");
        let last = album_of(&ui);
        assert_eq!(last, album_of(&ui));

        press(&mut ui, &ctx, "j");
        assert_ne!(
            album_of(&ui),
            last,
            "`]z` should have landed on the last track of its album, so the \
             next row belongs to a different one"
        );
    }

    /// Counts, as everywhere else.
    #[test]
    fn a_structural_motion_takes_a_count() {
        let store = fixture();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        flat_view(&mut ui);
        point_sorted_at(&mut ui, 0);

        press(&mut ui, &ctx, "}");
        press(&mut ui, &ctx, "}");
        let twice = sorted_cursor(&ui);
        assert!(twice > 0, "`}}` did not move");

        point_sorted_at(&mut ui, 0);
        press(&mut ui, &ctx, "2 }");
        assert_eq!(sorted_cursor(&ui), twice, "`2}}` should be `}}` twice");
    }

    /// Two albums by one artist, followed by another artist — the shape that
    /// separates `}` from `]]`. The shared fixture cannot: its only
    /// two-album artist sorts last, so there is nothing for `]]` to reach.
    fn two_albums_then_another_artist() -> Scan {
        let mut store = Scan::new();
        for (path, artist, album, title, n) in [
            ("/m/a1.mp3", "Anna", "First", "one", 1u32),
            ("/m/a2.mp3", "Anna", "First", "two", 2),
            ("/m/a3.mp3", "Anna", "Second", "three", 1),
            ("/m/a4.mp3", "Anna", "Second", "four", 2),
            ("/m/b1.mp3", "Bruno", "Third", "five", 1),
        ] {
            store.upsert(Track {
                path: PathBuf::from(path),
                artist: Some(artist.into()),
                album: Some(album.into()),
                title: Some(title.into()),
                tracknumber: Some(n),
                duration: Duration::from_secs(100),
                ..Default::default()
            });
        }
        store
    }

    /// `]]` and `}` must not collapse into one motion: a section step has to
    /// skip a boundary that a sibling step stops at.
    #[test]
    fn sections_skip_a_second_album_by_the_same_artist() {
        let store = two_albums_then_another_artist();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        flat_view(&mut ui);

        let artist_of = |ui: &Ui| {
            Listing::listed(lib_of(&store), ui.library.sorted()[ui.sorted])
                .map(|r| r.file_under.to_string())
        };

        ui.sorted = 0;
        press(&mut ui, &ctx, "}");
        assert_eq!(
            artist_of(&ui).as_deref(),
            Some("Anna"),
            "`}}` should stop at Anna's second album"
        );
        assert_eq!(ui.sorted, 2);

        ui.sorted = 0;
        press(&mut ui, &ctx, "] ]");
        assert_eq!(
            artist_of(&ui).as_deref(),
            Some("Bruno"),
            "`]]` should step past both of Anna's albums"
        );
    }

    /// And `[[` goes to the top of the artist you are in before it leaves —
    /// vim's, and what makes it usable for "back to the start of this one".
    #[test]
    fn prev_section_climbs_to_the_top_of_this_artist_first() {
        let store = two_albums_then_another_artist();
        let ctx = ctx_of(&store);
        let mut ui = ui_of(&store, true);
        flat_view(&mut ui);

        ui.sorted = 3; // the second track of Anna's second album
        press(&mut ui, &ctx, "[ [");
        assert_eq!(ui.sorted, 0, "`[[` should reach the top of Anna");

        ui.sorted = 4; // Bruno
        press(&mut ui, &ctx, "[ [");
        assert_eq!(ui.sorted, 0, "and from Bruno's only track, back to Anna");
    }
}

#[cfg(test)]
mod a_pane_asks_for_a_screenful {
    use super::*;
    use crate::model::rows::{CopyId, Listing, Playable, Slip};
    use std::cell::Cell;

    /// A `Listing` that counts the rows it is asked about.
    ///
    /// **The point of a window, instrumented.** Whether a pane read forty rows or four thousand
    /// is not visible in what it draws — the forty on screen look the same either way. It is
    /// only visible from the library's side, which is why this has to be the library.
    struct Counted<'a> {
        inner: &'a crate::model::seam::Librarian,
        asked: Cell<usize>,
        /// Every row the pane said it was about to read, in the order it said so.
        named: std::cell::RefCell<Vec<CopyId>>,
        /// Every row it was then actually asked for.
        read: std::cell::RefCell<Vec<CopyId>>,
    }

    impl Listing for Counted<'_> {
        fn ahead(&self, ids: &[CopyId]) {
            self.named.borrow_mut().extend_from_slice(ids);
        }
        fn listed(&self, id: CopyId) -> Option<Slip> {
            self.asked.set(self.asked.get() + 1);
            self.read.borrow_mut().push(id);
            self.inner.listed(id)
        }
        fn playable(&self, id: CopyId) -> Option<Playable> {
            self.inner.playable(id)
        }
        fn rows(&self) -> Vec<CopyId> {
            self.inner.rows()
        }
        fn entries_of(
            &self,
            c: crate::model::id::Id<crate::model::entity::Collection>,
        ) -> Vec<crate::model::id::Id<crate::model::entity::Recording>> {
            self.inner.entries_of(c)
        }
        fn recording_of(
            &self,
            id: CopyId,
        ) -> Option<crate::model::id::Id<crate::model::entity::Recording>> {
            self.inner.recording_of(id)
        }
        fn find(&self, of: crate::model::about::Kind, name: &str) -> crate::model::about::Found {
            self.inner.find(of, name)
        }
        fn covers(
            &self,
            focus: crate::model::focus::Focus,
        ) -> Vec<crate::model::id::Id<crate::model::entity::Recording>> {
            self.inner.covers(focus)
        }
        fn label_of(&self, focus: crate::model::focus::Focus) -> String {
            self.inner.label_of(focus)
        }
        fn about(
            &self,
            focus: crate::model::focus::Focus,
            history: crate::model::about::History<'_>,
        ) -> crate::model::about::About {
            self.inner.about(focus, history)
        }
        fn places(&self, facet: crate::model::id::Id<crate::model::entity::Facet>) -> bool {
            self.inner.places(facet)
        }
        fn row(
            &self,
            recording: crate::model::id::Id<crate::model::entity::Recording>,
        ) -> Option<crate::model::seam::Row> {
            self.inner.row(recording)
        }
        fn chosen(
            &self,
            recording: crate::model::id::Id<crate::model::entity::Recording>,
            here: &[crate::model::id::Id<crate::model::entity::Device>],
            prefers: &[crate::model::encoding::Format],
        ) -> Option<(
            String,
            crate::model::id::Id<crate::model::entity::Encoding>,
            crate::model::encoding::Levels,
        )> {
            self.inner.chosen(recording, here, prefers)
        }
    }

    /// **A track pane draws a screenful and asks about a screenful** — #261.
    ///
    /// It built a `ListItem` for every row and read every one of them from the library. That was
    /// a map lookup until the library moved to the engine, and then it was a socket round trip
    /// each — reported as the queue view being *very* laggy, and the tree being laggy after it,
    /// which was this thrashing the row cache on its way past.
    ///
    /// The queue is where it showed because "up next" is the whole projection rather than a
    /// playlist, so this asks about a list far longer than the pane.
    #[test]
    fn a_track_pane_reads_a_screenful_not_the_list() {
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;

        let store = tests::fixture();
        let library = tests::lib_of(&store);
        let ids = Listing::rows(library);
        assert!(!ids.is_empty(), "the fixture holds nothing to queue");

        let counted = Counted {
            inner: library,
            asked: Cell::new(0),
            named: Default::default(),
            read: Default::default(),
        };
        let ctx = Context {
            library: &counted,
            player: None,
            gapless: None,
        };
        let mut ui = tests::ui_of(&store, true);
        ui.set_view(View::Queue);
        // **A list far longer than the pane**, which is the shape the queue has in practice:
        // "up next" is the whole projection, not a playlist. The fixture holds seven rows, so
        // they go round until there are enough of them.
        for id in ids.iter().cycle().take(200) {
            ui.queue.push_back(*id);
        }
        let queued = ui.queue.entries().count();
        assert!(queued > 100, "only {queued} queued");

        let mut terminal = Terminal::new(TestBackend::new(80, 10)).expect("a backend");
        terminal.draw(|f| draw(f, &ui, &ctx)).expect("a frame");

        let asked = counted.asked.get();
        assert!(asked > 0, "the pane drew without reading any row at all");
        assert!(
            asked < queued / 2,
            "asked about {asked} rows for a pane that can show about eight, out of {queued}"
        );
    }

    /// **A pane names its window before it reads it** — #261.
    ///
    /// Reading a screenful rather than the list is only half of what makes a pane cheap. The
    /// other half is asking for it *at once*: `Listing::listed` answers one row, which is a map
    /// lookup when the library is in this process and a round trip when it is not. Measured
    /// against the running engine, view 4 spent **198ms per keystroke** issuing forty
    /// `query.row` calls for two thousand rows to draw forty — because `Remote`'s read-ahead
    /// follows library order, and a queue is not in library order, so every row missed on its
    /// own and dragged in fifty neighbours nobody would draw. With the window named first it is
    /// **382µs**.
    ///
    /// **Asserted from the library's side, because the drawn pane looks identical either way.**
    /// The claim is not that `ahead` was called — that is easy to satisfy and says nothing — but
    /// that nothing was read which had not been named, which is what makes one trip enough.
    #[test]
    fn a_track_pane_names_its_window_before_it_reads_it() {
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;

        let store = tests::fixture();
        let library = tests::lib_of(&store);
        let ids = Listing::rows(library);
        assert!(!ids.is_empty(), "the fixture holds nothing to queue");

        let watched = Counted {
            inner: library,
            asked: Cell::new(0),
            named: Default::default(),
            read: Default::default(),
        };
        let ctx = Context {
            library: &watched,
            player: None,
            gapless: None,
        };
        let mut ui = tests::ui_of(&store, true);
        ui.set_view(View::Queue);
        for id in ids.iter().cycle().take(200) {
            ui.queue.push_back(*id);
        }

        let mut terminal = Terminal::new(TestBackend::new(80, 10)).expect("a backend");
        terminal.draw(|f| draw(f, &ui, &ctx)).expect("a frame");

        let named = watched.named.borrow();
        let read = watched.read.borrow();
        // **The instrument was attached.** Both halves would be vacuously true over empty
        // vectors: nothing read is trivially a subset of nothing named.
        assert!(!read.is_empty(), "the pane drew without reading any row");
        assert!(
            !named.is_empty(),
            "the pane read {} rows without naming one of them first",
            read.len()
        );

        let named: std::collections::HashSet<CopyId> = named.iter().copied().collect();
        let unnamed: Vec<CopyId> = read
            .iter()
            .filter(|id| !named.contains(id))
            .copied()
            .collect();
        assert!(
            unnamed.is_empty(),
            "{} of {} rows were read without being named, so a remote library pays a round trip \
             for each of them",
            unnamed.len(),
            read.len()
        );
    }
}

#[cfg(test)]
mod a_pane_draws_where_the_cursor_is {
    use super::*;
    use crate::model::rows::Listing;

    /// **The window follows the cursor, and the gutter counts the list** — #261.
    ///
    /// The counting test next door sees *how many* rows a pane reads, which a window that never
    /// moves satisfies just as well as one that works. This one asks *which*: the cursor goes a
    /// long way down a queue, and the line it is on has to be drawn, carrying its own number
    /// rather than the window's.
    #[test]
    fn a_track_pane_follows_its_cursor_and_numbers_the_list() {
        let store = tests::fixture();
        let library = tests::lib_of(&store);
        let ids = Listing::rows(library);
        assert!(!ids.is_empty(), "the fixture holds nothing to queue");

        let ctx = Context {
            library,
            player: None,
            gapless: None,
        };
        let mut ui = tests::ui_of(&store, true);
        ui.set_view(View::Queue);
        ui.relative_numbers = true;
        for id in ids.iter().cycle().take(200) {
            ui.queue.push_back(*id);
        }

        // Far enough down that a pane which never scrolled could not be showing it — and then
        // **back up into the window it just scrolled to**, because a cursor at the very bottom
        // is the one place where a selection index that was never made relative lands correctly
        // anyway: ratatui clamps it to the last item, which is where the cursor is.
        ui.queue_sel = 150;
        let _ = tests::render(&ui, &ctx, 80, 12);
        let at = 150 - 2;
        ui.queue_sel = at;
        let out = tests::render(&ui, &ctx, 80, 12);

        let gutter = |l: &str| {
            l.trim_start_matches(['\u{2502}', ' '])
                .split_whitespace()
                .next()
                .unwrap_or("")
                .to_owned()
        };
        let want = format!("{}", at + 1);
        assert!(
            out.lines().any(|l| gutter(l) == want),
            "no line numbered {want} for the cursor at {at}:\n{out}"
        );
        // And the distances around it are the list's, not a window's: the line above the cursor
        // is one away wherever the window happens to start.
        assert!(
            out.lines().any(|l| gutter(l) == "1"),
            "nothing one row from the cursor:\n{out}"
        );

        // **And the highlight is on that line.** The widget is handed the window, so its
        // selection index is the window's; passing the list's would point past the end of a
        // ten-item slice — which draws identical text and highlights the wrong line or none.
        let cursor_row = out
            .lines()
            .position(|l| gutter(l) == want)
            .expect("the line numbered above");
        assert_eq!(
            tests::highlighted(&ui, &ctx, 80, 12),
            Some(cursor_row as u16),
            "the highlight is not on the cursor's line:\n{out}"
        );
    }
}
