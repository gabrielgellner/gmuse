//! The binding table — DESIGN §6.
//!
//! Lookup falls back from the current context to [`Context::Common`] — unless
//! the context is a *mode* rather than a view; see [`Context::inherits_common`].
//! So a
//! view only has to name the keys that differ from the global set.

use std::collections::HashMap;

use super::keys::{self, Key, Seq};
use super::{Command, Context, parse};
use ratatui::crossterm::event::KeyCode;

/// **A key binds a list, because a list is what a key can be given** — #266.
///
/// One `Command` per key for most of this project's life, and `config.rs` has
/// documented a TOML list as a macro for just as long: `o = ["add-queue",
/// "next"]`. It emitted two `Command::Bind`s with the same key into a map, so
/// the second replaced the first and `add-queue` was discarded without a word.
/// Measured: two in, one entry out, holding `next`.
///
/// The text language is unchanged — `:bind` still takes exactly one command,
/// and a separator there would collide permanently with the free-form arguments
/// `add`, `view` and the filters carry.
pub type Bindings = HashMap<(Context, Seq), Vec<Command>>;

/// What a partially typed key sequence means so far.
#[derive(Debug, PartialEq)]
pub enum Resolved<'a> {
    /// A complete binding. Run it and clear the pending keys.
    ///
    /// A slice: a binding is a list of commands run in order (#266), and all but
    /// a TOML macro are one long.
    Exact(&'a [Command]),
    /// The start of at least one longer binding. Keep waiting.
    Prefix,
    /// Nothing can match. Clear the pending keys.
    None,
}

