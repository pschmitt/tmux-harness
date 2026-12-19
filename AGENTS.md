# Development guidelines for tmux-harness

tmux-harness makes coding agents that run as TUIs in tmux panes observable and
drivable through a per-user daemon. Read [docs/design.md](docs/design.md)
before changing anything; update it when a decision changes.

- Rust. Build, test and lint on an `rworker` (see the `rworker` skill), not on
  an interactive machine.
- Agent formats change often: every parser and screen rule gets golden
  fixtures (transcripts, backend event logs, pane captures) per agent version.
- Never query OpenCode's `/api/provider`, `/config` or `/config/providers`
  (CLI `opencode api` or HTTP): they return resolved provider options, API
  keys included. Model lists come from `opencode models` or `/api/model`.
- Experiments with tmux use a private server (`tmux -L NAME`), never the
  user's default socket.
- Keep `README.md` short (see the `readme` skill); details go to `docs/`.
- The logo is `assets/logo.svg`; Circus and the README use it.
- No private infrastructure details in this public repository.
- License: GPL-3.0-only.
