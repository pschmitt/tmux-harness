<p align="center">
  <img src="assets/logo.svg" width="160" alt="tmux-harness logo: a carabiner around a prompt, its gate a terminal cursor">
</p>

<h1 align="center">tmux-harness</h1>

<p align="center">
  Structured access to the coding agents running in your tmux panes.
</p>

Claude Code, Codex, OpenCode and friends run best as their own TUIs in tmux.
tmux-harness watches those panes and gives other programs, such as a phone
chat view, a structured view of them: which agents run where, what state each
is in, their conversation as items, and a way to send prompts and answer
permission prompts, while you keep using the TUI.

Status: `tmux-harnessd` serves the TermuxPP chat view (it was `tpp-chatd`);
the event stream, the hook and the structured agent backends are next. See
the [design](docs/design.md).

![The web UI: conversations of several computers, one of which needs an answer](docs/images/start.png)

## Features

- **Agent sessions.** Finds the agents in all tmux panes, with their session
  id and transcript, from agent hooks or the process tree.
- **States.** Working, needs input, done, idle or error, from structured agent
  APIs, hooks, OSC 7501 and screen rules.
- **Conversations.** Messages, thoughts, tool calls, diffs and plans as
  normalized items, from Codex's app-server, OpenCode's server or the agents'
  transcript files.
- **Input.** Prompts, approvals, answers to questions and interrupts, through
  the agent's API or hook where it has one, and the pane otherwise.
- **Quick chats.** `tmux-harness ask "..."`, or the web UI, asks an agent in the
  background, in a scratch folder; it closes by itself a day after it is done.
- **Web UI.** `tmux-harness-web` shows the conversations in a browser, answers
  prompts and questions there and opens any tmux window as a terminal; it
  belongs behind a login (see [Web UI](docs/web.md)).
- **Session picker.** `tmux-harness pick` lists the agent sessions in a
  full-screen terminal UI, for `tmux display-popup`: sorted by who needs input,
  with a preview of the last reply, a filter and a way to send a line. It
  lists the sessions of other hosts too, over plain `ssh`.
- **Resume.** `resume` finds a recorded conversation of any agent, also a
  closed one, by title, folder or message text and opens it again with the
  agent it belongs to. Clients of the daemon do the same through
  `GET /v1/history` (see [Resume](docs/resume.md)).
- **Agent variants.** One config file names variants of an agent (a Claude
  with another config directory, a wrapper) by process, arguments,
  environment or pane option, with a label, icon and colour that the
  picker and the daemon's clients use, and the agents a client can start.
- **Usage pace.** `GET /v1/usage` tells per agent how far the weekly usage is
  ahead of a linear burn, from the daemon's own numbers or a Home Assistant
  entity, and `usage.updated` pushes changes.
- **Background clients.** `POST /v1/clients/suspend` and `/resume` stop and
  restart the tmux clients of the caller's own SSH connection, so a phone in the
  background gets no redraws; `/ignore-size` and `/use-size` keep it from
  sizing the windows of other terminals (see the design doc).
- **Panels.** `tmux-harness panel open -- CMD` opens a live pane (a log, a
  build) next to the agent's own; clients list it on the session and stream
  its screen read-only, with a Stop that sends Ctrl-C. `panel diff`, `image`,
  `file` and `progress` open a diff, an image, a file or a step-by-step
  progress view the same way (one panel per kind).
- **Events, not polling.** One daemon per tmux server follows tmux through
  control mode and hooks, and serves an event stream on a Unix socket.

## Install

With Nix, add the flake and import its module, for NixOS or Home Manager
(`homeManagerModules.default`, without `user`):

```nix
# inputs.tmux-harness.url = "github:pschmitt/tmux-harness";
imports = [ tmux-harness.nixosModules.default ];
services.tmux-harness = {
  enable = true;
  user = "alice";
};
```

See [Nix](docs/nix.md) for the web UI, more hosts and all options.

## Quick start

```sh
tmux-harnessd &                                    # listens on a Unix socket only
sock=$XDG_RUNTIME_DIR/tmux-harness/default.sock
curl -s --unix-socket "$sock" http://h/v1/sessions # the agents in your tmux panes
```

Add `tmux-harness hook` to the agents' hook configuration; it reports each
event to the daemon. For Claude Code, `tmux-harness hook --wait` on
`PermissionRequest` also lets clients answer its permission dialogs, see
[Claude hooks](docs/claude-hooks.md). On a long-running `Bash` call without a
panel, the hook also reminds Claude and Codex to open one (once per turn;
`TMUX_HARNESS_NO_PANEL_NUDGE=1` turns it off).

To reach it from another machine, forward the socket over SSH
(`LocalForward /path/local.sock /run/user/UID/tmux-harness/default.sock`).

## Documentation

| Topic | |
| --- | --- |
| [Design](docs/design.md) | Goals, architecture, event sources, adapters, schema, API and plan |
| [Production readiness](docs/reliability.md) | Reliability, performance budgets and hardening roadmap |
| [Nix](docs/nix.md) | The NixOS and Home Manager modules, with examples and their options |
| [Claude hooks](docs/claude-hooks.md) | The settings entries, how permission requests are answered and cancelled |
| [Resume](docs/resume.md) | The `resume` command: picker, filters, options and where conversations are found |
| [Web UI](docs/web.md) | `tmux-harness-web`: running it behind a proxy, what it checks, how the page works |
| [Android app](docs/android.md) | The web UI as an app: what it adds, how it signs in, building it |
| [API for apps](docs/app-api.md) | Pairing an app with the web UI, and the one connection it holds |
| [Speech to text](docs/speech.md) | Optional: dictation with a recognizer of your own |
| [Session picker](docs/pick.md) | `tmux-harness pick`: layout, keys, agent icons and the tmux binding |

## License

GPL-3.0-only, see [LICENSE](LICENSE).