/// The default bindings, written in rc-file syntax.
///
/// Deliberately text rather than constructed values: the defaults then go
/// through exactly the same parser a user's rc file does, so a default that
/// could not be expressed in the file — or that the parser gets wrong — fails
/// a test instead of shipping.
pub const DEFAULTS: &[&str] = &[
    // views — nvim tab style, because a count prefix needs the digits
    "bind common \"g t\" view-next",
    "bind common \"g T\" view-prev",
    "bind common \"g tab\" view-last",
    // The bracket spelling of the same step, because "cycle the thing in this
    // window" is a bracket motion everywhere else in this keymap — `]]`, `[[`,
    // `][`, `[]`, `[z`, `]z` — and views should not be the exception a reader
    // has to learn (#272). Both spellings live, the way vim has `:bnext` and
    // `]b`; what differs is the count, which repeats here and selects on `gt`.
    "bind common \"] b\" view-forward",
    "bind common \"[ b\" view-back",
    // The programme, on the prefix `]]` and `[z` already taught the hand to
    // reach for. `gq` opens it because the panel is **not** a view and `4gt`
    // would say it was; `]q`/`[q` reach into it from wherever you are — a
    // cursor, never a transport verb, because `z` and `v` are already those
    // (#274).
    //
    // **`gq` is vim's format operator, and is taken here anyway.** Nothing in
    // gmuse formats text, so nothing is shadowed in practice — and on this
    // prefix `gt` already means "go to a view", which makes `gq` "go to the
    // queue" rather than a borrowed verb doing something else. Recorded because
    // the collision is real and the next reader should see it was weighed.
    // **`<leader>K`: `K`, but beside.** It opens what `K` opens, in a window
    // next to the list instead of over it, so the key says the relation (#286).
    //
    // It was `<leader>i` and that was wrong twice over. `i` is bound to
    // `mode transport` — it is *the player key* — so `<leader>i` read as
    // "leader plus the player" while doing the opposite. And `info-panel.md` §6,
    // which named `<leader>i` as the discoverable spelling, predates #33 giving
    // `i` the mode: a suggestion that was right when written and stopped being.
    //
    // `<leader>p` was rejected for the neighbouring reason — `<leader>P` is
    // cue-preview, and two previews one shift apart is the ambiguity #228
    // avoided. Checking the shifted pair and not the bare key is how the first
    // answer survived.
    //
    // **`info-window`, not `detail-pane`.** The proposal's words were "detail"
    // and "pane"; this codebase's are `info` — `View::Info`, `:info`,
    // `info-panel.md` — and, since #275, `window` for what a body divides into,
    // with `Pane` meaning the halves *inside* one view. Two new words for two
    // things that already have them is what `domain-model.md` §8 is about.
    "bind common \"<leader> K\" info-window",
    "bind common \"g q\" queue-panel",
    "bind common \"] q\" queue-next",
    "bind common \"[ q\" queue-prev",
    // navigation
    "bind common j down",
    "bind common k up",
    "bind common down down",
    "bind common up up",
    "bind common \"g g\" top",
    "bind common G bottom",
    "bind common home top",
    "bind common end bottom",
    "bind common ^f page-down",
    "bind common ^b page-up",
    // `^d`/`^u` rather than `^f`/`^b` is what actually gets used: half a page
    // is the distance at which you can still see where you came from. They
    // recentre, so the cursor stays mid-screen and the text slides past it
    // instead of the cursor drifting to an edge.
    "bind common ^d half-page-down",
    "bind common ^u half-page-up",
    "bind common pagedown page-down",
    "bind common pageup page-up",
    // Folds only, at every level. `h` on something already closed closes its
    // parent, so repeated `h` walks up and out — snacks' rule.
    // **`l` opens and never plays** (#687). It was a second binding for `activate`, as
    // snacks binds `l` to `confirm`, so one `l` too many in the tree started a track. `enter`
    // is the key that plays one.
    "bind common l descend",
    "bind common h fold close",
    // **`h` back to the left pane, as `l` went right** (the author's, 2026-12-06): in the two
    // views with a list and its contents side by side, `l` on the left opens and moves right, so
    // `h` on the right comes back — the mixer's `h` and `l` across its strips. They were `tab`'s,
    // and `tab` is free now. Neither view has folds, so `h` was doing nothing there.
    "bind guide h pane-left",
    "bind playlist h pane-left",
    // vim's fold vocabulary, whole. The levels here are homogeneous — every
    // node at depth 0 is an artist — so `zr`/`zm` mean "expand to albums" and
    // "collapse to artists", which is an operation a file explorer cannot
    // offer and does not implement.
    "bind common \"z o\" fold open",
    "bind common \"z c\" fold close",
    "bind common \"z a\" fold toggle",
    "bind common \"z O\" fold open-deep",
    "bind common \"z C\" fold close-deep",
    "bind common \"z A\" fold toggle-deep",
    "bind common \"z R\" fold all",
    "bind common \"z M\" fold none",
    "bind common \"z r\" fold more",
    "bind common \"z m\" fold less",
    // `zx` is vim's: close every fold, then put back the ones that were
    // holding the cursor. `zv` on its own is not bound because it could never
    // do anything here — the cursor always sits on a row the tree produced.
    "bind common \"z x\" fold only",
    // Where the cursor's row sits in the pane. vim keeps these on `z` because
    // they are about what you can see rather than where you are.
    "bind common \"z t\" place top",
    "bind common \"z z\" place centre",
    "bind common \"z b\" place bottom",
    // Structural motions — #31. `{`/`}` is the one that earns its place:
    // artist-to-artist without scrolling through 200 expanded tracks is the
    // most frequent move there is, and `j`/`k` cannot say it. vim's paragraph
    // motions are unused here and the semantics line up exactly.
    "bind common } go next-sibling",
    "bind common { go prev-sibling",
    "bind common \"] ]\" go next-section",
    "bind common \"[ [\" go prev-section",
    // vim's section motions are four keys, not two: `]]`/`[[` for starts and
    // `][`/`[]` for ends. Shipping half of them left no way to leave a section
    // from the bottom, which is the move you want when the next thing you do
    // is `j` into what follows.
    "bind common \"] [\" go next-section-end",
    "bind common \"[ ]\" go prev-section-end",
    // `-` is netrw's "up a directory", and free now that transport moved
    // behind the leader. `[z` is vim's name for the same move.
    "bind common - go parent",
    "bind common \"[ z\" go parent",
    "bind common \"] z\" go group-end",
    "bind common \"z j\" go next-fold",
    "bind common \"z k\" go prev-fold",
    // "where is the thing I am listening to?" — a question neither the cursor
    // nor a search asks. `g` is already the go-somewhere prefix.
    "bind common \"g p\" playing",
    // `o` for open, not `space`: space is the leader, and a chord cannot
    // extend a key that is bound on its own. It is `za` under another name,
    // and outside the tree it is what ticks a checkbox.
    "bind common o fold toggle",
    "bind common enter activate",
    // vim's `dd`, and `D` for delete-to-end. `D` alone was cmus's, and sat
    // oddly in a keymap whose navigation is otherwise nvim's — in vim `D`
    // deletes to the end of a line, never the line itself.
    "bind common \"d d\" remove",
    "bind common D remove-to-end",
    // `u` is undo, as in vim. Rescan moved behind the leader: it is rare, and
    // `:rescan` is how it is really reached.
    "bind common u undo",
    "bind common ^r redo",
    "bind common \"<leader> u\" rescan",
    // snacks binds its pickers under `<leader>f`, and the second letter says
    // which. `ff` is the library, `fg` the groups you have made — collections
    // and saved views (#54, #119).
    // vim's window commands, on vim's prefix. `s` and `v` split, `w` moves
    // the focus, `o` keeps only this pane — the four that matter (#97).
    "bind common \"^w s\" split",
    "bind common \"^w v\" vsplit",
    "bind common \"^w w\" other-pane",
    "bind common \"^w o\" only",
    "bind common \"<leader> f f\" find",
    "bind common \"<leader> f g\" find groups",
    // The views, and the two *drawings* of view 1 that the numbered strip shows
    // as one tab (#277). Speculative and cheap to delete — `view-model.md` §10.
    "bind common \"<leader> f v\" find views",
    // **What mixes with the deck that is playing** — #488: in key and near its tempo.
    "bind common \"<leader> f m\" find mixes",
    // **`<leader>` and the view's number** — #420, `ui-direction.md` §4. #278 asked
    // what bare digits would cost and the answer was every count; behind the leader
    // they cost nothing and give the stable positions that were the case for them.
    // 4 and 5 are kept for the mixer and the settings (#423, #424).
    "bind common \"<leader> 1\" view 1",
    "bind common \"<leader> 2\" view 2",
    "bind common \"<leader> 3\" view 3",
    "bind common \"<leader> 4\" view 4",
    "bind common \"<leader> 5\" view 5",
    "bind common \"<leader> 6\" view 6",
    "bind common \"<leader> 7\" view 7",
    "bind common \"<leader> 8\" view 8",
    // The leader twice is the view picker, vimtracker's `Space Space`.
    "bind common \"<leader> <leader>\" find views",
    // `Z` was snacks' close-all, and `M-e` its opposite. Both are gone: `zM`
    // and `zR` say the same thing in the vocabulary the rest of the keymap
    // already speaks, and `zm`/`zr` add the graduated version neither had.
    // transport
    // Transport is `<leader>`-prefixed in normal mode. The letters are
    // Winamp's row, unchanged — what changes is that reaching them says you
    // are stepping outside browsing, which is what you are doing in view 1.
    // #33 adds the mode where they are bare again; the letters stay the same,
    // so there is one alphabet rather than two.
    //
    // It frees `z` for vim's fold vocabulary and `-` for the parent motion,
    // which is the immediate reason to do it now.
    // **The bottom row reads as four directions, not four verbs** — #229, §7.
    //
    // `z x c v` under the left hand, and each key means the same *kind* of thing
    // in both modes: backward, run, reference, forward. `b` is left unbound and
    // reserved — eject is the candidate if anything claims it.
    //
    // **`v` was stop and is now next, and that is the one keypress a person
    // feels.** The spec calls it taste rather than derivation and names the cost
    // itself: a cmus hand reaching for `v` gets next-track. What makes it
    // affordable is that stop is *gone* — the mistake cannot reach a destructive
    // action, because there is no longer one on the row. `c` absorbs what stop
    // was for (back to the top, wait there) under D-14.
    // **Play what the cursor is on, which is not a transport verb** — #229.
    //
    // The row below is transport: it acts on what is already loaded. This acts
    // on the *cursor*, which is the `a`/`e`/`E` family's job, and it is the only
    // key that starts an album or an artist — `Enter` on those opens them, and
    // only reaches for sound on a track, where there is nothing left to open.
    // It lived on `<leader> x` until the row claimed that letter, then on `<leader> p`; since
    // #462 it is `<leader> x` again when nothing is loaded, so play is one key, and `x` and
    // `enter` play the cursor's row.
    // **Preview is its own key, not a longer press of cue** — #228.
    //
    // Cue already means two things and the state picks between them; asking a
    // duration to pick a third would make a tap and a hold of the same key
    // ambiguous at exactly the moment a hand is least precise. `P` for preview,
    // and `b` stays reserved.
    "bind common \"<leader> P\" cue-preview",
    "bind common \"<leader> z\" prev",
    "bind common \"<leader> x\" pause",
    "bind common \"<leader> c\" cue",
    "bind common \"<leader> v\" next",
    "bind common \"<leader> >\" seek +60",
    "bind common \"<leader> <\" seek -60",
    "bind common \"<leader> +\" vol +5%",
    "bind common \"<leader> =\" vol +5%",
    "bind common \"<leader> -\" vol -5%",
    // The arrows stay bare: nothing else wants them, and seeking with them is
    // what every player does.
    "bind common right seek +10",
    "bind common left seek -10",
    // ── transport mode (#33) ────────────────────────────────────────────
    // `i` enters, `escape` leaves — vim's arrangement, not inverted. Normal
    // is navigation because the common *interaction* is looking for something
    // to play, even though playback running is the common *state*.
    // `i` no longer enters it (#462): it types into a field, as vimtracker's does, and the
    // mode is `:mode transport`.
    "bind transport escape mode normal",
    // **`<leader>i` enters it** (the author's, 2026-12-06): `i` is vim's insert, so the leader's
    // `i` is the mode's spelling now that bare `i` types into a field (#462) and the info
    // window it once opened is `<leader>K` (#286). While mixing it lands on the focused deck's
    // editor, as `:mode transport` does (#544).
    "bind common \"<leader> i\" mode transport",
    // The letters are the same alphabet as `<leader>x` and friends, bare. One
    // alphabet learned once; only the prefix changes with the mode.
    "bind transport z prev",
    "bind transport x pause",
    "bind transport c cue",
    "bind transport P cue-preview",
    "bind transport v next",
    // `space` is the leader in normal mode and cannot be play/pause there.
    // Here it can, and it is the key every player in the world uses.
    "bind transport space pause",
    // What the mode is *for*: seeking gets a row it never had space for.
    // `h`/`l` are the horizontal motions and a track is a horizontal thing.
    "bind transport h seek -10",
    "bind transport l seek +10",
    "bind transport H seek -60",
    "bind transport L seek +60",
    "bind transport left seek -10",
    "bind transport right seek +10",
    // Volume on `j`/`k`, the vertical pair, for the same reason.
    "bind transport j vol -5%",
    "bind transport k vol +5%",
    "bind transport - vol -5%",
    "bind transport + vol +5%",
    "bind transport = vol +5%",
    // vim's `50%` goes half way through a file; here it goes half way through
    // the track. Bare it means halfway, and it takes a count like `12G`.
    "bind transport % seek-percent",
    // Playback modes are transport state, so they keep their letters here too.
    "bind transport s toggle shuffle",
    "bind transport r toggle repeat",
    "bind transport R toggle repeat_current",
    "bind transport C toggle continue",
    "bind transport m toggle scope",
    // A closed keymap has to carry its own way out and its own way to ask.
    // Out of the *mode* is `escape`; out of the *player* is `:q`, and it is
    // deliberately not a keystroke — see the note beside the search bindings.
    "bind transport ? help",
    // ── deck mode (#517) ───────────────────────────────────────────────────
    // Transport mode while mixing, `deck-navigation.md` §4: the player is silent then, so
    // the bare letters move the focused deck — or its ghost, focused on one. The row is
    // D-7's `x` play and `c` cue. `v` is kept for visual mode (#537).
    "bind deck escape mode normal",
    "bind deck x deck focused toggle",
    "bind deck space deck focused toggle",
    "bind deck c deck focused cue",
    // **`z` is vim's view prefix** (#545): `zi` and `zo` zoom the editor by two, `zO` shows the
    // whole track and `zv` a phrase across. `k` is a bar back, which `z` was until then.
    "bind deck \"z i\" zoom in",
    "bind deck \"z o\" zoom out",
    "bind deck \"z O\" zoom whole",
    "bind deck \"z v\" zoom phrase",
    // **`zz` centres** (#548), as vim's does: the editor scrolls under a fixed centre line
    // instead of turning pages, and `zz` again turns pages.
    "bind deck \"z z\" follow",
    // **The motions** (#518), a track as a buffer: a beat is a column (`h` `l`), a bar a line
    // (`k` `j`, later is lower), a phrase a paragraph (`{` `}`). Each takes a count, `4j`.
    // Paused they land on the grid; playing they keep the phase.
    "bind deck h deck focused move beat -1",
    "bind deck l deck focused move beat +1",
    "bind deck k deck focused move bar -1",
    "bind deck j deck focused move bar +1",
    "bind deck { deck focused move phrase -1",
    "bind deck } deck focused move phrase +1",
    // **Bar addresses** (#519), a line's in vim: `0` the bar's downbeat, `$` its last beat,
    // `gg` bar 1 and `G` the last, and with a count either is that bar — `33G`.
    "bind deck 0 deck focused go start",
    "bind deck $ deck focused go end",
    "bind deck \"g g\" deck focused go first",
    "bind deck G deck focused go last",
    // **`gh` brings the focused deck's ghost in, or takes it away** (#521) — deck mode's own way,
    // `<leader>` being normal mode's. In, the focus goes to it, so the keys move it at once.
    "bind deck \"g h\" deck focused ghost",
    // **`o` is the other deck, once** (#523, N-6): `o x` starts the deck not focused and leaves
    // the focus where it is — D-4's `Other`, vim's register prefix.
    "bind deck o other",
    // **`v` is visual mode** (#537, N-11): a selection from here, which the motions extend and
    // `escape` drops. What a selection does waits for loops.
    "bind deck v visual",
    // **`K` picks the focused deck's phrase** (#538): 4, 8, 16 or 32 bars — what `{` and `}`
    // move by. `K` is "choose" on a field; deck mode's one field to choose is this.
    "bind deck K phrase-pick",
    // **`L` loops** (#575, `loops.md` L-5 to L-7): a bar from the bar it is in, `4L` four; on a
    // loop already there, off and on again; in visual mode, the selection.
    "bind deck L deck focused loop",
    // **`gr` rehearses against the focused deck's ghost** (#532), beside `gh` for the ghost: the
    // other deck out of the room until `gr` again puts it back on its cue.
    "bind deck \"g r\" deck focused rehearse",
    // **Land it** (#623): the focused deck started so its cue meets the other's next phrase.
    "bind deck \"g l\" deck focused land",
    // **A phrase starts here** (#635): the bar under the ghost or the playhead, or no longer —
    // `s` for start, since `gp` is the playing track's everywhere.
    "bind deck \"g s\" deck focused phrase start",
    // **This beat is the 1** (#638): the beat nearest the ghost or the playhead made a downbeat.
    "bind deck \"g 1\" deck focused downbeat",
    // **`gm` keeps the rehearsal** (#533): the ghost's lined-up place as hot cue `o`, mix out —
    // `m` for a mark, under `g` with the ghost's other keys.
    "bind deck \"g m\" deck focused ghost keep",
    // **Changing it** (#577, `loops.md` §3): `<` `>` halve and double, keeping the in; `(` `)`
    // move it back and on by its own length, the playhead with it — vim's sentences.
    "bind deck < deck focused loop half",
    "bind deck > deck focused loop double",
    "bind deck ( deck focused loop move -1",
    "bind deck ) deck focused loop move +1",
    // **Hot cues as motions, and the jumplist** (#520): `]'` and `['` the next and previous hot
    // cue, `''` (the mark `'`, below) back to before the last jump, `C-o` older ones. `C-i` is
    // `Tab` to a terminal, which is the focus.
    "bind deck \"] '\" deck focused go next-mark",
    "bind deck \"[ '\" deck focused go prev-mark",
    "bind deck C-o deck focused older",
    "bind deck tab focus",
    "bind deck m mark",
    "bind deck ' recall",
    // **`` ` `` is `'` on the bar** (#226): to the hot cue at the next bar's downbeat, so a cue
    // fired on a playing deck lands in time. vim's backtick is its exact mark and `'` the line's;
    // here the two are two timings of one hot cue, and `'` kept its own.
    "bind deck ` recall next bar",
    "bind deck ? help",
    // modes
    "bind common s toggle shuffle",
    "bind common r toggle repeat",
    "bind common R toggle repeat_current",
    "bind common C toggle continue",
    "bind common m toggle scope",
    // library
    // `a` is the common one, so it gets the obvious key. `y` went to yank,
    // which is what it means in vim, and adding to the *library* is rare —
    // it is how view 5 reaches music the library does not have yet.
    "bind common a add-playlist",
    "bind common A add",
    "bind common e add-queue",
    // **`E` is `e`'s variant, the way `Y` is `y`'s and `P` is `p`'s.** Appending is the
    // ordinary case and keeps the unshifted key; "play this next" is the other thing a person
    // means by queueing, and the two want different keys rather than a setting to flip between
    // them.
    "bind common E add-queue-next",
    // vim's registers. `yy`/`Y` mirror `dd`/`D`, and the register lives on the
    // Ui rather than on a playlist, exactly as vim's are global — that is what
    // makes yank here, open another playlist, put there work.
    "bind common \"y y\" yank",
    "bind common Y yank-to-end",
    "bind common p put",
    "bind common P put-before",
    // search and quit
    // `<Esc>` stops the highlighting without losing the search, which is what
    // the local nvim config maps it to and what vim's `:nohlsearch` means.
    "bind common escape nohlsearch",
    "bind common n search-next",
    "bind common N search-prev",
    // **Quitting is `:q`, and not a key.** cmus binds `q`, and a single
    // unmodified letter beside `n` and `p` is one slip from ending a listening
    // session — the one action here with nothing behind it to undo. Two
    // keystrokes and a colon is the cost, and vim charges the same.
    // **`K` is vim's "look up the thing under the cursor"**, which is exactly
    // what this is, and it was unbound. Provisional: #126 says to decide once
    // the panel exists and can be lived with, and a week of using it is worth
    // more than an argument now.
    "bind common K info",
    // The leader's first tenant, and the reason it exists: `?` is reverse
    // search, as in vim, so help needed somewhere else to live.
    "bind common \"<leader> ?\" help",
    // The info panel's own keymap. `escape` leaves it the way you came in —
    // `view-last` *is* "where you were", so there is no second mechanism.
    "bind info escape view-last",
    // **`^o` is vim's jump-back**, and this is a jump list rather than a tree:
    // an artist can be arrived at from a recording, a release group or a
    // concept, and there is no parent to climb to. `h` would promise one.
    "bind info ^o back",
    // **`a` files, because the panel is where filing is seen.** `a` is `add-playlist`
    // everywhere else and a page has no rows to add, so the key was dead here; filing
    // what the page stands for is the one "add" a page has. `dd` on a `filed in` row is
    // the other half, through `remove`, which the panel answers for itself.
    "bind info a file",
    // **View 5's fields** — #423, vimtracker's keys. `=`/`-` nudge and `+`/`_` jump, one
    // key apart as the signs are; `x` resets, as it clears a cell there. `K` is "tell me
    // more" everywhere, and on a field the more is its values. `enter` types one, because
    // `i` is the player key (`ui-direction.md` §6).
    "bind settings = step +",
    "bind settings - step -",
    "bind settings + step ++",
    "bind settings _ step --",
    "bind settings x reset",
    "bind settings \"d d\" nothing",
    "bind settings K choose",
    "bind settings enter type",
    // **`i` types into the field, as vimtracker's Insert does** (#466).
    "bind settings i type",
    // **The decks by name: `<leader>a` and `<leader>b`** — #439. The prefix is the deck, so
    // which-key under it lists that deck's verbs, and `<leader>d` — which reads as delete to
    // anyone who knows vim — is not spent on it. Load is behind the prefix as
    // transport-keymap-spec D-19 asks, and is still refused onto a deck that plays: `L` is the
    // one that replaces it. `x` and `c` are the transport row's own letters, and so are `z`
    // and `v`, a bar back and on (#445, D-18's beatjump); `h` is the headphones; `s` is sync. The focused deck of the spec's §2 is not this, and can sit on top of it.
    "bind common \"<leader> a l\" deck a load",
    "bind common \"<leader> a L\" deck a load force",
    "bind common \"<leader> a x\" deck a toggle",
    "bind common \"<leader> a c\" deck a cue",
    "bind common \"<leader> a h\" deck a pfl",
    "bind common \"<leader> a s\" deck a sync",
    "bind common \"<leader> a z\" deck a jump -4",
    "bind common \"<leader> a v\" deck a jump +4",
    // **A beat back or on** — #509: a track in on the beat but not on the 1, put there. Sync keeps
    // beats, not bars, so it holds the deck where the nudge left it.
    "bind common \"<leader> a [\" deck a jump -1",
    "bind common \"<leader> a ]\" deck a jump +1",
    // **A deck's kills, top to bottom as its strip has them** — #507: 1 the highs, 3 the lows.
    "bind common \"<leader> a 1\" deck a kill high",
    "bind common \"<leader> a 2\" deck a kill mid",
    "bind common \"<leader> a 3\" deck a kill low",
    // **The focus** — #516, `deck-navigation.md` N-4: the next deck or ghost the deck keys
    // move. Bare `Tab` is deck mode's (#517); everywhere else it is the next pane.
    "bind common \"<leader> tab\" focus",
    // **A link between the decks** (#677): `L`'s spelling under the leader, beside the deck
    // keys, for the knob under the cursor in view 4.
    "bind common \"<leader> l\" link",
    // **The ghost** — #514, `decks.md` §10, behind `g` with its own transport row: `g` again
    // brings it in or takes it away, and `x`, `c`, `z` and `v` are the deck's own letters —
    // play, cue, a bar back and on — for the ghost. Its cue is how a transition is practised
    // again: back to where it was lined up, paused.
    "bind common \"<leader> a g g\" deck a ghost",
    "bind common \"<leader> a g x\" deck a ghost toggle",
    "bind common \"<leader> a g c\" deck a ghost cue",
    "bind common \"<leader> a g z\" deck a ghost -4",
    "bind common \"<leader> a g v\" deck a ghost +4",
    "bind common \"<leader> b l\" deck b load",
    "bind common \"<leader> b L\" deck b load force",
    "bind common \"<leader> b x\" deck b toggle",
    "bind common \"<leader> b c\" deck b cue",
    "bind common \"<leader> b h\" deck b pfl",
    "bind common \"<leader> b s\" deck b sync",
    "bind common \"<leader> b z\" deck b jump -4",
    "bind common \"<leader> b v\" deck b jump +4",
    "bind common \"<leader> b [\" deck b jump -1",
    "bind common \"<leader> b ]\" deck b jump +1",
    "bind common \"<leader> b 1\" deck b kill high",
    "bind common \"<leader> b 2\" deck b kill mid",
    "bind common \"<leader> b 3\" deck b kill low",
    "bind common \"<leader> b g g\" deck b ghost",
    "bind common \"<leader> b g x\" deck b ghost toggle",
    "bind common \"<leader> b g c\" deck b ghost cue",
    "bind common \"<leader> b g z\" deck b ghost -4",
    "bind common \"<leader> b g v\" deck b ghost +4",
    // **View 4's fields take view 5's keys** — #424, one set for every field. `h` and `l`
    // cross the strips, which are panes side by side.
    "bind mixer = step +",
    "bind mixer - step -",
    "bind mixer + step ++",
    "bind mixer _ step --",
    "bind mixer x reset",
    "bind mixer \"d d\" nothing",
    // **A band out, or back where it was** — #507: vim's toggle, on the band under the cursor.
    "bind mixer ~ kill",
    // **A link between the decks** (#677): the knob under the cursor, on both strips.
    "bind mixer L link",
    "bind mixer K choose",
    "bind mixer enter type",
    "bind mixer i type",
    // **Hot cues are marks** (#467): `m` then a letter sets one on the deck under the
    // cursor, `'` then the letter goes there, as vim's marks do.
    "bind mixer m mark",
    "bind mixer ' recall",
    "bind mixer h pane-left",
    "bind mixer l pane-right",
];

