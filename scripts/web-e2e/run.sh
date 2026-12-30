#!/usr/bin/env bash
# Browser test of the web UI: a private tmux server, the real daemon and
# gateway, a stub `claude` and headless Chromium. Its parts run side by side.
# Screenshots land in $OUT (default: ./web-e2e-out). Run it on an rworker:
#   nix develop .#web-e2e -c scripts/web-e2e/run.sh
# ONLY="move menus" runs just those. The parts: test, board, talk, layouts, finding, opening, reading, speaking, hearing,
# hosts, hop, moves, controls, panels, composer, move, menus, tasks, push, start, blank, mesh.
set -euo pipefail

here=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
repo=$(cd "$here/../.." && pwd)
out=${OUT:-$PWD/web-e2e-out}
target=${CARGO_TARGET_DIR:-$repo/target}
port=${PORT:-8099}

[[ -f $repo/crates/tmux-harness-web/web/dist/index.html ]] || {
  echo "build the page first: npm ci && npm run build in crates/tmux-harness-web/web" >&2
  exit 1
}
(cd "$repo" && cargo build -q -p tmux-harnessd -p tmux-harness-web -p tmux-harness)
mkdir -p "$out"
out=$(cd "$out" && pwd)

# Not in $TMPDIR: the path of a socket has at most 107 characters, and ssh adds some
dir=$(mktemp -d /tmp/tmp.XXXXXXXXXX)
far=$dir/far
pids=()
# ONLY="move menus": just these tests
chosen() { [[ -z ${ONLY:-} || " $ONLY " == *" $1 "* ]]; }
# PACE=2: twice the time for each, on a small machine
pace=${PACE:-1}
run() { ! chosen "$2" || timeout $(($1 * pace)) python3 "$here/e2e.py" "${@:2}"; }
cleanup() {
  ((${#pids[@]})) && kill "${pids[@]}" 2>/dev/null
  tmux -S "$dir/tmux.sock" kill-server 2>/dev/null
  tmux -S "$far/tmux-$UID/default" kill-server 2>/dev/null
  tmux -S "$dir/ctl/tmux.sock" kill-server 2>/dev/null
  tmux -S "$dir/panels/tmux.sock" kill-server 2>/dev/null
  tmux -S "$dir/comp/tmux.sock" kill-server 2>/dev/null
  tmux -S "$dir/move/tmux.sock" kill-server 2>/dev/null
  tmux -S "$dir/menus/tmux.sock" kill-server 2>/dev/null
  tmux -S "$dir/tasks/tmux.sock" kill-server 2>/dev/null
  tmux -S "$dir/push/tmux.sock" kill-server 2>/dev/null
  tmux -S "$dir/hop/here/tmux.sock" kill-server 2>/dev/null
  tmux -S "$dir/hop/there/tmux.sock" kill-server 2>/dev/null
  tmux -S "$dir/start/tmux.sock" kill-server 2>/dev/null
  tmux -S "$dir/look/tmux.sock" kill-server 2>/dev/null
  rm -rf "$dir"
}
trap cleanup EXIT

mkdir -p "$dir"/{bin,work/app,work/docs}
# The daemon knows an agent by its process name, which `env bash` would hide
{ echo "#!$(readlink -f "$(command -v bash)")"; tail -n +2 "$here/claude"; } >"$dir/bin/claude"
chmod +x "$dir/bin/claude"
cp "$repo/crates/tmux-harness-core/tests/fixtures/stubs/fake_claude.sh" "$dir/composer.sh"

export HARNESS=$target/debug/tmux-harness
export HOME=$dir PATH=$dir/bin:$PATH SHELL=/bin/sh LANG=C.UTF-8
export XDG_STATE_HOME=$dir/state XDG_DATA_HOME=$dir/data XDG_CACHE_HOME=$dir/cache
python3 "$here/e2e.py" seed "$dir/work/app" >"$dir/seed.jsonl"

env -u TMUX tmux -S "$dir/tmux.sock" -f /dev/null new-session -d -s main -x 120 -y 40 -c "$dir/work/app" claude
env -u TMUX tmux -S "$dir/tmux.sock" set-option -g allow-passthrough on
env -u TMUX tmux -S "$dir/tmux.sock" new-window -d -n shell -c "$dir/work/docs" "PS1='$ ' sh"
TMUX=$dir/tmux.sock,0,0 "$target/debug/tmux-harnessd" --socket "$dir/d.sock" 2>"$out/daemon.log" &
pids+=($!)
# As one has them in TermuxPP, and a row with the keys that only do something here
cat >"$dir/keys.json" <<'EOF'
{"keys": [
  [{"key": "ESC", "popup": "DEL", "fling-down": {"action": "hide-extra-keys"}}, "ALT", {"key": "HOME", "hold": {"action": "open-palette"}}, "UP", "END",
   {"key": "|", "double-tap": "/", "menu": ["~", "/", "\\", "-", "$", "<", ">"]}],
  ["TAB", {"key": "CTRL", "hold": "SHIFT"}, {"key": "LEFT", "fling-left": "HOME"}, "DOWN", "RIGHT",
   {"key": "-", "menu": ["~", {"key": "/", "default": true}, "\\", "|", "$", "<", ">"]}],
  ["PREFIX", "PASTE", "KEYBOARD", {"macro": "CTRL c", "display": "^C"}]
 ],
 "swipe": {"left": {"action": "next-tmux-window"}, "right": {"action": "previous-tmux-window"}}}
EOF
fonts=("$repo"/crates/tmux-harness-web/web/node_modules/@fontsource-variable/atkinson-hyperlegible-mono/files/*-latin-wght-normal.woff2)
"$target/debug/tmux-harness-web" --daemon "$dir/d.sock" --tmux "$dir/tmux.sock" --socket "$dir/w.sock" \
  --terminal-font "regular=${fonts[0]}" --terminal-keys "$dir/keys.json" 2>"$out/web.log" &
pids+=($!)
socat "TCP-LISTEN:$port,bind=127.0.0.1,fork,reuseaddr" "UNIX-CONNECT:$dir/w.sock" &
pids+=($!)

# Another "host": an sshd whose sessions find a tmux and a daemon of their own.
# Conversation and windows have the same ids as here, so mix-ups show.
mkdir -p "$far"/{tmux-harness,work/far-app} "$dir/run"
chmod 700 "$far"
cp "$dir/seed.jsonl" "$far/"
farenv=(env -u TMUX HOME="$far" TMUX_TMPDIR="$far" XDG_RUNTIME_DIR="$far" XDG_STATE_HOME="$far/state" XDG_DATA_HOME="$far/data" XDG_CACHE_HOME="$far/cache")
touch "$far/work/far-app/far-only.txt"
"${farenv[@]}" tmux -f /dev/null new-session -d -s main -x 120 -y 40 -c "$far/work/far-app" claude
"${farenv[@]}" tmux new-window -d -n far-shell -c "$far/work" "PS1='$ ' sh"
"${farenv[@]}" TMUX="$far/tmux-$UID/default,0,0" "$target/debug/tmux-harnessd" --socket "$far/tmux-harness/default.sock" 2>"$out/far-daemon.log" &
pids+=($!)
ssh-keygen -q -t ed25519 -N '' -f "$dir/key"
ssh-keygen -q -t ed25519 -N '' -f "$dir/hostkey"
cat >"$dir/sshd_config" <<EOF
ListenAddress 127.0.0.1:$((port + 2))
HostKey $dir/hostkey
AuthorizedKeysFile $dir/key.pub
StrictModes no
UsePAM no
PidFile none
# The last one keeps the shell of a NixOS machine from setting PATH anew
SetEnv PATH=$PATH TMUX_TMPDIR=$far XDG_RUNTIME_DIR=$far __NIXOS_SET_ENVIRONMENT_DONE=1
EOF
cat >"$dir/ssh_config" <<EOF
Host far*
  HostName 127.0.0.1
  Port $((port + 2))
  IdentityFile $dir/key
  IdentitiesOnly yes
Host asleep
  ProxyCommand sh -c 'while [ -e $dir/hang ]; do sleep 0.2; done; echo "No route to host" >&2; exit 1'
Host *
  StrictHostKeyChecking no
  UserKnownHostsFile $dir/known_hosts
EOF
"$(readlink -f "$(command -v sshd)")" -D -e -f "$dir/sshd_config" 2>"$out/sshd.log" &
pids+=($!)
# One icon by its name, one as a character of a Nerd Font
printf '{"far":{"color":"199","icon":"laptop"},"asleep":{"color":"cyan","icon":"\\uf0a0"}}' >"$dir/looks.json"
RUNTIME_DIRECTORY=$dir/run RUST_LOG=debug "$target/debug/tmux-harness-web" --daemon "$dir/d.sock" --tmux "$dir/tmux.sock" --socket "$dir/w2.sock" --host-looks "$dir/looks.json" \
  --ssh "ssh -F $dir/ssh_config" --remote far --remote far-mosh --mosh far-mosh --remote asleep 2>"$out/web2.log" &
pids+=($!)
socat "TCP-LISTEN:$((port + 1)),bind=127.0.0.1,fork,reuseaddr" "UNIX-CONNECT:$dir/w2.sock" &
pids+=($!)

# A third setup for model, mode and usage: its stub has a status line, and a
# stand-in for agy gives a second account
ctl=$dir/ctl
mkdir -p "$ctl"/{bin,work/app}
cp "$dir/seed.jsonl" "$ctl/"
touch "$ctl/modes"
cat >"$ctl/bin/agy" <<EOF
#!/bin/sh
case "\$*" in
  *usage*) echo '{"command":{"data":{"groups":[{"name":"Gemini Models","buckets":[{"window":"5h","remaining_fraction":0.66,"reset_time":"7:53 PM"},{"window":"weekly","remaining_fraction":0.07,"reset_time":$(($(date +%s) + 90000))}]}]}}}' ;;
esac
EOF
chmod +x "$ctl/bin/agy"
ctlenv=(env -u TMUX HOME="$ctl" PATH="$ctl/bin:$PATH" XDG_STATE_HOME="$ctl/state" XDG_DATA_HOME="$ctl/data" XDG_CACHE_HOME="$ctl/cache")
"${ctlenv[@]}" tmux -S "$ctl/tmux.sock" -f /dev/null new-session -d -s main -x 120 -y 40 -c "$ctl/work/app" claude
"${ctlenv[@]}" TMUX="$ctl/tmux.sock,0,0" "$target/debug/tmux-harnessd" --socket "$ctl/d.sock" 2>"$out/ctl-daemon.log" &
pids+=($!)
"$target/debug/tmux-harness-web" --daemon "$ctl/d.sock" --tmux "$ctl/tmux.sock" --socket "$ctl/w.sock" 2>"$out/ctl-web.log" &
pids+=($!)
socat "TCP-LISTEN:$((port + 3)),bind=127.0.0.1,fork,reuseaddr" "UNIX-CONNECT:$ctl/w.sock" &
pids+=($!)

# The panels get a tmux, daemon and gateway of their own, wide enough to split
panels=$dir/panels
mkdir -p "$panels"/{work,run}
python3 "$here/e2e.py" seed "$panels/work" >"$panels/seed.jsonl"
echo 'set -g history-limit 20000' >"$panels/tmux.conf"
penv=(env -u TMUX HOME="$panels" XDG_RUNTIME_DIR="$panels/run" XDG_STATE_HOME="$panels/state" XDG_DATA_HOME="$panels/data" XDG_CACHE_HOME="$panels/cache")
"${penv[@]}" tmux -S "$panels/tmux.sock" -f "$panels/tmux.conf" new-session -d -s main -x 400 -y 50 -c "$panels/work" claude
"${penv[@]}" TMUX="$panels/tmux.sock,0,0" "$target/debug/tmux-harnessd" --socket "$panels/d.sock" 2>"$out/panels-daemon.log" &
pids+=($!)
gateway=(env RUNTIME_DIRECTORY="$panels/run" "$target/debug/tmux-harness-web" --daemon "$panels/d.sock" --tmux "$panels/tmux.sock" --socket "$panels/w.sock"
  --ssh "ssh -F $dir/ssh_config" --remote far)
"${gateway[@]}" 2>"$out/panels-web.log" &
pids+=($!)
socat "TCP-LISTEN:$((port + 4)),bind=127.0.0.1,fork,reuseaddr" "UNIX-CONNECT:$panels/w.sock" &
pids+=($!)

# The composer's test sends prompts, so it has an agent and a daemon of its own
comp=$dir/comp
mkdir -p "$comp"/{run,work/app/src,.claude/skills/tidy}
cp "$dir/seed.jsonl" "$comp/"
touch "$comp"/work/app/{README.md,src/login.rs,src/lib.rs}
printf -- '---\nname: tidy\ndescription: Tidy up the code that was just written\n---\n' >"$comp/.claude/skills/tidy/SKILL.md"
compenv=(env -u TMUX HOME="$comp" XDG_RUNTIME_DIR="$comp/run" XDG_STATE_HOME="$comp/state" XDG_DATA_HOME="$comp/data" XDG_CACHE_HOME="$comp/cache")
"${compenv[@]}" tmux -S "$comp/tmux.sock" -f /dev/null new-session -d -s main -x 120 -y 40 -c "$comp/work/app" claude
"${compenv[@]}" TMUX="$comp/tmux.sock,0,0" "$target/debug/tmux-harnessd" --socket "$comp/d.sock" 2>"$out/composer-daemon.log" &
pids+=($!)
"$target/debug/tmux-harness-web" --daemon "$comp/d.sock" --tmux "$comp/tmux.sock" --socket "$comp/w.sock" 2>"$out/composer-web.log" &
pids+=($!)
socat "TCP-LISTEN:$((port + 5)),bind=127.0.0.1,fork,reuseaddr" "UNIX-CONNECT:$comp/w.sock" &
pids+=($!)

# Moving and dropping: conversations in three tmux sessions, one with a single window
mv=$dir/move
mkdir -p "$mv"/{run,work/app}
python3 "$here/e2e.py" move-seed "$mv"
mvenv=(env -u TMUX HOME="$mv" XDG_RUNTIME_DIR="$mv/run" XDG_STATE_HOME="$mv/state" XDG_DATA_HOME="$mv/data" XDG_CACHE_HOME="$mv/cache")
mvtmux=("${mvenv[@]}" tmux -S "$mv/tmux.sock" -f /dev/null)
agent() { echo "claude --resume 00000000-0000-4000-8000-00000000000$1"; }
"${mvtmux[@]}" new-session -d -s main -n shell -x 120 -y 40 -c "$mv/work/app" "PS1='$ ' sh"
n=0
for name in alpha beta gamma; do
  n=$((n + 1))
  "${mvtmux[@]}" new-window -d -t main: -n $name -c "$mv/work/app" "$(agent $n)"
done
"${mvtmux[@]}" new-session -d -s work -n delta -x 120 -y 40 -c "$mv/work/app" "$(agent 4)"
"${mvtmux[@]}" new-session -d -s solo -n echo -x 120 -y 40 -c "$mv/work/app" "$(agent 5)"
"${mvenv[@]}" TMUX="$mv/tmux.sock,0,0" "$target/debug/tmux-harnessd" --socket "$mv/d.sock" 2>"$out/move-daemon.log" &
pids+=($!)
"$target/debug/tmux-harness-web" --daemon "$mv/d.sock" --tmux "$mv/tmux.sock" --socket "$mv/w.sock" 2>"$out/move-web.log" &
pids+=($!)
socat "TCP-LISTEN:$((port + 7)),bind=127.0.0.1,fork,reuseaddr" "UNIX-CONNECT:$mv/w.sock" &
pids+=($!)

# The context menus close, answer and open things, so they have their own too
menus=$dir/menus
mkdir -p "$menus"/{run,work/app,work/docs}
python3 "$here/e2e.py" seed "$menus/work/app" >"$menus/seed.jsonl"
menusenv=(env -u TMUX HOME="$menus" XDG_RUNTIME_DIR="$menus/run" XDG_STATE_HOME="$menus/state" XDG_DATA_HOME="$menus/data" XDG_CACHE_HOME="$menus/cache")
"${menusenv[@]}" tmux -S "$menus/tmux.sock" -f /dev/null new-session -d -s main -x 120 -y 40 -c "$menus/work/app" claude
"${menusenv[@]}" tmux -S "$menus/tmux.sock" new-window -d -n shell -c "$menus/work/docs" "PS1='$ ' sh"
"${menusenv[@]}" TMUX="$menus/tmux.sock,0,0" "$target/debug/tmux-harnessd" --socket "$menus/d.sock" 2>"$out/menus-daemon.log" &
pids+=($!)
"$target/debug/tmux-harness-web" --daemon "$menus/d.sock" --tmux "$menus/tmux.sock" --socket "$menus/w.sock" 2>"$out/menus-web.log" &
pids+=($!)
socat "TCP-LISTEN:$((port + 6)),bind=127.0.0.1,fork,reuseaddr" "UNIX-CONNECT:$menus/w.sock" &
pids+=($!)

# Subagents and background commands, whose files the test writes itself
tasks=$dir/tasks
mkdir -p "$tasks"/{run,work/app}
python3 "$here/e2e.py" seed "$tasks/work/app" >"$tasks/seed.jsonl"
tasksenv=(env -u TMUX HOME="$tasks" XDG_RUNTIME_DIR="$tasks/run" XDG_STATE_HOME="$tasks/state" XDG_DATA_HOME="$tasks/data" XDG_CACHE_HOME="$tasks/cache")
"${tasksenv[@]}" tmux -S "$tasks/tmux.sock" -f /dev/null new-session -d -s main -x 120 -y 40 -c "$tasks/work/app" claude
"${tasksenv[@]}" TMUX="$tasks/tmux.sock,0,0" "$target/debug/tmux-harnessd" --socket "$tasks/d.sock" 2>"$out/tasks-daemon.log" &
pids+=($!)
"$target/debug/tmux-harness-web" --daemon "$tasks/d.sock" --tmux "$tasks/tmux.sock" --socket "$tasks/w.sock" 2>"$out/tasks-web.log" &
pids+=($!)
socat "TCP-LISTEN:$((port + 8)),bind=127.0.0.1,fork,reuseaddr" "UNIX-CONNECT:$tasks/w.sock" &
pids+=($!)

# Two hosts for conversations to go from one to the other; the project is at the same path on both
hop=$dir/hop
mkdir -p "$hop"/{here/run,there/run,work/app,work/repo}
python3 "$here/e2e.py" move-seed "$hop/here"
cp "$dir/seed.jsonl" "$hop/there/"
git -C "$hop/work/repo" init -q
echo unfinished >"$hop/work/repo/draft.txt"
for h in here there; do
  hopenv=(env -u TMUX HOME="$hop/$h" XDG_RUNTIME_DIR="$hop/$h/run" XDG_STATE_HOME="$hop/$h/state" XDG_DATA_HOME="$hop/$h/data" XDG_CACHE_HOME="$hop/$h/cache")
  hoptmux=("${hopenv[@]}" tmux -S "$hop/$h/tmux.sock" -f /dev/null)
  "${hoptmux[@]}" new-session -d -s main -n shell -x 120 -y 40 -c "$hop/work/app" "PS1='$ ' sh"
  if [ $h = here ]; then
    "${hoptmux[@]}" new-window -d -t main: -n alpha -c "$hop/work/repo" "$(agent 1)"
    "${hoptmux[@]}" new-window -d -t main: -n beta -c "$hop/work/app" "$(agent 2)"
  fi
  "${hopenv[@]}" TMUX="$hop/$h/tmux.sock,0,0" "$target/debug/tmux-harnessd" --socket "$hop/$h/d.sock" 2>"$out/hop-$h.log" &
  pids+=($!)
done
# Stands in for ssh: the other daemon's socket is only a link away
cat >"$hop/ssh" <<EOF
while [ \$# -gt 1 ]; do
  [ "\$1" = -L ] && { ln -s "$hop/there/d.sock" "\${2%%:*}"; exit; }
  shift
done
exec sh -c "\$1"
EOF
RUNTIME_DIRECTORY=$hop/here/run "$target/debug/tmux-harness-web" --daemon "$hop/here/d.sock" --tmux "$hop/here/tmux.sock" --socket "$hop/w.sock" \
  --ssh "sh $hop/ssh" --remote there 2>"$out/hop-web.log" &
pids+=($!)
socat "TCP-LISTEN:$((port + 9)),bind=127.0.0.1,fork,reuseaddr" "UNIX-CONNECT:$hop/w.sock" &
pids+=($!)

# Notifications of a closed page. Its gateway may keep a key, so it offers them
ps=$dir/push
mkdir -p "$ps"/{run,keep,work/app}
cp "$dir/seed.jsonl" "$ps/"
psenv=(env -u TMUX HOME="$ps" XDG_RUNTIME_DIR="$ps/run" XDG_STATE_HOME="$ps/state" XDG_DATA_HOME="$ps/data" XDG_CACHE_HOME="$ps/cache")
"${psenv[@]}" tmux -S "$ps/tmux.sock" -f /dev/null new-session -d -s main -x 120 -y 40 -c "$ps/work/app" claude
"${psenv[@]}" TMUX="$ps/tmux.sock,0,0" "$target/debug/tmux-harnessd" --socket "$ps/d.sock" 2>"$out/push-daemon.log" &
pids+=($!)
STATE_DIRECTORY=$ps/keep "$target/debug/tmux-harness-web" --daemon "$ps/d.sock" --tmux "$ps/tmux.sock" --socket "$ps/w.sock" 2>"$out/push-web.log" &
pids+=($!)
socat "TCP-LISTEN:$((port + 10)),bind=127.0.0.1,fork,reuseaddr" "UNIX-CONNECT:$ps/w.sock" &
pids+=($!)
# New conversations: an agent that takes a moment to start
start=$dir/start
mkdir -p "$start"/{run,work/app,work/asks,work/queues}
touch "$start/starts"
startenv=(env -u TMUX HOME="$start" XDG_RUNTIME_DIR="$start/run" XDG_STATE_HOME="$start/state" XDG_DATA_HOME="$start/data" XDG_CACHE_HOME="$start/cache")
"${startenv[@]}" tmux -S "$start/tmux.sock" -f /dev/null new-session -d -s main -n shell -x 120 -y 40 -c "$start/work" "PS1='$ ' sh"
"${startenv[@]}" TMUX="$start/tmux.sock,0,0" "$target/debug/tmux-harnessd" --socket "$start/d.sock" 2>"$out/start-daemon.log" &
pids+=($!)
"$target/debug/tmux-harness-web" --daemon "$start/d.sock" --tmux "$start/tmux.sock" --socket "$start/w.sock" 2>"$out/start-web.log" &
pids+=($!)
socat "TCP-LISTEN:$((port + 11)),bind=127.0.0.1,fork,reuseaddr" "UNIX-CONNECT:$start/w.sock" &
pids+=($!)

# For the parts that only look: talk, layouts, finding, opening, reading and speaking
look=$dir/look
mkdir -p "$look"/{run,work/app,work/docs}
cp "$dir/seed.jsonl" "$look/"
lookenv=(env -u TMUX HOME="$look" XDG_RUNTIME_DIR="$look/run" XDG_STATE_HOME="$look/state" XDG_DATA_HOME="$look/data" XDG_CACHE_HOME="$look/cache")
"${lookenv[@]}" tmux -S "$look/tmux.sock" -f /dev/null new-session -d -s main -x 120 -y 40 -c "$look/work/app" claude
"${lookenv[@]}" tmux -S "$look/tmux.sock" new-window -d -n shell -c "$look/work/docs" "PS1='$ ' sh"
"${lookenv[@]}" TMUX="$look/tmux.sock,0,0" "$target/debug/tmux-harnessd" --socket "$look/d.sock" 2>"$out/look-daemon.log" &
pids+=($!)
"$target/debug/tmux-harness-web" --daemon "$look/d.sock" --tmux "$look/tmux.sock" --socket "$look/w.sock" \
  --terminal-font "regular=${fonts[0]}" --terminal-keys "$dir/keys.json" 2>"$out/look-web.log" &
pids+=($!)
socat "TCP-LISTEN:$((port + 12)),bind=127.0.0.1,fork,reuseaddr" "UNIX-CONNECT:$look/w.sock" &
pids+=($!)
# The same with a recognizer, for hearing
python3 "$here/recognizer.py" "$look/speech.sock" &
pids+=($!)
"$target/debug/tmux-harness-web" --daemon "$look/d.sock" --tmux "$look/tmux.sock" --socket "$look/hears.sock" --speech "$look/speech.sock" 2>"$out/hears-web.log" &
pids+=($!)
socat "TCP-LISTEN:$((port + 13)),bind=127.0.0.1,fork,reuseaddr" "UNIX-CONNECT:$look/hears.sock" &
pids+=($!)

cd "$out"
status=0
looks=()
# On a slow machine the gateways take a moment
for sock in "$dir"/{,ctl/,panels/,comp/,move/,menus/,tasks/,hop/,push/,start/,look/}w.sock "$dir/w2.sock" "$look/hears.sock"; do
  for _ in {1..150}; do [[ -S $sock ]] && break; sleep 0.2; done
done
for part in talk layouts finding opening reading speaking; do
  run 150 "$part" "http://127.0.0.1:$((port + 12))/" &
  looks+=($!)
done
run 100 hearing "http://127.0.0.1:$((port + 13))/" "http://127.0.0.1:$((port + 12))/" &
looks+=($!)
run 90 push "http://127.0.0.1:$((port + 10))/" "$ps" &
pushed=$!
run 100 start "http://127.0.0.1:$((port + 11))/" "$start" &
started=$!
# Looks at the terminal that is there anyway
run 60 blank "http://127.0.0.1:$((port + 11))/" &
blanked=$!
run 120 hop "http://127.0.0.1:$((port + 9))/" "$hop" &
hopped=$!
# Hosts of its own, on a slow line, with every part killed in every step
! chosen moves || timeout $((600 * pace)) python3 "$here/moves.py" "$dir/moves" "$target" $((port + 14)) &
moved=$!
! chosen mesh || timeout $((240 * pace)) python3 "$here/mesh.py" "$dir/mesh" "$target" $((port + 15)) &
meshed=$!
run 120 tasks "http://127.0.0.1:$((port + 8))/" "$tasks" &
tasked=$!
run 150 move "http://127.0.0.1:$((port + 7))/" "$mv/tmux.sock" &
moves=$!
! chosen menus || "${menusenv[@]}" TMUX="$menus/tmux.sock,0,0" timeout $((120 * pace)) python3 "$here/e2e.py" menus "http://127.0.0.1:$((port + 6))/" "$menus" "$target/debug/tmux-harness" &
menued=$!
run 100 composer "http://127.0.0.1:$((port + 5))/" &
composer=$!
run 200 controls "http://127.0.0.1:$((port + 3))/" "$ctl/d.sock" &
controls=$!
! chosen panels || "${penv[@]}" TMUX="$panels/tmux.sock,0,0" FAR="$far" timeout $((150 * pace)) python3 "$here/e2e.py" panels "http://127.0.0.1:$((port + 4))/" "$panels" "$target/debug/tmux-harness" "${gateway[@]}" &
shown=$!
run 200 hosts "http://127.0.0.1:$((port + 1))/" "$far" &
hosts=$!
run 150 board "http://127.0.0.1:$port/" &
boarded=$!
run 280 test "http://127.0.0.1:$port/" "$dir" || status=1
for look in "${looks[@]}"; do wait "$look" || status=1; done
wait "$boarded" || status=1
wait "$hosts" || status=1
wait "$shown" || status=1
wait "$controls" || status=1
wait "$composer" || status=1
wait "$moves" || status=1
wait "$menued" || status=1
wait "$tasked" || status=1
wait "$pushed" || status=1
wait "$hopped" || status=1
wait "$moved" || status=1
wait "$meshed" || status=1
wait "$started" || status=1
wait "$blanked" || status=1
exit $status
