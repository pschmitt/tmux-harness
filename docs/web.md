# Web UI

`tmux-harness-web` shows the daemon's conversations in a browser: the sessions
with their states, the conversation live, a composer, approvals and questions,
and starting, closing and reopening conversations. Every tmux window, with an
agent or without, also opens as a [terminal](#terminals). The agents keep running in
tmux, as with every other client.

It is a client like the TermuxPP Chat View and a process of its own, so the
daemon stays free of a user interface and of network listeners.

```text
browser --TLS, login--> reverse proxy --Unix socket--> tmux-harness-web --Unix socket--> tmux-harnessd
```

**Whoever reaches the page can run commands as you**, through any agent. Keep
it on a private network and behind a login.

## Running it

It listens on a Unix socket only, never on a TCP port, which every local user
could open:

- **By systemd socket activation**, for a reverse proxy: the socket belongs to
  the proxy's user with mode 0600, and the service runs as the user whose tmux
  it shows.
- **By itself**, on `$XDG_RUNTIME_DIR/tmux-harness-web.sock` (`--socket`), for
  this user alone. From another machine:
  `ssh -L 8080:/run/user/1000/tmux-harness-web.sock HOST`, then open
  `http://localhost:8080`.

| Option | |
| --- | --- |
| `--daemon PATH` | the daemon's socket (default `$XDG_RUNTIME_DIR/tmux-harness/default.sock`) |
| `--tmux PATH` | the tmux server's socket, for terminals (default: tmux's own default) |
| `--host NAME` | a host name the page is opened under; repeatable. Loopback names always work |
| `--user NAME` | let in only this user, as the proxy names it in `Remote-User`; repeatable |

The proxy must pass `Host` unchanged and WebSocket upgrades through, and must
set `Remote-User` itself, so that no client can.

## What the gateway checks

- **`Host`** is a known name: a foreign name that resolves to this machine (DNS
  rebinding) gets nothing.
- **`Origin`** is the page's own for every POST and WebSocket. Browsers do not
  keep a foreign page from opening a WebSocket; this does.
- **`Remote-User`**, with `--user`.
- **The route** is one the page uses. Agent hooks, tmux client commands and
  the rest of the daemon's API are not reachable.
- Cookies and other headers of the login never go on to the daemon.

The page's Content-Security-Policy allows its own scripts only. Answers are
rendered as Markdown and sanitized, HTML in them is shown as text, and images
from elsewhere are not loaded. What the daemon serves is sandboxed when opened
on its own.

## The page

Svelte and TypeScript in `crates/tmux-harness-web/web`, built by Vite and
embedded in the binary (`build.rs`). `cargo build` works without Node and then
embeds a note instead of the page; the Nix package builds both.

- The list follows `GET /v1/events`. An open conversation loads its latest page
  from `/messages` and follows `/ws` from that offset, so a reconnect loses
  nothing; items change in place by id.
- Tool bodies arrive shortened (`compact=1`) and are fetched when opened.
- A prompt has an `operationId`. When the answer to a send is lost, the page
  asks `/v1/operations/{id}` rather than sending again. A prompt that failed
  goes back into the composer, except when it may have arrived.
- An answer to a dialog names its `dialogId`, so it cannot reach a later one.

The start page is the board: every window with a wire to the host, in the
colour of its state, and signals on the wires of those that work or wait.

| Key | |
| --- | --- |
| `Ctrl`/`⌘` `K` | the palette: go to a conversation, change the theme, turn the bell on |
| `Alt` `↑` / `↓` | the conversation above or below |
| `Alt` `N`, `Alt` `H` | a new conversation, History |
| `/` | the prompt |

The bell rings when an agent needs an answer or is done, with a notification
while the page is hidden. Theme, light or dark, and the bell are kept per
browser. Nothing moves for those who ask their system for less motion.

Agents and the programs in terminals have the icons TermuxPP gives them
(`lib/programs.ts`), an agent's in its colour from the daemon's configuration.

## Terminals

A terminal is a tmux client of its own: the gateway runs `tmux` in a
pseudo-terminal and passes the bytes over a WebSocket to xterm.js.

- **It leaves the other clients alone.** Its client gets a session grouped with
  the one the window is in, so it has a current window of its own, and
  `ignore-size`, so the window keeps its size. *Fit window* lifts that until it
  is pressed again.
- The grouped session has the option `@harness_viewer` and
  `destroy-unattached`: the daemon does not list its panes a second time, and
  it goes when the browser does. A browser that says nothing for 90 s is taken
  for gone.
- After a lost connection the page connects again to the same window.
- What is copied in tmux (OSC 52) lands in the browser's clipboard. Programs
  cannot read the clipboard. `Ctrl` `Shift` `C` copies the selection.
- On a touch screen a drag scrolls, and a row of keys has what its keyboard
  lacks. The page's shortcuts are off while a terminal has the keyboard.

| Route | |
| --- | --- |
| `GET /term/windows` | all windows. tmux tells of no changes without a client, so the page asks when it has a reason to |
| `POST /term/windows` | `{"session": "$0"}`: a new window with a shell |
| `GET /term/{window}/ws?cols=&rows=` | binary messages are keys and output; `{"resize": {"cols", "rows"}}` and `{"fit": true}` are text |

## Tests

`npm run check` and `npm test` check the page, and `scripts/web-e2e/run.sh`
drives all of it in a browser against a stub agent.

Not built yet: more than one host, panels, uploads,
completion, and switching model and mode.
