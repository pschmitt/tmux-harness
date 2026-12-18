# Session picker

`tmux-harness pick` is a full-screen picker of the agent sessions that
`tmux-harnessd` knows. It is a plain terminal UI that depends on no terminal
emulator, so it runs in `tmux display-popup` or in any terminal. It reads the
daemon's socket (`/v1/sessions`, `/v1/events`, the messages and send
endpoints) and discovers nothing itself, so the daemon must run.

## Binding

```tmux
bind-key b display-popup -E -w 90% -h 80% "tmux-harness pick --client '#{client_name}'"
```

`--client` names the tmux client that Enter switches. Without it, tmux chooses a
client itself, which is right when a single client is attached. The environment variable `TMUX_HARNESS_CLIENT` does the same.

## Columns

| Column | Content |
| --- | --- |
| State | `needs you`, `error`, `done`, `working` or `idle`, in colour |
| Agent | `claude`, `codex`, `opencode` or `agy` |
| Session:window | The tmux session and window name |
| Title | The session title, else the last two parts of the working directory |
| Age | Time since the last state change |
| Last | The last reply, else the last prompt |

Sessions that need you come first (`needs you`, `error`, `done`, `working`,
`idle`), the most recently changed first within a state. The list follows the
daemon's event stream, and the selection stays on its session when the order
changes. The lower pane previews the selected session's last reply.

## Keys

| Key | Action |
| --- | --- |
| `Enter` | Switch the tmux client to the pane and exit |
| `j` `k`, arrows, `Ctrl-n` `Ctrl-p` | Move |
| `g` `G` | First and last session |
| `/` | Filter; every word must match a field (agent, state, session, window, directory, title, prompt, last reply). `Enter` keeps the filter, `Esc` clears it |
| `s` | Send a line of text to the selected session; `Enter` sends, `Esc` cancels |
| `q`, `Esc`, `Ctrl-c` | Quit (`Esc` clears an active filter first) |

## Options

| Option | |
| --- | --- |
| `--socket PATH` | The daemon's socket. Default: `$TMUX_HARNESS_SOCKET`, else `$XDG_RUNTIME_DIR/tmux-harness/<name>.sock` with the name of the current tmux server (`default` outside tmux) |
| `--client NAME` | The tmux client to switch |
| `--list` | Print the sessions once as tab-separated rows and exit, for scripts |

When the daemon does not answer, `pick` prints where it looked and how to
start it, and exits with status 1; inside tmux it waits for Enter first so
that a popup does not vanish with the message.