/// Build the default table.
///
/// Panics if a default fails to parse — that is a bug in this file, and
/// failing at startup beats shipping a table with a hole in it. The test
/// below is what actually catches it.
/// **The names of the prefixes the defaults hang chords off** — #42. Every prefix that sits under
/// another key is named here, or `every_prefix_has_a_name` fails: unnamed, which-key says
/// `+18 more`, which tells you a group is there and nothing about what is in it.
pub const GROUPS: &[&str] = &[
    "group common \"<leader> a\" deck a",
    "group common \"<leader> a g\" deck a's ghost",
    "group common \"<leader> b\" deck b",
    "group common \"<leader> b g\" deck b's ghost",
    "group common \"<leader> f\" find",
];

/// Prefixes and their names: the context, the keys as written — `<leader>` unresolved, so a
/// leader set later needs nothing re-keyed — and the name.
pub type Groups = Vec<(Context, Seq, String)>;

/// [`GROUPS`], parsed as the `:` line would parse them.
pub fn default_groups() -> Groups {
    GROUPS
        .iter()
        .map(|line| match parse::command(line) {
            Ok(Command::Group { ctx, key, name }) => (ctx, key, name),
            Ok(other) => panic!("default group {line:?} is not a group: {other:?}"),
            Err(e) => panic!("default group {line:?} failed to parse: {e}"),
        })
        .collect()
}

