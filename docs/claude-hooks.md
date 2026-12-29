# Claude Code hooks

tmux-harness learns what a Claude Code session does from its hooks, and
answers its permission dialogs through one of them. With Home Manager,
[the module](nix.md#integrations) adds them, also those of Codex and agy.

## Settings

In `settings.json` (user settings, or a file passed with `--settings`):

```json
{
  "hooks": {
    "SessionStart": [{"hooks": [{"type": "command", "command": "tmux-harness hook"}]}],
    "UserPromptSubmit": [{"hooks": [{"type": "command", "command": "tmux-harness hook"}]}],
    "PreToolUse": [{"matcher": "*", "hooks": [{"type": "command", "command": "tmux-harness hook"}]}],
    "PostToolUse": [{"matcher": "*", "hooks": [{"type": "command", "command": "tmux-harness hook"}]}],
    "PostToolUseFailure": [{"matcher": "*", "hooks": [{"type": "command", "command": "tmux-harness hook"}]}],
    "PermissionDenied": [{"matcher": "*", "hooks": [{"type": "command", "command": "tmux-harness hook"}]}],
    "Interrupt": [{"hooks": [{"type": "command", "command": "tmux-harness hook"}]}],
    "Elicitation": [{"matcher": "*", "hooks": [{"type": "command", "command": "tmux-harness hook --wait", "timeout": 600}]}],
    "ElicitationResult": [{"matcher": "*", "hooks": [{"type": "command", "command": "tmux-harness hook"}]}],
    "PostModelSwitch": [{"hooks": [{"type": "command", "command": "tmux-harness hook"}]}],
    "Notification": [{"hooks": [{"type": "command", "command": "tmux-harness hook"}]}],
    "PreCompact": [{"hooks": [{"type": "command", "command": "tmux-harness hook"}]}],
    "PostCompact": [{"hooks": [{"type": "command", "command": "tmux-harness hook"}]}],
    "Stop": [{"hooks": [{"type": "command", "command": "tmux-harness hook"}]}],
    "StopFailure": [{"hooks": [{"type": "command", "command": "tmux-harness hook"}]}],
    "SessionEnd": [{"hooks": [{"type": "command", "command": "tmux-harness hook"}]}],
    "PermissionRequest": [
      {
        "matcher": "*",
        "hooks": [
          {"type": "command", "command": "tmux-harness hook --wait", "timeout": 600}
        ]
      }
    ]
  }
}
```

`tmux-harness hook` forwards the event to the daemon and returns within a
fraction of a second; it never fails and never prints. The `PermissionRequest`
and `Elicitation` entries are the blocking ones: `--wait` holds the request until
a client answers it. Its `timeout` (seconds) is how long Claude lets the command run; the
command gives up on its own after `--timeout` seconds (default 540), a bit
earlier. Keep the two in that order.

What each event gives the daemon:

| Event | Used for |
| --- | --- |
| `SessionStart`, `SessionEnd` | state; the pane is inspected again |
| `UserPromptSubmit`, `Stop`, `StopFailure` | state, the prompt, errors; `StopFailure` with `error: rate_limit` is a hit usage limit (`live.limitHit`) |
| `PreToolUse`, `PostToolUse`, `PostToolUseFailure` | state; `PostToolUse` of a long-running `Bash` call also prints a reminder to open a panel when the pane has none (once per turn, see design.md "Panel nudge"); a foreground `Bash` call in flight (by `tool_use_id`), which gates `canBackground` |
| `PermissionRequest` | the dialog (blocking with `--wait`; a subagent's returns at once, so that the terminal shows it) |
| `PermissionDenied` | the tool was refused: the turn goes on, a pending request is withdrawn |
| `Interrupt` | Esc or Ctrl+C ended the turn (Claude fires no `Stop`): idle or done |
| `Notification` | `permission_prompt` and `elicitation_dialog` set `waiting`; `quota_auto_resume_fired`, `_stale` and `_disabled` tell what Claude does about a limit |
| `Elicitation`, `ElicitationResult` | an MCP server asks the user: with `--wait` its form is offered to clients while nobody looks at the pane (for up to 120 s, then Claude's own form opens) |
| `PostModelSwitch` | the session's model (`to_model`) |
| `PreCompact`, `PostCompact` | compaction |
| any event | the common `permission_mode` |

`SubagentStop` and `SubagentStart` need no entry: they would not change the
main turn's state.

## Status line

The status line's JSON is Claude's only channel for the model, the context
window, the 5-hour and 7-day rate limits and the cost. `tmux-harness
statusline` forwards it to the daemon and runs your own status-line command on
the same input, printing its output unchanged:

```json
{
  "statusLine": {
    "type": "command",
    "command": "tmux-harness statusline -- /path/to/your-statusline-command"
  }
}
```

Without a status line of your own, leave out `-- ...` (the status line stays
empty besides Claude's own footer). A command that needs a shell can come from
the environment instead, `TMUX_HARNESS_STATUSLINE_COMMAND='your | pipeline'`
(run by `sh -c`) with `"command": "tmux-harness statusline"`. Keep the
`padding` and `refreshInterval` you use now. The daemon takes the model,
`tokens.contextPercent`, `tokens.cost`, `effort` and the limits from it: they win for
the session's model and for `GET /v1/usage` and the pace. It runs on every
redraw of Claude's status line, so it does one short connection to the local
socket (dropped after 100 ms, free when the daemon is down) and starts no
process besides your command. Its exit status is your command's.

## What happens

- The dialog in the TUI stays visible and usable while the hook waits. You can
  answer at the keyboard at any time.
- A client (the phone) sees the request as the session's `dialog`, with the
  command, URL or file, and answers with `approve`, `deny` or `option:N`. The
  answer goes back through the hook: allow runs the tool, deny reports a plain
  reason to the model, and Claude dismisses its dialog itself (the TUI shows
  "Allowed by PermissionRequest hook"). No keys are typed into the pane.
- An `AskUserQuestion` is answered the same way: the question's options are
  the dialog's options.
- If you answer in the TUI first, the daemon withdraws the request, which
  ends the hook with no output. The first answer wins; nothing runs twice.
- If the daemon is not running, the request is withdrawn, or nobody answers
  before the timeout, the hook exits 0 without output and the TUI dialog
  decides, as without the hook.

Sessions that started without the hooks still work: their dialogs are read
from the pane and answered with digit keys, and their state follows the
growth of the transcript (working while it changes, idle after it was quiet
for a few seconds). The hooks make both exact.

Claude runs hooks from its environment: `$TMUX_PANE` identifies the pane and
`$TMUX` the tmux server, which selects the daemon socket
(`$XDG_RUNTIME_DIR/tmux-harness/<tmux socket name>.sock`, or
`$TMUX_HARNESS_SOCKET`).

## Bash questions in bypass mode

In bypass-permissions mode Claude still asks before a command it cannot parse,
such as zsh's `for l in ${(f)lines}`, and before an `rm` that it takes for
critical or cannot analyze, such as `rm -f build/*` or `rm -rf "$(…)"`. No
allow rule answers that, and Claude's own switch for it
(`CLAUDE_CODE_EVEN_MORE_DANGEROUSLY_SKIP_PERMISSIONS`) has no effect while any
`PermissionRequest` hook is installed. The hook can say yes instead:

```json
{"type": "command", "command": "tmux-harness hook --wait --allow-bash-in-bypass", "timeout": 600}
```

It does so only in bypass mode, for the main agent and for subagents. You are
still asked when an `rm` in the command names `/`, a directory right below it (`/etc`), your
home, one of its parents, or, recursively or with `/*`, something right in your
home (`~/devel`). What a variable or `$(…)` expands to is not known to the hook,
so such an `rm` runs. The event does not say why Claude asks, so Bash `ask` rules
are answered too: use a `deny` rule for what must never run. Without the flag
nothing changes.

## Codex and agy

Both run the same `tmux-harness hook`. Where the daemon is connected to the
agent's own server, that says more; without a connection the hooks tell the state.
`tmux-harness doctor` names those that are missing.

Codex reads them from `~/.codex/hooks.json`, from `~/.codex/config.toml`, or from
`/etc/codex/requirements.toml` (managed; the others have to be trusted once with
`/hooks` in Codex):

```toml
[[hooks.SessionStart]]
[[hooks.SessionStart.hooks]]
type = "command"
command = "tmux-harness hook"

[[hooks.UserPromptSubmit]]
[[hooks.UserPromptSubmit.hooks]]
type = "command"
command = "tmux-harness hook"

[[hooks.PostToolUse]]
[[hooks.PostToolUse.hooks]]
type = "command"
command = "tmux-harness hook"

[[hooks.PermissionRequest]]
[[hooks.PermissionRequest.hooks]]
type = "command"
command = "tmux-harness hook"

[[hooks.Interrupt]]
[[hooks.Interrupt.hooks]]
type = "command"
command = "tmux-harness hook"

[[hooks.Stop]]
[[hooks.Stop.hooks]]
type = "command"
command = "tmux-harness hook"

[[hooks.SessionEnd]]
[[hooks.SessionEnd.hooks]]
type = "command"
command = "tmux-harness hook"
```

`PermissionRequest` only reports that Codex waits; the dialog is read from the
screen and answered with its keys. Codex says nothing when it was answered in the
terminal: the daemon notices that the dialog is gone.

agy reads `~/.gemini/config/hooks.json`:

```json
{
  "tmux-harness": {
    "SessionStart": [{"type": "command", "command": "tmux-harness hook"}],
    "PreInvocation": [{"type": "command", "command": "tmux-harness hook"}],
    "PostInvocation": [{"type": "command", "command": "tmux-harness hook"}],
    "PreToolUse": [{"matcher": "", "hooks": [{"type": "command", "command": "tmux-harness hook"}]}],
    "PostToolUse": [{"matcher": "", "hooks": [{"type": "command", "command": "tmux-harness hook"}]}],
    "Stop": [{"type": "command", "command": "tmux-harness hook"}]
  }
}
```
