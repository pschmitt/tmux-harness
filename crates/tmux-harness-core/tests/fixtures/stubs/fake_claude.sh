# A stand-in for Claude Code's composer, for the send tests: run as `sh fake_claude.sh LOG`.
# It reads the terminal in raw mode, understands bracketed paste, Enter, Escape (clears the
# input), Ctrl-U and Backspace, collapses pastes of five lines or more into a
# `[Pasted text #N +M lines]` marker and enters bash mode on a leading `!`. A submitted
# prompt is appended to LOG, followed by a line `---`.
#
# Knobs, as environment variables: SWALLOW_ENTER=once|always ignores Enter, NOECHO=1 drops
# pastes. The file LOG.working makes it "generate": Enter then queues the prompt instead.
log=$1
nl='
'
stty raw -echo 2>/dev/null
stty min 0 time 2 2>/dev/null
real=""
shown=""
bash=0
npaste=0
pastebuf=""
inpaste=0
queued=""
rule=""
i=0
while [ $i -lt 60 ]; do
  rule="$rule─"
  i=$((i + 1))
done

render() {
  printf '\033[2J\033[H'
  if [ -f "$log.working" ]; then
    printf '✻ Cogitating… (3s · esc to interrupt)\r\n'
  else
    printf '● Done.\r\n'
  fi
  [ -n "$queued" ] && printf '  ❯ %s\r\n' "$queued"
  printf '\r\n%s\r\n' "$rule"
  prefix='❯'
  [ "$bash" = 1 ] && prefix='!'
  if [ -z "$shown" ]; then
    if [ -n "$queued" ]; then
      printf '%s \033[2m\033[7mP\033[27mress up to edit queued messages\033[0m\r\n' "$prefix"
    else
      printf '%s \033[2m\033[7mT\033[27mry "fix the failing test"\033[0m\r\n' "$prefix"
    fi
  else
    printf '%s\n' "$shown" | {
      first=1
      while IFS= read -r line; do
        if [ $first = 1 ]; then
          printf '%s %s\r\n' "$prefix" "$line"
          first=0
        else
          printf '  %s\r\n' "$line"
        fi
      done
    }
  fi
  printf '%s\r\n  ? for shortcuts\r\n' "$rule"
}

rd() { dd bs=1 count=1 2>/dev/null | od -An -tx1 | tr -d ' \n'; }

finish_paste() {
  [ -n "$NOECHO" ] && return
  p=$pastebuf
  if [ -z "$real" ] && [ "${p#!}" != "$p" ]; then
    bash=1
    p=${p#!}
  fi
  n=$(printf '%s' "$p" | wc -l)
  n=$((n + 0))
  real="$real$p"
  if [ "$n" -ge 5 ]; then
    npaste=$((npaste + 1))
    shown="$shown[Pasted text #$npaste +$n lines]"
  else
    shown="$shown$p"
  fi
}

submit() {
  case $SWALLOW_ENTER in
    always) return ;;
    once)
      if [ ! -f "$log.swallowed" ]; then
        : > "$log.swallowed"
        return
      fi
      ;;
  esac
  [ -z "$real" ] && return
  txt=$real
  [ "$bash" = 1 ] && txt="!$real"
  real=""
  shown=""
  bash=0
  printf '%s\n---\n' "$txt" >> "$log"
  if [ -f "$log.working" ]; then
    queued=$(printf '%s' "$txt" | head -n 1)
  fi
}

printf "\033[?2004h"
render
while :; do
  c=$(rd)
  if [ -z "$c" ]; then
    continue
  fi
  case $c in
    1b)
      n=$(rd)
      if [ -z "$n" ]; then
        real=""
        shown=""
        bash=0
      elif [ "$n" = 5b ]; then
        s=""
        while :; do
          b=$(rd)
          [ -z "$b" ] && break
          s="$s$b"
          case $b in 3[0-9a-f]) ;; *) break ;; esac
        done
        case $s in
          3230307e)
            inpaste=1
            pastebuf=""
            ;;
          3230317e)
            inpaste=0
            finish_paste
            ;;
        esac
      fi
      ;;
    0d | 0a)
      if [ $inpaste = 1 ]; then
        pastebuf="$pastebuf$nl"
      elif [ "$c" = 0d ]; then
        submit
      fi
      ;;
    7f)
      real=${real%?}
      shown=${shown%?}
      ;;
    15)
      last=${real##*"$nl"}
      real=${real%"$last"}
      shown=${shown%"$last"}
      ;;
    0[0-8] | 1[0-9a]) ;;
    *)
      ch=$(printf "\\$(printf '%03o' "0x$c")")
      if [ $inpaste = 1 ]; then
        pastebuf="$pastebuf$ch"
      else
        if [ -z "$real" ] && [ "$ch" = '!' ]; then
          bash=1
        else
          real="$real$ch"
          shown="$shown$ch"
        fi
      fi
      ;;
  esac
  [ $inpaste = 1 ] || render
done
