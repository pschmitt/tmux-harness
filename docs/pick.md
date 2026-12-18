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

## Other hosts

`[[hosts]]` tables in the same config file add the agent sessions of other
machines to the list. Only `name` is required:

```toml
[[hosts]]
name = "build"                 # shown in the list; names the local window "@build"
ssh = "me@build.example.net"   # ssh destination; default: name (an ssh config alias works)
socket = "/run/user/1000/tmux-harness/default.sock"   # remote daemon socket, absolute on that host;
                               # default: $XDG_RUNTIME_DIR (else /run/user/UID) on the remote side
command = "tmux-harness"       # how the remote shell runs tmux-harness; default: tmux-harness
enabled = true                 # false leaves the host out

[[hosts]]
name = "nas"
```

The machine `pick` runs on is always listed and is skipped when a host entry
names it (the host name or the ssh destination, ignoring case, `user@` and the
domain). The list shows local sessions first, then each host's in config
order; every row has the host in a column, and the filter matches it too
(`/ build waiting`).

**Transport.** Plain `ssh`, nothing terminal-specific. Every host gets one
`ControlMaster` under `$XDG_RUNTIME_DIR/tmux-harness/ssh-%C`
(`ControlPersist=10m`, `BatchMode=yes`, `ConnectTimeout=10`), so the repeated
calls reuse one connection. Key authentication must work without a prompt.
`$TMUX_HARNESS_SSH` names another `ssh` program (arguments allowed, split on
whitespace). Each host is polled every 3 s on its own thread with a 15 s limit
(a first connection through a ProxyCommand or jump host can take seconds; later
calls reuse it), so a slow or dead host never blocks the interface. The remote
side needs `tmux-harness` and a running `tmux-harnessd`; the listing is
`tmux-harness sessions --json` there. A host that does not answer (no route, no
`tmux-harness`, no daemon, timeout) shows as a greyed-out line below the
sessions with the reason; its rows disappear after two failed polls in a row.

**Preview.** The live screen of a remote pane is `ssh HOST tmux capture-pane -e
-p -t PANE` through the same connection, every 500 ms while it is selected. The
agent's icon, colour and label are the ones the remote daemon reports.

**Enter** opens the local tmux window `@HOST` in the session of `--client`,
running `ssh -t HOST tmux attach -t =SESSION \; select-window -t =SESSION:N
\; select-pane -t PANE`, and selects it. The window carries the window
options `@harness_remote` (the host) and `@harness_remote_session`. The next
time, any session of that host reuses the window: when it already shows the
same remote tmux session, `ssh HOST tmux select-window ... \; select-pane ...`
moves the remote selection and nothing else happens; for another remote
session the window's command is replaced. If ssh fails, the window waits for
Enter so the message stays readable.

**`s` (send)** goes to the remote daemon: `tmux-harness send` runs on the host
through ssh (the text travels on stdin), and the window is not switched.
`tmux-harness respond ID ACTION` answers an approval or dialog the same way
(`approve`, `option:N`, ...); the picker has no key for it yet.

### Commands used on the remote host

| Command | |
| --- | --- |
| `tmux-harness sessions [--json] [--socket PATH]` | The daemon's session list (with `--json` the raw `/v1/sessions?summary=1` answer, else tab-separated rows) |
| `tmux-harness send [--socket PATH] ID [TEXT]` | Send a line; the text comes from stdin when omitted |
| `tmux-harness respond [--socket PATH] ID ACTION [--text T]` | Answer an approval or dialog |

They work locally too. Without `--socket` they use `$TMUX_HARNESS_SOCKET`, else
the socket of the current tmux server under `$XDG_RUNTIME_DIR` (`/run/user/UID`
when that is unset, as in an ssh command).

## Keys

| Key | Action |
| --- | --- |
| `Enter` | Switch the tmux client to the pane and exit; for a session of another host, open its window (see [Other hosts](#other-hosts)) |
| `j` `k`, arrows, `Ctrl-n` `Ctrl-p` | Move |
| `g` `G` | First and last session |
| `/` | Filter; every word must match a field (host, agent, state, session, window, directory, title, prompt, last reply). `Enter` keeps the filter, `Esc` clears it |
| `s` | Send a line of text to the selected session, on any host; `Enter` sends, `Esc` cancels |
| `q`, `Esc`, `Ctrl-c` | Quit (`Esc` clears an active filter first) |

## Options

| Option | |
| --- | --- |
| `--socket PATH` | The daemon's socket. Default: `$TMUX_HARNESS_SOCKET`, else `$XDG_RUNTIME_DIR/tmux-harness/<name>.sock` with the name of the current tmux server (`default` outside tmux) |
| `--client NAME` | The tmux client to switch |
| `--list` | Print the sessions once as tab-separated rows and exit, for scripts. The configured hosts' sessions follow, with the host name as a seventh column; a host that does not answer is reported on stderr |

When the daemon does not answer, `pick` prints where it looked and how to
start it, and exits with status 1; inside tmux it waits for Enter first so
that a popup does not vanish with the message.