/// **What a prefix is called** in `ctx` — #42: its own context's name first, then common's.
/// `seq` is as typed, the leader already the key it is.
pub fn group_name<'a>(
    groups: &'a Groups,
    ctx: Context,
    leader: Key,
    seq: &[Key],
) -> Option<&'a str> {
    let named = |want: Context| {
        groups
            .iter()
            .rev()
            .find(|(c, key, _)| *c == want && keys::resolve_leader(key, leader) == seq)
            .map(|(_, _, name)| name.as_str())
    };
    named(ctx).or_else(|| {
        ctx.inherits_common()
            .then(|| named(Context::Common))
            .flatten()
    })
}

pub fn defaults() -> Bindings {
    let mut bindings = Bindings::new();
    for line in DEFAULTS {
        match parse::command(line) {
            Ok(Command::Bind { ctx, key, cmds }) => {
                // **A duplicate is a lost binding, not a last-one-wins** — #227.
                // The other two arms already panic on a malformed default; this
                // one silently overwrote, so a second `bind common zz …` would
                // disable the first with nothing to show for it. It is keyed by
                // the *parsed* sequence, so two spellings of one chord collide
                // here even though they are different lines.
                if let Some(had) = bindings.insert((ctx, key.clone()), cmds) {
                    panic!(
                        "default {line:?} rebinds {} {}, which already ran {had:?}",
                        ctx.name(),
                        keys::format_seq(&key),
                    );
                }
            }
            Ok(other) => panic!("default {line:?} is not a bind: {other:?}"),
            Err(e) => panic!("default {line:?} failed to parse: {e}"),
        }
    }
    with_cmd_adjusts(&mut bindings);
    bindings
}

