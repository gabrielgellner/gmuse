# Running gmuse

**The music lives in the engine, and the view is a window onto it.** `gmuse` opens the view; the first time, it starts
an engine beside itself — a second process that holds the sound device, the decks and the queue — and attaches to it.
Quitting the view with `:q` leaves the engine playing. Opening `gmuse` again attaches to the same engine, wherever the
music has got to, and two views can be open on one engine at once.

    gmuse                      open the view, starting an engine if none answers
    :q                         close the view; the music carries on
    :qa                        close the view and stop the engine — refused while another view or a
                               script is attached, and :qa! stops it anyway
    gmuse ctl engine.shutdown  stop the engine from a shell, and the music with it
    gmuse --no-attach          play in this process instead, ending when it does

`--no-attach` (or `GMUSE_ATTACH=0`) is the old way round — one process, one device, playback that stops when you quit.
It is there for measuring the audio path, where a second process between a key and the sound is in the way.

## It comes back where it was

An engine that stops remembers the track it had loaded and where in it, and a new one loads that track there, paused —
so the play key has something to play the moment the engine is up, with no view open at all. The queue does not come
back; the track does.

    gmuse engine --resume=false   start with nothing loaded, and leave the saved place alone
    gmuse --no-resume             the same, from the view

## The keyboard's media keys

On macOS the engine answers the keyboard's play, next and previous keys, and tells the system what is playing — what
shows in the menu bar's Now Playing. It does this through a small second process it starts beside itself
(`gmuse media-keys`), so nothing of it is in the audio path. `gmuse engine --media-keys=false`, or `GMUSE_MEDIA_KEYS=0`,
leaves the keys to whatever else wants them.

## A controller

A Midi Fighter Twister plugged in is found by the engine and set up for DJ mode with no configuration, and found again
when it comes back — `two-decks.md` says what its knobs do, and `:midi` says it in the player. `GMUSE_MIDI=0` leaves it
alone.

## Asking the engine from a shell

`gmuse ctl` sends one command to the running engine and prints the reply. The command is in the `:` line's own language,
so anything you can type after `:` works from a shell:

    gmuse ctl seek +10
    gmuse ctl vol -10
    gmuse ctl next

**Flags go before the command**: `gmuse ctl --json pause`. Everything after the command is part of it, so `seek -5`
arrives intact.

A status bar asks what is playing, in the format language of `format-strings.md`:

    gmuse ctl --json playback.get '{"format":"{artist} — {title}"}' | jq -r .rendered

The reply carries the whole state — `state` says `playing` or `paused` — and `rendered` is the line you asked for.

`gmuse events` prints what the engine says as it happens, one JSON line an event, for a script that wants to follow
along rather than ask: `gmuse events --topics playback`.

## When something feels slow

    gmuse --log

writes a session log to `~/.local/state/gmuse/session.log` (or a path given after `--log`). Beside what plays and when,
it records **every frame that took longer than 8 ms to draw**, with what the frame was doing — how many rows, how many
windows, whether the info panel was built. A lag that is felt is then a line in the log rather than a guess, on your
library and your terminal: `grep slow` it.

## Where things go

    --recordings <dir>    where :record writes — ~/Music/gmuse by default (GMUSE_RECORDINGS)
    --config <file>       the config — ~/.config/gmuse/config.toml by default (GMUSE_CONFIG)
    -L, --library <dir>   a library root; remembered, so later runs need none
    -d, --device <name>   the output device, matched by part of its id (GMUSE_DEVICE)

`gmuse --help` lists every option, and every subcommand's `--help` says what it does in full; it is the authority when
this page and the program disagree.
