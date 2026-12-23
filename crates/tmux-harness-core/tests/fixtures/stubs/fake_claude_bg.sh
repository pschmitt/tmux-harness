# A stand-in for Claude Code's foreground Bash tool line, for the background tests: run as
# `bash fake_claude_bg.sh MODE`. It shows the "ctrl+b to run in background" hint and reads
# the terminal raw. The first line counts the Ctrl+B presses: on the screen and not in a file,
# because a busy disk can hold up a write for seconds. MODE:
#   single  one press moves the command to the background
#   twice   the hint reads "ctrl+b ctrl+b (twice)"; the first press only asks to press again
#   never   Ctrl+B does nothing
mode=$1
stty raw -echo min 1 time 0 2>/dev/null
presses=0

# Redraws in place like a TUI (cursor home, each line cleared to its end, then the rest of the
# screen): a screen clear would push the old hint into tmux's scrollback.
draw() {
  printf '\033[H%s\033[K\r\n%s\033[K\r\n\033[J' "● Bash(sleep 600) presses=$presses" "  ⎿  $1"
}

hint='Running… (3s · ctrl+b to run in background)'
[ "$mode" = twice ] && hint='Running… (3s · ctrl+b ctrl+b (twice) to run in background)'
draw "$hint"
while :; do
  # A builtin: starting processes for each key is too slow on a busy machine
  IFS= read -r -N 1 key || exit 0
  [ "$key" = $'\x02' ] || continue
  presses=$((presses + 1))
  case $mode in
    single) draw 'Running in the background (bash_1)' ;;
    twice)
      if [ $presses -ge 2 ]; then
        draw 'Running in the background (bash_1)'
      else
        draw 'Running… Press Ctrl-B again to run in background'
      fi
      ;;
    never) draw "$hint" ;;
  esac
done
