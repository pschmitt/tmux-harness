#!/bin/sh
# A controllable tmux stand-in for subprocess and registry fault injection.
set -eu

mode=${TMUX_STUB_MODE:-success}
if [ -n "${TMUX_STUB_MODE_FILE:-}" ]
then
  mode=$(cat "$TMUX_STUB_MODE_FILE")
fi
if [ -n "${TMUX_STUB_LOG:-}" ]
then
  printf '%s\t%s\n' "$$" "$*" >> "$TMUX_STUB_LOG"
fi
if [ -n "${TMUX_STUB_PID_FILE:-}" ]
then
  printf '%s\n' "$$" > "$TMUX_STUB_PID_FILE"
fi

success() {
  if [ -n "${TMUX_STUB_RESPONSE:-}" ]
  then
    cat "$TMUX_STUB_RESPONSE"
  fi
}

flood() {
  head -c "${TMUX_STUB_STDOUT_BYTES:-10485760}" /dev/zero | tr '\000' x
  head -c "${TMUX_STUB_STDERR_BYTES:-131072}" /dev/zero | tr '\000' e >&2
}

case "$mode" in
  success)
    success
    ;;
  slow)
    sleep "${TMUX_STUB_DELAY:-1}"
    success
    ;;
  hang)
    # exec preserves the recorded PID and both open output pipes.
    exec sleep 600
    ;;
  flood)
    flood
    ;;
  flood-hang)
    flood
    exec sleep 600
    ;;
  no-server)
    printf '%s\n' 'no server running on /tmp/tmux-1000/default' >&2
    exit 1
    ;;
  no-socket)
    printf '%s\n' 'error connecting to /tmp/tmux-1000/default (No such file or directory)' >&2
    exit 1
    ;;
  refused)
    printf '%s\n' 'error connecting to /tmp/tmux-1000/default (Connection refused)' >&2
    exit 1
    ;;
  fail)
    printf '%s\n' "can't find pane: %999" >&2
    exit 1
    ;;
  write-then-hang)
    # The server may apply a write before the client times out. Test code
    # checks this marker and must never blindly replay the command.
    printf '%s\n' "$*" >> "${TMUX_STUB_WRITE_FILE:?write marker required}"
    exec sleep 600
    ;;
  echo-stdin)
    exec cat
    ;;
  hang-kill)
    # Everything works, but whether the pane was killed stays unknown.
    case "$*" in
      *kill-*)
        exec sleep 600
        ;;
    esac
    exec "${TMUX_STUB_REAL:?real tmux required}" -S "${TMUX_STUB_SOCKET:?private socket required}" "$@"
    ;;
  real)
    # Real-server integration tests must explicitly supply a private socket.
    exec "${TMUX_STUB_REAL:?real tmux required}" -S "${TMUX_STUB_SOCKET:?private socket required}" "$@"
    ;;
  *)
    printf 'Unknown tmux stub mode: %s\n' "$mode" >&2
    exit 2
    ;;
esac

# vim: set ts=2 sw=2 et:
