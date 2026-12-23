#!/usr/bin/env bash
# Browser test of the web UI: a private tmux server, the real daemon and
# gateway, a stub `claude` and headless Chromium. Takes about half a minute.
# Screenshots land in $OUT (default: ./web-e2e-out). Run it on an rworker:
#   nix develop .#web-e2e -c scripts/web-e2e/run.sh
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
(cd "$repo" && cargo build -q -p tmux-harnessd -p tmux-harness-web)
mkdir -p "$out"
out=$(cd "$out" && pwd)

dir=$(mktemp -d)
pids=()
cleanup() {
  ((${#pids[@]})) && kill "${pids[@]}" 2>/dev/null
  tmux -S "$dir/tmux.sock" kill-server 2>/dev/null
  rm -rf "$dir"
}
trap cleanup EXIT

mkdir -p "$dir"/{bin,work/app,work/docs}
# The daemon knows an agent by its process name, which `env bash` would hide
{ echo "#!$(readlink -f "$(command -v bash)")"; tail -n +2 "$here/claude"; } >"$dir/bin/claude"
chmod +x "$dir/bin/claude"

export HOME=$dir PATH=$dir/bin:$PATH SHELL=/bin/sh LANG=C.UTF-8
export XDG_STATE_HOME=$dir/state XDG_DATA_HOME=$dir/data XDG_CACHE_HOME=$dir/cache
python3 "$here/e2e.py" seed "$dir/work/app" >"$dir/seed.jsonl"

env -u TMUX tmux -S "$dir/tmux.sock" -f /dev/null new-session -d -s main -x 120 -y 40 -c "$dir/work/app" claude
env -u TMUX tmux -S "$dir/tmux.sock" new-window -d -n shell -c "$dir/work/docs" "PS1='$ ' sh"
TMUX=$dir/tmux.sock,0,0 "$target/debug/tmux-harnessd" --socket "$dir/d.sock" 2>"$out/daemon.log" &
pids+=($!)
"$target/debug/tmux-harness-web" --daemon "$dir/d.sock" --tmux "$dir/tmux.sock" --socket "$dir/w.sock" 2>"$out/web.log" &
pids+=($!)
socat "TCP-LISTEN:$port,bind=127.0.0.1,fork,reuseaddr" "UNIX-CONNECT:$dir/w.sock" &
pids+=($!)

cd "$out"
timeout 120 python3 "$here/e2e.py" test "http://127.0.0.1:$port/" "$dir"
