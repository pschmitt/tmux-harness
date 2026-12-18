# Session picker

`tmux-harness pick` is a full-screen picker of the agent sessions that
`tmux-harnessd` knows. It is a plain terminal UI that depends on no terminal
emulator, so it runs in `tmux display-popup` or in any terminal. It reads the
daemon's socket (`/v1/sessions`, `/v1/events`, the messages and send
endpoints) and discovers nothing itself, so the daemon must run.

## Binding

```tmux
bind-key b display-popup -E -w 90% -h 90% "tmux-harness pick --client '#{client_name}'"
```

`--client` names the tmux client that Enter switches. Without it, tmux chooses a
client itself, which is right when a single client is attached. The environment variable `TMUX_HARNESS_CLIENT` does the same.

## Layout

A compact header (count, sessions that need you), the session list on the left
and the live pane on the right (below the list in a narrow terminal), and a
key bar. Both panels have rounded borders; the selected row has a coloured bar.

Each row shows a state glyph in colour (bell `needs you`, cross `error`,
check `done`, spinner `working`, circle `idle`), the agent's icon in its
colour, `session:window`, the title (else the last two parts of the working
directory) and the time since the last state change. Sessions that need you
come first (`needs you`, `error`, `done`, `working`, `idle`), the most recently
changed first within a state. The list follows the daemon's event stream, and
the selection stays on its session when the order changes.

The right panel is the selected pane's actual screen, with its colours:
`tmux capture-pane -p -e`, refreshed every 500 ms and at once when the
selection moves, cropped to the bottom of the panel. Its border takes the
agent's colour; the title shows the agent and `session:window`, the bottom
edge the state, age and directory. When tmux cannot capture the pane, the
panel shows the tail of the session's last reply instead.

The glyphs are Nerd Font glyphs.

## Agent icons and colours

`pick` reads `$TMUX_HARNESS_CONFIG`, else
`${XDG_CONFIG_HOME:-~/.config}/tmux-harness/config.toml`. The file is optional
(built-in defaults cover claude, codex, agy and opencode, and claude-work and
claude-auto as variants) and `tmux-harnessd` reads the same file, to
recognise variants and to tell its clients how to draw them (see
[Configuration](design.md#configuration)). Entries are `[[agents]]` tables:

```toml
[[agents]]
id = "claude-work"        # required; an id that exists overrides the built-in entry
kind = "claude"           # the agent name the daemon reports
label = "Claude Work"
pane-agent = "claude-work" # value of the pane's @agent option: selects a variant
processes = ["claude"]
command = "claude-work"
icon = "..."              # a Nerd Font glyph
color = "#af87ff"         # #rrggbb
# also read by the daemon: args = ["--profile=*"], env = { VAR = "*pat*" }
```

A session matches, in this order, the entry whose `pane-agent` (or `id`) equals
the pane's `@agent` option, the entry whose `id` is the agent name, the entry
of that `kind` that is no variant, and the entry listing the agent among its
`processes`. Fields that an entry leaves out keep the default of the built-in
entry with the same `id`.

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