/// **Cmd with the movement keys is the key that changes a value** — #460, vimtracker's
/// `CMD_ADJUSTS`, kept as one rule rather than a line per mode: wherever `=` `-` `+` `_`
/// step a field, `Cmd-l` `Cmd-h` `Cmd-k` `Cmd-j` do the same — right and left a small step,
/// up and down a large one — so the hand that moves the cursor nudges without leaving the
/// home row. A mode that binds the Cmd key itself keeps its own.
pub const CMD_ADJUSTS: [(char, char); 4] = [('=', 'l'), ('-', 'h'), ('+', 'k'), ('_', 'j')];

fn with_cmd_adjusts(bindings: &mut Bindings) {
    let adds: Vec<_> = bindings
        .iter()
        .filter(|(_, cmds)| matches!(cmds.as_slice(), [Command::Step { .. }]))
        .filter_map(|((ctx, seq), cmds)| {
            let [key] = seq.as_slice() else {
                return None;
            };
            let KeyCode::Char(c) = key.code else {
                return None;
            };
            let (_, letter) = CMD_ADJUSTS.iter().find(|(plain, _)| *plain == c)?;
            let with_cmd = Key {
                code: KeyCode::Char(*letter),
                ctrl: false,
                alt: false,
                cmd: true,
            };
            Some(((*ctx, vec![with_cmd]), cmds.clone()))
        })
        .collect();
    for (at, cmds) in adds {
        bindings.entry(at).or_insert(cmds);
    }
}

