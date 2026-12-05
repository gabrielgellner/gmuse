#!/bin/sh
# Drive gmuse in a kitty window of its own through kitty's remote control, to check a change in
# the real program: what it draws, kitty's images included, and how keys reach it. Copied from
# vimtracker's `scripts/live.sh`, which does the same for that program.
#
#   scripts/live.sh start           a library of its own, a silent engine, and the TUI on it
#   scripts/live.sh keys space 4 ...  press keys, by kitty's names
#   scripts/live.sh text 'deck a'   type text as it is, with \r for Enter
#   scripts/live.sh ctl <line>      send the check's engine a line, as `gmuse ctl` does
#   scripts/live.sh screen          print what's on screen
#   scripts/live.sh shot out.png    save a picture of its window, kitty's images and all
#   scripts/live.sh stop            close it and stop its engine
#
# **Nothing of yours is touched.** Every XDG folder, the data directory and the engine's socket
# point into one fresh folder (GMUSE_LIVE_DIR, or a new one in the system's temporary folder),
# so it has its own library — two generated tracks, imported unidentified, with beat grids and
# tempos written for them (Swell at 120, Pulse at 124, the 1 of each bar accented) — and its own engine,
# started with `--null-audio`, so it makes no sound and claims no media keys. Your running
# engine and your library never hear of it.
#
# The window opens where it can be seen, as `shot` needs: the system only pictures a window on
# screen, and `shot` takes that window alone, never the rest of the screen. It uses the release
# build, so run `cargo build --release` first. Needs ffmpeg for the tracks.
set -eu

kitty=${KITTY:-/Applications/kitty.app/Contents/MacOS/kitty}
kitten=$(dirname "$kitty")/kitten
socket=${GMUSE_LIVE_SOCKET:-/tmp/gmuse-live.sock}
root=$(cd "$(dirname "$0")/.." && pwd)
gmuse=$root/target/release/gmuse
state=/tmp/gmuse-live.dir
remote() { "$kitten" @ --to "unix:$socket" "$@"; }

# The check's own folders, from the one `start` made.
environment() {
    folder=$(cat "$state")
    export XDG_CONFIG_HOME="$folder/config" XDG_STATE_HOME="$folder/state" \
        XDG_DATA_HOME="$folder/data" XDG_CACHE_HOME="$folder/cache" \
        XDG_RUNTIME_DIR="$folder/run" GMUSE_DATA_DIR="$folder/data/gmuse" \
        GMUSE_ROOTS="$folder/music" GMUSE_SOCKET="$folder/run/engine.sock" GMUSE_MEDIA_KEYS=0
}

# A track whose loudness swells and falls, so a waveform has a shape to see; a beat under it at
# $6 beats a minute from the very first frame, **every fourth beat louder** — the 1 of a bar — so
# bars can be seen and heard. Its grid is known by construction, and written for it below.
track() {
    p=$(echo "scale=10; 60 / $6" | bc)
    ffmpeg -loglevel error -y -f lavfi -t "$3" \
        -i "aevalsrc=0.7*(0.15+0.85*abs(sin(PI*t/$4)))*(sin(2*PI*55*t)*exp(-8*mod(t\,$p))*(0.55+0.45*eq(mod(floor(t/$p)\,4)\,0))+0.3*sin(2*PI*440*t)):s=44100" \
        -ac 2 -metadata artist="Live Check" -metadata album="Fixtures" -metadata title="$2" \
        -metadata track="$5" "$1"
}

# **Each track's beat grid and tempo, as a person would assert them** — the tempos `track` made
# them at, the first beat on the first frame, a bar's 1 on it. Through `shelf apply`, as an
# analyser's grid arrives, so the check exercises sync, synced starts, phrases and the bar
# countdown on real grids. Written to the check's folder, never the repository.
grids() {
    "$gmuse" -L "$folder/music" shelf query 2>/dev/null | /usr/bin/python3 -c '
import json, sys
tempo = {"Swell": 120.0, "Pulse": 124.0}
for line in sys.stdin:
    row = json.loads(line)
    bpm = tempo.get(row.get("title"))
    if bpm is None:
        continue
    print(json.dumps({"fact": "grid", "encoding": row["encoding"], "bpm": bpm,
                      "first_beat_s": 0.0, "bar_phase": 0, "analyser": 1}))
    print(json.dumps({"fact": "tempo", "recording": row["recording"], "bpm": bpm,
                      "basis": "manual"}))
' >"$folder/grids.jsonl"
    "$gmuse" -L "$folder/music" shelf apply --write "$folder/grids.jsonl" >"$folder/grids.log" 2>&1
}

