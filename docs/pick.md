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
and the live pane on the right (below the list in a narrow terminal), the
filter line (always there, with a cursor) and a key bar. Both panels have rounded borders; the selected row has a coloured bar.

Each row shows a state glyph in colour (bell `needs input`, cross `error`,
check `done`, spinner `working`, circle `idle`), the agent's icon in its
colour, the window name (prefixed with its tmux session, in its own colour, when that is not `main`), the title (else the last two parts of the working
directory) and the time since the last state change. Sessions that need you
come first (`needs input`, `error`, `done`, `working`, `idle`), the most recently
changed first within a state. The list follows the daemon's event stream, and
the selection stays on its session when the order changes.

The right panel is the selected pane's actual screen, with its colours:
`tmux capture-pane -p -e -N` (`-N` keeps trailing spaces, which matter when a
TUI paints panels with a background colour), refreshed every 500 ms and at once when the
selection moves, cropped to the bottom of the panel. Its border takes the
agent's colour; the title shows the agent and the window name, the bottom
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
enter = "window"               # "window" (default) or "kitty"; see "Focusing a kitty window"

[[hosts]]
name = "nas"
```

The machine `pick` runs on is always listed and is skipped when a host entry
names it (the host name or the ssh destination, ignoring case, `user@` and the
domain). The list shows local sessions first, then each host's in config
order; every row has the host in a column, and the filter matches it too
(type `build waiting`).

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
-p -N -t PANE` through the same connection, every 500 ms while it is selected. The
agent's icon, colour and label are the ones the remote daemon reports.

**Enter** opens the local tmux window `@HOST` in the session of `--client`,
running `ssh -t -q HOST tmux attach -t =SESSION \; select-window -t =SESSION:N
\; select-pane -t PANE`, and selects it. Every ssh call of the picker, the
background listing and previews included, runs with `-q`, so a `ProxyCommand`
that reports its route on the terminal stays quiet. The window carries the window
options `@harness_remote` (the host) and `@harness_remote_session`. The next
time, any session of that host reuses the window: when it already shows the
same remote tmux session, `ssh HOST tmux select-window ... \; select-pane ...`
moves the remote selection and nothing else happens; for another remote
session the window's command is replaced. If ssh fails, the window waits for
Enter so the message stays readable.

**`Alt-Enter`** (or `Ctrl-o`) does the same as Enter with the local window above, whatever `enter`
says: the way out when a kitty window to focus does not exist.

### Focusing a kitty window

For a setup where each host already has its own kitty tab or window (say one
tab runs `ssh build` and attaches to tmux there), Enter can focus that window
instead of opening `@HOST`. It is off by default and set per host or for all:

```toml
[pick]
enter = "kitty"          # default for every host: "window" (default) or "kitty"

[[hosts]]
name = "build"
enter = "window"         # this host wins over [pick]
```

With `enter = "kitty"` and a picker whose tmux client is kitty
(`#{client_termname}` is `xterm-kitty`, or `#{client_termtype}` names kitty),
Enter does two things and leaves the local tmux alone: `ssh HOST tmux
select-window ... \; select-pane ...` selects the session's window and pane
on the host and prints its name (`#{host_short}`), then the picker asks kitty
to focus the window that shows that host's tmux. kitty needs `allow_remote_control yes` (`socket-only` does not accept
commands from the terminal). Any other terminal, or a failing
selection, takes the `@HOST` window as before.

The request is a kitty remote-control escape sequence, written to the tty of
the picker's own tmux client (not through tmux), so it travels through ssh to
the kitty the client runs in and drives only that kitty, the one you sit at.
Nothing waits for an answer:

```
ESC P @kitty-cmd {"cmd":"focus-window","no_response":true,"payload":{"match":"var:^harness_host$=^HOST$"},"version":[0,14,2]} ESC \
```

