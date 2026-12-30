# A stand-in for Claude Code's composer, for the send tests: run as `bash fake_claude.sh LOG`.
# It reads the terminal in raw mode, understands bracketed paste, Enter, Escape (clears the
# input), Ctrl-U, Ctrl-K, Backspace, Delete and Left, collapses pastes of five lines or more into a
# `[Pasted text #N +M lines]` marker and enters bash mode on a leading `!`. A submitted
# prompt is appended to LOG, followed by a line `---`.
#
# Knobs, as environment variables: SWALLOW_ENTER=once|always ignores Enter, NOECHO=1 drops
# pastes. The file LOG.working makes it "generate": Enter then queues the prompt instead.
# TITLE=NAME writes a name into the upper rule. REPLIES=once|always: late answers of a terminal get
# in right before a paste.
# Ctrl-X Ctrl-S sends the draft and the queue right away; the log gets `[send now]`.
# Up takes the whole queue back into the input, or without one the last prompt of the history.
# With TRANSCRIPT=FILE the queue is written there too, as Claude's `queue-operation` records.
# VIEW=1 starts in the view of a subagent, with the list of agents below the composer: Down and Up go
# there and Enter opens the one they are at (VIEW=stuck: never). The log has `[to subagent]` before a
# prompt that went to it.
# LOG.interrupted appears when Escape stops the turn. As in Claude, a draft hides that one runs.
log=$1
export LC_ALL=C
nl='
'
stty raw -echo 2>/dev/null
stty min 1 time 0 2>/dev/null
real=""
shown=""
# What follows the cursor
after=""
bash=0
npaste=0
pastebuf=""
inpaste=0
queued=""
waiting=""
said=""
# The view: 0 main, 1 the subagent; and where the arrow keys are: -2 composer, -1 footer, 0 and 1 the list
view=${VIEW:+1}
at=-2
rule=""
i=0
while [ $i -lt 60 ]; do
  rule="$rule─"
  i=$((i + 1))
done

top=$rule
if [ -n "$TITLE" ]; then
  # Bytes, not characters: the locale is C
  top="${rule:0:3*(60-${#TITLE}-3)} $TITLE ─"
fi

