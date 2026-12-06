# Where the interface is going: vimtracker's parts, gmuse's rules

**Status: proposal, not built.** Eight steps, #419–#426, in the order §5 gives. The direction was asked for by the
author on 2026-12-01: _"lots of nice pickers for enumerated options, parameters, the use of `<leader>{num}` for the main
views… I feel our ui design is not quite there."_ The reference is vimtracker (`../vimtracker`, `crates/vt-tui`), whose
interface the author also wrote, whose kitty requirement and DSP gmuse already took (Decision Log, 2026-11-30), and
whose look the author named as the reference for gmuse's.

This document says which of vimtracker's parts gmuse takes, what each must give up to obey the rules gmuse already has,
and the order they land in. It does not reopen anything: every rule in §3 stays.

## 1. What vimtracker has that gmuse does not

Read from `vt-tui` on 2026-12-01. The difference is not taste. vimtracker is built from **a few shared parts that every
page uses**, and gmuse has none of them, so each surface in gmuse is drawn and keyed by hand.

| part                | vimtracker                                                                                                                                                                                                  | gmuse                                                                                                                                                                                |
| ------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| **a binding**       | one static table, `(mode, keys, cmd, description)`; which-key, the help page and every picker's key column are generated from it, and the whole table is pinned row by row in a test                        | `(context, keys) → command string`; the command string is the only description there is                                                                                              |
| **choosing a view** | `Space 1`…`Space 0` jump; `Space Space` is a picker of views, most recent first, each row's key read back from the table                                                                                    | digits are counts, so `Ngt`, `gt`, `:view N` or `<leader>fv`; #278 deferred                                                                                                          |
| **a picker**        | one struct for every list: `Item { label, meaning, category, pick }`, the current value marked `•`, nucleo with matched characters drawn, `j`/`k` in the list and typing to search, digits choose by number | one struct, but its candidates are built in one 160-line match in `ui/mod.rs`, and no picker exists for a setting or any other enumerated value — only `:set k=<Tab>`                |
| **a parameter**     | described once (`Descriptor` → `ParamView`): kind, bounds, nudge and jump, pace, units, choices, how a typed value reads; pure `stepped`/`typed`/`reset`/`choices` functions; the same keys on every page   | `SettingKey`/`SettingValue` are typed, but edited only by `:set`/`:toggle`; speed, EQ, pfl, routing, record and the decks are write-only — `PlayerHandle` has setters and no getters |
| **a page**          | a `Page` trait (`KEYS`, `key`, `draw`, `hint`, `panels`), static dispatch, and an `Outcome` enum for what a page asks the app to do                                                                         | `ui/mod.rs`, 22,600 lines, with every key going through one 800-line `execute` match                                                                                                 |
| **the look**        | one rounded window style; dim and faint for the less important; a two-row status line led by a coloured mode badge; a meter column; kitty images as text cells                                              | `Borders::ALL` on every pane; one status row; transport mode is a floating double-bordered box; no kitty graphics, though `music-player-tui.md` §1 now requires the protocol         |
| **tests**           | `App` has no terminal, keys are strings, and a widget is pinned as text rows plus a row of style letters                                                                                                    | the same key-string driving (`press`), and assertions on rendered strings; no style pins                                                                                             |

## 2. What gmuse takes

**Everything in §1's vimtracker column, except the palette** (§6 decision 3) and **the `Page` trait as a migration**:
new views are written as pages from the start, and the existing ones move out of `ui/mod.rs` one at a time when someone
is in there anyway. A big-bang split of 22,600 lines buys nothing a reader can see and breaks every open branch.

Two of vimtracker's parts are reshaped rather than copied, because gmuse has a rule vimtracker does not:

- **A pick is a `cmd::Command`.** vimtracker's `Pick` is its own enum of thirty-odd actions. gmuse has one command
  language (§3), so a picker row carries the command it would run, and choosing it is the same as typing it. Its
  `Pick::Line` variant is the one gmuse keeps, as the only one.
- **A parameter edit is a `cmd::Command` too.** `=` on the routing field is `set routing=split`, `+` on deck a's speed
  is `deck a speed +1`. So a binding, the `:` line, the socket and a field all reach the engine the same way, and the
  parameter description adds keys to the language rather than a second path around it.

## 3. The rules this has to keep

None of these are reopened here. Each is a constraint a step below is checked against.

- **One command language** (brief §6). Keys, `:bind`, config and the `:` line all parse into `cmd::Command`; all
  mutation goes through `execute`. §2 is how pickers and parameters keep it.
- **The UI never names a colour.** New looks are new `Role`s; `Color::` literals live only in `theme.rs`.
- **"A way to interact with music, not a thing to look at"** (brief §1). A picture is allowed only as an instrument that
  makes the next action cheaper. Album art stays out; a meter, a waveform and an EQ curve are instruments.