/// Find what a key sequence runs, falling back to `Common`.
///
/// A slice, because a binding is a list (#266). Every default is one command
/// long; a TOML list is what makes it longer.
pub fn lookup<'a>(bindings: &'a Bindings, ctx: Context, keys: &[Key]) -> Option<&'a [Command]> {
    bindings
        .get(&(ctx, keys.to_vec()))
        .or_else(|| {
            ctx.inherits_common()
                .then(|| bindings.get(&(Context::Common, keys.to_vec())))
                .flatten()
        })
        .map(Vec::as_slice)
}

/// Resolve a partially typed sequence.
///
/// An exact match wins even when longer bindings share it as a prefix — `G`
/// must fire immediately rather than waiting to see whether a `G something`
/// binding was meant. Bind chords that extend an existing key only if you are
/// willing to lose the shorter one.
pub fn resolve<'a>(bindings: &'a Bindings, ctx: Context, keys: &[Key]) -> Resolved<'a> {
    if let Some(cmd) = lookup(bindings, ctx, keys) {
        return Resolved::Exact(cmd);
    }
    let is_prefix = bindings.keys().any(|(c, seq)| {
        (*c == ctx || (*c == Context::Common && ctx.inherits_common()))
            && seq.len() > keys.len()
            && seq.starts_with(keys)
    });
    if is_prefix {
        Resolved::Prefix
    } else {
        Resolved::None
    }
}

/// How the panel is ordered: by the key case-insensitively, then unshifted
/// before shifted, then the key itself to break the tie.
type Order = (String, bool, String);

/// What one key could be followed by, and what it would then mean.
#[derive(Debug, PartialEq)]
pub enum Next<'a> {
    /// Pressing it runs these, in order.
    Runs(&'a [Command]),
    /// It is itself a prefix, with this many bindings under it — and the whole of it, so a
    /// name given it (#42) can be found.
    More(usize, Seq),
}