items=()
op() {
  [ -n "$TRANSCRIPT" ] || return 0
  local t=${2//\\/\\\\}
  t=${t//\"/\\\"}
  printf '{"type":"queue-operation","operation":"%s","timestamp":"2026-01-01T12:00:00.000Z","content":"%s"}\n' "$1" "${t//$nl/\\n}" >> "$TRANSCRIPT"
}

render() {
  # Also the scrollback, where an old queue banner would linger
  printf '\033[2J\033[3J\033[H'
  if [ -f "$log.working" ] && [ -n "$shown$after" ]; then
    printf '✻ Cogitating… (3s)\r\n'
  elif [ -f "$log.working" ]; then
    printf '✻ Cogitating… (3s · esc to interrupt)\r\n'
  else
    printf '● Done.\r\n'
  fi
  [ -n "$queued" ] && printf '  ❯ %s\r\n' "$queued"
  printf '\r\n%s\r\n' "$top"
  prefix='❯'
  [ "$bash" = 1 ] && prefix='!'
  if [ -z "$shown$after" ]; then
    if [ -n "$queued" ]; then
      printf '%s \033[2m\033[7mP\033[27mress up to edit queued messages\033[0m\r\n' "$prefix"
    else
      printf '%s \033[2m\033[7mT\033[27mry "fix the failing test"\033[0m\r\n' "$prefix"
    fi
  else
    first=1
    while IFS= read -r line; do
      if [ $first = 1 ]; then
        printf '%s %s\r\n' "$prefix" "$line"
        first=0
      else
        printf '  %s\r\n' "$line"
      fi
    done <<< "$shown$after"
  fi
  printf '%s\r\n  ? for shortcuts\r\n' "$rule"
  if [ -n "$VIEW" ]; then
    names=('main' 'general-purpose  Run it  26s')
    for i in 0 1; do
      mark='  '
      [ "$at" = "$i" ] && mark='❯ '
      dot='◯'
      [ "$view" = "$i" ] && dot='●'
      printf '%s%s %s\r\n' "$mark" "$dot" "${names[i]}"
    done
  fi
}

# The original byte reader forked dd, od and tr for every byte; a long
# paste could take over 12 seconds on a two-core CI runner. Bash's timeout
# also distinguishes a solitary Escape without idle subprocesses.
rd() {
  byte=""
  local raw
  if IFS= read -r -N 1 -t 0.2 raw; then
    printf -v byte '%02x' "'$raw"
  fi
}

finish_paste() {
  [ -n "$NOECHO" ] && return
  at=-2
  p=$pastebuf
  if [ "$REPLIES" = always ] || { [ "$REPLIES" = once ] && [ ! -f "$log.replied" ]; }; then
    : > "$log.replied"
    p="?64;1;2;4;6;9;15;18;21;22c>41;320;0c8;50;53t4;0;0t$p"
  fi
  if [ -z "$real" ] && [ "${p#!}" != "$p" ]; then
    bash=1
    p=${p#!}
  fi
  without_lines=${p//$nl/}
  n=$((${#p} - ${#without_lines}))
  real="$real$p"
  if [ "$n" -ge 5 ]; then
    npaste=$((npaste + 1))
    shown="${shown}[Pasted text #$npaste +$n lines]"
  else
    shown="$shown$p"
  fi
}

submit() {
  if [ "$at" -ge 0 ]; then
    [ "$VIEW" = stuck ] || view=$at
    return
  fi
  case $SWALLOW_ENTER in
    always) return ;;
    once)
      if [ ! -f "$log.swallowed" ]; then
        : > "$log.swallowed"
        return
      fi
      ;;
  esac
  real="$real$after"
  after=""
  [ -z "$real" ] && return
  txt=$real
  [ "$bash" = 1 ] && txt="!$real"
  [ "$view" = 1 ] && txt="[to subagent] $txt"
  real=""
  shown=""
  bash=0
  printf '%s\n---\n' "$txt" >> "$log"
  said=$txt
  if [ -f "$log.working" ]; then
    queued=${txt%%"$nl"*}
    waiting="$waiting${waiting:+$nl}$txt"
    items+=("$txt")
    op enqueue "$txt"
  fi
}

printf "\033[?2004h"
render
while :; do
  rd
  c=$byte
  if [ -z "$c" ]; then
    continue
  fi
  case $c in
    1b)
      rd
      n=$byte
      if [ -z "$n" ]; then
        [ -f "$log.working" ] && : > "$log.interrupted"
        real=""
        shown=""
        bash=0
      elif [ "$n" = 5b ]; then
        s=""
        while :; do
          rd
          b=$byte
          [ -z "$b" ] && break
          s="$s$b"
          case $b in 3[0-9a-f]) ;; *) break ;; esac
        done
        if [ -n "$VIEW" ]; then
          case $s in
            41) [ "$at" -gt -2 ] && at=$((at - 1)) ;;
            42) [ "$at" -lt 1 ] && at=$((at + 1)) ;;
          esac
          [ "$s" = 41 ] && s=""
        fi
        case $s in
          41)
            real=${waiting:-$said}
            shown=$real
            queued=""
            waiting=""
            for item in "${items[@]}"; do op popAll "$item"; done
            items=()
            ;;
          44)
            [ -n "$real" ] && after="${real: -1}$after"
            real=${real%?}
            shown=${shown%?}
            ;;
          337e) after=${after#?} ;;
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
      else
        # Bash may read the terminal's Enter as LF while in read -N mode.
        submit
      fi
      ;;
    7f)
      [ -z "$real" ] && bash=0
      real=${real%?}
      shown=${shown%?}
      ;;
    0b)
      case $after in
        *"$nl"*) after="$nl${after#*"$nl"}" ;;
        *) after="" ;;
      esac
      ;;
    15)
      last=${real##*"$nl"}
      real=${real%"$last"}
      shown=${shown%"$last"}
      ;;
    18)
      rd
      if [ "$byte" = 13 ]; then
        submit
        queued=""
        waiting=""
        printf '[send now]\n---\n' >> "$log"
      fi
      ;;
    0[0-8] | 1[0-9a]) ;;
    *)
      printf -v octal '%03o' "0x$c"
      printf -v ch '%b' "\\0$octal"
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
