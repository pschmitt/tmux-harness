# Claude Code hooks

tmux-harness learns what a Claude Code session does from its hooks, and
answers its permission dialogs through one of them.

## Settings

In `settings.json` (user settings, or a file passed with `--settings`):

```json
{
  "hooks": {
    "SessionStart": [{"hooks": [{"type": "command", "command": "tmux-harness hook"}]}],
    "UserPromptSubmit": [{"hooks": [{"type": "command", "command": "tmux-harness hook"}]}],
    "PreToolUse": [{"matcher": "*", "hooks": [{"type": "command", "command": "tmux-harness hook"}]}],
    "PostToolUse": [{"matcher": "*", "hooks": [{"type": "command", "command": "tmux-harness hook"}]}],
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
entry is the blocking one: `--wait` holds the request until a client answers
it. Its `timeout` (seconds) is how long Claude lets the command run; the
command gives up on its own after `--timeout` seconds (default 540), a bit
earlier. Keep the two in that order.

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
