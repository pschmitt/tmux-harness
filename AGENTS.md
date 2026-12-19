# Development guidelines for tmux-harness

tmux-harness makes coding agents that run as TUIs in tmux panes observable and
drivable through a per-user daemon. Read [docs/design.md](docs/design.md)
before changing anything; update it when a decision changes.

- Rust. Build, test and lint on an `rworker` (see the `rworker` skill), not on
  an interactive machine.
- Performance is a feature: the daemon runs all day next to the user's
  agents. Nothing polls when nothing changed: gate every periodic read (tmux
  captures, `/proc` scans, files, databases, `sqlite3` or other subprocesses)
  on a cheap change signal (pane activity stamps, inotify, mtime/size),
  batch tmux queries into one process, and keep timers few and slow when
  idle. When you notice waste (a fork per poll, a read whose input did not
  change, a busy timer), fix it in the same change or right after, and
  measure with `scripts/bench-idle.sh`; see "Performance" in
  [docs/design.md](docs/design.md).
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