- **A permanent now-playing panel has been refused twice.** The mixer view (step 6) is a view you go to, not a panel
  that is always on screen.
- **The keymap is data** (transport-keymap-spec D-1, D-2), **bare letters are mode-gated** (D-15), and **the active mode
  is shown persistently** (D-16). Step 7's mode badge is how D-16 is met.
- **Digits are counts** (`view-model.md` §4). Step 2 does not change that; it is why the leader carries the digit.

## 4. `<leader>` and a digit answers #278

#278 asks for an argument that counts are worth less than one keystroke on a view switch, and nobody has made it. **The
leader makes the argument unnecessary**: `<leader>3` costs two keystrokes rather than one, keeps every count (`3j`,
`10k`, `5]]`), and gives what #278 says is the real ergonomic case for digits — stable positions learned by the fingers
rather than by counting tabs. vimtracker has used `Space 1`…`Space 0` this way from the start.

`<leader>` followed by a digit is unbound today, so nothing moves. `<leader><leader>` (unbound) becomes the view picker,
and `<leader>fv` stays as its other spelling. `Ngt` stays: it is the count form, and a count is still a count.

**Normal mode only.** In transport mode `space` is play/pause and there is no leader, which is the mode gate of D-15
doing its job; `escape` and then `<leader>3` is the way out to a view, as `escape` then `gt` is today.

## 5. The order

One pull request per issue. Step 1 is first because everything that draws a knob needs to read it.

1. **#419 — the engine can be read back.** Speed, EQ, filter, pfl, routing, cue mix, recording and both decks' state
   readable through `PlayerHandle`, a method on the socket, and an event when they change. Nothing visible; it is what
   steps 4–6 draw.
2. **#420 — `<leader>1`–`9` and the view picker.** §4. Every default binding gains a description, which-key moves to the
   bottom right and shows it, and the view picker reads each row's key from the table.
3. **#421 — one picker.** `Item { label, meaning, category, current }`, a `Command` as the pick, matched characters
   drawn, list focus versus search focus, digits choose. Each kind of picker is built beside its owner, not in one
   match.
4. **#422 — a parameter is described once.** A description over every `SettingKey` and every mixer and deck knob, with
   pure step, type, reset and choices functions, and an edit that is a `Command`. `:set routing` with no value opens the
   picker on it.
5. **#423 — a settings view.** Every setting as a field, edited with the shared keys. The first view written as a page
   of its own.
6. **#424 — a mixer view.** The player, deck a and deck b as strips — what is loaded, where, play state, speed and the
   BPM it gives, fader bar, EQ, pfl — with routing and recording beneath. Where `decks.md` step 6 (sync) is seen.
7. **#425 — a visual pass.** Rounded borders, dim and faint roles, a two-row status line led by a mode badge, and style
   pins. Can land at any point; it is last only because it touches everything the others draw.
8. **#426 — kitty instruments.** Meters and a waveform as Unicode-placeholder images, so they are text cells a popup can
   draw over.

Steps 2 and 3 do not depend on step 1 and could run beside it.

## 5a. The `:` line floats in the middle (#650)

Decided with the author, 2026-12-06, from their nvim: noice's command-line popup, blink's menu shown as `:` is typed.
`:` opens a bordered line titled `command`, a picker's width, its middle on the view's — the pickers already float
there, so the two read as one family — with the matches for what is typed directly under it, shown without a `Tab`.
Shown that way the menu takes no key: `Tab` still completes, `Esc` closes the line in one press, `Enter` runs what is
typed; `C-n`, `C-p` and the arrows step into it, and from then it is a menu as `Tab` opens one. The bottom row keeps
what was said. **`/` and `?` stay on the bottom row**, for the reason the author's nvim gives: a search is watched as it
moves through the list, and a popup over the list hides what it is aiming at. It is drawn last, over everything, and
while it is open the deck editor's smooth scroll steps aside, as for a picker (#529).

## 6. Open decisions

Each has a recommendation; none blocks steps 1–3.

1. **The editing keys inside the new views.** vimtracker's are `=` `-` `+` `_` (step), `x` (reset), `K` (pick) and `i`
   (type). In gmuse `i` enters transport mode and `K` opens Info, everywhere. Recommended: in the settings and mixer
   contexts `K` picks and `Enter` types, and `i` keeps its meaning in every context. `=` `+` `-` are bound only in
   transport mode, so they are free in these.
2. **Which numbers.** Today 1 library, 2 sorted, 3 playlist, 6 groups, 7 guide, 8 info; 4 and 5 were retired.
   Recommended: 4 the mixer, 5 settings.
3. **The palette.** vimtracker's is Catppuccin Frappé in exact RGB; gmuse's defaults are named ANSI colours, which
   follow the terminal's own theme. Recommended: keep ANSI as the default and ship Frappé as a theme in `config.toml`,
   since either is only a set of `Role` defaults.
