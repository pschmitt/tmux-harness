# Development guidelines for tmux-harness

tmux-harness makes coding agents that run as TUIs in tmux panes observable and
drivable through a per-user daemon. Read [docs/design.md](docs/design.md)
before changing anything; update it when a decision changes.

- Rust. Build, test and lint on an `rworker` (see the `rworker` skill), not on
  an interactive machine.
- Agent formats change often: every parser and screen rule gets golden
  fixtures (transcripts, backend event logs, pane captures) per agent version.
- Experiments with tmux use a private server (`tmux -L NAME`), never the
  user's default socket.
- Keep `README.md` short (see the `readme` skill); details go to `docs/`.
- No private infrastructure details in this public repository.
- License: GPL-3.0-only.