/// The keys that can follow a partially typed sequence — which-key's panel.
///
/// Derived from the binding table rather than written down, so a `:bind` takes
/// effect in the panel the moment it takes effect in the keymap. Same reason
/// the pending-key indicator is derived.
///
/// Context shadowing is applied exactly as [`lookup`] applies it: a view's own
/// binding hides the common one, and the panel must not offer both.
pub fn continuations<'a>(
    bindings: &'a Bindings,
    ctx: Context,
    prefix: &[Key],
) -> Vec<(String, Next<'a>)> {
    let mut best: HashMap<&Seq, (Context, &[Command])> = HashMap::new();
    for ((c, seq), cmds) in bindings {
        let inherited = *c == Context::Common && ctx.inherits_common();
        if (*c != ctx && !inherited) || seq.len() <= prefix.len() {
            continue;
        }
        if !seq.starts_with(prefix) {
            continue;
        }
        match best.get(seq) {
            Some((held, _)) if *held != Context::Common => {}
            _ => {
                best.insert(seq, (*c, cmds.as_slice()));
            }
        }
    }

    // Case-insensitively, unshifted first on a tie, so `c` is followed by `C`.
    // They are a pair to anyone reading the panel; two separate alphabets —
    // every capital, then every minuscule — is how ASCII orders them and not
    // how a keymap is read.
    let mut groups: std::collections::BTreeMap<Order, Vec<(&Seq, &'a [Command])>> =
        std::collections::BTreeMap::new();
    for (seq, (_, cmds)) in best {
        let key = keys::format_seq(&seq[prefix.len()..prefix.len() + 1]);
        let shifted = key.chars().next().is_some_and(char::is_uppercase);
        groups
            .entry((key.to_lowercase(), shifted, key.clone()))
            .or_default()
            .push((seq, cmds));
    }

    groups
        .into_iter()
        .map(|((_, _, key), under)| (key, under))
        .map(|(key, under)| {
            // A key bound on its own wins outright — `resolve` fires it
            // without waiting — so anything extending it is unreachable and
            // showing it as a prefix would be a lie.
            let direct = under
                .iter()
                .find(|(seq, _)| seq.len() == prefix.len() + 1)
                .map(|(_, cmd)| *cmd);
            let next = match direct {
                Some(cmd) => Next::Runs(cmd),
                None => Next::More(under.len(), under[0].0[..prefix.len() + 1].to_vec()),
            };
            (key, next)
        })
        .collect()
}

/// Every binding, sorted for the Index guide.
///
/// Sorted by context then key *name*, because `KeyCode` has no meaningful
/// ordering of its own and a listing that reshuffled itself between frames
/// would be unusable.
/// **The key that runs exactly `cmds` in `ctx`**, the shortest if there are several —
/// #420. What a picker row shows beside a view, read from the table so a `:bind` moves
/// it and it cannot name a key that no longer does the thing.
pub fn key_for(bindings: &Bindings, ctx: Context, cmds: &[Command]) -> Option<String> {
    bindings
        .iter()
        .filter(|((c, _), run)| *c == ctx && run.as_slice() == cmds)
        .map(|((_, seq), _)| seq)
        .min_by_key(|seq| (seq.len(), keys::format_seq(seq)))
        .map(|seq| keys::format_seq(seq))
}

pub fn sorted(bindings: &Bindings) -> Vec<(Context, String, &[Command])> {
    let mut rows: Vec<(Context, String, &[Command])> = bindings
        .iter()
        .map(|((ctx, seq), cmds)| (*ctx, keys::format_seq(seq), cmds.as_slice()))
        .collect();
    rows.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    rows
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cmd::keys;
    use ratatui::crossterm::event::KeyCode;

    /// The defaults are text, so they are only correct if the parser agrees.
    /// **Every default reaches the table** — #227.
    ///
    /// `defaults()` builds a map and a map loses a collision, so a second
    /// `bind common zz …` would have disabled the first with nothing to show.
    /// Comparing the two lengths is the whole check: if any two lines collide
    /// the map is shorter than the list, and it catches it whether or not the
    /// panic beside it fires.
    ///
    /// **The length assertion is the instrument**, in the shape §13 asks for. A
    /// `DEFAULTS` that failed to parse into anything would satisfy
    /// `len() == len()` at zero, and an empty keymap is exactly the failure this
    /// is meant to notice.
    #[test]
    fn no_default_binding_is_shadowed_by_another() {
        assert!(
            DEFAULTS.len() > 100,
            "only {} defaults — the list did not load",
            DEFAULTS.len()
        );
        let built = defaults();
        assert_eq!(
            built.len(),
            DEFAULTS.len() + cmd_adjusted(),
            "{} defaults and {} Cmd keys became {} bindings, so some share a key",
            DEFAULTS.len(),
            cmd_adjusted(),
            built.len()
        );
    }

    /// **How many Cmd keys the rule should add**, counted from the text of the defaults —
    /// the lines that bind one of `=` `-` `+` `_` to a `step` — rather than by the code
    /// that adds them (#460).
    fn cmd_adjusted() -> usize {
        DEFAULTS
            .iter()
            .filter(|line| {
                let words: Vec<&str> = line.split_whitespace().collect();
                matches!(
                    words.as_slice(),
                    ["bind", _, "=" | "-" | "+" | "_", "step", ..]
                )
            })
            .count()
    }

    /// **Cmd-hjkl is the field's `=` `-` `+` `_`** — #460: in the mixer and the settings,
    /// `D-l` runs what `=` runs, and so on round; and the rule found something to add.
    #[test]
    fn cmd_with_the_movement_keys_adjusts_as_the_signs_do() {
        assert!(cmd_adjusted() >= 8, "only {} step defaults", cmd_adjusted());
        let built = defaults();
        for ctx in [Context::Mixer, Context::Settings] {
            for (sign, letter) in [("=", "D-l"), ("-", "D-h"), ("+", "D-k"), ("_", "D-j")] {
                let plain = lookup(&built, ctx, &keys::parse_seq(sign).unwrap());
                let cmd = lookup(&built, ctx, &keys::parse_seq(letter).unwrap());
                assert!(plain.is_some(), "{sign} is not bound in {ctx:?}");
                assert_eq!(cmd, plain, "{letter} in {ctx:?} is not {sign}");
            }
        }
    }

    #[test]
    fn every_default_parses() {
        for line in DEFAULTS {
            let parsed =
                parse::command(line).unwrap_or_else(|e| panic!("default {line:?} failed: {e}"));
            assert!(
                matches!(parsed, Command::Bind { .. }),
                "{line:?} is not a bind"
            );
        }
        assert_eq!(
            defaults().len(),
            DEFAULTS.len() + cmd_adjusted(),
            "a default was overwritten"
        );
    }

    #[test]
    fn lookup_falls_back_to_common() {
        let mut bindings = defaults();
        let key = vec![keys::Key::new(KeyCode::Char('j'))];

        // Nothing library-specific: the common binding answers.
        assert_eq!(
            lookup(&bindings, Context::Library, &key),
            Some(&[Command::Down][..])
        );

        // A context-specific binding wins over it.
        bindings.insert((Context::Library, key.clone()), vec![Command::Next]);
        assert_eq!(
            lookup(&bindings, Context::Library, &key),
            Some(&[Command::Next][..])
        );
        // ...and only in that context.
        assert_eq!(
            lookup(&bindings, Context::Queue, &key),
            Some(&[Command::Down][..])
        );
    }

    #[test]
    fn unbound_keys_return_nothing() {
        let bindings = defaults();
        assert!(lookup(&bindings, Context::Common, &[keys::Key::new(KeyCode::F(9))]).is_none());
    }

    /// §9's M6 criterion: a rebinding must survive the rc file.
    #[test]
    fn a_rebinding_round_trips_through_rc_text() {
        let mut bindings = defaults();

        // Rebind, as a user would.
        let Command::Bind { ctx, key, cmds } = parse::command("bind library J seek +30").unwrap()
        else {
            panic!("not a bind")
        };
        bindings.insert((ctx, key), cmds);

        // Write the whole table out the way view 7 and a saved rc would.
        let text: Vec<String> = sorted(&bindings)
            .iter()
            .map(|(ctx, key, cmd)| {
                let quoted = if key.contains(' ') {
                    format!("\"{key}\"")
                } else {
                    key.clone()
                };
                format!("bind {} {} {}", ctx.name(), quoted, parse::one_line(cmd))
            })
            .collect();

        // Read it back.
        let mut reloaded = Bindings::new();
        for line in &text {
            let Command::Bind { ctx, key, cmds } = parse::command(line).unwrap() else {
                panic!("{line:?} is not a bind")
            };
            reloaded.insert((ctx, key), cmds);
        }

        assert_eq!(reloaded.len(), bindings.len());
        for (k, v) in &bindings {
            assert_eq!(
                reloaded.get(k),
                Some(v),
                "{k:?} changed across the round trip"
            );
        }
    }

    #[test]
    fn sorted_is_stable() {
        let bindings = defaults();
        let a: Vec<String> = sorted(&bindings).iter().map(|r| r.1.clone()).collect();
        let b: Vec<String> = sorted(&bindings).iter().map(|r| r.1.clone()).collect();
        assert_eq!(a, b, "view 7 would reshuffle between frames");
    }

    fn seq(text: &str) -> Seq {
        keys::parse_seq(text).unwrap_or_else(|e| panic!("{text:?}: {e}"))
    }

    fn offered(rows: &[(String, Next<'_>)], key: &str) -> bool {
        rows.iter().any(|(k, _)| k == key)
    }

    /// The panel is a list of what pressing one more key would do, so it must
    /// not list keys that belong to some other prefix entirely.
    #[test]
    fn only_what_extends_the_prefix_is_offered() {
        let b = defaults();
        let rows = continuations(&b, Context::Common, &seq("z"));

        assert!(offered(&rows, "o"), "`zo` extends `z`");
        assert!(
            !offered(&rows, "d"),
            "`dd` does not extend `z`, and offering it would be offering a key \
             that does nothing: {rows:?}"
        );
        assert!(!offered(&rows, "y"), "nor does `yy`: {rows:?}");
        assert!(!offered(&rows, "g"), "nor does `gg`: {rows:?}");
    }

    /// A binding that belongs to another view is not reachable from this one,
    /// so the panel must not advertise it.
    #[test]
    fn another_views_bindings_are_not_offered() {
        let mut b = defaults();
        b.insert((Context::Queue, seq("z 9")), vec![Command::Quit]);

        let here = continuations(&b, Context::Library, &seq("z"));
        assert!(!offered(&here, "9"), "the queue's binding leaked: {here:?}");

        let there = continuations(&b, Context::Queue, &seq("z"));
        assert!(offered(&there, "9"), "and it should be there: {there:?}");
    }

    /// A key that only ever appears deeper is a prefix, not a command — the
    /// panel says `+n more` rather than naming something one press away.
    #[test]
    fn a_key_that_only_goes_deeper_is_shown_as_a_prefix() {
        let mut b = defaults();
        b.insert((Context::Common, seq("z q w")), vec![Command::Quit]);
        b.insert((Context::Common, seq("z q e")), vec![Command::Top]);

        let rows = continuations(&b, Context::Common, &seq("z"));
        let q = rows
            .iter()
            .find(|(k, _)| k == "q")
            .expect("`q` is reachable");
        assert_eq!(
            q.1,
            Next::More(2, seq("z q")),
            "`z q` runs nothing on its own — two bindings live under it"
        );
    }

    /// **Every prefix under another key has a name** — #42. which-key shows such a prefix as a
    /// row, and unnamed it says `+18 more`. The instrument is that the defaults really do hang
    /// chords off a prefix under another key, found from the table, not from `GROUPS`.
    #[test]
    fn every_prefix_has_a_name() {
        let groups = default_groups();
        let leader = Key::new(KeyCode::Char(' '));
        let mut prefixes: std::collections::HashSet<(Context, Seq)> = Default::default();
        for (ctx, key) in defaults().keys() {
            for depth in 2..key.len() {
                prefixes.insert((*ctx, keys::resolve_leader(&key[..depth], leader)));
            }
        }
        assert!(
            prefixes.len() >= 3,
            "the instrument: only {} prefix(es) under another key",
            prefixes.len()
        );
        let unnamed: Vec<String> = prefixes
            .iter()
            .filter(|(ctx, seq)| group_name(&groups, *ctx, leader, seq).is_none())
            .map(|(ctx, seq)| format!("{} {}", ctx.name(), keys::format_seq(seq)))
            .collect();
        assert!(unnamed.is_empty(), "prefixes with no name: {unnamed:?}");
    }

    /// **And every name is a prefix's** — a group left behind when its chords went would name
    /// nothing, and say so nowhere.
    #[test]
    fn every_group_names_a_prefix() {
        let bindings = defaults();
        let groups = default_groups();
        assert!(groups.len() >= 3, "the instrument: {} groups", groups.len());
        for (ctx, key, name) in &groups {
            assert!(
                bindings
                    .keys()
                    .any(|(c, seq)| c == ctx && seq.len() > key.len() && seq.starts_with(key)),
                "{name:?} names {}, which no binding goes through",
                keys::format_seq(key)
            );
        }
    }

    /// Context shadowing, as `lookup` applies it. Several keys at once because
    /// the wrong implementation — keeping whichever the hash map yielded first
    /// — is right about half the time on any single key.
    #[test]
    fn a_views_own_binding_hides_the_common_one() {
        let mut b = defaults();
        for (key, cmd) in [
            ("z o", Command::Quit),
            ("z c", Command::Quit),
            ("z a", Command::Quit),
            ("z r", Command::Quit),
            ("z m", Command::Quit),
        ] {
            b.insert((Context::Queue, seq(key)), vec![cmd]);
        }

        let rows = continuations(&b, Context::Queue, &seq("z"));
        for key in ["o", "c", "a", "r", "m"] {
            let found = rows.iter().find(|(k, _)| k == key).expect("still offered");
            assert_eq!(
                found.1,
                Next::Runs(&[Command::Quit][..]),
                "{key:?} should be the queue's, not the common one"
            );
            assert_eq!(
                rows.iter().filter(|(k, _)| k == key).count(),
                1,
                "{key:?} must be offered once, not once per context"
            );
        }
    }

    /// `c` then `C`, not every capital and then every minuscule.
    #[test]
    fn a_key_is_followed_by_its_shifted_twin() {
        let b = defaults();
        let rows = continuations(&b, Context::Common, &seq("z"));
        let at = |k: &str| {
            rows.iter()
                .position(|(key, _)| key == k)
                .unwrap_or_else(|| panic!("{k:?} is not offered: {rows:?}"))
        };
        assert_eq!(
            at("c") + 1,
            at("C"),
            "`zc` and `zC` should be adjacent: {rows:?}"
        );
        assert_eq!(at("r") + 1, at("R"));
        assert!(at("c") < at("m"), "and the alphabet still runs a to z");
    }
}