case ${1:-} in
start)
    shift
    [ -S "$socket" ] && remote close-window --match title:gmuse 2>/dev/null || true
    rm -f "$socket"
    folder=${GMUSE_LIVE_DIR:-$(mktemp -d)}
    echo "$folder" >"$state"
    mkdir -p "$folder/config" "$folder/state" "$folder/data/gmuse" "$folder/cache" "$folder/run" \
        "$folder/music/Live Check/Fixtures"
    chmod 700 "$folder/run"
    environment
    cd "$folder"
    track "$folder/music/Live Check/Fixtures/01 Swell.flac" Swell 240 60 1 120
    track "$folder/music/Live Check/Fixtures/02 Pulse.flac" Pulse 180 20 2 124
    # The root named, always: with none, import places into the folder it is run from.
    "$gmuse" -L "$folder/music" shelf import --unidentified --write "$folder/music" \
        >"$folder/import.log" 2>&1
    # Before the engine, which is the appender once it runs.
    grids
    "$gmuse" -L "$folder/music" engine --null-audio --foreground >"$folder/engine.log" 2>&1 &
    echo $! >"$folder/engine.pid"
    # **Your terminal's look, and nothing else of its config**: the palette and the font, so
    # a picture shows the colours you see. The default theme is written through the ANSI
    # sixteen, so it is the terminal's palette that makes it Frappé. GMUSE_LIVE_KITTY names
    # other files, space-separated; empty for kitty's own defaults.
    looks=""
    for conf in ${GMUSE_LIVE_KITTY-$HOME/.config/kitty/catppuccin-frappe.conf $HOME/.config/kitty/font.conf}; do
        [ -f "$conf" ] && looks="$looks --config $conf"
    done
    # shellcheck disable=SC2086 # one word a file, by design
    "$kitty" ${looks:---config NONE} -o allow_remote_control=socket-only --listen-on "unix:$socket" \
        -o macos_option_as_alt=yes -o macos_quit_when_last_window_closed=yes \
        -o initial_window_width=163c -o initial_window_height=42c -o remember_window_size=no \
        --directory "$folder" "$gmuse" -L "$folder/music" "$@" >/dev/null 2>&1 &
    tries=0
    until [ -S "$socket" ] && remote ls >/dev/null 2>&1; do
        tries=$((tries + 1))
        [ $tries -gt 50 ] && echo "kitty didn't start" >&2 && exit 1
        sleep 0.1
    done
    sleep 2
    echo "started in $folder"
    ;;
keys)
    shift
    for key in "$@"; do
        remote send-key "$key"
        sleep 0.15
    done
    ;;
text)
    shift
    remote send-text "$*"
    sleep 0.3
    ;;
ctl)
    shift
    environment
    "$gmuse" ctl "$@"
    ;;
screen)
    remote get-text
    ;;
shot)
    [ -n "${2:-}" ] || { echo "say where to save it: scripts/live.sh shot out.png" >&2; exit 1; }
    id=$(remote ls | /usr/bin/python3 -c 'import json, sys; print(json.load(sys.stdin)[0]["platform_window_id"])')
    screencapture -x -o -l "$id" "$2"
    echo "saved $2"
    ;;
stop)
    remote close-window 2>/dev/null || true
    rm -f "$socket"
    if [ -f "$state" ]; then
        folder=$(cat "$state")
        [ -f "$folder/engine.pid" ] && kill "$(cat "$folder/engine.pid")" 2>/dev/null || true
    fi
    ;;
*)
    sed -n '2,22p' "$0" | sed 's/^# \{0,1\}//'
    exit 1
    ;;
esac