The window is found by its kitty user variable `harness_host`, which the
host's own tmux sets in the window of every client that attaches, with
`tmux-harness kitty-mark` from two hooks (put them in the tmux configuration
of every host that `pick` lists; the Home Manager module does with
`integrations.tmux.kittyFocus`, see [Nix](nix.md#integrations)):

```tmux
set-hook -ga client-attached 'run-shell -b "tmux-harness kitty-mark --tty #{q:hook_client} --host #{q:host_short}"'
set-hook -ga client-detached 'run-shell -b "tmux-harness kitty-mark --tty #{q:hook_client}"'
# optional, with `focus-events on`: also marks clients attached earlier
set-hook -ga client-focus-in 'run-shell -b "tmux-harness kitty-mark --tty #{q:hook_client} --host #{q:host_short}"'
```

`#{hook_client}` is the client's name, which is its tty (`#{client_tty}` is
already empty in `client-detached`). `kitty-mark` writes
`OSC 1337 ; SetUserVar=harness_host=BASE64 BEL` to the
client's tty (without `--host` it clears the variable); terminals without
user variables ignore it. The match is exact, so it does not depend on the
ssh name, the window title or how the window connected. A client attached
before the hooks were set has no variable until it attaches again (or, with
the `client-focus-in` hook, until its window gets the focus).

**Limitation.** The picker cannot see the answer, so when no kitty window
matches (no window attached to that host's tmux) the focus does nothing and
the pick appears to have no effect, though the host's tmux has already
selected the pane. Press `Alt-Enter` to open the local `@HOST` window instead.

**`Tab` (send)** goes to the remote daemon: `tmux-harness send` runs on the host
through ssh (the text travels on stdin), and the window is not switched.
`tmux-harness respond ID ACTION` answers an approval or dialog the same way
(`approve`, `option:N`, ...); the picker has no key for it yet.

### Commands used on the remote host

| Command | |
| --- | --- |
| `tmux-harness sessions [--json] [--socket PATH]` | The daemon's session list (with `--json` the raw `/v1/sessions?summary=1` answer, else tab-separated rows) |
| `tmux-harness status [--json] [--socket PATH]` | How the daemon is doing: uptime, whether tmux answers, sessions and connections to the agents' servers, who told each session's state, failures, resources; exits with 1 when something is wrong |
| `tmux-harness health [--web [SOCKET]] [--socket PATH] [--timeout S]` | Whether the daemon answers, or with `--web` the web UI: for a service monitor. Nothing but one request; exits with 1 when no good answer came in time (10 s) |
| `tmux-harness doctor [--report] [--socket PATH]` | What is not set up right, each with a suggested fix: socket, daemon, hooks, transcripts, connections, agent versions. Changes nothing; exits with 1 when it found a problem. With `--report`: JSON to give to somebody else, without private data |
| `tmux-harness panel open [--title T] -- CMD` / `panel close` | Run in an agent's pane: open (or reuse) or close that agent's panel (see [design](design.md#panels)) |
| `tmux-harness send [--socket PATH] ID [TEXT]` | Send a line; the text comes from stdin when omitted |
| `tmux-harness respond [--socket PATH] ID ACTION [--text T]` | Answer an approval or dialog |

They work locally too. Without `--socket` they use `$TMUX_HARNESS_SOCKET`, else
the socket of the current tmux server under `$XDG_RUNTIME_DIR` (`/run/user/UID`
when that is unset, as in an ssh command).

## Keys

Typing filters, as in fzf: every printable character goes to the filter line,
so no letter is a command. Every word of the filter must match a field (host,
agent, state, session, window, directory, title, prompt, last reply). The
selection goes back to the first match when the filter changes.

| Key | Action |
| --- | --- |
| any character | Add it to the filter |
| `Backspace`, `Ctrl-u`, `Ctrl-w` | Delete a character, clear the filter, delete the last word |
| `Enter` | Switch the tmux client to the pane and exit; for a session of another host, open its window or focus its kitty window (see [Other hosts](#other-hosts)) |
| `Alt-Enter`, `Ctrl-o` | Like Enter, but a session of another host always opens the local `@HOST` window |
| `Tab` | Send a line of text to the selected session, on any host; `Enter` sends, `Esc` cancels (`Ctrl-u` and `Ctrl-w` edit as in the filter) |
| `Up` `Down`, `Ctrl-p` `Ctrl-n`, `Ctrl-k` | Move |
| `PgUp` `PgDn` | Move by ten sessions |
| `Home` `End` | First and last session |
| `Shift-Up` `Shift-Down` (or `Alt-`) | Scroll the preview back and forward, three lines at a time; moving to another session shows the bottom again |
| `Esc` | Clear the filter; quit when it is empty |
| `Ctrl-c` | Quit |

### Mouse

The picker turns on mouse reporting and turns it off again when it exits, also
after a crash. `tmux display-popup` passes the mouse to a program that asks for
it.

| Mouse | Action |
| --- | --- |
| Click a session | Select it |
| Double-click a session (two clicks on the same row within half a second) | Enter it, like Enter |
| Wheel over the list | Move the selection |
| Wheel over the preview | Scroll the preview, three lines per notch |
| Click a key hint in the bottom line | Press that key |

With mouse reporting on, a terminal passes drags to the program; hold Shift to
select text instead (inside tmux, tmux takes the drag unless the popup is
used: hold Shift as well).

## Options

| Option | |
| --- | --- |
| `--socket PATH` | The daemon's socket. Default: `$TMUX_HARNESS_SOCKET`, else `$XDG_RUNTIME_DIR/tmux-harness/<name>.sock` with the name of the current tmux server (`default` outside tmux) |
| `--client NAME` | The tmux client to switch |
| `--list` | Print the sessions once as tab-separated rows and exit, for scripts. The configured hosts' sessions follow, with the host name as a seventh column; a host that does not answer is reported on stderr |

When the daemon does not answer, `pick` prints where it looked and how to
start it, and exits with status 1; inside tmux it waits for Enter first so
that a popup does not vanish with the message.
