<p align="center">
  <img src="assets/logo.svg" width="160" alt="tmux-harness logo: a terminal split into agent panes whose wires run into one connector">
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

Status: design phase, nothing to install yet. See the [design](docs/design.md).

## Features

- **Agent sessions.** Finds the agents in all tmux panes, with their session
  id and transcript, from agent hooks or the process tree.
- **States.** Working, needs you, done, idle or error, from structured agent
  APIs, hooks, OSC 7501 and screen rules.
- **Conversations.** Messages, thoughts, tool calls, diffs and plans as
  normalized items, from Codex's app-server, OpenCode's server or the agents'
  transcript files.
- **Input.** Prompts, approvals, answers to questions and interrupts, through
  the agent's API or hook where it has one, and the pane otherwise.
- **Events, not polling.** One daemon per tmux server follows tmux through
  control mode and hooks, and serves an event stream on a Unix socket.

## Documentation

| Topic | |
| --- | --- |
| [Design](docs/design.md) | Goals, architecture, event sources, adapters, schema, API and plan |

## License

GPL-3.0-only, see [LICENSE](LICENSE).
