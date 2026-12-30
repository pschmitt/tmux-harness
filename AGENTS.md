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
- Feature parity across agents (Claude, Codex, OpenCode, agy): every feature
  the daemon offers for one agent (state, structured questions and approvals,
  model and mode switching, activity, artifacts, completions, resume, ...) is
  built for all of them in the same change, through each agent's own
  mechanism (hooks, app-server, server API; the screen only as a last
  resort, see below). Where an agent cannot do
  it, document why in docs/design.md and degrade cleanly; never leave it out
  silently.
- The page is the Chat View of TermuxPP too (`sessions.chat.engine: web` there, by the library `android/shell`), and
  TermuxPP's native one gets repairs only from now on. New features are built once, here. A change to the
  library or to what page and app say to each other (`Message.kt`, `lib/native.svelte.ts`) has to work with both apps, and
  with a page or an app that is older.
- Reading the pane is the last resort. Every piece of information (state,
  dialogs and questions, drafts, errors and retries, compaction, background
  jobs, model, usage) comes first from the agent's structured channels: its
  hooks and their payloads, its transcript or rollout files, its server or
  app-server API and event stream, its status-line input, its own state
  files. A screen rule is allowed only where no such channel carries the
  fact, or as a fallback while the structured source is missing (an agent
  started without hooks); then say so in the code and in the per-agent table
  of docs/design.md, match only the agent's own UI lines (never prose the
  agent wrote), and replace it as soon as the agent offers a channel.
- Agent formats change often: every parser and screen rule gets golden
  fixtures (transcripts, backend event logs, pane captures) per agent version.
- Never query OpenCode's `/api/provider`, `/config` or `/config/providers`
  (CLI `opencode api` or HTTP): they return resolved provider options, API
  keys included. Model lists come from `opencode models` or `/api/model`.
- Experiments with tmux use a private server (`tmux -L NAME`), never the
  user's default socket.
- Web UI, in every place and in the same change:
  - No native dropdowns: never `<select>` or `<datalist>`, whose lists ignore
    the theme. Use `Select.svelte`, with icons for its options where there are
    any (an agent's logo in its colour, a folder, a computer).
  - Texts use the standard short terms of Android's settings and well-known apps:
    "Default", "Position", "Check for updates automatically", never phrasings
    of one's own ("Usual", "Place", "Look for updates by itself"). A noun phrase or
    an imperative; a hint of one short line, only where it is needed. The same
    thing has the same name in the page, the app and the docs.
  - Settings have an icon in each row, an agent its logo, and what changes the look or
    a gesture a live preview (`SettingsPreview.svelte`).
  - Buttons have an icon before their label, above all those that act (Start,
    Resume, Save, Cancel, Close). The same action has the same icon
    everywhere. Exceptions: numbered answers, breadcrumbs and pieces of text.
  - A computer's name has `HostIcon.svelte` before it, never another icon.
    Only sentences and tooltips name one without.
  - Every dialog closes on a press outside of it; `lib/outside.ts` does that
    for all of them.
  - Every dialog looks the same: `class="window"` with the title in `.head`, and
    `CloseButton.svelte`, the round X in the top right corner, last in it. On a
    phone it comes from below. Menus, the search and the image viewer have their
    own frame, the latter two with the same X. The settings are a page of their own
    on a phone, as Android's are, with Back at the top left instead of the X.
- Keep `README.md` short (see the `readme` skill); details go to `docs/`.
- The logo is `assets/logo.svg`; Circus and the README use it. Browser tabs have
  `web/public/favicon.svg`: the same mark, but without the tile and a little
  wider, so that it fills the 16 px of a tab. Change both together, and the
  number behind the favicon's address (`index.html`, `auth.rs`).
- No private infrastructure details in this public repository.
- Pictures in the docs come from `scripts/web-e2e/shots.py`, which invents all
  that is on them, never from a real setup. Take them anew when the web UI has
  changed visibly.
- License: GPL-3.0-only.
