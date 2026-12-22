#!/bin/sh
# Reproducible CPU and process-spawn bench for tmux-harnessd.
#
# Starts an isolated tmux server (own socket, empty config, cleared
# environment) with stub agents, the daemon against it and a fake follower
# (a WebSocket client of /v1/sessions/PANE/ws, like the chat view), then counts
# over DURATION seconds per phase:
#
#   idle        IDLE_AGENTS idle agent panes, nobody following
#   follow-idle the same, one client following an idle pane
#   active      BUSY_AGENTS more panes that redraw every second (a spinner),
#               nobody following
#   active-followed
#               the same, one client following one of the busy panes (the
#               case where the chat view's poller and the registry both
#               want the screen of the same pane)
#
# For each phase it prints the `tmux` processes the daemon started (counted by
# a shim in front of tmux), how many `capture-pane`, `list-panes`,
# `display-message` and `set-option` commands they ran, and the CPU ticks (1/100 s, all threads) of the daemon and of the
# tmux server. Nothing touches your own tmux server or daemon.
#
# Requires tmux, python3 and standard shell tools.
# Usage: BIN=/path/to/tmux-harnessd scripts/bench-idle.sh
#   DURATION=60 IDLE_AGENTS=7 BUSY_AGENTS=3 WARMUP=10 (seconds / counts)
set -eu

BIN=${BIN:-tmux-harnessd}
DURATION=${DURATION:-60}
IDLE_AGENTS=${IDLE_AGENTS:-7}
BUSY_AGENTS=${BUSY_AGENTS:-3}
WARMUP=${WARMUP:-10}

REAL_TMUX=$(command -v tmux)
SCRIPT_DIR=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
command -v python3 >/dev/null
BIN=$(command -v "$BIN")
DIR=$(mktemp -d "${TMPDIR:-/tmp}/th-bench.XXXXXX")
SOCK=$DIR/tmux.sock
HSOCK=$DIR/harness.sock
LOG=$DIR/spawns.log
mkdir -p "$DIR/bin" "$DIR/shim"
: > "$LOG"

cleanup() {
    [ -n "${FOLLOWER:-}" ] && kill "$FOLLOWER" 2>/dev/null || true
    [ -n "${DAEMON:-}" ] && kill "$DAEMON" 2>/dev/null || true
    "$REAL_TMUX" -S "$SOCK" kill-server 2>/dev/null || true
    rm -rf "$DIR"
}
trap cleanup EXIT INT TERM

# The shell keeps a script's name as its process name, so the daemon finds
# these as `claude` agents.
cat > "$DIR/bin/claude" <<'STUB'
#!/bin/sh
# claude MODE: idle draws once and waits; busy redraws a spinner every second
draw() {
  printf '\033[2J\033[H⏺ Done.\n\n'
  [ "$1" = busy ] && printf '✶ Forging… (%ss · esc to interrupt)\n' "$2"
  printf '────────────────────────────────\n❯ \n────────────────────────────────\n  ? for shortcuts\n'
}
if [ "$1" = busy ]; then
  n=0
  while :; do n=$((n + 1)); draw busy "$n"; sleep 1; done
else
  draw idle 0
  sleep 100000
fi
STUB
chmod +x "$DIR/bin/claude"

# Counts every tmux the daemon starts.
cat > "$DIR/shim/tmux" <<SHIM
#!/bin/sh
printf '%s\n' "\$*" >> "$LOG"
exec "$REAL_TMUX" "\$@"
SHIM
chmod +x "$DIR/shim/tmux"

tm() { env -i PATH="$DIR/bin:$PATH" HOME="$DIR" SHELL=/bin/sh TERM=xterm "$REAL_TMUX" -S "$SOCK" -f /dev/null "$@"; }

tm new-session -d -x 120 -y 30 -s bench 'sleep 100000'
idle_first=
for i in $(seq "$IDLE_AGENTS"); do
    p=$(tm new-window -d -t bench -P -F '#{pane_id}' claude idle)
    idle_first=${idle_first:-$p}
done

env -i PATH="$DIR/shim:$DIR/bin:$PATH" HOME="$DIR" SHELL=/bin/sh \
    XDG_CACHE_HOME="$DIR/cache" TMUX="$SOCK,0,0" RUST_LOG=warn \
    "$BIN" --socket "$HSOCK" >"$DIR/daemon.log" 2>&1 &
DAEMON=$!
n=0
while [ ! -S "$HSOCK" ]; do
    n=$((n + 1)); [ "$n" -lt 100 ] || { echo "daemon did not start" >&2; exit 1; }
    sleep 0.1
done
sleep "$WARMUP"

ticks() { # PID: utime+stime of all threads, in clock ticks
    cat /proc/"$1"/task/*/stat 2>/dev/null | sed 's/^.*) //' | awk '{ s += $12 + $13 } END { print s + 0 }'
}
TMUXPID=$(tm display-message -p '#{pid}')

count() { grep -o "$1" "$LOG" | wc -l; }

phase() { # NAME
    s0=$(wc -l < "$LOG"); c0=$(count capture-pane); l0=$(count list-panes)
    m0=$(count display-message); o0=$(count set-option)
    d0=$(ticks "$DAEMON"); t0=$(ticks "$TMUXPID")
    sleep "$DURATION"
    if [ -n "${FOLLOWER:-}" ] && ! kill -0 "$FOLLOWER" 2>/dev/null; then
        echo "session follower disconnected during $1" >&2
        return 1
    fi
    s1=$(wc -l < "$LOG"); c1=$(count capture-pane); l1=$(count list-panes)
    m1=$(count display-message); o1=$(count set-option)
    d1=$(ticks "$DAEMON"); t1=$(ticks "$TMUXPID")
    threads=$(ls /proc/"$DAEMON"/task | wc -l)
    printf '| %-15s | %6d | %8d | %10d | %8d | %10d | %11d | %11d | %7d |\n' "$1" \
        $((s1 - s0)) $((c1 - c0)) $((l1 - l0)) $((m1 - m0)) $((o1 - o0)) \
        $((d1 - d0)) $((t1 - t0)) "$threads"
}

follow() { # PANE
    ready=$DIR/follower-ready-${1#%}
    python3 "$SCRIPT_DIR/bench-follow.py" "$HSOCK" "$1" "$ready" &
    FOLLOWER=$!
    waited=0
    while [ ! -f "$ready" ]; do
        if ! kill -0 "$FOLLOWER" 2>/dev/null || [ "$waited" -ge 100 ]; then
            echo "session follower did not become ready" >&2
            return 1
        fi
        waited=$((waited + 1))
        sleep 0.1
    done
    sleep 3
}

echo "tmux $("$REAL_TMUX" -V | cut -d' ' -f2), daemon $BIN, ${DURATION}s per phase, ${IDLE_AGENTS} idle + ${BUSY_AGENTS} busy agents"
echo "| phase           | spawns | captures | list-panes | disp-msg | set-option | daemon CPU* | tmux CPU*   | threads |"
echo "|-----------------|--------|----------|------------|----------|------------|-------------|-------------|---------|"
phase idle

follow "$idle_first"
phase follow-idle

busy_first=
for i in $(seq "$BUSY_AGENTS"); do
    p=$(tm new-window -d -t bench -P -F '#{pane_id}' claude busy)
    busy_first=${busy_first:-$p}
done
kill "$FOLLOWER" 2>/dev/null || true
FOLLOWER=
sleep "$WARMUP"
phase active
follow "$busy_first"
phase active-followed
echo "* CPU in clock ticks (1/100 s), summed over all threads, per phase"
