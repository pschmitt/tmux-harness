# Design

Status: draft, nothing implemented yet. This document records the decisions
and the spike results the implementation starts from.

## Goal

tmux-harness makes the coding agents that run as ordinary interactive TUIs in
tmux panes observable and drivable by other programs: which agents run where,
what state each is in, their conversation as structured items, and a way to
send prompts, answer permission prompts and questions, and interrupt them.

The first client is the chat view of [TermuxPP](https://github.com/pschmitt/termuxpp),
which talks to the daemon directly; the daemon replaces TermuxPP's
`tpp-chatd`. Other clients, such as
[tmux-agentbar](https://github.com/pschmitt/tmux-agentbar) or notification
scripts, can use the same events later.

The human keeps working in the TUI. The harness never replaces it: whatever a
client does must show up in the TUI, and whatever the human does in the TUI
must show up in the clients.

### Non-goals

- **Headless sessions.** Sessions always start as a TUI in a tmux window, never
  as an ACP, Agent SDK or `codex app-server --stdio` child without a terminal.
  The terminal is half of the workflow.
- **Other multiplexers.** tmux only. The core does not abstract the
  multiplexer.
- **A user interface in the daemon.** Clients draw; [`tmux-harness pick`](pick.md)
  and the [web UI](web.md) are two, each a process of its own.
  The [Android app](android.md) is not a third: it shows the web UI's page, and
  adds only what a browser does not let a page do. For notifications while it is
  closed it is one of the [apps](app-api.md) that hold the gateway's stream open.
- **Network listeners.** The daemon listens on a Unix socket only, never on
  a TCP port. Reaching it from elsewhere goes through SSH, which forwards a
  local Unix socket to the remote one (`LocalForward /local.sock
  /remote.sock`); no TLS, tokens, relay or pairing in the daemon. The
  socket's file mode is the access control. The web UI's gateway keeps to that:
  it listens on a Unix socket too, and TLS is a reverse proxy's. It signs users
  in itself with OpenID Connect, or leaves that to the proxy as well.

## Where it comes from

Today the pieces are spread over two projects:

- `tmux-agentbar hook` turns agent hook events into the pane options
  `@agb_state` and `@agb_prompt`, and runs `@agb-on-state-change`, which
  TermuxPP uses for notifications.
- `tpp-chatd` finds agent panes by walking `/proc` under every pane, reads each
  agent's transcript (Claude and Codex JSONL, the agy brain directory, the
  OpenCode SQLite database), scrapes `capture-pane` for open menus, drafts,
  attachments and errors, and sends input with `send-keys` and
  `paste-buffer`.

That works, but:

- every chat connection polls tmux every 750 ms, and every session listing
  walks all of `/proc`, so cost grows with clients times sessions;
- the transcript path is guessed from `/proc/PID/fd`, the agent's own session
  files or the working directory, while the hooks already know it;
- agent detection exists twice (agentbar's command names, chatd's process
  walk);
- approvals are answered by typing into the TUI's dialog, although Claude,
  Codex and OpenCode offer structured ways.

tmux-harness takes over all of `tpp-chatd`.
The phone-facing parts of `tpp-chatd` (image uploads, the directory picker,
file viewing, usage meters) become part of the daemon
instead of a separate process in front of it: fewer moving parts, one
process to run and debug. They stay a separate module, so the agent layer does
not depend on them. tmux-agentbar keeps its look but no state of its own: it
reads the daemon's `GET /v1/sessions` when `@harness-on-state-change` pokes it
(see step 6 of the [Plan](#plan)).

### What tpp-chatd serves today

The checklist for the migration: the daemon serves all of this, unchanged,
until the app has moved to the event stream.

**Transport.** HTTP and WebSocket on `127.0.0.1:7502` (or a Unix socket with
`--socket`; a bearer token is required off loopback), run as a systemd user
service. The phone reaches it only through SSH: its ssh configuration forwards
`$PREFIX/tmp/tpp-chatd-<host>.sock` and TCP 7502 to the host's
`127.0.0.1:7502` whenever it connects. The app finds every
`tpp-chatd-*.sock`, plus its `chat-url` setting (default
`http://127.0.0.1:7502`), queries them all and merges the sessions by host.

**Endpoints**, all under `/v1`, all but `health` behind the token:

| Endpoint | Used for |
| --- | --- |
| `GET /health` | host name, version, the build's source `revision`, and `unknownCodexMethods`: what a newer Codex app-server sent that this daemon does not know (absent when nothing) |
| `GET /sessions[?summary=1]` | session list, the app's answer for a host without a live event stream (a TCP endpoint, or before the stream is up); with `summary=1` titles, last snippet and quick options for the session sheet and the Live Update notification, from the cache the event stream maintains (no transcript is parsed per request) |
| `POST /sessions/new` | start an agent in a new tmux window (bootstraps a tmux session if none runs); with an `operationId` only once, see [Sending twice](#sending-twice); with `quick` aside, with `prompt` a first question (see [Quick chats](#quick-chats)) |
| `POST /sessions/{id}/keep` | make a quick chat a conversation like the others |
| `GET /starts/{id}` | what became of a start with that `operationId` |
| `POST /sessions/{id}/close` | close an agent: kill its pane (its window when it is the only pane) and return a token to reopen it (see [Closing and resuming](#closing-and-resuming)) |
| `POST /sessions/{id}/move` | move the session's tmux window: reorder it, or take it into another tmux session (see [Moving a window](#moving-a-window)) |
| `POST /sessions/resume` | reopen a closed session from that token |
| `GET /agents` | the configured agents a client can start (new in the harness) |
| `GET /dirs` | folder picker for new sessions |
| `GET`, `POST /usage` | usage meters (the agents' own numbers, custom commands) and the weekly pace, see [Usage pace](#usage-pace) |
| `POST /usage/{agentId}/reset` `{operationId,available,id?}` | use a saved reset of the account's limits, see [Saved resets](#saved-resets) |
| `GET /sessions/{id}/messages` | paged history with byte offset, pending draft and attachments; supports `ETag`/`If-None-Match` (`304`), and opt-in `?compact=1` / `?maxBody=N` |
| `GET /sessions/{id}/items/{itemId}` | fetch one full, un-compacted transcript item on demand (for expanding truncated items from `?compact=1` / `?maxBody=N`); supports `ETag`/`If-None-Match` (`304`) |
| `GET /sessions/{id}/ws` | live items after an offset, drafts and errors; draft and send from the phone; supports opt-in `?compact=1` / `?maxBody=N` |
| `GET /status` | `health`, and uptime, sessions per agent with how many of them its server tells about, the state of each session with its source, event clients, memory, threads and open files (`tmux-harness status`); asks neither tmux nor an agent |
| `GET /operations/{id}` | what became of a send, see [Sending twice](#sending-twice) |
| `POST /sessions/{id}/send` | send a prompt (with uploaded images); 200 with the delivery (below), or the error JSON of [Sending a prompt](#sending-a-prompt) |
| `POST /sessions/{id}/upload` | upload an image or file from the phone: the raw body, `Content-Type` and `X-Filename`; limited to 250 MiB (axum's default of 2 MB refused photos), over it 413 `upload exceeds the 250 MiB limit`. The body is read once into one buffer, hashed and written from the blocking pool |
| `POST /sessions/{id}/respond` | approvals and quick options as keys |
| `POST /sessions/{id}/queue/send` `{id?}` | hand queued prompts to the running turn, see [Sending now](#sending-now) |
| `POST /sessions/{id}/queue/take` `{id?,operationId?}` | take queued prompts back to edit them, see [Taking back](#taking-back) |
| `POST /sessions/{id}/focus` | switch tmux to the session's window |
| `GET /sessions/{id}/file` | a file the transcript mentions (`path:line` allowed) |
| `GET /panes/{pane}/file` | the same for any tmux pane, agent or not (`%` of the pane id URL-encoded as `%25`); relative paths resolve against the pane's current directory, `~/` against the daemon's home |
| `GET /images/{id}` | images extracted from transcripts or uploaded |

**Wire protocol of the chat streams** (what the app depends on; the daemon's
shared followers keep it byte-compatible). Frames are JSON objects with
camelCase keys.

`GET /sessions/{id}/ws?offset=N`, WebSocket, text frames. Server to client:

- `{"type":"item","item":ITEM,"byteOffset":B}`: a transcript item. First the
  replay, then live. With `offset=0` (or none) the replay is the last 50
  items; with `offset=N>0` it is every item produced by a transcript line
  that ends after byte N (items that changed in place are sent again), so a
  reconnect with the last seen `byteOffset` loses nothing. All replay frames
  carry the transcript's offset at connect time; a live frame carries the
  offset after the batch it belongs to. Items of one batch keep their order.
  For OpenCode `byteOffset` counts items, not bytes.
- `{"type":"ready","byteOffset":B}`: once, after the replay.
- `{"type":"draft","text":S,"attachments":[...],"chips":[{"marker":"[Image #7]","image":ID|null}]}`:
  the unsubmitted prompt and
  staged attachments in the pane. `chips` has one entry per `[Image #N]` in
  `text` (empty without any; additive, older daemons omit it). The chips of the
  composer are aligned in order with the image paths the daemon pasted into the
  pane (its own-draft log) and each path is mapped back to the id of the upload
  (`/v1/images/{id}`); `image` is `null` when the chip cannot be resolved, e.g.
  an image pasted in the terminal, which exists only in the agent's memory
  until the prompt is sent. Only worked out for a draft that holds a chip. Sent right after `ready` if there is any,
  then whenever either changes (not for 450 ms after the client sent a
  `draft` and 500 ms after a `send`, so the client's own typing is not echoed).
- `{"type":"state","state":S|null,"prompt":S|null,"modal":S|null,"dialog":D|null,"paneError":S|null,"canBackground":true,"compacting":true}`:
  the agent state, the open interactive menu, the open approval dialog (see
  [Dialogs](#dialogs)) and a pane error (left out while the transcript tells
  of the error itself, see [Errors](#errors)). Sent when any of the five differs
  from what this connection last sent (initially all null, so a first frame
  follows the `ready` if any is set). `dialog` is additive: clients that do
  not know it ignore it. With a dialog open the state is `waiting`, also when
  no hook said so. `canBackground` is present (as `true`) only while a
  foreground command can be moved to the background, see [Run in
  background](#run-in-background); it counts as a sixth field for "differs".
  `compacting` is present (as `true`) only while the agent compacts the
  conversation, see [Compaction](#compaction); a seventh field for "differs".
- `{"type":"error","code":S,"message":S,"phase":P,"duplicateRisk":B}`: answer
  to a failed `send` or `draft`; see [Sending a prompt](#sending-a-prompt)
  for the codes, the phases and what `duplicateRisk` means. The `state`
  frame also carries `queued` (the agent holds prompts sent while it works) and,
  when it holds some, `queue`: what they say, oldest first (at most 20, each cut
  after 4000 characters), `sendNow` when they can be handed to the running
  turn (see [Sending now](#sending-now)) and `takeBack` when they can be edited
  (see [Taking back](#taking-back)).
- `{"type":"sent","delivered":B,"confirmedBy":S,"queued":B,"steered":B,"verified":B}`:
  answer to a `send` that went through (additive: older clients ignore it).
  The answer to a `send` with an `operationId`, this one or the `error`, has it too.
- Ping every 20 s. If the session had no transcript when the connection
  opened, the stream starts as soon as one appears, with all of its items.

Client to server: `{"type":"draft","text","clearFirst","replaces"}` types into the pane
without Enter; `{"type":"send","text","images":[ids],"clearFirst","replaces","force"}` sends
(uploaded images as file paths, one per line before the text), refused with
`modal_open` while a menu is open (a `send` is answered with `sent` or `error`
once the agent took the prompt, off the connection's loop, so drafts and
pane updates keep flowing meanwhile); `{"type":"respond","action","text"}` sends
the keys of a quick option; `POST /sessions/{id}/respond` takes the same
`action`. Actions: `approve`, `deny`, `escape`, `answers` (all questions of an
`AskUserQuestion` at once, with `answers`; see Claude approvals), `interrupt` (stops the running
turn of a Codex thread attached through the app-server, else Escape), `keys`
(with `text`), `background` (see [Run in background](#run-in-background)) and
`option:N` (N a digit 1 to 9), which presses that digit in the pane: a numbered
dialog selects the option at once. With a numbered dialog open, `approve`
means its first option and `deny` its "No" option (else the last one) instead
of typing `y` or `n`.

`GET /sessions/{id}/messages?limit=L&before=C`: `items` is the slice
`[max(0,min(C,total)-L), min(C,total))` of all parsed items (L defaults to 50,
at most 500), `nextCursor` its start when above 0, plus `total`, `byteOffset`,
`session`, `pendingPrompt`, `pendingAttachments` and `pendingChips` (the `chips`
of the pending draft, see the `draft` frame; omitted when empty).

- `turns=N` extends the page back to the N-th of the user's prompts, still at most
  500 items: most items of a working agent are tool calls, so a fixed number of
  items may hold no conversation at all. `limit` stays the least.
- `beforeId=ID` names the item at `before`, the oldest one the client has. A cursor
  is a position, and positions mean something else once the transcript was replaced
  or shortened. If another item is there, the page ends before the item with that
  id; if no item has it, the answer is `410` and the client starts over from the
  newest page. Without `beforeId` the position is taken as it is.
  Most ids are counted per transcript (`u-12`), so a rewritten file can hold the
  same id again: a client that reloads also compares the items' timestamps.
- `compact=1` / `maxBody=N` (opt-in, capability `"compact-items"`): truncates
  `ToolCall.input`, `ToolCall.output`, `Diff.diff` and `Shell.output` to at most
  `N` characters (`compact=1` defaults to 256; `0` omits the body) and sets
  `inputTruncated` / `outputTruncated` / `diffTruncated` (`true`, omitted when
  false). Clients fetch the full item on tap via
  `GET /v1/sessions/{id}/items/{itemId}`. Also accepted on
  `GET /v1/sessions/{id}/ws`.
- `ETag` / `If-None-Match` (`304 Not Modified`, capability `"etag"`): supported
  on `/v1/sessions`, `/v1/agents`, `/v1/sessions/{id}/messages`,
  `/v1/sessions/{id}/items/{itemId}`, `/v1/sessions/{id}/file`,
  `/v1/panes/{pane}/file`, `/v1/panels/{pane}/content` and `/v1/images/{id}`
  (images include `?w=` in the ETag and send `Cache-Control: public, max-age=31536000, immutable`).
- HTTP `gzip` compression: compressible `200 OK` responses (`application/json`,
  `text/*`, `image/svg+xml`, at least 512 bytes) are gzip-compressed when the
  client sends `Accept-Encoding: gzip`, with `Vary: accept-encoding` and a weak
  `ETag` (`W/"..."`, which `If-None-Match` still matches for `304`).
- `deltas=1` on `GET /v1/sessions/{id}/ws` (opt-in, capability `"item-deltas"`):
  in-place updates of previously sent items emit
  `{"type":"item.append","id":ID,"field":"markdown"|"text","from":N,"delta":S,"byteOffset":B}`
  for growing `assistant`/`thinking` text, or
  `{"type":"item.patch","id":ID,"patch":{...},"byteOffset":B}` for `tool_call`,
  `diff` and `shell` changes (eliding identical re-emissions and falling back to
  a full `item` frame otherwise). Each delta applies to the last version sent on
  **this** WebSocket connection (reset on transcript retarget), not to whatever
  a separate `/messages` fetch may have loaded; `from` is the UTF-8 byte length
  of the base text the delta appends to, so clients can skip or resync when
  their local copy differs.
- `deflate=1` on `GET /v1/sessions/{id}/ws` and `GET /v1/events` (opt-in,
  capability `"ws-deflate"`): every JSON frame is a binary message, and all of
  a connection together are one raw deflate stream, flushed after each frame;
  the text of a frame ends with a newline. The web UI asks for it. It costs the
  daemon about 300 KB per such connection.
- Older daemons ignore these.

**Image chips.** Claude Code shows an image in its composer as `[Image #N]`.
Besides `images`, a `user` item whose `text` holds such chips and that carries
images has `chips: [{"marker":"[Image #N]","image":ID|null}]`: the k-th
distinct chip, in text order, is the k-th image of the item (when the counts
differ what aligns in order is mapped, the rest is `null`). `images` stays as
it is, for older apps.

**Replaced ids.** The id of a pane's session can change (a new OpenCode TUI
starts as `opencode:pane-N` and gets its session's id when that exists; see
`session.replaced` under [Daemon API](#daemon-api)). Every `/v1/sessions/{id}/...`
request (messages, events, ws, send, upload, respond, model, close, focus,
file) for an id that was replaced in the last 10 minutes and is not a live id
answers with a redirect hint instead of a bare 404:

```json
{"error":"replaced","replacedBy":"opencode:ses_..."}
```

The status stays 404 for clients that know nothing of the hint; a chain of
replacements leads to the newest id. After 10 minutes the id is unknown again.

**Consumers in the app:** the Chat View (everything above) and the agent Live
Update notification. The app takes session lists, summaries included, from
`/v1/events` and polls `/sessions?summary=1` (the notification at most every
1.2 s) only for a host whose daemon does not announce `summaries`.

**Not from tpp-chatd:** agent states and the notifications themselves. The
hook of tmux-agentbar writes `@agb_state`, `@agb-on-state-change` runs the TermuxPP tmux
plugin's `notify.sh report`, which writes a private `OSC 7769;tmux-windows`
sequence to the attached terminals; the app reads it from the terminal
stream. That path needs no daemon and no forward, and stays.

The daemon drops the TCP listener and the token. The phone's ssh
configuration forwards a socket instead of a port, for example
`$PREFIX/tmp/tpp-chatd-%n.sock` to `/run/user/UID/tmux-harness/default.sock`
(the remote path must be absolute, so the configuration names the host
user's UID). The app's discovery already prefers forwarded sockets; the
`chat-url` fallback becomes unused. One daemon per tmux server means one
socket per server, forwarded the same way.

## Prior art

| Project | Model | Take from it |
| --- | --- | --- |
| [Moshi](https://github.com/rjyo/homebrew-moshi) (closed daemon, public [API docs](https://github.com/rjyo/homebrew-moshi/blob/main/docs/api.md)) | TUI in tmux, hooks report to a daemon, chat view from native transcripts, input through the multiplexer | One event stream as the only source of state, HTTP for commands; verify a permission prompt against the pane before notifying; hold a queued prompt while a question is pending |
| [agent-deck](https://github.com/asheshgoplani/agent-deck) (Go, MIT) | TUI in tmux, hooks while fresh, pane scraping otherwise | Golden corpus of pane captures for the screen rules |
| [Orca](https://github.com/stablyai/orca) (MIT) | Own PTYs, structured chat through SDKs, hooks plus OSC 7501 plus screen rules | Declarative per-agent screen rules (`src/main/runtime/agent-state-rules/*.json`); precedence hooks, then OSC, then screen rules |
| [Paseo](https://github.com/getpaseo/paseo), [agent-of-empires](https://github.com/agent-of-empires/agent-of-empires), [happy](https://github.com/slopus/happy) | Spawn agents headless through ACP, Agent SDK or app-server | Timeline item types; ACP cannot attach to a running TUI |

No reusable transcript library and no vendor-neutral session schema exist.
ACP's `session/update` vocabulary is the closest common language, so the
harness schema uses it.

## Architecture

```text
 agent TUI (claude, codex, opencode, agy, ...) in a tmux pane
   |  hooks: tmux-harness hook [--wait]
   |     forwards each event to the daemon
   v
 tmux-harnessd  (one per tmux server)
   - tmux event source: a 2 s `list-panes` poll, hook events, explicit rescans
   - hook socket: events and blocking permission requests
   - transcript followers (inotify)
   - structured backends: Codex app-server, OpenCode server
   - session registry, state machine, normalized items
   - mirrors the state to @harness_* pane options, runs @harness-on-state-change
   - phone module: uploads, directories, files, usage
   |  Unix socket, forwarded over SSH:
   |     WebSocket event stream + HTTP commands
   v
 clients: TermuxPP chat view, tmux-harness CLI, tmux-harness-web (browsers), tmux-agentbar
```

### Components

- **`tmux-harness hook`**: called by the agents' hook configuration with the
  event JSON on stdin. Writes the pane options, forwards the event to the
  daemon if it runs, and never fails or prints anything for ordinary events.
  With `--wait` (Claude's `PermissionRequest`) it blocks for the daemon's
  decision; see [Approvals](#input-and-approvals).
- **`tmux-harnessd`**: the daemon. One process per tmux server: the control
  client, the hooks and the pane ids all belong to one server, and `-L`
  servers are separate worlds. The daemon is named after the server's socket
  (`default` unless `-L` or `-S` is used), started by a systemd user unit
  template (`tmux-harnessd@default`) or on demand by the hook and the CLI,
  which find it from `$TMUX`. Clients that care about several servers (the
  phone already aggregates several sockets and hosts) connect to each.
- **`tmux-harness`** CLI: `pick`, `sessions`, `send`, `respond` today (thin
  clients of the daemon, for scripts, tests and `pick`'s remote hosts); `show
  SESSION`, `events` (JSON lines) and `interrupt` are planned.
- **`tmux-harness-core`** library: schema, agent adapters and transcript
  parsers, without the daemon's I/O, so they are tested on fixtures.

See [Production readiness](reliability.md) for the hardening roadmap and
performance acceptance criteria. The daemon takes an exclusive advisory lock
beside its Unix socket before starting background work, and only removes a
stale socket when no listener answers. The default socket directory is mode
0700; an explicitly supplied socket path uses its existing parent permissions.

**Supervision** (`supervise`). A panic ends no more than what it happened in:

**Watchdog** (`watchdog`). A lock that is never released or a call that never
returns is not a crash. A thread of its own looks every 5 s whether the registry's
loop and the async runtime went on; after 3 minutes without a sign of one of them
the daemon finishes its requests, if it still can, and exits with status 1 for the
service manager. The looks are counted, so a suspended laptop is not a stuck
daemon, and tmux that does not answer is none either: its commands end at their time
limit and the loop goes on. Not systemd's `WatchdogSec`: the daemon also runs
without systemd.

- One pass of the registry or of a backend, or one connection to an agent's server:
  it is logged and counted (`passFailures`), and the next pass runs or the
  connection is opened again.
- The manager of the summaries or of one agent's backend (Codex, OpenCode, agy): it
  is started again alone, after 1 s, then 2, 4, up to 60 s, and after 1 s again once
  it ran for five minutes. Until then `failedWorkers` names it, and
  `workerRestarts` counts.
- The follower of a transcript, the poller of a pane or its screen, the watcher of the
  usage: it alone is started again with the same delays, and its subscribers stay.
  agy's log directory is watched again when it is made anew, or once there is one.
- The registry, on which everything else builds: when it ends, or after five
  passes in a row that panicked, the daemon finishes the actions it is working on
  and exits with status 1. The service manager starts a new one, and should do so with
  growing pauses (systemd: `RestartSteps`, `RestartMaxDelaySec`). Without one,
  the next client that finds no daemon starts it.

A tmux that does not answer is none of these: see "Asking tmux".

**Warnings and errors** (`failure_log`) are counted by their place in the code. One
place writes at most five a minute, the count goes on (`logged` in `GET /status`).
`tmux-harness doctor --report` prints a report for somebody else from a fixed list of
fields: states, counts and versions, no host names, paths, titles, prompts or messages.

**What the daemon keeps** has a limit or goes with what it belongs to:

| What | Limit |
| --- | --- |
| Images out of transcripts | 64 MiB in memory, then 512 MiB in files that only the user may read (`.from-transcripts` in the upload directory, left-overs go after a day), the oldest first |
| Uploads being received | 250 MiB each, 4 at a time, 10 minutes each |
| Uploaded files | none: they are the user's, and transcripts name them |
| Followers, file watches, pane pollers | one per transcript, directory or pane, gone with the last subscriber |
| Facts, summaries, compactions, hook state | per pane, gone with it |
| Updates for a slow client | 1024 events or 256 transcript updates, then it gets a snapshot |
| Outcomes of sends | 256, for an hour |
| Clients | none: only the user reaches the socket |

**Versions.** The app, the CLI on other hosts and the daemon are upgraded separately,
so each has to work with an older and a newer other side:

- New fields, events and endpoints may come at any time. A client ignores what it
  does not know and does without what is missing.
- What a client must know before it relies on it gets a name in `capabilities` of
  `GET /health`. An older daemon has no such list: it has none of them. Where a
  wrong guess does harm the answer itself is unambiguous too: an unknown send is a 404
  with `operation_unknown`, a daemon without `/operations` gives a 404 without it.
- `protocol` (now 1) goes up only when an older client would misread an answer or do
  harm. A client that meets a higher number than it knows says that it needs an update.

**Servers the daemon starts outlive it.** `opencode models` (the model list)
starts the user's shared OpenCode server when none runs, and opening the first
window starts the tmux server. Under systemd both would stay in the cgroup of the
daemon's service and be killed with it, agents included. Such commands therefore
run in a scope of their own (`systemd-run --user --scope`) wherever systemd makes
one. Elsewhere, e.g. on a TermuxPP host, whose services run under runit, they get
a session of their own (`setsid`), out of reach of a signal to the daemon's
process group. See `scope` in the core library.

## Event sources

### tmux

Spike result (tmux 3.8): a control-mode client only gets `%output` and
format subscriptions for the session it is attached to, but it gets
structural notifications for all sessions (`%sessions-changed`,
`%unlinked-window-add`, `%unlinked-window-close`, `%unlinked-window-renamed`,
`%session-window-changed`, `%window-pane-changed`, `%pane-mode-changed`).
Pane splits and kills in other sessions, and pane option changes, produce
nothing.

**Control mode was evaluated and dropped.** It needs a client attached to a
session, so the daemon would own a hidden one (`_harness`). A hidden session
becomes tmux's default target: with the real session created first, an
untargeted `tmux new-window` or `tmux attach` (for instance after a reboot,
when the daemon starts before the user) lands in `_harness`. That regression
is not worth the latency it saves.

So the daemon combines:

1. **A poll, every 2 s by default**: one `tmux list-panes -a` with the pane, window and
   session ids, the pid, the current command and path, and the `@harness_*`
   options. Structural changes (windows and panes added, closed or renamed,
   sessions changed) and agents started in an existing shell (the pane's
   current command changes) show up in it at most 2 s late. Only new panes,
   panes whose pid or current command changed, and panes already holding a
   session with an unresolved id are inspected again, from their own process
   subtree (`/proc/PID/task/TID/children`), never by walking all of `/proc`;
   that walk happens once, at startup. When tmux reports no server, the registry
   is emptied. A failed query keeps the last known sessions and backs off.
   Discovery never starts a tmux server or keeps one alive. The same listing
   carries each pane's activity stamp (see [Performance](#performance)); the
   poll slows to 5 s after 30 s without any change in any pane while nobody
   follows a pane, so the worst latency of a structural change after a long
   quiet is 5 s.
2. **Hook events**: the daemon applies the agent's state and re-inspects the
   pane on `SessionStart`, `SessionEnd` or an unknown pane; see
   [State](#state).
3. **Explicit rescans**: `POST /v1/sessions/new` and a lookup of a session
   that is not known rescan at once.

Later, **tmux hooks** (`after-split-window`, `after-kill-pane`, `pane-exited`,
`session-closed`, `window-linked` and so on, set at a fixed index so reloading
replaces them, each running `run-shell -b` to poke the daemon) could cut the
latency of structural changes to milliseconds without a hidden session. They
fork once per event, which is fine for structural changes.

4. **`capture-pane` only when the screen changed**: when a client opens a
   session, when a state rule needs the screen and the pane's activity stamp
   changed, or when a send needs the menu check. The activity signal is
   `#{window_activity}` (with the history size and the cursor) from the pane
   listing; see [Performance](#performance).

#### Asking tmux

Every tmux command goes through `run::Tmux` in the core library, which returns the
output or a `TmuxError`:
`NoServer`, `Failed` (tmux refused), `TimedOut`, `Busy` or `Spawn`.

- A command may take 5 seconds. Then tmux is killed and reaped. Its output is
  capped at 8 MiB; the rest is read and dropped, so the command cannot block on it.
- At most four background queries run at a time. Waiting for a place counts against
  the limit (`Busy`). Writes, and queries somebody waits for, need no place.
- A `query` that timed out may be repeated. A `write` may not: the server can have
  the command already. Its outcome is unknown, and the caller says so or looks at
  the pane first.
  So a window whose `new-window` timed out is not made a second time, a close whose
  `kill-pane` timed out answers 502 and keeps its resume record, and a paste that
  timed out is remembered as the daemon's own text for the next send.
- Other commands (git, sqlite3, `date`, the agents' CLIs) go through `run::Tool`
  with a limit of their own (5 to 60 seconds). At the limit the whole process group
  is killed, except for a CLI that may leave a server behind (`scope`).
- `run_batch` keeps what several commands sent as one printed before tmux refused
  one of them, so only the rest is asked again.
- Only `NoServer` means that there are no panes. After any other error they are
  unknown, and "could not ask" is never passed on as "not there". Batched
  captures keep completed sections after an ordinary tmux refusal and retry
  only missing panes. A timeout, busy runner, missing server, spawn failure or
  output cap stops the batch without per-pane fanout. User-action captures
  bypass the background slots; registry and panel-stream captures use them.

While the registry's listing fails, the sessions, panels and dialogs stay as last
known. `/v1/health` says `tmux: "stale"` with `staleSeconds`, an explicit rescan
fails (HTTP 503 for an unknown session, not 404), and the poll backs off from 2 to
30 seconds. The first answer ends that; `NoServer` is an answer and removes the
sessions.

#### Shutdown

On SIGTERM or Ctrl-C the daemon stops accepting and waits up to 10 seconds for the
requests without an answer and for the prompts and dialog answers it is typing,
whether they came over HTTP or a WebSocket, so that a send does not end between its
paste and its Enter (`shutdown`). Open streams do not count: their clients reconnect.

### Moving a window

`POST /v1/sessions/{id}/move` with exactly one of `{"before": "<session id>"}`,
`{"after": "<session id>"}` and `{"index": N}` reorders the session's tmux
window, so the order a client shows is the order of tmux's own status line,
window picker and sidebars. `before`/`after` name another session, whose window
is the anchor; `index` is the position (0 is first, clamped to the last) among
all windows of the tmux session, not just agent windows. The answer is
`{"moved": true, "windowIndex": 3}`; `moved` is false when the window was in
place already (or the anchor is the same window).

- The move is a chain of `tmux swap-window -s W -t NEIGHBOUR`, one per
  neighbour passed, in a single tmux command. Swapping only exchanges indices
  between two windows, so the other windows keep their relative order,
  `renumber-windows` (on or off) and gaps in the numbering make no difference,
  nothing is created or killed and the active window stays (selected again by id: which window `swap-window` leaves current is not stable across flags and versions). `move-window -a/-b`
  was not used: it shifts every later window up by one (and needs tmux 3.2).
- Never across tmux sessions unless asked (below): an anchor in another tmux
  session is 409. Neither body nor placement given, or several: 400. Unknown
  session or anchor: 404 (with the `replaced` hint as everywhere).
- A window holding several agent panes moves as a whole.
- Every window between the old and the new place got a new index: the daemon
  rescans at once, so each affected session is published as `session.updated`
  (new `windowIndex`) without waiting for the poll.

**Into another tmux session** of the same server: the body also names it,
`{"tmuxSession": "$1"}`. Alone, the window goes to its end; with `before`,
`after` or `index` the placement counts there, and an anchor must be in it
(409). Naming the session's own tmux session is the same as leaving it out,
except that it alone means "to the end". Older clients never send the field, so
nothing changes for them.

- One tmux command: `move-window -d -s OLD:@W -t NEW:LAST+1` (`-t NEW:` would
  fill the first gap), the swaps of a reorder, then `select-window` for the
  window that was current there. The current window of the old session stays,
  unless it is the one that leaves. Given `-s`, `move-window` leaves a gap
  even with `renumber-windows` on, so the old session then gets a
  `move-window -r` in the same command.
- Window and pane ids survive, so the conversation keeps its id, state, pane
  options, hooks, transcript and panels. The rescan publishes
  `session.updated` with the new `tmuxSession`, `tmuxSessionName` and
  `windowIndex`.
- 404: no such tmux session, or it is a viewer of the web UI
  (`@harness_viewer`). 400: not a session id (a name would be a target
  pattern).
- 409, with the reason as the body: the window is the last of its tmux session,
  which tmux would close, detaching the clients on it; the two sessions are
  grouped (they show the same windows); the window is linked into the target
  already; the window is no longer in the session. A group with other members
  follows its windows. These are checked on one `list-windows -a` just before
  the move; a window that closes in between is not guarded against.
- For another host see the next section.

### Moving to another host

Two daemons and somebody between them, the [web gateway](web.md#to-another-computer).
Nothing here is on its list of what a browser may ask for.

| Request | At | Does |
|---|---|---|
| `GET /v1/sessions/{id}/transfer` | source | `host`, `title`, `busy` (`working`, `waiting` or absent), `tasks` that run, `kind`, `agent`, `conversation`, `cwd`, `bytes`, `folders` (`path`, `bytes`, `files`), `repo` (`root`, `remote`, `branch`, `head`, `dirty`, `dirtyCount`, `unpushed`), `moving` when somebody moves it, `tree` (see [The project's git state](#the-projects-git-state)). `?brief=1`: only the first four. `protocol` is 3 for what is described here; the gateway refuses a daemon with less than 2, and one with less than 3 for a conversation without a window |
| `POST /v1/transfers/check` | target | of `kind`, `agent`, `conversation`, `cwd`, `repo`, `tree`: whether the `agent` is configured, the conversation `open` here, the `directory` there, the place of the project `vacant`, its `commit` (`same`, `newer`, `other`, `none`), what would become of the `tree`, and `protocol` |
| `POST /v1/sessions/{id}/transfer/state` `{to, phase, arrived, by}` | source | says how far it is, see [While it moves](#while-it-moves), and answers with `moving` as it is now. `phase: null`: it is over. `by` names the move: 409 `moving` while another one has the conversation |
| `POST /v1/sessions/{id}/transfer/archive` `{with, tree}` | source | the archive, with those of the `folders`, and with `tree` (`{have, clone}`) the project's git state; `x-tmux-harness-length` is the transcript's length. 409 `busy` during a turn |
| `POST /v1/transfers[?move=TOKEN][&clone=1][&keep=1]` | target | takes the archive, clones the project if asked to and its folder is missing, puts everything in place and opens the conversation; answers with the session. `keep=1`: does not open it, see [Without a window](#without-a-window) |
| `POST /v1/transfers/arrival` `{move}` | target | `state`: `none`, `arriving`, `starting`, `asking` (with the `question`), `running`, `kept` (all of it is there and stays closed) or `ended` (with `status` and the last lines, `said`); see [Arriving](#arriving) |
| `POST /v1/transfers/abandon` `{move}` | target | takes away what that move put there |
| `POST /v1/transfers/settled` `{move}` | target | it stays: forgets the receipt |
| `POST /v1/sessions/{id}/transfer/done` `{to, length}` | source | closes the window as `close` does. 409 `changed` when the conversation went on after `length` |

The archive is a gzipped tar: `manifest.json`, `agent/…` (below the agent's
directory), `with/N/…`, `commits`, `tree/…` and an empty `end`, without which it was cut off. All of
it is read and checked before anything is written. Only the places of that one
conversation are taken, whatever the archive says, and files are written beside
their place and renamed. A copy that is there already, from before the
conversation left, is kept in `replaced/` of the state directory for 30 days.
In the extra folders a newer file wins; nothing is deleted.

| Agent | What goes |
|---|---|
| Claude | `projects/DIR/ID.jsonl`, `projects/DIR/ID/` (subagents, long results), `file-history/ID/` |
| Codex | the rollout in `sessions/`. Subagents have rollouts of their own, which stay |
| OpenCode | `opencode session export` and `session import --directory`; the model is set through the server afterwards. Child sessions stay |
| Antigravity | `conversations/ID.db` (copied with `VACUUM INTO`, as the last steps may only be in its log), `brain/ID/`, `annotations/ID.pbtxt` |

The extra folders are those that the transcript names and that exist: the
conversation's scratch folder in `/tmp/claude-UID/`, and folders directly in
`~/.cache/agents/`, where agents put what is too large for `/tmp`. Claude's
project memory stays, as it belongs to the project.

A remote is only passed on if it is `https`, `ssh` or `user@host:path`, and
without a password in it. The clone is made beside its place and renamed when
the commit is checked out.

The source leaves the note `moved/ID` ("to HOST at TIME") in
`$XDG_STATE_HOME/tmux-agents/`. `tmux-agents` does not open such a conversation
again after a reboot, and `GET /v1/history` tells it as `movedTo`. Opening it
here again, or its return, removes the note.

Codex's shared app-server keeps a thread loaded and locked for a while after its
window closed, so the conversation could not come back meanwhile. `done`
therefore has it unload the thread: `thread/archive`, then `thread/unarchive`.

#### The project's git state

What git does not have over there goes along (`tree.rs`), so that the
conversation finds the project as it left it:

- **Commits** that the target lacks, as a thin pack. The target says which ones it
  has (`have`: its `HEAD` and up to 200 branches); for a clone it is what the
  source knows of the remote.
- **What is not committed**: changed and new files as they are on the disk, so no
  filter runs over them, and the names of deleted ones. What git ignores stays,
  as do changes in submodules, in repositories within this one and in files that
  cannot be read. What was staged arrives changed, but not staged.

Nothing changes in the checkout here. The one over there is only touched when that
loses nothing, else all of it stays and the user is told why beforehand:

| The checkout there | |
|---|---|
| is at the same commit, or at an earlier one on the same branch | is fast-forwarded (`reset --keep`), then the files are written |
| is ahead | only the files, and only when no newer commit changes one of them |
| has changes that are not committed, other commits, another branch, a merge or rebase under way | stays as it is |
| has a file that git does not know by the name of one that comes | keeps its own; the rest arrives |
| was cloned by this move | becomes the same as here, branch included |

It is decided twice, by `check` and again when the archive is there (409 `tree`).

A conversation that comes back would find what it had left behind uncommitted, and
could never bring its changes. So each departure gets a name, and `trees/ROOT.json`
in the state directory has the names of all that a checkout contains, and the size
and time of the files as they last left. An archive carries these names. Files
that are still as they left, in a checkout whose last departure is among them, make
way for the newer ones; a copy is kept in `replaced/` for 30 days. Changed since,
they count as changes of the checkout's own.

The receipt has all of it before it is done: the commit before, the files put
there, what made way and the index. `abandon` puts the checkout back, but leaves
everything as it is when somebody worked in it since.

The project's hooks do not run for this. More than 5000 changed files do not go, and
a checkout more than 5000 commits behind counts as one with other commits.
Daemons that know of it have `tree` in their answers; with an older one the gateway
leaves the project out and says what stays.

#### While it moves

The source knows of the move from the gateway, which repeats
`transfer/state` every 15 seconds and at each step. The session then has
`moving`: `to`, `phase` (`waiting`, `copying`, `cloning`, `starting`, `asking`,
`closing`), `bytes`, and where known `total`, `rate` (bytes a second) and
`arrived` (the session over there). The bytes are counted by the daemon as it
packs, before compression; the total is the sum of the file sizes, taken before
the first one is read. OpenCode's export and Antigravity's database have no
size until they are written, which they are before the first byte goes out.
It goes out with the session like any other field, at most once a second.

| Phase | Refused with 409 `moving` | The pane |
|---|---|---|
| `waiting` | prompts, the queue, mode, model and effort, closing, shelving | takes input |
| all others | those, answers and stopping | `select-pane -d` |

Answers are allowed while it waits, as the turn could not end without them; for
the same reason the terminal stays usable then.

The user's tmux says so too: `pane-border-status top` and a format with the
progress, on that window alone. What the window had before is in its options
`@tmux_harness_border_status_was` and `…_format_was`, and the move itself in the
pane's `@tmux_harness_move`, so a daemon that starts again takes it up, and
puts everything back when it is over. The line changes at each step and every
5 seconds at most, as it redraws the user's terminals.

With [two gateways](web.md#two-gateways) each could start one, so the lock belongs to the
move that `by` names: another one is refused, and does not end it. `GET …/transfer` says
`moving` meanwhile, so the second gateway refuses before it asks the user anything.
After a restart the daemon does not know the name, and the next one to call has it.

The lock is a lease of 3 minutes. When the gateway falls silent for longer, the
source gives the conversation free by itself. The only timer is the one of a
move that runs.

#### Arriving

The gateway writes each move and its step to `moves.json` in its state
directory before it takes the step, and after a start goes on from there. Every
request can be repeated:

- The target keeps a receipt per move, `transfers/receipts/TOKEN.json` in its
  state directory, written before what it speaks of: the files put in place,
  what was set aside for them, the clone and the pane. `arrival` answers from
  it, whoever asks.
- A copy that was cut off has no `end` and is thrown away. The same move
  arriving again first undoes what it did before, so there is never a second
  window.
- The old window is closed only after `arrival` said `running`, and only if the
  transcript has the length it had when it was copied.

`running` means that the agent shows the conversation, as its own channels say
(Claude's session file, Codex's rollout, Antigravity's open database). OpenCode
does not tell which conversation its window shows; there, 20 seconds without a
question or an end count.

An agent that does not know the folder yet asks whether to trust it before it
shows the conversation. The daemon there answers that with yes: the user has
trusted this project for this conversation on the host it comes from. It does so
once, only in the window that the move opened, and only when exactly one option
says so in words (`Dialog::trusting`). This holds for all agents. Folders are not
trusted for any other start.

Any other question, and this one when it is still there 10 seconds later, is
`asking`: the dialog of an ordinary session of that host, which the user answers
there. The gateway waits up to 6 hours for it.

The window over there is opened with `remain-on-exit`, so an agent that ends at
once leaves its last lines, which go into the message and the log. A pane that
is still there never counts as ended. The option goes when the move is over.

After a failure or *Cancel*, `abandon` closes that pane, removes the files that
the move wrote and puts back what it had set aside. A clone is only removed if
nothing in it changed. When the other host is away by then, the gateway tries for
10 minutes, and again at its next start or when the move is tried again.

#### Without a window

Shelved and recorded conversations move in the same steps, of all four agents.
The gateway says that it is one (`?closed=1` for `transfer`, `archive` and
`done`, `"closed": true` in `state`), because a daemon that has just started does
not know yet what is open. The id is the one its session had. When it was opened
here meanwhile, or runs in a terminal outside of tmux, the answer is 409
`opened`; the move then fails and the copy is taken away.

- There is no turn to wait for, so it begins with `copying`. There is no pane
  either: no lock and no line in tmux. Opening it here and taking it off the shelf
  are refused with 409 meanwhile. This hold is only in memory; after a
  restart of the daemon it is back when the gateway tells the next time, within
  a second while it copies and 15 seconds later on.
- An item of the shelf has `moving` like a session, and `shelf.changed` tells it
  to everybody. A recorded one is in no list that is followed, so the gateway's
  own `GET /moves` has its progress (`copied`), which it gets by asking once a
  second while such a one is copied.
- A shelved one lands on the shelf there, with its name, pin, last words, model
  and the time it was shelved. A recorded one is only recorded there, and opened
  if the user wants that (then it goes on like any other: `starting`, `asking`).
  The receipt has what was put on the shelf, so `abandon` takes it off again.
- `done` writes the note `moved/ID` and takes it off the shelf here. Said twice,
  it answers the same.
- Codex, OpenCode and Antigravity need no agent running for it on either side;
  OpenCode's export and import are run as commands.
- A daemon without this (`protocol` 2, or one that knows no shelf at all) is
  refused before anything is copied, as the conversation would be opened there.

#### From an app

A paired app moves conversations under `/app/v1/moves`, with the page's own
handlers ([app-api.md](app-api.md#moves)); the page's paths stay closed to it. The
token could tell every agent what to do before, so this gives it no new power
over a host. The app's stream carries the list of moves, with the reason of a
failure, so that it need not ask. A failure is told of for a day, or until
somebody dismisses it on the page or in an app. An `id` is never used twice, as
clients remember those they dismissed.

### Closing and resuming

`POST /v1/sessions/{id}/close` closes an agent for a client's "swipe away,
undo" gesture. The daemon records what resuming needs, then runs
`tmux kill-pane` (a window's only pane takes the window with it; the
transcript stays on disk, so the conversation survives). It drops the session
from the registry at once, so `session.removed` is published without waiting
for the poll. The answer:

```json
{"resumable": true, "resume": "<token>", "label": "Fix the login bug"}
```

`label` is the session's title, else its window name. `resume` is an opaque
token of a record in `closed.json` under the state directory
(`$TMUX_HARNESS_STATE_DIR`, else `$XDG_STATE_HOME/tmux-harness`, else
`~/.local/state/tmux-harness`; mode 0600), so a daemon restart keeps it.
Records expire after 24 hours. Before killing the pane, the daemon writes
and syncs the recovery record by atomic rename, with a separate permanent
`closed.json.lock` serializing writers across daemon instances. No lock is
held across a tmux call. A contended store lock times out after 2 seconds;
corrupted data is quarantined in `closed.json.corrupt` and the store recovers.
If saving fails, the close still works and the token
is kept in memory; `X-Tmux-Harness-Resume-Volatile: true` indicates that the
token may be lost on daemon restart. A record holds the agent kind and entry (the
variant), the entry's command, the directory, the agent's own conversation id,
the model the session answered with, the tmux session name and the window's
name and index.

A session is **not resumable** (`"resumable": false`, no `resume`) when its
conversation id is not known **exactly**: the daemon never resumes "the latest
conversation of the directory". It is closed all the same. A failing
`kill-pane` answers 502, withdraws the recovery record and leaves the session
alone. If the daemon stops before learning the outcome, the saved record
survives. Discovering that record when the close response was lost is future
operation recovery work; the daemon does not automatically resume it. The id is taken from
what the daemon follows for that pane:

- Claude Code, Codex, Antigravity: the id of the registry's session, which the
  daemon resolved from the agent's own process (Claude: its per-process
  session file; Codex: the rollout the app-server attach or the process has
  open; Antigravity: the conversation file the process has open), and which
  must match the transcript the follower tails (`transcriptPath`: Claude's
  file stem, the id in Codex's rollout name). A session known only by its pane
  (`pane-N`) has none.
- OpenCode: there is no mapping from a TUI to its session, so the id comes
  from the pane itself, in this order (the registry uses the same rule for the
  session id of an OpenCode pane, so two panes of one directory have their own
  ids):
  1. the title the TUI gives the terminal, `OC | <session title>`
     (`#{pane_title}`), names exactly one session of the pane's directory
     (OpenCode's database, read-only); a title shared by several sessions is
     settled by the session the TUI was started with (`--session`, `-s` in its
     arguments, only matched, never printed);
  2. else `--session <id>` of the arguments (a title that names another
     session wins: the user switched session in the TUI);
  3. else the one session of the directory created at or after the start of
     the TUI's process (`time_created` against `/proc/<pid>/stat` `starttime`
     plus the boot time of `/proc/stat`, 1.5 s of slack for the boot time's
     whole seconds) that no other OpenCode pane claims. This covers a new TUI
     after its first prompt but before the title shows. It needs every other
     OpenCode pane of the directory to be settled by 1 or 2, and exactly one
     such session; else it is not certain whose it is.
  4. else there is no session: the pane is a new, empty OpenCode conversation
     (id `opencode:pane-N`, no transcript, state from the screen) and is not
     resumable. The newest session of the directory is never taken as a
     guess: it is somebody else's conversation. A pane keeps being resolved
     again while it has a `pane-N` id, so it picks up its session when it
     appears.

  Without a resolved session a pane also follows nothing of the server's
  events (no "busy session of the directory" rule).

`POST /v1/sessions/resume {"token": "..."}` opens a window in the recorded
tmux session (created when it is gone) with the recorded name, at the
recorded index when that is free (else the next one), in the recorded
directory, running the agent's resume command, and answers with the new
session like `POST /v1/sessions/new`. An unknown, expired or locally reserved
token is 404; a contended store lock is 503. The daemon reserves the record in memory while launching, leaves
it on disk until a window exists, and releases the reservation if the launch
fails. Once the launch succeeds, it removes the record in a durable transaction.
If removal fails, it keeps a local tombstone, logs the failure, and returns the
successful launch response. Cross-daemon and crash-after-launch fencing will
be handled together with operation identity.

| Agent | Resume command | Id |
|-------|----------------|----|
| Claude Code | `<command> --resume <id> --model <m>` | the transcript's file stem (the session UUID) |
| Codex | `<command> resume <id> --model <m>` | the thread id of the rollout file |
| OpenCode | `<command> --session <id>` | the session id (`ses_...`), see above |
| Antigravity | `<command> --conversation <id> --model <m>` | the conversation id |

`<command>` is the entry's configured command (`claude-work`, a wrapper), so a
variant resumes as itself.

**Model.** The record keeps the model the daemon reports for the session (see
the table of `model` sources under Tasks) and resume passes it as
`--model '<m>'`, left out when unknown (Antigravity reports none) or not a plain
model id. OpenCode's TUI refuses `--model`, and its reported model has no
provider, so at close the daemon asks the server for the session
(`GET /api/session/{id}`, `provider/model[#variant]`; the variant `default` is
none) and records that; after the resume it sets it with
`POST /api/session/{id}/model`, as the model switch does (in the background,
retried for about 20 s while the server comes up; a failure only logs, the
session keeps the model it has). OpenCode stores a model with the session as
well, so the switch is a safeguard.

**Verified against the real CLIs** (Claude Code 2.1.346, Codex 0.177.3,
OpenCode 2.5.1, Antigravity 1.5.30) on a private tmux server, without typing a
prompt or pressing Enter, and `capture-pane` read back:

- Claude Code: `claude-work --resume <uuid> --model sonnet` on a copy of an
  old finished transcript under a new UUID, in the project directory of the
  cwd: the conversation is shown and the header names the requested model
  (Sonnet), not the one of the transcript. The copy was deleted.
- Codex: `codex resume <uuid> --model gpt-5.5` on a copy of an old rollout under
  a new id: the conversation is shown and the footer names `gpt-5.5`. (Two
  one-time startup menus, the hooks review and a MCP warning, were dismissed
  with Escape. On the host used the standalone app-server daemon is not
  installed, so Codex needed `--no-daemon` there; that is the host, not the
  resume command.) The copy was removed with `codex delete --force`.
- OpenCode: `opencode --session <ses_id>` on an old, idle session: the
  conversation is shown and the terminal title is `OC | <that session's
  title>`, which the exact-id rule above relies on. `--model` is refused by
  this TUI, as documented. `GET /api/session/{id}` returns the model with
  `providerID` and `variant` (read-only). The model switch itself is the
  existing `POST /api/session/{id}/model`, whose request shape is unit-tested.
- Antigravity: `agy --conversation <id>` on an old idle conversation: the
  conversation is shown, and the TUI restores the conversation's recorded
  model (with a notice when that model no longer exists). `--model` is in
  `agy --help`; it was not combined with resume here. A copy of a conversation
  database alone is not resumable (the `brain` directory is missing), so the
  original, not running, conversation was only opened.

### Agent hooks

The hook payloads of Claude Code and Codex carry `session_id`,
`transcript_path` and `cwd`; with `$TMUX_PANE` from the environment that maps
a pane to its session and transcript exactly. The hook stores them in pane
options (`@harness_agent`, `@harness_session`, `@harness_transcript`), so the
daemon recovers the mapping after a restart without walking `/proc`. Walking
`/proc` remains the fallback for agents without hooks and for sessions that
started before the hooks were installed.

#### `tmux-harness hook`

It only forwards the event; the daemon owns the state. Every failure is
ignored and the command always exits 0. It prints nothing (some agents
interpret a hook's stdout), except for the [panel nudge](#panel-nudge) below,
and touches tmux only for that:

1. Read the event JSON from stdin (at most 4 MiB). Without `$TMUX_PANE` the
   command exits at once.
2. `POST /v1/hook` with `{"pane_id": "%N", "event": <the hook JSON>}` on the
   daemon's Unix socket, with 300 ms timeouts. The socket is `$TMUX_HARNESS_SOCKET` if set, else
   `$XDG_RUNTIME_DIR/tmux-harness/<name>.sock`, where `<name>` is the basename
   of the tmux socket path in `$TMUX` (the first comma-separated field), for
   example `default`.

`tmux-harness hook --wait [--timeout SECS]` handles `PermissionRequest` and
`Elicitation` events
differently (any other event is reported as above). It posts the same request
with `"wait": true` and keeps the connection open until the daemon answers
`200` with Claude's hook output (`{"hookSpecificOutput": {"hookEventName":
"PermissionRequest", "decision": {"behavior": "allow"|"deny", ...}}}`), which
it prints on stdout. Everything else leaves the agent's own dialog to decide:
the command exits 0 and prints nothing when the daemon is not running, when it
answers `204` (the request was cancelled, or is one the phone cannot answer),
when its own deadline passes (`--timeout`, default 540 s, under the hook's
configured `timeout`) and on SIGTERM or SIGINT. Hanging up is also how the
daemon learns that the hook is gone. When the connection ends without a
response (the daemon restarts), the request is posted again for up to 20 s, so
a deploy does not lose an open question. See [Claude hooks](claude-hooks.md)
for the settings entry.

**Nested agents.** An agent started from another agent's shell (`claude -p` in
a `Bash` call) inherits `$TMUX_PANE`, and its hooks would move the state of the
pane's agent, withdraw its open request or prove its hooks. The hook command
walks its ancestors in `/proc`: with two agents above it (a wrapper script, or a
launcher and its own child, count once) the post carries `"nested": true`, is
never held, and the daemon drops it (204) unless it names the session the pane
shows.

#### Panel nudge

Agents are told to open a panel (`tmux-harness panel open ...`) for work that
runs for minutes and forget. After reporting the event, `tmux-harness hook`
handles two events itself, in the agent's pane (`$TMUX_PANE`), with no daemon:

- A `PostToolUse` of the main agent (no `agent_id`) whose `Bash` call starts
  long-running work prints a reminder as `hookSpecificOutput.additionalContext`
  (under 300 characters: open a panel with `panel open --title ... -- <live log
  command>`, or `panel progress --steps ...`, and skip it if the user closed
  the panel). Detection reads the tool input only: `run_in_background: true`
  (Claude), or a command (split at `;`, `&`, `|`, newlines, after `sudo`, `env`,
  `time`, `nohup` and `VAR=x`) of the table in `nudge.rs`:

  | Program | First argument | Then |
  | --- | --- | --- |
  | `rworker` | `start`, `wait`, `exec`, `up` | |
  | `rworker` | `logs` | `-f` or `--follow` |
  | `nixpp` | `upgrade` | |
  | `systemctl` | `restart`, `start` | an argument starting `nixos-upgrade` |
  | `gh` | `run` | `watch` |
  | `nix` | `build` | |
  | `deploy-input.sh`, `nixos-rebuild` | any | |

- Only when the pane has no panel: no pane (any kind, dead or running) has
  `@follow_owner` equal to it. One `tmux list-panes -a` gives that and the
  once-per-turn flag together.
- **Once per user turn:** the nudge sets the pane option
  `@harness_panel_nudged`; a `UserPromptSubmit` unsets it. So a turn gets at
  most one reminder, a closed panel is not nagged about again, and a new turn
  starts fresh. Without `$TMUX_PANE` nothing happens; every error prints
  nothing. `TMUX_HARNESS_NO_PANEL_NUDGE=1` turns it off (an environment
  switch, not a config key: the hook runs on every tool call and does not read
  the config file).

Per agent: Claude Code and Codex (the hook payloads share `tool_name: "Bash"`,
`tool_input.command` and the `additionalContext` output of `PostToolUse`) get
the nudge. agy does not: its hook results can only allow or deny a tool (see
[agy](#agy-hooks-note)) and its shell tool is not named `Bash`, so the hook
prints nothing for it. OpenCode has no hook command.

#### Hook activation

Claude Code reads its hook configuration when it starts. A session that
started before the hooks were deployed never calls them, and nothing says so:
whatever state the daemon holds (a stale `idle` recovered from the pane
options, left by an earlier session in the pane) stays while the agent works.
The daemon keeps a canary per Claude pane (`canary.rs` in the core crate, run
by the registry) and reports it as the session's **`hooks`**:

- `active`: a hook event reached the daemon for this session. Evidence is
  any event with a hook name and a real `session_id` equal to the pane's
  session (`SessionStart`, `UserPromptSubmit` and `Stop` are the ones that
  matter, any other proves the same), and no `agent_id`: a subagent's hook
  is a sidechain and counts for nothing. An event of another session id (an
  agent run from the pane's shell inherits `$TMUX_PANE`) is no evidence either.
  A pane whose session id is still a placeholder (`pane-N`) takes any trusted
  hook.
- `missing`: the session ran a turn and no hook came. A turn is seen as a
  user prompt appended to the transcript (a real prompt: type `user`, no
  sidechain or meta record, text that is not an injected `<...>` block; the
  daemon reads only what is appended after it first looked, so history proves
  nothing) or as Claude's working spinner (`esc to interrupt`) on the screen.
  With a prompt the hook gets 5 s (it runs before the prompt is processed, so
  this covers a busy machine and the 2 s poll), with the spinner alone 20 s
  (the daemon may have started in the middle of a hooked turn; the next tool
  call or the end of the turn then proves the hooks). A hook arriving later
  turns `missing` back into `active`.
- `unknown`: no evidence either way yet; the state before the first turn the
  daemon watched. Only Claude Code sessions without a structured backend carry
  the field (Codex has the app-server, the other agents have no transcript
  rule to judge by).

The canary is per session id: `/clear`, a resume or a new `claude` in the same
pane starts over as `unknown`. The session whose hooks were seen is kept in the
pane option `@harness_hooks_seen`, so a restarted daemon does not start over.

When a session turns `missing` the registry stops trusting hook-derived state
for it: the state is cleared (and the `@harness_state` pane options with it),
and from then on only the lower sources of [State](#state) speak: Claude's own
[registry file](#claude-registry), and without one `working`
while the screen shows the spinner or the transcript was modified within 4 s,
`idle` after 8 s of quiet, a dialog on the screen as `waiting`. While
`missing`, hook events of another session id are ignored for the state. The
change is a `session.updated` like any other, and logged as a warning.

### Transcripts

One shared follower per followed transcript, keyed by its path (OpenCode
sessions share a database, so the session id is part of the key). A follower
owns one `TranscriptParser`, which parses appended lines incrementally from a
byte offset, and broadcasts every batch of new or changed items with the
offset after it. Subscribing returns the replay (last 50 items, or what came
after an offset; see the wire protocol above) and a receiver for what follows,
atomically, so a subscriber sees each item exactly once. A follower starts with
its first subscriber and goes with its last, taking its directory watch with
it. A subscriber that falls behind the broadcast gets what it missed as one
update, like a reconnect would.

The whole daemon has one `notify` watcher. It watches the parent directories
of the followed transcripts, non-recursively and refcounted, and wakes a
follower only on modify and create of its file (never on access, open or
close, which fed back on themselves in `tpp-chatd`). A follower whose file or
directory does not exist yet (a new pane before the agent wrote anything)
retries every 5 s, which doubles as the safety net for a missed event.
Truncation or rotation restarts the parser from the top and rebroadcasts. A
connection follows a different transcript when the registry reports a new
`transcriptPath` for its pane.

`GET /messages` reads the follower's items when a connection has the
transcript open and parses once otherwise.

Screen scraping is shared the same way: one poller per pane with subscribers
(a single `tmux display-message` plus `capture-pane`, every 750 ms while the
pane is active and otherwise only when its activity stamp changes) extracts
the draft, attachments, open menu and pane error, and publishes a new view
only when it differs; it stops with its last subscriber. Each connection only
filters the view (for instance, hiding its own client's draft echo). The agent
state and prompt are not scraped: they come from the hub's `session.updated`
events for the pane, with the registry's snapshot as the initial value.

### Structured backends

Where an agent offers a local API that its TUI also uses, the daemon connects
to it as a second client. Both spikes were verified on 2026-12-18.

- **Codex** (0.177.3): with `features.daemon_auto_start` at its default, the
  TUI attaches to a shared app-server daemon at
  `$CODEX_HOME/app-server-control/app-server-control.sock` (WebSocket over
  the Unix socket, JSON-RPC, `initialize` with `experimentalApi: true`).
  `thread/loaded/list` and the broadcasts `thread/started` and
  `thread/status/changed` track threads; `thread/resume` with
  `excludeTurns: true` subscribes to `turn/*`, `item/*` and
  `item/agentMessage/delta` without disturbing the TUI. Resume only works
  after the first prompt (before that there is no rollout). The thread id is
  the rollout session id.

  **Implemented** (`tmux-harness-core`'s `codex_appserver` is the protocol
  state machine, tested on recorded frames; `tmux-harnessd`'s `codex` owns the
  connections):

  - One connection per `CODEX_HOME` that has a Codex pane and a control
    socket; `CODEX_HOME` is read from the environment of the Codex process in
    the pane (default `~/.codex`). The daemon looks again every 5 s and when
    the sessions change, reconnects with backoff (1 s doubling to 60 s) and
    does nothing without a socket: embedded TUIs (`daemon_auto_start =
    false`) and older Codex keep the rollout tailing and the keys.
  - `initialize` (`experimentalApi`), `thread/loaded/list`, `thread/read` for
    each loaded thread (directory, rollout path) and the broadcasts
    `thread/started`, `thread/status/changed`, `thread/closed`,
    `thread/name/updated` keep a table of threads. Helper (title) and
    sub-agent threads are ignored.
  - **Thread to pane.** The protocol does not say which TUI owns a thread, and
    the TUI process holds no rollout file open (the app-server does), so
    discovery alone yields `codex:pane-N`. The mapping is the working
    directory, and only where it is unambiguous: a thread goes to the Codex
    pane of its directory that has no thread yet, provided it is the only
    such pane. A pane keeps its thread while it lives; a newer thread of the
    same directory takes the pane over only if it is the only pane there and
    the thread is 4 s old (the pane of a second TUI may not be discovered
    yet). Two TUIs in one directory started at the same time stay unmapped
    and use the fallbacks. Hooks are **not** used for the mapping: hooks run
    in the app-server's environment, which names the pane of whoever started
    the daemon, so a hook event may come from another pane. The registry drops
    hook events whose `session_id` is not the thread bound to the pane.
  - A bound pane gets the real session id (`codex:<thread id>`) and, once the
    thread has one, the rollout as its transcript, so the chat view follows it
    although the process tree could not find it.
  - **Subscription.** `thread/resume` with `excludeTurns` for each bound
    thread, retried (every 30 s, at once when the thread turns active) while
    it fails with "no rollout found". Subscribed, the daemon sees `turn/*`,
    `item/*` and approval requests, and the id of the running turn.
  - **State.** `thread/status/changed` (active, idle, systemError, with the
    `waitingOnApproval` and `waitingOnUserInput` flags) becomes a hook-shaped
    event (`PreToolUse`, `Stop`, `StopFailure`, `PermissionRequest`,
    `SessionStart`, a user message item as `UserPromptSubmit`, all marked
    `"origin": "codex-app-server"`) that the registry applies with the same
    transitions as real hooks, so `done` versus `idle`, the clock and the pane
    options behave identically, whichever source speaks first; see
    [State](#state).
  - **Approvals.** The server requests `item/commandExecution/requestApproval`,
    `item/fileChange/requestApproval` and `item/permissions/requestApproval`
    become the pane's `dialog` (below); the other server requests are left to
    the TUI.
  - **Prompts and interrupts.** A prompt for a bound pane is `turn/start` on an
    idle thread and `turn/steer` (with `expectedTurnId`) on a running turn;
    with `clearFirst` the composer is emptied first, since the text is not
    typed into it. The response action `interrupt` is `turn/interrupt`. Not
    attached, no known turn id (the TUI started it before we subscribed) or an
    error from the server: the keys, as before.
  - The items of the stream (agent message deltas) are not used; the rollout
    stays the transcript source.
- **OpenCode** (2.5.1): every TUI uses one background server per user,
  described by `$XDG_STATE_HOME/opencode/service.json` (default
  `~/.local/state/opencode/`; URL on loopback, pid, Basic auth password; the
  port changes on every start). `GET /api/event` (SSE, global, lossy by
  contract), `GET /api/session/active`, `GET /api/permission/request`,
  structured messages, and commands for prompts, permission replies and
  interrupts. TUIs started with `--standalone` or `--server URL` are
  invisible. There is no pid-to-session mapping: a pane's session is resolved
  as described under [close and resume](#closing-and-resuming) (title, `--session`,
  created after the TUI started); a pane without one is a new, empty
  conversation and follows no session of the server.

  **Implemented** (`tmux-harnessd`'s `opencode` module, parsing and tracking in
  `tmux-harness-core::opencode`): while a pane runs OpenCode the daemon finds the
  server from `service.json` (descriptor present and pid alive; retried every
  5 s), follows the event stream and folds `session.execution.*`,
  `session.inbox.enqueued` and `permission.asked`/`replied` into one track per
  session. It asks `session/active` and `permission/request` on connect and every
  20 s, because the stream drops events, and re-applies the derived state every
  second. No setup is needed beyond running OpenCode as a TUI on the shared
  service (the default); there is no flag to add. Messages still come from the
  database (the message API's shapes are much richer than the chat items need;
  the swap is open).

  A pane whose session the tracker knows is *attached*: its state and dialog
  come from the server and nothing else (the registry skips its screen scan and
  its hooks, the pane pollers report the server's dialog). Turn started is
  `working`, a turn that ended is `done` or `idle`, a failed one `error`, an
  open permission request `waiting` with the request as the [dialog](#dialogs).
  If the connection drops, the pane goes back to the screen and hook sources.
  Verified live with OpenCode 2.5.1 in a private tmux server: a prompt typed
  by the daemon, the dialog with the command, `option:1` through the API
  (the file was written, the TUI moved on), and a second prompt sent through
  the API that showed up in the TUI.
Both APIs are marked experimental. The adapters check the version, tolerate
unknown events and fields, and fall back to transcript following when the
backend is missing or fails.

## Agent adapters

Each agent is one adapter with the same interface:

- **detect**: match a pane's process tree (and the config's rules) to the
  agent and a variant;
- **locate**: find the session id and transcript, from the hook options first;
- **follow**: produce normalized items and state changes, from the structured
  backend or the transcript;
- **screen rules**: recognise menus, questions and errors in a pane capture;
- **input**: send a prompt, answer a permission request or a question,
  interrupt.

Each adapter declares its capabilities per session, so clients know what to
offer.

| Agent | State | Conversation | Prompts | Approvals and questions | Interrupt |
| --- | --- | --- | --- | --- | --- |
| Claude Code | hooks, transcript growth when there are none | transcript JSONL (path from the hook) | paste into the pane | blocking `PermissionRequest` hook (`tmux-harness hook --wait`, implemented); AskUserQuestion through `updatedInput.answers`; screen rules plus keys for sessions without the hook | Escape |
| Codex | app-server status (implemented), hooks | rollout JSONL (path from the thread); app-server items later | `turn/start`, `turn/steer`; keys as fallback | `item/*/requestApproval`, `item/tool/requestUserInput`, `mcpServer/elicitation/request` server requests (implemented); keys as fallback | `turn/interrupt` (`interrupt` action; Escape as fallback) |
| OpenCode | server events (implemented) | database (server messages later) | `POST /api/session/{id}/prompt` (implemented; paste as fallback) | `POST .../permission/{id}/reply`, forms (`question` tool) through `POST .../form/{id}/reply` (implemented) | `POST .../interrupt` (implemented, as `escape` while a turn runs) |
| agy | hooks | brain transcript JSONL | paste into the pane | `ask_question`: the `PreToolUse` hook has the questions, the answer is typed into the form and checked key by key; permission prompts: screen rules plus keys (see below). With a reachable [server](#agy-shared-server): `HandleCascadeUserInteraction` for both (implemented) | Escape; `CancelCascadeInvocation` where the server is reachable |
| others (gemini, ...) | hooks or screen rules | none at first | paste into the pane | screen rules plus keys | Escape |

### Structured questions for every agent

`dialog.questions` and `{"action":"answers","answers":[...]}` (see Claude
approvals) are the one shape for questions, whatever the agent. The daemon
routes `answers` to the first place that has a request for the pane: a Claude
hook request, the Codex app-server request, the OpenCode form, else the
dialog read from the screen. The common check is `questions.rs` in the core
crate: options by key (several only for a multi-select question), free text
only where the agent takes it, every question answered once; a problem
refuses the answer (`respond_refused` on the ws, 400 on HTTP) and the request
stays. The older `approve`, `deny`, `escape` and `option:N` keep working
everywhere.

**An answer names its dialog.** Every dialog has an `id`: the request's own
(`codex-<thread>-<request>`, `opencode-<id>`, `agy-<call>`, `hook-...` for a held
Claude hook, one per question) or a hash of its content for one read from the
screen. A client sends it back as `dialogId` (`tmux-harness respond --dialog`).
When another dialog is open by then, the answer is refused with 409 (error frame
`dialog_changed`) and nothing is typed. With no dialog open it is 409
(`no_dialog`): an approval is never typed into a composer. Right before a key is
sent the screen is read once more for the same check. A client that sends no
`dialogId` answers what is open, but a hook request that came up less than 1.5 s
after the last answer refuses it: that is a double tap on the dialog before.

| Agent | Source of the questions | Free text | Multi-select | Cancel (`escape`/`deny`) |
| --- | --- | --- | --- | --- |
| Claude Code | `AskUserQuestion` in the `PermissionRequest` hook | yes ("Other") | yes | `escape` cancels the hook request and types Escape |
| Codex | `item/tool/requestUserInput`, MCP elicitation forms | where `isOther` or no options; JSON object for forms that are not simple | MCP multi-select arrays only | `{"answers":{}}` or `{"action":"decline"/"cancel"}` |
| OpenCode | `form.created` (the `question` tool) | where the field is `custom` (or plain text) | `multiselect` fields | interrupts the turn |
| agy | `ask_question` in the `PreToolUse` hook, its permission prompt from the screen; both from [its server](#agy-shared-server) where reachable | yes ("Write-in...") | yes | `escape` types Escape (skips the question) |

<a id="agy-hooks-note"></a>**agy.** agy's hooks are `PreInvocation`, `PostInvocation`, `PreToolUse`,
`PostToolUse`, `Stop` and the session events; their results can only allow or
deny a tool. That gives (recorded with agy 1.6.1, fixtures in
`tests/fixtures/agy/`):

- **Questions, exactly.** `ask_question` fires `PreToolUse` with all questions
  (`toolCall.args.questions[]`: `question`, `options`, `is_multi_select`) and
  `PostToolUse` with the same `toolCall.id` when it is over (`agy_question.rs`).
  The dialog comes from there, options included, never from the screen.
- **Answers, typed and verified.** The TUI has no channel for them, so the daemon
  uses the form's own keys: a digit chooses and moves on, on a multi-select
  question it toggles and Enter moves on, the digit after the last option opens
  "Write-in...", the last answer submits all. It reads the form (`Question i/n:`)
  before every key and checks every toggle, returns to the first question when
  somebody began in the terminal, and stops with an error when the form shows
  something else. More than nine choices are refused. Prompts are refused
  (`modal_open`) while a question is open.
- **Permission prompts** fire no hook. OSC 7501 says that agy is blocked, on what
  kind of thing and with which text; the options come from the screen
  (`detect_dialog`) and are offered as one single-select question. When the
  screen rule finds nothing, the OSC message is shown without options.
  Answering them from a blocking `PreToolUse` hook (`allowTool`) would ask for
  every tool, also those agy would run without asking, because the payload does
  not say whether agy is going to ask: not used.
- The folder-trust dialog (arrow keys, no digits) is read from the screen.

`agy remote-control` is Google's WebRTC relay to their web and mobile apps (it
registers the machine with the account), and `agy --hub` replaces the TUI;
neither is used.

<a id="agy-shared-server"></a>**The server inside agy.** Every agy window runs a server of its own that
knows how its conversation stands, and `agy server` is one that several windows share. The
daemon follows them (`agy_server.rs`, recorded with 1.6.1) and then needs neither screen,
hooks nor OSC. The one exception is the question whether to trust the folder, which agy
asks before the conversation opens: it is only on the screen, so the daemon looks for it
there, and the server has no say until it is answered. All speak Connect-JSON on a loopback port and want a token (never logged):

- **A window's own server** takes its token from `ANTIGRAVITY_SERVER_CSRF_TOKEN`; without
  the variable it makes one up that never leaves the process. So start agy through a wrapper
  that sets a fresh random token:

  ```sh
  ANTIGRAVITY_SERVER_CSRF_TOKEN=$(head -c 24 /dev/urandom | base64 -w0) exec agy "$@"
  ```

  (`export` it when the shell does not `exec`.) The daemon reads it from the environment of
  the window's process, and the port from the window's log ("Language server listening on
  random port at N for HTTP"). agy does not pass the variable on to the commands it runs,
  but like any variable, every process of the user can read it. Windows without it are
  handled as before (hooks, OSC 7501, screen).
- **The shared server** serves windows started with `agy --server`, or with the setting
  "Shared Server" (`sharedServer`: `off`, `attach`, `auto-start`). Port and token are in
  `~/.gemini/antigravity-cli/daemon/cli-server.json`. **The daemon never starts it, and it is
  not the recommended way**: at its start it resumes every old conversation that was
  interrupted or had a background task, each with a model turn, and commands of all its
  windows run in the environment the server was started in (`TMUX_PANE`, `PATH`, a dev shell)
  instead of the window's.
- **Connections** exist only to servers of open windows, one each, and wait for events, not
  on a timer.
- **State and dialogs** come from one stream, `JetboxSubscribeToSummaries`, which sends
  a conversation's whole summary on a change (about once a second): running or idle,
  why the last turn ended, and the waiting step with its questions and options, or
  with what a permission is for.
- **Answers** go through `HandleCascadeUserInteraction`, which names the step: a late
  one is refused by the server and reported as stale (409). `escape` skips a question,
  refuses a permission and cancels a running turn (`CancelCascadeInvocation`).
- **Permissions** offer "Yes", "always in this conversation" and "No". agy's fourth
  choice, which writes the rule to its settings, only works in the window: over the API
  it stores nothing, so it is not offered.
- **Prompts are still typed into the window.** `SendUserCascadeMessage` works, but a
  prompt sent without the window's own per-turn settings runs without them: 1.6.1 then
  drops the mode and the rule to ask before writing files. `session.prompt` is the user's last input in the transcript, read when a hook announces a
  model call (the hook's own `lastUserInput` may be text that another hook injected), so it stays empty for windows of the shared server:
  their hooks run in the server.
- **Which window shows what.** The shared server holds the conversation's files, so open file
  descriptors do not tell for its windows. The window's own log does: "Attaching CLI conversation backend
  to shared server" and "Starting conversation update stream for ID" (`agy_log.rs`, new
  bytes only). agy names a log by the second and truncates it at the start, so two
  processes started in the same second share one. A log that does not name exactly the
  window's process is not used, and the pane is then handled like a window without
  a known conversation (OSC 7501 and the screen).
- **Hooks** of all windows of the shared server run in it, with the `TMUX_PANE` of the pane it was
  started from, if any. `tmux-harness hook` recognises the server by its pid and marks them
  like those of a nested agent: they count only for a pane that shows their conversation.
- A request of a kind the daemon does not know, and the end of the server, give the pane
  back to the screen.

## State

States as today: `working`, `waiting` (needs input: a permission request or a
question), `done` (finished while you looked elsewhere), `idle`, `error`, plus
`unknown` for an agent with no signal yet.

Sources by precedence, highest first:

1. structured backend events (Codex, OpenCode);
2. hooks. Not for a session whose
   hooks the [canary](#hook-activation) found `missing`: it never had a hook,
   so its state comes from the sources below, with the screen's working
   spinner counting like a growing transcript;
3. screen rules on a pane capture;
4. the transcript fallback, for a session with no state at all (no hook event
   since the daemon started following it): `working` while its transcript
   file was modified within the last 4 s, `idle` once it has been quiet for
   8 s after that (the thresholds are `WORKING_WITHIN` and `QUIET_FOR` in
   `fallback.rs`; the gap keeps a model pause from flickering the state).
   What a mode switch from here makes the agent write does not count
   (`Hub::note_own_write`).
   Only a state it set itself is ever replaced by it: a hook event, a dialog
   on the screen or a restored state always wins, and a session that was
   never seen working stays without a state. A Claude session has a better
   one, its own [registry file](#claude-registry), which is asked first;
5. OSC 7501 status written by the agent into the terminal (agy, see
   [OSC 7501 tap](#osc-7501-tap)). For an agy whose hooks work it only starts
   and ends `waiting`: its `working` stays while a background task runs, also
   after `Stop`.

**What a state belongs to.** A state ends with what told it:

- *The agent's process.* When another process or agent runs in the pane and the
  old one is gone, state, prompt, dialog and live data start anew. The pane
  options (`@harness_state` ...) survive a killed agent, so they only count when
  `@harness_since` is not older than the process.
- *The connection.* A backend that lets go of a pane takes its `working` or
  `waiting` along; `done`, `idle` and `error` stay. A Codex pane without a
  connection keeps its thread for 30 s (`KEEP_BINDING`), then hooks of other
  sessions count again.
- *A sign of life.* A `working` ends when neither the pane (its stamp), the
  transcript nor a hook moved for two minutes (`SILENCE` in `registry.rs`), as
  after a lost `Stop`. An agent at work redraws its timer, so this costs
  nothing; before it ends, one capture is taken, and a visible "esc to
  interrupt" gives it another two minutes. Not while a backend or Claude's
  registry file says that it works.

`/v1/status` (`tmux-harness status`) names the source of each state and when it
last said so: `server`, `hook`, `registry`, `transcript`, `screen`, `silence`, or
`restored` for one read from the pane options after a restart. Hook events carry
no time of their own: one that arrives late counts as new, and the rules above
end what it caused.

A backend does not keep a second state next to the hooks: its status events
are applied through the same state machine as hook events (the Codex
app-server's as `PreToolUse`, `Stop` and so on), so both sources agree on the
transitions and an event of either simply moves the state. For a pane with a
Codex thread bound, the registry ignores Codex hook events of other sessions
(see [Structured backends](#structured-backends)). A dialog the backend holds
outranks one read from the screen.

**Codex without a connection.** Its hooks tell the state (checked with 0.179):
`PermissionRequest` when it asks, `Interrupt` for Esc, which sends no `Stop`. No
hook tells that a request was answered in the terminal; once its dialog has left
the screen, the session works again.

OSC 7501 is a fallback because tmux does not pass the sequence on and control
mode only delivers pane output for the attached session. Reading it needs a
`pipe-pane -O` tap, one process per tapped pane that sees all of its output.
The daemon taps only agy panes: no other agent writes it, and agy has no hook
for its permission prompt.

`done` turns into `idle` when the human looks at the window, as in
tmux-agentbar. A permission request reported by a hook is confirmed against the
backend or the pane before clients are told, to avoid phantom approvals.

## Schema

Sessions:

```json
{
  "id": "codex:019b...",
  "agent": "codex",
  "variant": "work",
  "pane": "%12", "window": "@4", "tmuxSession": "$1", "tmuxSessionName": "main",
  "cwd": "/home/user/src/project",
  "state": "waiting", "since": 1766063000,
  "title": "Fix the parser", "lastPrompt": "...",
  "backend": "app-server",
  "capabilities": ["prompt", "approve", "question", "interrupt", "history"]
}
```

`tmuxSession` is the tmux session id, the stable target for every tmux
command; `tmuxSessionName` is its name, for display only (empty from an older
daemon, where clients show the id).

Claude Code sessions also carry `hooks` (`unknown`, `active` or `missing`, see
[Hook activation](#hook-activation)) and `permissionMode`, read from the
status line each poll: `default`, `acceptEdits`, `plan`, `bypassPermissions` or
`auto`, left out while the footer is not visible (a short pane clips it) and
kept through a moment in which a dialog hides it.

Conversation items follow ACP's names, extended where the chat view needs
more: `user_message`, `agent_message`, `agent_thought`, `tool_call` (with
`kind`, `title`, `status`, `rawInput`, and `content` of text, diff or terminal
output), `plan`, `permission_request`, `question`, and `system` (compaction
dividers, errors). Items have stable ids and may be updated in place (a tool
call going from running to completed, a streamed message growing).

The current `tpp-chatd` items (`user`, `assistant`, `thinking`, `tool_call`,
`diff`, `system`) map onto these one to one, so the chat view's model changes
little.

## Daemon API

On `$XDG_RUNTIME_DIR/tmux-harness/<tmux socket name>.sock`, mode 0600 in a
0700 directory, and nowhere else:

- **`GET /v1/health`** returns the version, host, and `registryAgeSeconds`
  (null until the initial scan completes). `ok` indicates whether a registry
  pass completed in the last 30 seconds and all tracked workers are alive;
  `failedWorkers` names managers that ended and do not run yet again,
  `workerRestarts` counts how often each was started again and `passFailures`
  gives total and consecutive counts of failed blocking passes. `tmux` is `ok`,
  `none` (no server) or `stale` (see "Asking tmux"). A host without a tmux server can
  still be healthy. The HTTP status stays 200 for older clients that use it
  to detect a reachable daemon. This endpoint reads in-memory state only.

- **`tmux-harness health`** is that request for a service monitor (systemd
  notices a daemon that ended, not one that hangs): one request, a deadline for
  all of it, exit 0 or 1. With `--web` it asks the web UI's socket for `/`; a
  redirect to the sign-in is an answer too. It judges nothing else, so that a
  monitor never restarts a daemon for what `status` or `doctor` complain about.
- **`GET /v1/events`** (WebSocket), implemented: first the frame
  `{"type":"snapshot","host":...,"sessions":[...]}`, then every hub event as
  JSON with camelCase fields: `session.added`, `session.updated` (session
  object), `session.removed` (`id`, `paneId`), `session.replaced` and
  `usage.updated`. Raw `hook` frames (`paneId`, `event`) are omitted by default
  (they carry full tool inputs/outputs up to 4 MiB that UI clients do not use);
  pass `?hooks=1` to receive them. `windows.changed` (no fields, only with
  `?windows=1`) says that a tmux window came, went or moved, or that one without an
  agent has another program, folder or name; it comes out of the registry's own
  listing and costs no query. With `?deltas=1` (opt-in, capability
  `"session-deltas"`), updates to sessions already sent on **this** connection
  (reset on `snapshot` / lag) emit sparse
  `{"type":"session.patched","id":ID,"paneId":P,"patch":{...}}` frames carrying
  only changed keys (and `null` for removed keys) instead of full
  `session.updated` objects. Clients must apply `session.patched` by `paneId`,
  since `id` itself can change and appear inside `patch`.
  `session.replaced` (`old`, `new`, `paneId`) is published when the session of
  a pane gets another id: a new OpenCode TUI whose `pane-N` id becomes its
  session's (`opencode:ses_...`) once the session exists, or any agent that
  switches conversation in its pane. It comes right before the
  `session.updated` that carries the session under its new id, and apps
  that hold the old id (an open conversation) follow it.
  Sessions also carry `agentId`, `label`, `icon` and `color` from the
  [configuration](#configuration).
  The server subscribes before it takes the snapshot, so an event may repeat
  one that the snapshot already shows: clients treat added and updated as
  upserts. A client that lags behind gets a fresh snapshot, and a ping goes
  out every 20 s. Sessions carry `state`, `since`, `prompt` and, while a dialog is open, `dialog`.
  Sessions also carry the summary a client shows in lists and notifications:
  `title` (the conversation's agent-generated or user-set title — Claude
  `custom-title` / `ai-title` / `summary`, Codex `thread_name` via app-server
  or `session_index.jsonl`, OpenCode `session.title`, agy
  `conversation_summaries.title` — falling back to the first user message,
  shortened; also included on `GET /v1/sessions` without `?summary=1`),
  `lastSnippet` (the last user message, assistant text or running tool call;
  the prompt while the agent waits or failed) and `options` (the quick
  answers: a dialog's approve and deny, numbered options or yes/no from the
  last assistant text, else approve/deny while waiting; a numbered list counts
  only when the line leading into it or one after it asks to choose, and yes/no
  only when the text ends with that one question outside a list, because a
  quick option is sent at one tap). The snapshot says
  `"summaries": true`: a client can rely on them being current and need not
  poll `/v1/sessions?summary=1`; a daemon without the field sends none.

  *How the summary is maintained.* A tracker task per session follows its
  transcript through the shared followers (one parse when the session shows
  up, afterwards only the appended items, woken by inotify; the follower and
  its parsed items stay as long as the session exists) and folds the items
  into a transcript summary (`SummaryFold` in the core crate: first user
  message, latest text, tool calls still running, last assistant text;
  items changing in place are handled). The hub applies it together with the
  session's own state, prompt and dialog and publishes `session.updated` when
  title, snippet or options differ. State, prompt and dialog changes update
  the snippet and options at once; the transcript's part is handed over at
  most once per second per session (the latest change is never dropped, only
  delayed), so a streaming turn costs a client at most one update a second.
  Sessions nobody has open are tracked the same way, so a client never
  triggers a parse.

  *Activity.* Sessions also carry `model` (as the agent names it, for example
  `claude-opus-4-7`) and `tasks`, both left out while unknown or empty. A
  task is `{id, kind, label, detail?, status, startedAt, endedAt?,
  transcript?, stream?}`: `kind` is `shell` (a command started in the background),
  `monitor` or `agent` (a subagent); `label` the description or command,
  shortened; `detail` a subagent's type and model (`explorer · model-x`);
  `status` `running`, `completed`, `failed` or `killed`; times are Unix
  milliseconds; `transcript` names the subagent's transcript for
  `GET /v1/sessions/{id}/tasks/{task}/items`; `stream` is true when what
  the task does can be followed (`GET /v1/sessions/{id}/tasks/{task}/stream`),
  the file it is read from stays inside the daemon. All running tasks and the
  latest 20 finished ones are kept. The parser's `ActivityFold` (core crate,
  `activity.rs`) reads the raw records as it already walks them, so no
  transcript is parsed twice; the follower publishes its snapshot on a
  `watch` channel, because the record that ends a task is no chat item. The
  tracker hands it to the hub with the summary (same debounce).

  *Step and last words.* While its state is `working`, a session carries
  `step` (`{name, summary, startedAt?}`): the latest tool call that still runs
  and has no text after it, with the name and summary of its chat item and the
  time the agent recorded for it (Unix milliseconds). Once it is `done` or
  `idle` it carries `lastWords` instead: the end of the last answer, whole
  lines up to 320 characters, left out when `lastSnippet` (which has the start)
  says it all. Both are folded from the chat items, so they work the same for
  all four agents, cost no read of their own and travel with the same
  debounced summary. `GET /v1/sessions` has them with `?summary=1` only, and
  `/v1/events` with `?steps=1`: they change with every tool call, so a phone
  that does not show them does not get them. The [stream for apps](app-api.md#rhythm)
  has them on request as well: the gateway counts their changes apart from all
  others, so an app that did not ask is not even woken, and it asks the daemons
  for them only once an app wants them.

  | Agent | `model` from | `tasks` and what of them can be followed |
  | --- | --- | --- |
  | Claude Code | `message.model` of the latest assistant record (not `<synthetic>`, no sidechain records) | subagents (their transcript), background commands (the output file their result names, `backgroundOutputPath`), monitors |
  | Codex | `model` of the latest `turn_context` record | with the app-server: child threads (`Thread.parentThreadId`; their rollout file) and background terminals, whose output the server does not offer; without it none |
  | OpenCode | `modelID` of the latest message | with the server attached: child sessions (`parentID`, in the shared database) and shells (`shell.file`); without it none |
  | Antigravity | `model` of the latest `PLANNER_RESPONSE` | from the conversation's transcript: subagents (their transcript), background commands (their log) and timers (`monitor`) |

  *Artifacts.* Claude Code sessions also carry `artifacts`
  (`[{url, title, slug, kind?, updatedAt, created}]`, left out when empty):
  the Claude artifacts the conversation created or updated. The same
  `ActivityFold` watches `tool_use` blocks of the `claude-artifacts` MCP tools
  (any tool whose name ends in `create_from_type`, `publish_version`,
  `publish_files`, `edit_version`, `copy_file` or `delete_artifact`, whatever
  the server prefix) and, on the matching non-error `tool_result` (text JSON
  with `slug`, `url`, optional `title`, `type`), upserts by `slug`: the latest
  title (result, else call input, else the one kept; later publishes do not
  erase it), `updatedAt` the transcript timestamp of the latest result (Unix
  ms), `kind` the type title from `create_from_type` (`Design`), `created`
  true for creating calls (`create_from_type`, `copy_file`, a publish without
  `slug`). `delete_artifact` drops the slug. At most 50 are kept (the oldest
  update goes first), in order of first sight; clients sort by `updatedAt`.
  No extra file reads: it is folded incrementally like tasks and travels with
  the same debounced summary. Codex, OpenCode and Antigravity have none.

  How Claude Code tasks start and end, in the main transcript: a `Bash`
  tool call with `run_in_background`, a `Monitor` call, or an `Agent`/`Task`
  call starts a task at its `tool_use` (a foreground `Bash` call becomes one
  if its result carries `toolUseResult.backgroundTaskId`, the harness
  having moved it to the background). The `tool_result` names the id the task
  is known by (`backgroundTaskId`, `taskId`, `agentId`). A synchronous
  subagent ends with its `tool_result` (`failed` when `is_error`); an
  asynchronous one (`toolUseResult.status = "async_launched"`), a background
  command and a monitor end with a `user` record of origin `task-notification`
  whose `<task-notification>` has a `<status>` (`completed`, `failed`,
  `killed`); a notification without `<status>` is a monitor's event and ends
  nothing. A successful `TaskStop` result kills the task it names. A task that
  ended stays as it ended (a subagent notifies again when it is resumed).

  How agy (1.6.4) tasks start and end, in the conversation's transcript. The
  result of tool call `n` of step `i` is step `i + 1 + n`. A `GENERIC` step
  with the status `RUNNING` and `running as a background task with task id:
  CONVERSATION/task-N` starts a command (labelled by the call's `toolSummary`,
  else its command) or, for `schedule`, a timer (labelled by its `Prompt`); a
  command's log is the `.system_generated/tasks/task-N.log` that step names.
  The result of `invoke_subagent` names the subagent's `conversationId` and
  `logAbsoluteUri` (its transcript). The end is a `SYSTEM_MESSAGE` of source
  `SYSTEM` whose `[Message]` has the task or conversation as `sender`: `was
  canceled with result` kills it, `finished with result` ends a command
  (`failed` for an exit code other than 0; `output has stabilized` is no end),
  any message ends a timer or a subagent (the transcript has no other record
  of a subagent's end, so one that reports before it is done counts as done),
  and `send_message` to a subagent sets it running again. A successful
  `manage_task` kill kills too. A task that ended leaves a `system` item in the
  chat. agy records no end of what ended with its process, so a task that
  started before the process of the pane counts as killed, except for a window
  of the [shared server](#agy-shared-server). In a subagent's transcript the
  parent's message is its first `user` item. Neither agy's server nor OSC 7501
  is used for this: the server's summaries have one `status` and
  `notFullyIdle` per conversation and only for windows whose server is known,
  and OSC 7501's `working` names no task.

  **Finished turn, work running.** For all agents alike the state is that of
  the turn (`done`, `idle`); what still runs shows as the count in the lists
  and on the header's background button.
- **Messages between sessions** and **notices** (Claude only). What another
  Claude session sends is a meta `user` record, or a `queued_command`
  attachment, with `origin.kind = "peer"`, `name`, `msg_id` and `body`: a `system` item
  with `status: "peer"`, `Message from NAME: TEXT`, once per `msg_id`. What Claude Code
  itself tells the user is a `system` record `informational`: `status: "notice"`; the
  one about a compaction is left out, as that has its own. Codex, OpenCode and agy record
  neither.
- **`GET /v1/agents`**, implemented: `{"agents": [...]}`, the configured
  agents a client can start (id, kind, label, optional icon and colour,
  command, optional `models`: the entry's, else Claude's aliases, else the
  list of the agent's CLI); see [Configuration](#configuration).
- **`POST /v1/sessions/{id}/model`**, implemented: `{"model": "<id>"}`
  switches the model of a running session; `204` when requested. The session's
  `model` changes when the agent's next assistant record names it (nothing is
  reported optimistically). Claude Code and Antigravity: `/model <id>` is typed
  into the composer and submitted (see [typed commands](#typed-commands)).
  Codex: through the app-server, only when a thread is attached:
  `thread/settings/update` changes it for the following turns, whoever starts
  them, and the TUI shows it. The next `turn/start` from here carries it too, for
  a server without that call, until the thread reports a model of its own;
  without the app-server, `501` (the TUI's `/model` is an interactive
  picker, which the daemon does not drive). OpenCode: through its server,
  when the pane is attached, `POST /api/session/{id}/model` with
  `{"model": {"providerID", "id", "variant"?}}` (the id is
  `provider/model[#variant]`, the provider what precedes the first `/`; the
  new model applies from the session's next model call), else `501`; a
  name without a provider is `502` with the reason. `400` for an invalid id.
- **`POST /v1/sessions/{id}/effort`**, implemented: `{"effort": "<level>"}`
  (one lowercase word, 2 to 20 letters, else `400`) switches the reasoning
  effort, with the turn queue, refusals and answers of `/model`. Claude Code and
  Antigravity: `/effort <level>` typed ([typed commands](#typed-commands));
  Claude asks in an `effort-change` dialog at times, and saves the level as the
  default for new sessions. Where it cannot save (a read-only `settings.json`, as
  Home Manager makes it) it refuses the command, and the daemon opens its effort
  slider instead (`/effort`), moves it with the arrow keys, reading the level after
  each, and applies it with the key for this session only (`s`; Enter at `max`). Codex: `thread/settings/update` with `effort`, for
  the following turns; `501` without the app-server. OpenCode: the effort is
  the model variant, so the session's model (`GET /api/session/{id}`) is set
  again with it, `default` meaning none; `501` without the server. Which levels
  a model takes is in its `efforts` in `GET /v1/agents`; the daemon does not
  check the level against it, the agent does.

<a id="typed-commands"></a>**Typed commands.** Claude Code and agy have no call
for these, so the command goes into the composer as a prompt does. `409` with
the reason as text while a dialog or menu is open, the composer holds a draft
or the agent asks something. Both take `/model` and `/effort` during a turn
too. Claude Code (checked with 2.1.358) applies `/effort` at once and goes on;
before a `/model` that has to read the conversation anew it asks in a
`model-change` dialog, while the turn goes on behind it, and clients answer it
as any other. When Claude refuses a command (`Couldn't set …`, `Model '…' not
found`), the answer is `502` with its words. They come from the transcript
(`<local-command-stdout>`), which has them while Claude is idle; during a turn
there is only a notice above the composer, so the screen is read for that and for
the slider (checked with 2.1.358). Without an answer within 1.5 s the command
counts as taken. A Claude that puts the command into its queue instead runs it
when the turn ends: `202`. agy was checked with 1.6.4; its completion list is open when Enter arrives and has the
exact id selected (`gemini-pro-orchestrator`, not `...-neon` listed above it).
agy tries to save the choice in its `settings.json`, and records the command in
`history.jsonl` as a `slash_command`, which the prompt queue skips.
- **`POST /v1/sessions/{id}/mode`**, implemented: `{"mode": "<mode>"}` with
  `default`, `acceptEdits`, `plan`, `bypassPermissions` or `auto` switches the
  permission mode. For Codex see [its section](#codex-app-server-01790-schema-generated-with-generate-json-schema---experimental).
  Claude's status line shows the
  mode in its first segment: nothing but `? for shortcuts` (default), `⏵⏵
  accept edits on`, `⏸ plan mode on`, `⏵⏵ bypass permissions on` and `⏵⏵ auto
  mode on` (the last three with ` (shift+tab to cycle)` or other segments
  after them). The daemon refuses unless the agent is idle with no dialog,
  menu or working spinner (`409` with `{"error": reason}`), then presses
  Shift-Tab (`send-keys BTab`), captures the pane again and reads the marker
  **after every press**; presses are never counted. It stops at the target
  (`200 {"mode": "plan"}`; no key at all when already there), when a mode comes
  round that this run saw before (the target is not in the session's cycle:
  bypass is only offered when Claude started for it, `auto` only on some
  accounts and models), when a press changes nothing within a second, when the
  footer disappears, and after 6 presses at the latest. Those stops are
  `409 {"error": reason, "mode": <last mode seen>}`. `400` for an unknown mode
  (`dontAsk` has no stop in the cycle), `404` for an unknown session, `501` for
  other agents, `409` for a second switch on the same pane. Claude takes Shift-Tab
  during a turn too, but the way to a mode may lead through `auto` or
  `bypassPermissions`, and a tool call in that moment would run unasked: so it
  stays refused while the agent works. The session's
  `permissionMode` is updated at once. Switching goes over HTTP only: the
  WebSocket takes no model switch either.
- **`GET /v1/sessions/{id}/tasks/{task}/items`**, implemented: the
  transcript of a subagent, read-only, by a task's `transcript` or `id` or by the
  tool call that started it, as
  `{"items": [...], "nextCursor": n, "total": n}` with the items of
  `/messages` and the same paging parameters (the newest page
  first). Claude Code: `<session>/subagents/agent-<id>.jsonl` next to the
  session's transcript; Codex: the child thread's rollout; OpenCode: the child
  session in the database; agy: the subagent conversation's transcript. Bodies of
  tool calls are cut at 20,000 characters, or at `maxBody`. The transcript stays
  followed for a minute after a request, so that the stream and the pages before
  need not read it again. `404` for anything else.
- **`GET /v1/sessions/{id}/tasks/{task}/stream`**, implemented: a WebSocket
  with what a task does, live. `{task}` is the id of a task, or of the Claude
  tool call that started a subagent: `agent-<id>.meta.json` names that call
  (`toolUseId`) from the subagent's start, so one the agent waits for can be
  watched before its result names it, and one the list has dropped is still
  found.
  - A subagent: `{"type": "items", "reset": true, "earlier": n, "items":
    [...]}` with the latest `?last=` items (default 300; `earlier` were left
    out), then `{"type": "items", "items": [...]}` with the new and changed
    ones, to be merged by id. Bodies of tool calls are cut at 20,000
    characters. The followers of `/messages` read the file, so several
    clients share one.
  - A command: the frames of a [panel's stream](#panels), `snapshot` and
    `update`. A long output starts with its last 256 KiB, at most 5000 lines
    (6000 while it grows). A line is what follows its last carriage return.
  - `{"type": "gone"}` and the end when there is nothing to show (yet).

  A request never names a file: tasks are looked up in the session, ids of
  subagents may contain only letters, digits, `-` and `_`, and an output is
  opened only when it is a regular file of this user and no link. Claude's
  output path must be absolute and end in `/tasks/<task id>.output`. agy's log
  and subagent transcript paths must have the form above, and the daemon reads
  one only if it lies, not through a link, in the folder of agy's conversations
  that the session's transcript is in. A file is
  watched (inotify) only while a stream is open and read only when it changed.
- **File preview highlighting**, implemented: `GET .../file?path=...&highlight=dark|light`
  adds `highlight` to the JSON of a text preview, from `syntect` (pure-Rust
  `fancy-regex`) with the syntaxes of `two-face` (Nix, TOML, Kotlin,
  Dockerfile, TypeScript, ...), loaded once on first use. It is
  `{"language": "Java", "theme": "base16-ocean.dark", "background": "#rrggbb",
  "foreground": "#rrggbb", "lines": [[run, ...], ...]}` with one entry per
  `content.split("\n")` line and a run being `[text]`, `[text, "#rrggbb"]` or
  `[text, "#rrggbb" or null, flags]`: the default foreground is omitted,
  adjacent runs of one style are merged, flags are 1 bold, 2 italic, 4
  underline. Themes: `base16-ocean.dark` (dark), `InspiredGitHub` (light).
  The language comes from the file name or extension, then the first line
  (shebang); no match means no `highlight`. Limits: 512 KiB of text, 10 000
  lines, 2 000 characters per line and 300 ms, past which the preview is plain.
- **Prompt completion**, implemented: `GET /v1/sessions/{id}/complete?kind=file|command&q=PREFIX&limit=N`
  feeds the composer's `@` and `/`. `404` for an unknown session, `400` for
  another `kind`; a daemon without it answers `404` to every session, which
  clients read as "no completions".
  - `kind=file`: `[{path, dir}]`, relative to the session's working directory
    (the pane's), directories with a trailing `/`, at most `limit` (default
    30, 200 at most). A git repository is listed with `git ls-files -co
    --exclude-standard` (so `.gitignore` is respected; `git` must be in the
    daemon's `PATH`, else the walk below serves), anything else with a
    walk bounded to 8 levels and 30 000 entries that skips `.git`,
    `node_modules`, `target`, `.direnv` and `__pycache__`. The list is kept
    per directory (8 directories) and reused for every keystroke; it is
    rebuilt when the mtime of the repository's `index` changed or after 20 s
    (a new untracked file does not touch the index), by one request at a
    time. Ranking: an empty `q` gives the top level; a prefix of the path
    comes first and, when `q` names a directory (`src/`), shows that
    directory's children only (drilling down), then a prefix of the name, a
    substring, and last the letters in order; shallower and shorter first.
  - `kind=command`: `[{name, description, kind, insert}]` with `kind` `skill`,
    `command` (a file the user wrote) or `builtin`, and `insert` the text the
    agent understands, which clients put in the prompt as is. `q` (a leading
    `/` or `$` is ignored) matches a prefix of the name, a word of it, a
    substring, then the description. Files only are read, never an agent's
    server (OpenCode's `/config` stays untouched). The scan is cached per
    agent, working directory and configuration directory, and checked against
    the mtimes of everything it read (directories and `SKILL.md` files) at
    most every 5 s. The configuration directory is taken from the session's
    transcript path (`<dir>/projects/...` for Claude, so Claude Work's own
    directory counts; `<dir>/sessions/...` for Codex), not from the process
    environment. The first entry with a given `insert` wins: project, user, plugins, built-ins (so Codex's `$review` skill and `/review` command both stay).
    Skills with `user-invocable: false` are left out. Project directories are
    the working directory and its parents up to the repository root.

    | Agent | Sources | `insert` |
    | --- | --- | --- |
    | Claude Code, Claude Work | skills `<config>/skills/*/SKILL.md` and project `.claude/skills`; commands `<config>/commands/**.md` and project `.claude/commands` (`a/b.md` is `a:b`); plugins from `<config>/plugins/installed_plugins.json` (`skills/`, `commands/` of each install path, named `plugin:name`); fixed built-ins | `/name` |
    | Codex | skills `$CODEX_HOME/skills/*` (and `.system`), `~/.agents/skills`, project `.agents/skills` and `.codex/skills`, `/etc/codex/skills`; custom prompts `$CODEX_HOME/prompts/*.md`; fixed built-ins (table of 0.179) | skills `$name`, prompts `/prompts:name`, built-ins `/name` |
    | OpenCode | command files `command/` and `commands/` in `~/.config/opencode` and project `.opencode`; the `command` key of `opencode.json` (only that key is read); skills `skills/` there plus `.claude/skills` and `.agents/skills`; fixed built-ins | `/name`; skills are no slash commands in OpenCode (the agent loads them with its skill tool), so the insert is the sentence ``Use the skill `name`: `` |
    | Antigravity (agy) | skills `~/.gemini/config/skills`, `~/.gemini/skills`, `~/.gemini/antigravity-cli/skills`, `~/.agents/skills`, project `.agents`, `.agent`, `_agents`, `_agent` `/skills`; legacy workflows `workflows/*.md` there and in `~/.gemini/config/{workflows,global_workflows}`; plugins `plugins/<name>/skills` (`plugin:skill`) under `~/.gemini/config`, `~/.gemini/antigravity-cli` and its `builtin`; the CLI's own skills; fixed built-ins (from its changelog and `/help`) | `/name` |

    Built-in lists are tables in the source and follow the CLI versions
    named there; a new built-in is missing until the table is updated (only
    Codex shows its commands in a way no file lists). The agy plugin
    directories are the documented layout; no plugin was installed to verify
    them.
- **`GET /events`** (target form, see below): the only source of state. On connect a
  snapshot of the sessions, then events: `session.added`, `session.updated`,
  `session.removed`, `item.added`, `item.updated`, `item.delta`,
  `permission.requested`, `permission.resolved`, `question.asked`. Every event
  carries a per-session sequence number; a client that reconnects with its
  last numbers gets what it missed, or a fresh snapshot.
- **`GET /sessions/{id}/items?before=...`**: paged history.
- **Commands**: `POST /sessions/{id}/prompt`, `/answer`, `/keys`,
  `/interrupt`, `/focus`, and `POST /sessions` to start a session in a new
  tmux window. A command's reply only says whether it was accepted; the
  resulting change arrives on the event stream.
- **Phone module**: image uploads, the directory listing for the new-session
  picker, file and image viewing, and usage meters, as `tpp-chatd` offers them
  today.

During the migration the daemon also serves `tpp-chatd`'s current endpoints,
so the TermuxPP app keeps working before it moves to the event stream.

Payloads are JSON with camelCase keys, versioned by a `hello` frame on the
stream.

### Branching at a prompt

`POST /v1/sessions/{id}/branch {"item": "<id of a user item>"}` goes back to an
earlier prompt, for a client's "edit this prompt": it opens a second
conversation with everything **before** that prompt in a new window beside the
first, and answers with its session like `POST /v1/sessions/new`. The first
conversation is not changed and goes on if it was working. The prompt itself is
not sent; the client puts its text into the composer. Files are not changed
back. The health capability `branch` tells a client that this exists.

| Agent | How |
|-------|-----|
| Claude Code | The transcript up to the prompt's parent (`parentUuid`) is written as a new conversation next to the original (new UUID, mode 0600, never over an existing file) and resumed with `--resume`. Records after the parent (a direction the user had left before) and those that name the process, account or remote session of the original are left out. |
| Codex | `thread/fork` with `lastTurnId`, the turn before the prompt's, on a `codex app-server` of the daemon's own with the rollout's `CODEX_HOME`, then `codex resume`. It cuts between turns: a prompt that was added to a running turn is refused with 409. |
| OpenCode | `POST /api/session/{id}/fork {"before": "<message>"}` of its server, then `--session`. |
| Antigravity | Has no way to do it: 409 with a message to show. |

Nothing before the prompt: a new conversation of the same agent, model and
folder is opened instead. 404 when the item is not a prompt of the conversation
(any more), 409 when the conversation is not known for certain (see above),
502 with the reason when the agent could not do it. The model stays.

### The shelf

`POST /v1/sessions/{id}/shelve` puts a conversation aside: its window is closed
as by `close`, and the daemon remembers it until somebody goes on with it. That
works the same for every agent, since it is a resume by the agent's own id
(`shelf.rs`).

- It answers with the entry: `id` (that of the session, which it has again
  later), `agent`, `agentId`, `label`, `color`, `title`, `cwd`, `model`,
  `tmuxSession` (a name), `pinned`, `lastWords` and `shelvedAt`. Name and pin
  are those the conversation has now.
- Only what can be opened again is closed: 409, and nothing happens, when it is
  not known exactly which conversation the pane shows. The entry is on disk
  before the pane is killed; when it cannot be written the pane stays, and when
  the pane cannot be killed the entry goes.
- `GET /v1/shelf` lists them, newest first, as `{"items": [...]}`. The event
  stream has the list as `shelf` in its `snapshot`, and in `shelf.changed`
  whenever it changed. A daemon without them knows no shelf.
- `POST /v1/shelf/{id}/resume` opens it in a new window and answers with the
  session. It goes into the tmux session of the same name, made if it is gone,
  at its old index if that is free. One at a time, and one that is open by now
  is answered with instead of being opened twice. 404 when it is not on the
  shelf, 409 when its folder is gone.
- `DELETE /v1/shelf/{id}` takes it off without opening it. The transcript stays
  where the agent keeps it.
- One that was opened by other means (`/resume` in the agent, `/v1/history`)
  leaves the shelf when its session shows up. A task follows the events for
  that; nothing polls.
- It is kept in `shelf.json` in the state directory (0600, written by rename).
  Daemons of several tmux servers may share it, so it is read again under a
  lock before each change.

### Quick chats

For a question in between: no folder to choose, no window among those one works
in, and nothing to clean up. `POST /v1/sessions/new {"agent": "claude", "quick":
true, "prompt": "..."}` starts one (`quick.rs`, in the core and in the daemon).

- **Where.** In a tmux session of their own (`adhoc`), made for the first one
  and gone with the last. That it is in there is what makes a conversation a quick
  chat (`"quick": true` in the session): there is no list that could be wrong,
  and a window moved out by hand is an ordinary one from then on. Each has an
  empty folder of its own, `~/.local/share/tmux-harness/quick/2026-12-30-why-is-the-sky-blue`,
  named like the window by how the prompt begins.
- **The prompt** goes to the agent as it starts, so nobody has to stay until it
  takes input. All four have an argument for that, and keep the prompt until the
  folder is trusted: Claude and Codex `-- PROMPT`, OpenCode `--prompt=`, agy
  `--prompt-interactive=`. As tmux takes no command longer than 16 KB, the
  window's shell reads it from a file (0600, in the state directory) and removes
  that. 100 KB at most. An ordinary start takes a `prompt` too.
- **Trust.** Claude, Codex and agy ask whether to trust a new folder. The daemon
  answers that once for the folder it has just made, as long as that is empty.
- **The end.** One that is done or idle for a day is closed, with a record like
  any other that is closed. Not while it is pinned, being moved, has a prompt in
  its queue or a background task, is looked at in tmux, or has a draft in its
  prompt; then the daemon looks again an hour later. One that waits for the user
  or has failed stays. The daemon follows the hub's events and sleeps until the
  next one is due; there is no timer without a quick chat that is over.
- **The folder** stays when there is something in it. An empty one is removed,
  and made again when the conversation is resumed.
- **Keeping.** `POST /v1/sessions/{id}/keep` moves the window to the tmux session
  that was used last (or a new `main`); pane, conversation and folder stay the
  same. A terminal that shows the last quick chat goes along instead of being
  detached.
- **Other windows.** Without a target tmux takes the session that was used last,
  which is the quick chats' right after one was started. The daemon therefore
  names the target itself while there are any.

The `[quick]` table of the config file: `enable` (default true; `quick` in the
answer of `GET /v1/agents` tells clients), `tmux-session` (`adhoc`), `directory`
and `close-after` in seconds (86400; 0 never closes one).

`tmux-harness ask [--agent ID] [--model M] [--json] [TEXT]` starts one from a
shell and returns at once. The text also comes from stdin, or is asked for in a
terminal, so a tmux key can do it:

```tmux
bind a display-popup -E -h 3 -w 70% 'tmux-harness ask'
```

### Names and pins

`POST /v1/sessions/{id}/label {"title": "...", "pinned": true}` names or pins a
conversation, whatever its agent; `"rank": 5` gives it a place in the user's own
order of the conversations, smallest first, and 0 takes it out again. A field
that is left out stays as it is, and an empty `title` gives the agent's own
title back. It answers with the session.
Sessions carry the name as `title`, with `renamed: true`, `pinned: true`
and `rank`; each is left out when it has none. The daemon keeps them itself, by
conversation id (`labels.json` in its state directory, mode 0600, the latest 1000): only some
agents can rename a conversation and none knows a pin, and this way they
survive closing and resuming. `/v1/history` shows and searches the names too.
The agent's own title does not change, and neither moves to another host with
an open conversation; a shelved one takes both along. 409 while only the pane is known, not the conversation (an
agent that was just started). The health capability is `label`.

### Topics

What agents record as the title is not always readable: Codex, OpenCode and agy
make one up, but Claude Code titles a conversation once, from its first prompt,
and a hook that sets `sessionTitle` (say to the tmux window's name) replaces
that for good. So every agent can say itself what the conversation is about:

```console
$ tmux-harness topic "Tailscale fallback for the web UI"   # in the agent's pane
$ tmux-harness topic                                       # prints it
$ tmux-harness topic --clear
```

The command finds the agent by `$TMUX_PANE`, or by `--pane` where the shell of
the agent's tools does not have it, and sends `{"topic": "..."}` to
`/v1/sessions/{id}/label` (a pane id does as the id; an empty topic takes it
back). It works the same for all four agents, since it needs nothing of them
but a shell. The daemon makes one line of at most 80 characters of it, without
control characters, and keeps it in `labels.json` beside name and pin. While
only the pane is known, the topic waits there for the conversation, in memory:
it goes when another process runs in the pane.

A session's `title` is the first of these that there is:

1. the name the user gave it in a client (`renamed: true`);
2. a title the user gave it in Claude Code (`/rename`) after the topic;
3. the topic, which sessions also carry as `topic`;
4. the agent's own title, see [the events](#endpoints);
5. the start of the first message.

- **What is newer.** Claude's `custom-title` records have no time. With a topic
  the daemon therefore keeps the title of that moment and the topic before;
  a custom title that is neither came later. The next topic outranks it again.
  The other agents do not tell a name the user typed from one they made up, so
  with them the topic always wins; so it does where only recorded files are
  read (`/v1/history`, `resume`).
- **A window's name is no title.** Claude records what a hook set like a
  `/rename`. A `custom-title` that equals a name the window has, or had while
  this daemon ran (the last 16), counts as set by a hook: Claude's own
  `ai-title` or `summary` goes before it, and it stays only without one.
- **Where it shows.** Lists, notifications, the app API, the shelf,
  `/v1/history` with its search, and `resume`, which reads `labels.json`. It
  moves to another host with the conversation, open or not. Clients show
  `title` and need not know about topics; the window's name is `windowName` as
  before.

The health capability is `topic`.

### Recorded conversations

`/v1/history` lists what the agents recorded on disk, whether or not it runs:
the crate `tmux-harness-history` reads it, for the daemon and for the
[`resume`](resume.md) command alike. The daemon does nothing for it until a
client asks; it remembers what an unchanged transcript says about itself (id,
folder, title), so a second listing only looks at modification times. At most
two listings or searches run at a time, and one stops when its client goes away.
How the messages are searched is [below](#searching-the-messages).

- **`GET /v1/history?q=&messages=&agent=&cwd=&limit=&before=`** answers
  `{"items":[...],"next":T}`, the latest conversation first. The words of `q`
  must all be in the title, folder, agent or id. With `messages=true`, a
  message that contains `q` as a whole counts too, and `match`
  (`{"role","text"}`) is the part around it. `agent` is a configured id, `cwd`
  an absolute folder (exact) or a part of one. `limit` is 30 by default, 100 at
  most. `next` is the `before` of the next page, absent at the end; a message
  search answers after about 3 seconds with what it found so far, possibly
  nothing, and `next`.
- An item has `agent`, `kind`, `id`, `title`, `cwd`, `updatedAt` (Unix seconds),
  `session` (the open session that shows it), `missing` (its folder is gone) and
  `remote` (recorded on another machine and synced by Atuin).
- **`GET /v1/history/{agent}/{id}`** adds `messages`, the last ones, oldest first.
- **`POST /v1/history/resume {"agent","id","tmuxSession"?,"force"?}`** opens it
  in a new tmux window and answers with the session, or with the one that shows
  it already. A second request within a minute finds the first one's window.
  409 with `code` `directory_gone`, or `open_elsewhere` when a process outside
  tmux has the conversation open: two agents writing to one transcript damage
  it, so that needs `force`. 404 `unknown_conversation`, 502 `not_started`.

The health capability `history` tells a client that these exist.

#### Searching the messages

Nearly all of a transcript is what tools printed: 13 GB on the host used, of
which 54 MB were said. So `tmux-harness-history` (`texts.rs`) keeps that text in
`~/.cache/tmux-harness/search` (`0700`, its files `0600`), a file per transcript
with a line per message, and searches these: all of it takes 0.2 s instead of
more than 13 s. The very first search reads every transcript once, with four
threads, in about 15 s; as before it answers every 3 seconds with what it has.
OpenCode's messages are read from its database.

- **Only a search writes them.** Nothing runs for it otherwise. The daemon and
  `resume` share the files: each is written whole and then renamed, so whoever
  comes last wins and nobody reads half of one.
- **A transcript that grew** (same file, longer, same first and last 4 KiB of
  what was read) is read on from there. Less than 1 MiB of news is not written
  while the conversation goes on, only searched.
- **Anything else makes the text anew**: another file in its place, a shorter
  one, or one that changed without growing (by the `ctime`, which nobody can
  set). So what somebody removes from a transcript is gone here with the next
  search. One case shows late: a change in the middle of a transcript that has
  also grown since. Because of it one that grows is read from its start again
  after a day.
- **Texts of deleted transcripts go** with a search, every ten minutes at most.
- A broken file, or one of another version (`VERSION`, to be raised when
  `extract` or `plain` change), is made again. Without a cache directory the
  transcripts are read each time.

## Input and approvals

- **Prompts** go through the structured backend when there is one, otherwise
  through `load-buffer` and `paste-buffer` plus Enter, as in `tpp-chatd`. A
  prompt that arrives while a permission request or question is pending is
  held and sent once it is resolved. Before pasting into a pane, the daemon
  checks for an open menu and refuses with a clear error instead of typing
  into it. The details of the tmux path are under
  [Sending a prompt](#sending-a-prompt).
- **Claude approvals**: the `PermissionRequest` hook runs `tmux-harness hook
  --wait`, which sends the request to the daemon and blocks for the answer.
  Verified with Claude Code 2.1.346:
  - the TUI dialog stays visible and usable while the hook waits;
  - an answer from the hook dismisses the dialog; allow runs the tool, deny
    passes the message to the model (keep it a plain reason);
  - an answer in the TUI first wins; the hook is not killed and its late
    output is ignored, nothing runs twice; the daemon withdraws the request
    on the event that ends it: the same call's `PostToolUse` or
    `PermissionDenied`, the end of the turn or the session. An event of a
    subagent or of a parallel call leaves it open;
  - no answer (daemon down, timeout) leaves the dialog in place;
  - AskUserQuestion also arrives as `PermissionRequest` with
    `tool_input.questions`; returning allow with `updatedInput.answers`
    answers it.

  The hook's timeout is long (300-600 s), and it exits at once with no output
  when the daemon is not running.

  The daemon keeps each request per pane (from the hook payload and
  `$TMUX_PANE`) as the session's `dialog`, built from the tool and its input,
  not from the screen (`tmux-harness-core`'s `permission` module): title from
  the tool (and `· from the NAME agent` when a subagent asks), `detail` the
  whole command and then `Description: ...` (Bash), the URL (WebFetch) or the
  file and a summary of the change (Edit, Write), question "Do you want to proceed?",
  options `1` Allow and `2` Deny. Nothing is dropped silently (OpenCode the
  same): past 32,000 characters the last line starts with `…` and says how much
  is missing. The payload has no field for the TUI's warnings (a command it
  could not parse safely): `warning` is what the screen says between the
  command and the question, once it shows the same request. An `AskUserQuestion` shows the question's
  options as its options (flat fields for the first question; one at a time
  through `option:N`, then the next). Multi-select questions are held too.
  The dialog also carries `questions`, all of them, structured:
  `[{"header","question","multiSelect","options":[{"key","label","description","recommended"}]}]`.
  `key` is the option's number from 1 as text; `recommended` (omitted when
  false) is set when Claude's label ended in "(Recommended)", and `label` is
  then shown without the suffix. When a request and a dialog read from the pane exist,
  the request's dialog is the one clients get; they describe the same prompt.

  Claude shows a **subagent's** dialog only once the hook is done, so holding
  its request would hide it from the terminal. A tool request with an
  `agent_id` is therefore let go at once, without a decision. The daemon keeps
  what the payload said: when the dialog comes up on the screen, clients get it
  with the whole command, the description and who asks (matched by the
  command's text), and their answer presses its keys. It is forgotten when the
  dialog is gone or an event ends the request. `AskUserQuestion` is held as
  ever.

  A response for a session with a pending request answers through the hook:
  `approve` and `option:1` allow, `deny` and `option:2` deny (the model sees
  "The user denied this request."), `option:N` or `keys` with text answers a
  question (`updatedInput.answers`, the question's text mapped to the label).
  The structured form answers all questions at once: `{"action":"answers",
  "answers":[{"question":0,"options":["1"]},{"question":1,"options":["1","3"]},
  {"question":2,"text":"free text, may name /uploaded/image.png"}]}` (ws
  `respond` frame and `POST /sessions/{id}/respond`). Every question needs
  exactly one answer, either `options` (keys; several only for a multi-select
  question) or `text` ("Other"; passed through as typed, image paths
  included); anything else is refused (`respond_refused` on the ws, 400 on
  HTTP) and the request stays. The hook answers with
  `updatedInput.answers`, the question's text mapped to the answer: the
  option's own label (with Claude's "(Recommended)" suffix, which Claude
  recognizes), for a multi-select question the chosen labels in option order
  joined with ", ", for free text the text. The ", " join is an assumption
  about Claude Code's own encoding of multi-select answers, not verified
  against a release; it is pinned by the tests in `permissions.rs`. With no
  request pending, `answers` is a 409 on HTTP and an error frame on the ws.
  No keys are sent, and the first answer wins: a second one finds no request
  and falls through to the keys, as does an answer whose hook is gone.
  `escape` cancels the request and is then sent to the pane.

  A pending request is cancelled, waking its hook with "no decision" (so it
  exits silently and the TUI dialog stays authoritative), on the next
  `PreToolUse`, `PostToolUse`, `PostToolUseFailure`, `Stop`, `StopFailure`,
  `UserPromptSubmit`, `SessionStart` or `SessionEnd` of that pane; when the
  dialog it was seen on has left the screen (answered in the TUI); and when
  the pane or session is gone. A request never seen on the screen (a prompt
  the screen rules do not know, such as `AskUserQuestion`) is cancelled by the
  events only. The daemon holds a request for 15 minutes at most.
- **Codex approvals**: the daemon answers `item/commandExecution/requestApproval`,
  `item/fileChange/requestApproval` and `item/permissions/requestApproval` as a
  second app-server client (implemented); the first answer wins, a late one is
  ignored, the TUI dismisses its own prompt, and `serverRequest/resolved`
  withdraws the dialog when the TUI was first. The options come from
  `availableDecisions` (`accept`, `acceptWithExecpolicyAmendment`,
  `acceptForSession`, network policy amendments, `decline`, `cancel`), in
  order, keyed 1 to 9; `approve` is `accept`, `deny` is `decline`, else
  `cancel`, and `option:N` the Nth decision; `escape` answers `cancel` (else
  the deny option) instead of typing Escape into the TUI. A permissions
  request grants exactly what was asked, for the turn or the session, or
  nothing.
- **Codex questions** (implemented, schema of Codex 0.177 generated with
  `codex app-server generate-json-schema`; not yet run against a real
  question): the same session dialog carries `questions`, and
  `{"action":"answers"}` answers them (see "Structured questions for every
  agent" below). `item/tool/requestUserInput` (the `request_user_input`
  tool): one question per entry, the options as options (label and
  description), `isOther` or a question without options takes free text. A
  question with `isSecret` is not exposed (the secret would travel through the
  app); it stays with the TUI. Result:
  `{"answers": {"<question id>": {"answers": ["<label>"]}}}`, the chosen
  option's label; free text goes as `"user_note: <text>"`, which is how
  Codex's own composer reports a note (an assumption, not verified). With
  one question `option:N` works too. `mcpServer/elicitation/request`: a
  `form` whose properties are all booleans, enums (`enum`, `enum` with
  `enumNames`, `oneOf` with `const`/`title`), multi-select arrays (`items.enum`
  or `items.anyOf`), strings or numbers becomes one question per property
  (header the title or the name, booleans offered as Yes and No); the
  properties come in the key order of the JSON object, which is sorted; the
  result is `{"action":"accept","content":{name: value}}` with typed values
  (`true`, `"prod"`, `["eu","us"]`, `3`); required properties must be
  answered. Any other form (`openai/form`, `openaiForm`, a property that is
  not simple) is one free-text question that takes a JSON object and sends it
  as `content`. A `url` request shows the URL and the options Continue
  (`{"action":"accept"}`), Decline and Cancel. `deny` answers
  `{"action":"decline"}`, `escape` `{"action":"cancel"}`. The request
  user input schema has no decline: both send `{"answers":{}}`, and whether
  Codex then ends the turn or continues without answers is unverified. The
  thread's status is `waiting_input` for questions, `waiting_approval` for
  approvals; both are the state `waiting`.
- **OpenCode approvals**: `permission.asked` is the session's dialog, with
  three options: `1` Yes (`once`), `2` Yes and don't ask again for the
  request's patterns (`always`), `3` No (`reject`). `approve`, `deny` and
  `option:N` answer it with `POST /api/session/{id}/permission/{request}/reply`
  (`{"decision": ...}`); a reply that got 404 means the TUI answered first. An
  answer in the TUI (`permission.replied`) clears the dialog. When the pane is
  not attached, or no request is open, the keys are sent as before. The
  three options are also what the dialog's `options` hold (keys 1 to 3, the
  decision of each named in the label); permissions carry no `questions`, so
  clients keep the approve/deny buttons.
- **OpenCode questions** (OpenCode 2.6.4; found in the embedded API
  reference and the bundled source of the binary, no server was started or
  queried): the `question` tool and any other form of a tool or plugin are
  *forms*. Events `form.created` (`data.form`: `id`, `sessionID`, `title`,
  `metadata`, `fields`), `form.replied` and `form.cancelled` (`data.id`,
  `data.sessionID`); `GET /api/session/{id}/form` lists the open ones (asked
  every 20 s for the sessions that run a turn, besides the events);
  `POST /api/session/{id}/form/{form}/reply` takes
  `{"answer": {"<field key>": <value>}}`. The `question` tool makes a field
  `q0`, `q1`, ... per question (`title` the header, `description` the
  question, type `string`, or `multiselect` for `multiple`, `options` with
  `value`, `label` and `description`, `custom` for free text); the value of an
  answer is the option's value (the label as written, "(Recommended)"
  included), a list for a multiselect, or the typed text (a list of one for a
  multiselect). Other field types map too: `string` without options is text,
  `number` and `integer` text parsed to a number, `boolean` Yes and No
  (`true`, `false`); `hidden` fields are skipped and a form with an
  `external` field (a URL to open) stays with the TUI. The session shows the
  form as its dialog (`questions`; a permission request comes first), state
  `waiting`. There is no cancel call: `deny` interrupts the session's turn
  (`.../interrupt`), which makes the server cancel the form (`form.cancelled`
  closes the dialog); `escape` does the same while a turn runs. Not verified
  against a live server: the reply and the events were read from the API
  reference and the bundled schemas, the fake-server tests pin the encoding.
- **Everything else**: screen rules find the dialog and the daemon sends the
  keys for the chosen option.

### Dialogs

Whatever the agent, an approval or choice dialog is read from the pane: the
screen rule (`tmux-harness-core`'s `detect_dialog`) looks at a plain capture
for a question line, numbered options directly below it (`1. Yes`, with or
without the `❯` cursor, labels that wrap joined) and at most one footer line
after them (below it, Claude may draw the session name in a rule:
`──── my-session ─`). Numbered lists in the transcript never match, since the composer
is below them. It reports:

```json
{
  "id": "screen-5d2c0a91",
  "title": "Bash command",
  "question": "Do you want to proceed?",
  "detail": ["touch hello.txt"],
  "options": [
    {"key": "1", "label": "Yes", "selected": true},
    {"key": "4", "label": "No", "selected": false}
  ]
}
```

`title` and `detail` are optional (the heading, and the command or diff the
question is about, one entry per line), and so is `warning` (what Claude says
between the command and the question, such as that it could not rule out
something dangerous). `key` is the digit that selects the
option. The registry looks at the screen of sessions with no state, an unknown
state or `waiting` on its poll (only when the pane's activity stamp changed), and a session that shows a dialog is
`waiting` unless a hook said otherwise, so sessions that started before the
hooks were installed work too (a pending `PermissionRequest` hook request
replaces the dialog read from the screen, see Claude approvals above); the state returns to none when the dialog
closes. The pane poller of a connected client reports it within 750 ms. Quick
options of a session summary are the first option (`Approve`) and the "No"
option (`Deny`), as `respond` with `option:N`.

A backend that holds the dialog itself (Codex's approval requests) supplies
it directly, with options built from the request instead of read from the
screen, and a response to it answers the request instead of pressing a key.

Claude's own start-up and limit dialogs are recognized by their wording and
carry a `kind`, so an app can tell them from tool approvals, and while one is
open the daemon refuses prompts (the send check asks the same rule) and mode
switches:

| `kind` | Heading | Options |
| --- | --- | --- |
| `trust-folder` | `Do you trust the contents of this project?` (agy), `Trust this folder?` (Claude 2.1.354), `Do you trust the files in this folder?` (older) or `Quick safety check: Is this a project you created or one you trust?` under `Accessing workspace: <path>` (the title) | `Yes, proceed` / `Yes, I trust this folder`, `No, exit` |
| `bypass-permissions` | `WARNING: Claude Code running in Bypass Permissions mode` | `No, exit`, `Yes, I accept` |
| `resume-choice` | `This session is 18h old and 560.4k tokens.` | `Resume from summary (recommended)`, `Resume full session as-is`, `Don't ask me again` |
| `effort-change` | `Change effort level?` or `Use <model> at <level> effort by default?` | `Yes, switch to <level>` / `No, go back`; `Keep <level>` / `Switch <model> to <level> effort` |
| `model-change` | `Switch model?` | `Yes, switch to <model>` / `No, go back` |
| `usage-limit` | `What do you want to do?` under `You've hit your session limit · resets ...` (the title) | `Stop and wait for limit to reset`, `Wait here, then continue automatically at ...`, `Switch to usage credits` |
| `usage-limit-wait` | the footer `Continuing automatically at 4:00pm · Esc to cancel` | none (answer with `escape`) |

Newer Claude versions hide the digits of a chooser (the cursor `❯` on one
label, the footer `Enter to confirm · Esc to cancel`). Such a dialog has
`"numbered": false` and its options are keyed by position (`1` is the first
line): `option:N` moves the cursor with Down or Up from the option it is on and
presses Enter, `approve` and `deny` pick the first option that starts with
`Yes` and `No`. A hidden-index chooser is only reported when its heading is one
of the above; the pickers of `/model` and the like end in the same footer and
stay with the modal rule. The wordings come from Happier's fixtures and Claude
2.1.x captures; the digit-less forms and the usage-limit wait have not been
seen on this host.

Verified with Claude Code 2.1.346 (Bash, edit and "don't ask again" prompts;
the digit alone answers, no Enter). The Codex approval dialog is covered by a
synthetic fixture only; that its dialog accepts digits is not verified.

## Compatibility

- `tmux-harness hook` runs next to `tmux-agentbar hook` in the agents' hook
  configuration; neither touches the other's pane options. The daemon derives
  the state from the events with tmux-agentbar's transitions (idle instead of
  done when the window is being looked at), mirrors it to `@harness_state`,
  `@harness_since` and `@harness_prompt` (read back after a daemon restart)
  and runs the global `@harness-on-state-change` when it changes. The
  TermuxPP notifications keep using `@agb-on-state-change` until they move
  to the harness option.
- The rollout changes the hook configuration (Home Manager) in the same step
  that installs tmux-harness: `tmux-harness hook` for SessionStart,
  UserPromptSubmit, PreToolUse, PostToolUse, Notification, Stop, StopFailure
  and SessionEnd, and `tmux-harness hook --wait` for PermissionRequest.

## Configuration

A TOML file, `$TMUX_HARNESS_CONFIG` or else
`${XDG_CONFIG_HOME:-~/.config}/tmux-harness/config.toml`, read by the daemon
and by `tmux-harness pick`. It is optional: built-in entries cover Claude
Code, Codex, Antigravity and OpenCode. A missing file means the built-in
behaviour; a file that does not parse means the same, with a warning in the
daemon's log. Entries are `[[agents]]` tables:

```toml
[[agents]]
id = "claude-team"              # required; the variant id, also the entry's name
kind = "claude"                 # built-in agent: picks the transcript parser
label = "Claude Team"
processes = ["claude"]          # process names (comm) that identify the agent
pane-agent = "claude-team"      # match: the pane's @agent option equals this
args = ["--profile=*"]          # match: each pattern fits one argument
env = { CLAUDE_CONFIG_DIR = "*/team" }   # match: each variable fits its pattern
command = "claude-team"         # how a client starts it in a new window
config-dir = "~/.config/claude-team"   # where its conversations are, for `resume`
icon = "..."                    # a Nerd Font glyph
color = "#8b5cf6"
models = [                      # what a client offers for `--model` and `/model`
  { id = "opus", label = "Opus" },
  { id = "claude-sonnet-5-5" },   # the label defaults to the id
]
default-model = "opus"          # what it starts with; only where that cannot be found out
```

The Nix modules ([nix.md](nix.md)) write this file: typed options for the
entries, their models and the usage sensors, and a free-form `settings` for
everything, which wins where both say something. So a new key needs no new
option to be usable.

An entry with an `id` of a built-in one overrides the fields it sets. `*` is
the only wildcard. `kind` is the closed set the daemon has parsers for; an
entry without one only gives `pick` a label and a colour.

**Matching.** The built-in process rules decide *that* a pane runs an agent
and its kind (an entry's `processes` adds process names for its `kind`). The
config then picks the entry, the variant, by the first rule that matches:

1. the pane's `@agent` option equals an entry's `pane-agent`, else its `id`
   (a wrapper that says what it is wins);
2. an entry with `args` or `env` whose patterns all match the agent
   process's command line and environment, in config order (the built-in
   entries, then the file's);
3. the entry whose `id` is the kind's name (`claude`);
4. an entry of that `kind` that has no `pane-agent`, `args` or `env`;
5. an entry that lists the process name in `processes`.

Entries of another `kind` never match. No entry at all leaves the session
with `agentId` equal to the kind's name and no label, icon or colour.

**What clients get.** Every session in `GET /v1/sessions` and in the
`/v1/events` payloads carries `agentId` (the entry's id), and `label`,
`icon` and `color` when the entry has them; unknown fields are left out.
`GET /v1/agents` lists the agents a client can start:

```json
{"agents": [{"id": "claude-team", "kind": "claude", "label": "Claude Team",
             "icon": "...", "color": "#8b5cf6", "command": "claude-team"}]}
```

An entry is listed when its `kind` is known and it has a command: its
`command`, or for the plain entry of a kind (`id` equal to `kind`) the kind's
name. `POST /v1/sessions/new` takes an optional `agentId`: its `command`
stands in for an empty one, the new session gets the entry's look, and a
`pane-agent` is set as the pane's `@agent` option.

**Models.** An entry's `models` are listed in `GET /v1/agents` as
`"models": [{"id": "opus", "label": "Opus", "resolved": "claude-opus-5-6",
"efforts": ["low", "high"]}]` (left out when empty; `resolved` is the id
sessions report for an alias, `efforts` the levels the model takes, the least
first; an entry of the config may give both). An entry
that lists none is asked its CLI, since the names depend on the provider and
the account:

| Kind | Source | Ids (label) | `efforts` |
|---|---|---|---|
| Claude Code | the control request `initialize` over `--input-format stream-json`, as the Agent SDK's `supportedModels()` does: the rows of `/model` without `default` (messages typed by the crate `claude-codes`) | `value` (`displayName`) | `supportedEffortLevels` (`resolved` is `resolvedModel`) |
| Codex | `codex debug models`: the catalog entries with `visibility` `list`, by `priority` | `slug` (`display_name`) | `supported_reasoning_levels[].effort` |
| OpenCode | `opencode models` | `provider/model` | the variants of the server's `GET /api/model` (only `providerID`, `id` and `variants[].id` are read), with `default` first; none without a server |
| Antigravity | `agy models` | the id before the tab (the label after it) | from the ids: it lists a model once for each effort |

Claude Code is asked through each entry's own command and `config-dir`, because
they choose the account, with hooks and MCP servers off: about 0.2 s, no prompt
and no saved session. When it does not answer within 20 s the entry offers the
aliases `opus`, `sonnet` and `haiku`. A wrapper for a gateway should list its
`models` itself: the gateway's raw list is long and repeats itself.

The daemon runs the CLIs in parallel at startup and answers
`GET /v1/agents` from that cache, so no request waits for a CLI (OpenCode's
takes seconds, and one after another they could outlast a client's timeout).
A list older than ten minutes (six hours for Antigravity, whose `agy models`
starts every MCP server it is configured with; one minute when the CLI is
missing, fails or lists nothing) is still served, and the request that found it starts one
refresh in the background; nothing runs while nobody asks. The CLI runs
without a session, so it costs no tokens. An entry's own
`models` always win. Except for Claude Code, entries of one kind share the list
(the CLI of the kind is run, not the entry's `command`). `pick` ignores
`models`.

**Default model.** Each agent of `GET /v1/agents` has a `defaultModel`, the
model it starts with when it is told none: the id of one of its `models`, else
the full id that its sessions report. It is left out when it is not known,
which is better than a wrong one. An entry's `default-model` wins; else:

| Kind | Source |
|---|---|
| Claude Code | its answer to the control request `get_settings` (`applied.model`), asked together with the list, for entries with `models` of their own too. It covers the user's settings, `ANTHROPIC_MODEL` and what a wrapper sets, a `--settings` file included. That is why the CLI is asked with `--safe-mode` and not with settings that turn the hooks off, which would replace the wrapper's. A version without that option says nothing about its default |
| Codex | the `model` of `config.toml` in the entry's `config-dir`, a `profile` named there first; then that of `/etc/codex/config.toml`; then the first model of `codex debug models`, which the app-server's `model/list` marks `isDefault` |
| OpenCode | what its TUI (v2) takes: the `model` of the agent it starts with, else the `model` of the global `opencode.json`, else the last one used (`model.json` in its state directory). Nothing when `opencode models` does not list it: the TUI goes on to the next, but that list lacks a provider now and then. Only for the plain entry; the server's configuration is never asked for, it holds keys |
| Antigravity | `model` of its `settings.json`, a label, which can have a version that the label of `agy models` lacks: "Gemini 4 Hydrogen (Medium)" is `gemini-4-hydrogen-medium`. Without that setting it is not known |

The settings files are looked at with each request, but read only when their
time or size changed, and only the keys above are kept. When the user's
settings of Claude Code name another model than before, it is asked again in
the background, and the default is left out until it has answered. Not covered:
settings of a project (`.claude/settings.json`, `opencode.json` and the like in
the folder), managed ones of Codex, an `opencode.jsonc` with comments and a
`command` that chooses the model or a profile by an option. In the last two
cases nothing is said.

`POST /v1/sessions/new` takes an optional `model`, a plain id (letters,
digits and `._:/@+#-[]`, no leading `-`), which is appended to the launch
command as `--model <id>`: Claude Code, Codex (also `-m`) and Antigravity take
that flag. OpenCode's TUI took it until v2, which refuses it
(`Unrecognized flag: --model`; only `opencode run` and `mini` take `-m`), so
for OpenCode the daemon runs `<command> --help` once and appends the flag
only when it is listed; otherwise the model is left out and the session
starts with OpenCode's default (switch it afterwards with
`POST /v1/sessions/{id}/model`).

**Shell windows.** `POST /v1/windows/new` opens a window with the user's shell
and returns `{tmuxSession, windowId, paneId}`. All fields are optional: `cwd`
(`~` works; the home directory when it does not exist), and where the window
goes: `pane`, any pane of the wanted tmux session (a terminal knows the one it
shows), or `tmuxSession`. The window becomes the current one of its tmux
session, so a terminal attached there shows it. An unknown pane is a 400.

**Reloading.** The registry stats the file on each poll (every 2 s) and loads
it when its modification time or size changed, or on SIGHUP. When the agents
changed, every pane is resolved again, so sessions follow the file without a
restart. The `@agent` option is part of what the registry watches: a wrapper
that sets it after the agent started still gets its variant.

**Hosts.** `[[hosts]]` tables, read only by `tmux-harness pick`, name other
machines whose sessions it lists over ssh (`name`, and optionally `ssh`,
`socket`, `command` and `enabled`); the daemon ignores them. A broken `[[hosts]]`
section disables the hosts without touching the agent entries. The transport,
the remote CLI (`sessions`, `send`, `respond`) and what Enter does are in
[Session picker](pick.md#other-hosts).

Custom usage commands and similar client concerns stay in the clients. The
`[homeassistant]` table and `[agents.usage]` are described in
[Usage pace](#usage-pace).

## Facts from structured channels

The daemon reads the pane only where no structured channel carries a fact (see
`AGENTS.md`). Claude's hooks, transcript and status line, Codex's app-server and
OpenCode's server tell the daemon, per session, what a screen scrape used to:
the size of the prompt queue, the permission mode, the model and effort, token
counts and context share, cost, background commands and the usage limits. Each
source folds what it learns into one agent-neutral `AgentFacts` per pane
(`tmux_harness_core::facts`); `AgentFacts::apply_live` is the one place the mode,
queue, effort, agent and token numbers reach `live`, for every agent. Codex and
OpenCode store theirs in the hub (`Hub::set_pane_facts`, applied after the
transcript summary); Claude's `ClaudeFacts::agent_facts` produces the same shape
from hooks and status line and is applied by `fill_live` (its model and limit
have their own path, below). So the wire is the same whichever agent a fact comes from:
one name per fact, no agent-specific duplicates. Facts
that the source does not state stay as the transcript or the screen derived
them; a source that goes away (connection lost, pane unbound) takes its facts
with it.

### Wire

On the session (`GET /v1/sessions`, `session.updated`), all left out while
unknown:

| Field | Meaning |
| --- | --- |
| `queueSize` | prompts waiting in the agent's queue, only when more than 0 |
| `permissionMode` | the permission mode (`default`, `acceptEdits`, `plan`, `bypassPermissions`); Codex and OpenCode map onto Claude's names, see below |
| `model` | the model; the structured source wins over the transcript |
| `effort` | reasoning effort: Claude's status line `effort.level`, Codex `effort`, the OpenCode model variant |
| `agentName` | OpenCode's selected agent (`build`, `plan`, ...) |
| `tokens` | `{total?, context?, window?, contextPercent?, cost?}`: `contextPercent` is the share of the context window in use (Claude's status line; for Codex computed from `context` over `window`), `cost` what the session cost in US dollars (Claude's status line, OpenCode's server; Codex reports none), `total` the session's tokens (Codex thread, OpenCode input, output, reasoning and cache; Claude's status line carries none, so it is left out), `context` what the last Codex model call put into the window |
| `limitHit` | `{since, detail?, autoResume?, resetsAt?}` while a usage limit holds (Unix seconds): Claude `StopFailure` with `rate_limit`, Codex a rate-limit window at 100 %, agy a `ResourceExhausted` line in its log; see the table below |
| `tasks` | the background commands and agents (Claude's task items, kind `shell` for the Codex background terminals and OpenCode shells) |

On the chat connection's `state` frame: `queued` (true when `queueSize` is
above 0, else the screen's hint for agents without a source), `queueSize`
(only above 0; the same count for every agent) and `canBackground` (Claude: a
foreground `Bash` in flight, OpenCode: its tool events; both before the screen).

`GET /v1/usage` and `usage.updated` list `claude`, `codex` and `opencode` from
their own sources (see "Usage" below).

### Codex (app-server, 0.179.0; schema generated with `generate-json-schema --experimental`)

| Fact | Source | Status |
| --- | --- | --- |
| queue size | `thread/queue/changed` carries only the thread id, so the daemon calls `thread/queue/list` after each notification (one call at a time, another one if a change came meanwhile) and after `thread/resume`; the size is the number of `data` entries | schema verified, not run against a live server |
| settings | `thread/resume` response (`model`, `reasoningEffort`, `approvalPolicy`, `sandbox`, `collaborationMode`) and `thread/settings/updated` (`threadSettings`: `model`, `effort`, `approvalPolicy`, `sandboxPolicy`, `collaborationMode`); without the app-server the rollout's `turn_context` and `thread_settings_applied` give the same (snake_case, kebab-case sandbox types; a `permission_profile` of `disabled` is no sandbox) | schema verified; the rollout records seen in a real 0.179.0 rollout |
| usage limits | `account/rateLimits/read` once per connection, then `account/rateLimits/updated` (sparse: windows that are null keep their old value; only limit id `codex`); the 300 minute window is the first meter, the 10080 minute window the week (`weeklyPercent`, `weeklyResetAt`, pace) | schema verified; the rollout `token_count.rate_limits` has the same fields |
| tokens | `thread/tokenUsage/updated` (`total`, `last`, `modelContextWindow`); rollout `token_count.info` | schema verified; `last.totalTokens` as the context size is an approximation |
| background terminals | `thread/backgroundTerminals/list` once subscribed, again 2 s after a command execution item or a turn completed, and every 30 s while some are held (there is no notification when one ends); each is a `shell` task, its start is the time the daemon first saw it (the protocol gives none) | schema verified; the trigger set is inferred |
| move to background | none: `thread/backgroundTerminals/*` lists, cleans and terminates; no call moves a running command. `respond background` answers that | verified in the schema |

**Permission mode.** Codex has no Shift-Tab mode. The approval policy and the
sandbox are shown as the Claude mode they amount to: collaboration mode `plan`
is `plan`; no sandbox and never asking is `bypassPermissions`; a read-only
sandbox, `untrusted`, or no sandbox with asking is `default`; a workspace-write
sandbox is `acceptEdits`. Unknown sandbox (a partial update) gives no mode. The
mapping is an approximation.
`POST /v1/sessions/{id}/mode` sets the inverse with `thread/settings/update`, from
the next turn on: `plan` the collaboration mode only; `bypassPermissions` never
asking and no sandbox; `acceptEdits` `on-request` and `default` `untrusted`, both
with a workspace-write sandbox (one that is already there stays, with its own
writable roots). `auto` is refused, and without the app-server it is `501`.
OpenCode's modes are its agents and agy has no call for it (Shift-Tab, unread by
any channel): `501`.

**Compaction.** The `contextCompaction` item (`item/started`, `item/completed`)
sets `compacting`; `/compact` from a client becomes `thread/compact/start`, since a
slash command sent as a turn would be a prompt to the model.

**A newer server.** Notifications and requests that are neither handled nor on the
list of 0.179.0 are logged once and reported by `GET /health`.

### OpenCode (server 2.6.5; event schemas read from the binary, shapes of the 2.5.1 recording)

| Fact | Source | Status |
| --- | --- | --- |
| queue size | the user items of the inbox: `session.inbox.enqueued` (`inboxID`, `item.delivery` `steer` or `queue`) adds, `.delivered`, `.cancelled` remove, `.delivery.changed` updates; `GET /api/session/{id}/inbox` (`data`: items with `type`, `delivery`) is read at attach, then every 20 s only for sessions that run or hold prompts, because the stream is lossy; the queue is unknown, not 0, until that first read | events verified in the binary and (enqueued) in the 2.5.1 recording; the list envelope is assumed to be `{data: [...]}` like `/form`; 2.5.1 sent no delivery events |
| agent, model, variant | `session.agent.selected` (`agent`), `session.model.selected` (`model`: `providerID`, `id`, `variant`); at attach `GET /api/session/{id}` (`data.agent`, `data.model`), once per connection | event schemas verified in the binary; the `agent` field of the session body is inferred from `session.created` |
| permission mode | agent `plan` is `plan`; other agents give none (they are not a Shift-Tab mode and `build` allows or asks by configuration) | decision |
| tokens, cost | `session.usage.updated` (`tokens`: `input`, `output`, `reasoning`, `cache.read`, `cache.write`; `cost`): the session's totals, they grow monotonically in the 2.5.1 recording; the context window is not reported on this event (`/api/session/{id}/context` returns the messages, `/api/experimental/session/{id}/context/usage` is experimental with an unverified payload, neither is read) | verified in the binary and the recording |
| usage limits | `GET /api/experimental/usage/limits` (the Go allowance of the signed-in console workspace: `go.rolling`, `go.weekly`, `go.monthly` with `percent`, `limited`, `resetsAt` in ms; `null` without a sign-in) as agent `opencode`: rolling is the first meter, weekly the week; asked only when a client wants usage (every 3 min at most) | schema verified in the binary, not run against a live server |
| background | `session.shell.started` / `.ended` (`shell`: `id`, `command`, ...) are `shell` tasks; `session.tool.called` with a string `input.command` marks a foreground command until `session.tool.success` / `.failed` or the end of the turn, and while one is in flight and the turn runs the state frame says `canBackground`; `respond background` does `POST /api/session/{id}/background` ("moves the active foreground backgroundable tools into background observation; idle requests are a no-op") | endpoint and events verified in the binary; that every tool with a `command` is backgroundable is inferred, a wrong guess is a no-op |

The output of a shell (`session.shell.ended`'s `output`) and the prompt texts
of the inbox are never stored or logged.

## Usage pace

`GET /v1/usage` lists the usage meters per agent id (`claude`,
`claude-work`, `codex`, `agy`, ...; accounts are separate entries):

```json
{"usage": [{"agentId": "claude-work", "primaryPercent": 12, "secondaryPercent": 61,
            "reset": "2026-12-19T18:53:00Z", "weeklyPercent": 61.0,
            "weeklyResetAt": "2026-12-23T00:00:00Z",
            "pace": 10.0, "paceSource": "builtin"}]}
```

Every number comes from the agent itself (see
[Facts from structured channels](#facts-from-structured-channels)): Claude's
from its status line, Codex's from its app-server, OpenCode's from its server
and Antigravity's from the server of an open window
(`RetrieveUserQuotaSummary`). `agy usage --json` has the same numbers, but
starts every MCP server that agy is configured with, 10 s of CPU and more each
time, and has no option against it. So it runs only where no server can be
asked, at most once an hour. An account of which no agent has
reported anything since the daemon started has no entry. No other tool is
asked: codexbar was, and cost 35 s of CPU each time, nearly all of it for
Antigravity numbers that `agy` gives as well.

`primaryPercent` and `reset` are the 5 h window (ISO 8601 UTC; a text of the source that is not understood stays as it is),
`secondaryPercent` the second window. The new fields are the week:

| Field | |
| --- | --- |
| `weeklyPercent` | weekly usage in percent; only when the source says that the window is the weekly one (Claude's `seven_day`; Codex's window of 10080 minutes, or its second one when no length is given; the Antigravity bucket named weekly) |
| `weeklyResetAt` | ISO 8601 UTC, when the reset is known and still ahead |
| `pace` | number or `null` |
| `paceSource` | `"builtin"`, `"homeassistant"` or `null` |

**Pace** is how far the weekly usage is ahead of a linear burn, in percentage
points: `pace = weeklyPercent - elapsed`, with `elapsed = (now - (reset - 7 d)) / 7 d * 100`
clamped to 0 to 100, the percent clamped to 0 to 100, rounded to one decimal.
Positive burns faster than the week allows, negative leaves room. The built-in
pace needs the weekly percent and a weekly reset that names a day; without
either, after the reset (the numbers are stale), or when the reset is only a
time of day, `pace` is `null`. It is computed when a response is built, from
the last fetched numbers, so it moves with the clock.

Reset texts are read as: ISO 8601 (`2026-12-19T20:00:00Z`, with an offset or,
without a zone, local time), a day without year (`Dec 19 at 8:00PM`,
`December 19, 8:00 PM`; the next such date, local time) and a time of day
(`7:53 PM`, `19:53`). A time of day is the reset of the 5 h window: it never
makes a weekly reset, so it never gives a pace.

**Home Assistant.** An entity can supply the pace (and the weekly percent)
instead. The config names the instance once and the entities per agent:

```toml
[homeassistant]
url = "https://ha.example.com"                  # base URL (http or https)
# url-file = "/run/secrets/ha-server"           # or: the URL from a file (first line)
token-file = "/run/secrets/ha-token"            # long-lived access token; `token_file` works too

[[agents]]
id = "claude-work"
[agents.usage]
pace = { homeassistant = "sensor.example_week_pace" }
weekly = { homeassistant = "sensor.example_week_usage" }   # optional
```

`[agents.usage]` belongs to the `[[agents]]` entry above it, like its other
fields; an entry with the `id` of a built-in one adds it to that agent. The
daemon reads `GET {url}/api/states/{entity_id}` with
`Authorization: Bearer <token>` and takes `state` as a number; `unavailable`,
`unknown` and non-numbers count as no value. A Home Assistant pace wins
(`paceSource: "homeassistant"`); without a value, the built-in pace stands. An
agent that has such an entry is listed even when no built-in source knows it.
The token file is read for each request; the token appears in no log, error
or response. The entity id must be `domain.object_id` (lower case letters,
digits and `_`).

**When Home Assistant is asked.** Never in the background. Only while a
client wants usage: on a `GET` or `POST /v1/usage`, and once a minute while a
client is connected to `/v1/events`. Each entity is requested at most once per
minute (the answer, also `unavailable`, is cached for 60 s, and one request
per entity is in flight at a time), with a 5 s timeout, no redirects and no
proxy. After an error the entity waits 2, 4, 8 and then 16 minutes before the
next try, and its last good value is served for up to ten minutes. With no
client, no request is made. The numbers that are asked for (`agy`,
OpenCode) are fetched at most every 3 minutes on a request, and every 10 minutes by the
event watcher.

**Event.** While at least one client is connected to `/v1/events`, a watcher
looks every 61 s and sends
`{"type": "usage.updated", "usage": [...]}` (the list `GET /v1/usage` returns)
when something changed: a percent, a reset, the pace in whole percentage points
or its source. No client, no watcher. A client fetches `GET /v1/usage` once
when it connects; an event is the first sign only after a change.

### Saved resets

Some accounts have resets of their usage limits saved up, to use when they like.
An entry of `GET /v1/usage` and `usage.updated` has them as `resets`, only when
the agent's server tells of them:

```json
{"available": 3, "list": [{"id": "...", "title": "5-hour reset", "description": "...",
  "left": 2, "expiresAt": "2027-01-10T12:00:00Z", "refills": ["Gemini Models: 5 hours"],
  "keeps": ["Gemini Models: week"], "usable": false, "whyNot": "..."}]}
```

`available` counts all of them. `list` has each kind, the first to end first,
and may hold fewer, or be absent. In an entry only `id` and `left` are always
there: what the source does not say is left out, never guessed. Without
`resets` nothing is known, which is not the same as none.

`POST /v1/usage/{agentId}/reset` uses one. Two may never go for one press:

- `operationId` stands for the use, and is handed on to the agent's server as
  its idempotency key. A client whose answer got lost asks again with the same
  id. The daemon remembers the last 32 answers, and asks the server again with
  the same key when it had none itself.
- `available` is the count the user saw. The daemon reads the resets anew
  first, and refuses with 409 `resets_changed` when the count is another one or
  the kind is gone. So the second of two clients does not use another one, and
  neither does a request repeated after the daemon restarted.
- One request at a time; it goes on when its client is gone.

The answer is `{"outcome": "reset" | "nothingToReset" | "noneLeft", "resets"?}`,
where only `reset` used one. The limits are read again and `usage.updated` goes
to all clients. Errors: 409 `reset_refused` (with the agent's reason), 409
`resets_changed`, 409 `unsupported`, and 502 `outcome_unknown` with
`duplicateRisk`, after which only the same `operationId` may ask again.

| Agent | Shown | Used |
| --- | --- | --- |
| Codex (0.180) | `rateLimitResetCredits` of `account/rateLimits/read`: count, and title, description and end of each. It does not say which windows one refills. Read when the app-server connects, after a use, and with an `account/rateLimits/updated` when the last read is 15 minutes old (the notification leaves the resets out, and comes only while the account is in use, so nothing is read at rest) | `account/rateLimitResetCredit/consume`. With app-servers of several `CODEX_HOME`s connected it is refused: they may be other accounts |
| agy (1.6.4) | `bankedResets` of `RetrieveUserQuotaSummary` on [its server](#agy-shared-server), the answer that has the limits as well | `ClaimBankedQuotaReset {resetId, requestId}` there. Both need an open window whose server the daemon can reach |
| Claude (2.1.358) | not shown | in its terminal: `/limit-reset`. At a limit its chooser is a dialog like any other, whose options the daemon passes on |
| OpenCode (2.6.7) | has none | has none |

Claude does have saved resets, but no channel that can be relied on. The control
request `get_usage` (`claude --print --input-format stream-json`) answers with
the account's limits and has fields that seem to belong to them
(`cedar_ember`, `juniper_tide`). They are `null` on an account without any, their form is not
documented, and there is no request to use one. Once a filled answer has
been recorded, the count can be read from there.

The Codex and agy fixtures with resets are written after the schemas in the
programs: no account at hand had any. Using one is tested against stubs only.

## Performance

Explicit rescans use a generation counter and completion notification, so
requests arriving before a pass begins share it. A pass in progress only
acknowledges generations captured at its start. Interactive rescans have a
500 ms cooldown after the previous full rescan, and background requests have
a 2 s cooldown. A new interactive request can shorten the background wait.
Callers wait at most 10 seconds. A lookup that cannot complete its rescan
returns HTTP 503; successful actions that already mutated tmux keep their
success response with `X-Tmux-Harness-Registry-Pending: true` when the rescan
could not complete. This avoids encouraging retries of completed actions.

The daemon must cost next to nothing while the agents are idle, and little
while they work. The budget for a host with a dozen agent panes and a client:

- **Memory: two malloc arenas.** glibc gives each thread of the blocking pool
  an arena of its own by default, and each kept what one long transcript had
  needed: 230 MB in nine of them after an hour with a dozen agents.
- **Idle, nobody following: zero captures.** One `tmux list-panes` every 5 s
  (2 s during the first 30 s after something happened), and one batched
  capture of the watched panes every 60 s as a safety net: about 13 `tmux`
  processes a minute, no `/proc` walk, no timer faster than 2 s.
- **Idle, a client following a pane: the same plus one `list-panes` per 2 s**
  (so that the first output of the pane is seen at once), and still zero
  captures.
- **Working**: every changed pane is captured at most once per 2 s by the
  registry; a followed pane that is active (output in the last 10 s, or a
  prompt just sent) is captured every 750 ms. Every capture of a tick goes
  out in one `tmux` process, and one capture serves every reader of the pane
  (see the screen cache below).

How it is done:

- **Activity gating** (`tmux_harness_core::gate`). The `list-panes` of the poll
  carries a stamp per pane: `#{window_activity}` (tmux sets it on any output;
  it has a resolution of one second), `#{history_size}` and the cursor
  position. A pane is captured only when its stamp differs from the one at its
  last capture, when output may have landed in the second of that capture, or
  when the safety refresh (60 s) is due. The registry captures a pane at most
  once per 1.9 s however fast it is polled. Panes nobody reads (a hook owns
  the state, a backend owns the dialog) are never captured.
- **One process per tick.** What must be captured goes out as one `tmux`
  invocation: `display-message -p -t PANE MARKER ; capture-pane -p ... ; ...`,
  split at the marker lines (`capture_plain_many`). tmux stops a command list
  at the first error (a pane that closed), so completed captures are retained
  and missing panes are captured individually after an ordinary refusal. A
  timeout or saturated runner stops retries. The marker takes the pane id through `#{pane_id}`: a
  literal `%1` in a format is eaten by strftime.
- **One screen cache, one capture per pane per tick** (`screens`, in the
  hub). The registry's rules (dialogs, permission mode, canary, spinner) and
  the chat views (draft, attachments, queued banner, modal, dialog) read the
  same screen, so nobody captures for itself: a reader asks the cache for a
  capture no older than it accepts (`ScreenCache::ensure`, 1.9 s for the
  registry, 600 ms for an active followed pane), and the cache captures what
  is older or missing, for all panes asked, in one process. A capture is the
  union of what the readers need: the last 60 history lines and the visible
  pane with SGR (`capture-pane -e`), plus the cursor and pane height from a
  `display-message` of the same process (the marker line of the batch carries
  them, `capture_screens_many`). The plain text is derived by stripping the
  SGR sequences and trailing blanks (`plain_of_raw`, tested equal to
  `capture-pane -p`), and a reader that wants fewer lines gets the tail
  (`tail_rows`: the last N history lines plus the pane's height, exactly what
  `-S -N` returns). Each capture notes the pane's stamp it was taken under, so
  the registry's gate treats a capture a follower took as its own and a change
  since then still makes the pane due again.
- **One ticker for the followed panes.** The pane pollers (one per followed
  pane) no longer capture: a single task ticks every 750 ms while any followed
  pane is active, asks the cache for all the due followed panes at once (one
  process for all of them), and sleeps on the registry's stamps otherwise
  (idle panes cost nothing; the 60 s safety refresh applies). The active
  panes are also registered as standing wants: when the registry captures
  its own due panes, the active followed panes whose capture is older than
  600 ms ride along in the same process, and a pane that was just captured
  by either is not captured again by the other. **While the ticker runs
  fast, the registry captures nothing itself**: the panes its gate says are
  due are deferred to the ticker (`ScreenCache::defer`), which takes them
  along in its next process and wakes the registry (`react`: the screen
  rules, without a listing) when done. That costs the registry's rules of the
  other panes up to 750 ms more latency while a pane is followed and active;
  in exchange a tick is one process for everything due. A poller rebuilds its
  view from the cache whenever the cache changes; without a registry (unit
  tests) the ticker captures every followed pane every 750 ms.
- **The listing stays its own process.** The stamps come from `list-panes`
  (every 2 s while something is active); folding it into the capture process
  would need the set of due panes before the stamps that decide it are known,
  so it was left alone. The pane option mirror (`set-option`) is written only
  when the state, since or prompt really changes (`next_state` returns nothing
  for a repeated event), never on a poll.
- **Control mode stays out.** `tmux -C` with no session creates one, and with
  an attached session it is the hidden-session problem described under
  [tmux](#tmux); batching gets the same saving (no fork per pane) without it.
- **No timers when nothing is due.** The Codex manager sleeps until its next
  pass (an event for a Codex session, or 5 s) instead of ticking every 500 ms;
  the transcript followers' safety stat runs every 30 s while inotify watches
  are in place; the runtime has two worker threads (the blocking pool grows
  only when something runs).
- Transcripts are read on inotify events only, from the last offset, one parse
  and one watch per transcript however many clients follow it; events are
  published only for real changes (`replace_sessions` and the `set_pane_*`
  setters compare first).

Measured with `scripts/bench-idle.sh` (an isolated tmux server, 7 idle agent
stubs, 3 more that redraw a spinner every second in the last two phases, the
daemon against it and a fake follower on the SSE stream; tmux 3.8, 16 cores).
CPU is in clock ticks (1/100 s) summed over all threads.

First the activity gating (60 s per phase, `list-panes` included in the
processes):

| phase | `tmux` processes | `capture-pane` commands | `list-panes` | daemon CPU | tmux server CPU | threads |
|---|---|---|---|---|---|---|
| idle, before | 240 | 210 | 30 | 4 | 6 | 19 |
| idle, after | 19 | 7 | 18 | 1 | 1 | 5 |
| following an idle pane, before | 321 | 291 | 30 | 11 | 9 | 19 |
| following an idle pane, after | 32 | 8 | 30 | 3 | 1 | 5 |
| active (3 spinners, 1 followed), before | 411 | 380 | 30 | 13 | 17 | 19 |
| active, after | 119 | 156 | 30 | 7 | 10 | 5 |

Then the screen cache (40 s per phase; "gating" is the build of the table
above, "cache" this one):

| phase | `tmux` processes | captured panes | `list-panes` | daemon CPU | tmux server CPU |
|---|---|---|---|---|---|
| idle, gating / cache | 14 / 14 | 0 / 0 | 14 / 14 | 1 / 0 | 1 / 1 |
| following an idle pane | 21 / 21 | 7 / 6 | 20 / 20 | 2 / 1 | 1 / 2 |
| active (3 spinners), nobody following | 40 / 40 | 67 / 67 | 20 / 20 | 3 / 4 | 5 / 6 |
| active, one spinner followed | 80 / 73 | 107 / 82 | 20 / 20 | 5 / 6 | 7 / 7 |

The last row is the point: with a followed active pane there is one process
per 750 ms tick (53 in 40 s) plus the 2 s listing (20), where there were the
ticker's, the registry's own and the listing; the screen of the followed pane
is captured once per tick however many readers it has.

The idle "after" row is 18 listings (2 s for the first 30 s, then 5 s), one
safety batch (the 7 captures) and nothing else; at steady state that is 13
processes a minute.

`scripts/bench-idle.sh` is how to check a change: `BIN=target/release/tmux-harnessd
scripts/bench-idle.sh` (`DURATION`, `IDLE_AGENTS`, `BUSY_AGENTS` and `WARMUP`
tune it). A regression shows as captures in the idle phase.

`scripts/bench-live.py` looks at the services as they run, with the real
agents: the CPU of each **with the processes it starts** (by name), and the
bytes a client receives, per type of frame and for the main responses (plain
and gzip). `--pane %5` follows a conversation as well, `--no-client` measures
the CPU alone, `--json` is for comparing runs. The refresh of the usage limits
runs every ten minutes while a client is connected: `--duration 660` is sure to
contain one, the default of 60 s mostly does not.

### Background clients

A phone in the background should not receive tmux redraws (a spinner alone
is about 17 KB/s of output to its tmux client, all day). Two routes let a
client stop and restart the tmux clients of its own SSH connection:

- `POST /v1/clients/suspend` answers `{"suspended":["/dev/pts/9",...]}`: for
  each tmux client of the caller (`tmux list-clients`) that is not suspended
  yet, `tmux suspend-client -t TTY`. The tmux server then sends it nothing.
- `POST /v1/clients/resume` answers `{"resumed":["/dev/pts/9",...]}`: SIGCONT
  to each suspended client of the caller, which wakes it; the server clears
  its flag and redraws it. Idempotent: with nothing suspended it answers `[]`.

Whose clients are these: the daemon takes the peer credentials
(`SO_PEERCRED`) of the Unix connection (a custom axum `Connected` impl). A
phone reaches the daemon through an SSH `LocalForward` of the same connection
that runs its tmux client, and the forwarded connection is made by that
connection's sshd process (`sshd-session`), which is an ancestor of the login
shell and of the tmux client. A client is the caller's when the peer pid is
one of its ancestors (`/proc/PID/stat`, parent by parent). Verified against a
real sshd: the forwarded call suspended and resumed exactly the clients of
that connection, and a call over the socket from outside ssh touched nothing.
No peer credentials, a peer that is no ancestor of a client, or a connection
that is not a Unix stream: an empty list, and no other client is touched.

tmux leaves a suspended client out of `list-clients`, so resume finds them in
`/proc`: processes named `tmux: client` below the peer that the server does
not list. Both walks happen only on these calls; nothing polls.

Two more routes, for the same clients, keep a phone from sizing the windows of
other terminals while a chat covers its own (with `window-size latest`, a
client that attaches again, as after a lost connection, becomes the latest and
shrinks the window):

- `POST /v1/clients/ignore-size` sets tmux's `ignore-size` client flag.
- `POST /v1/clients/use-size` clears it; the window gets that client's size.

Both answer `{"clients":["/dev/pts/9",...]}` with every client of the caller
that is now in that state, also when it was before. An empty list means there
is no client (yet): the socket forward is up before the shell attaches, so ask
again. tmux ignores the flag when no other client is attached. A new client
starts without the flag. A tmux client under `mosh-server` is not below the
caller's sshd process and is not found.

## Errors

An API or provider error of the agent is a conversation item, read from the
agent's structured record of it: a `system` item with `status` `error` (the
turn failed) or `retrying` (the agent tries again), `text` the error text as
the agent recorded it, and optionally `code` (the agent's own classification as
a snake_case word) and `httpStatus` (the provider's HTTP status). The text is
never cut into a title in the daemon; the client derives "Server error · 500"
from `code`, `httpStatus` and the text. A client that does not know the two
fields (or the statuses) shows the text as a plain notice line, as before.

| Agent | Structured source | Fields | Retries |
| --- | --- | --- | --- |
| Claude Code | transcript record `type: "assistant"` with `isApiErrorMessage: true` (a synthetic message, `model: "<synthetic>"`) | `code` = `error` (`authentication_failed`, `oauth_org_not_allowed`, `billing_error`, `rate_limit`, `invalid_request`, `server_error`, `unknown`, `max_output_tokens`, and `model_not_found` as the binary of 2.1.353 lists them); `httpStatus` = `apiErrorStatus`; text = the message's text blocks | not in the transcript (the TUI shows "Retrying in ...s" only); the screen rule below covers them |
| Codex | rollout `event_msg` of type `error` and `stream_error` (`message`, `codex_error_info`), and the `error` of `task_complete` with the same fields (0.179.0 writes a used-up allowance only there; the same text twice is one item); the app-server `error` notification (`error.message`, `error.codexErrorInfo`, `willRetry`) carries the same facts live | `code` = the key or word of `codex_error_info` (`usage_limit_exceeded`, `http_connection_failed`, ...); `httpStatus` = its `http_status_code` | `stream_error` is a retry (`retrying`); a run of retries is one item (same id) that becomes the final `error`. The app-server notification with `willRetry: true` is the same retry |
| OpenCode | the database: `error` in the data of an assistant message (v2 `session_message`: `type`, `message`, `status`, `retryAfterMs`; v1 `message`: `name`, `data.message`, `data.statusCode`); the `session.error` event carries the same | `code` = `type` (`provider.internal`, `provider.free-limit`, `provider.transport`, ...) or the snake_cased `name`; `httpStatus` = `status` | none recorded; an `aborted` error is the user's interrupt, no item |
| agy | transcript step `type: "ERROR_MESSAGE"` (`source: "SYSTEM"`, the text in `error`): `API error (attempt N): RESOURCE_EXHAUSTED (code 429): Individual quota reached. ... Resets in 2h`, `API error (attempt N): UNAVAILABLE (code 503): ...`, and `Error: model output error: ...` / `Error: Your previous response contained an improperly formatted function call ...` (the model is told to try again). Verified against real transcripts. A `PLANNER_RESPONSE` with `status: ERROR` and the `GENERIC` tool steps with `error` carry no API error and are not turned into items. agy's log (`errorreport.go`, transport errors) is not per conversation and is only used for `limitHit` | `code` = the status word in snake_case (`resource_exhausted`, `unavailable`) or, for `Error: <words>:`, the words (`model_output_error`); `httpStatus` = the `code N` | `attempt N` is a retry (`retrying`) up to the last attempt, 8 (the largest ever recorded), which is the final `error`; a run is one item (same id). A single failed attempt that then succeeds stays a `retrying` item, as for Codex |

The Codex items come from the rollout, which is also what a reconnecting
client replays; the app-server notification is not turned into an item of its
own (it is not replayed), and the rollout persisting `error` and `stream_error`
events depends on the Codex version (the types exist in 0.179, a rollout with
one was not available to verify). OpenCode's error item stands after the last
part of its message (a failed message often has none), with the id
`err-<message id>`, so a re-read of the database updates it in place.

The screen's `paneError` (`detect_pane_error_from_capture`) stays the fallback:
for retries Claude and agy show only on
the screen, and for a session whose transcript is not followed. For Claude,
Codex and OpenCode sessions with a transcript, only a retry line
(`is_retry_line`) is taken from the screen: anything else there is the agent's
own text, which can quote an error or talk about usage limits (an agent
describing the limit card once raised it). A connection
that follows the transcript leaves `paneError` out of its `state` frames while
the latest item of the transcript is an error or retry item, so the one error
is not shown twice (as a card and as a notice); the next item of any other kind
(the user's next prompt, the agent's answer) ends that, and a screen error
after it is raised again.

## Run in background

A command the agent runs in the foreground (Claude's Bash tool) can be moved
to the background with Ctrl+B. For Claude the hooks decide: a foreground `Bash`
or subagent call is in flight (`PreToolUse` without a `PostToolUse` of the same
`tool_use_id`) for 2 seconds, after which Claude takes the key, and no approval
is open. The hint on the screen is not needed for that (it may be cut off or
scrolled away) and only makes it sooner; a session without tool hooks falls
back to the screen alone. `respond background` then presses the key and waits
for the `PostToolUse` of one of those calls, again at most twice. The pane snapshot already taken for the `state`
frame says when: `canBackground: true` while one of the last 15 non-empty
lines of the screen holds the hint. No extra tmux call, no polling: it is one
more field of the existing screen analysis (`detect_can_background`).

OpenCode does not use the hint: its server says (tool events) and takes the
action (`POST /api/session/{id}/background`); Codex cannot move a running
command, `respond background` refuses with that reason. Both are described in
[Facts from structured channels](#facts-from-structured-channels).

The hint, lowercased, whitespace collapsed (so a hint wrapped over two lines
matches), `ctrl-b` read as `ctrl+b`:

- Claude Code (and Claude Work): `ctrl+b to run in background`, usually in
  parentheses on the tool's line (`Running… (12s · ctrl+b to run in
  background)`). Inside tmux it reads `ctrl+b ctrl+b (twice) to run in
  background`, and after the first press `Press Ctrl-B again to run in
  background`. Any `run in background` with `ctrl+b` in the 50 characters
  before it matches.
- agy: `Press ctrl+b to send a long task to the background.` Taken from the
  strings of agy 1.5.27's binary, no live screen was captured: unverified
  against a running agy.

`respond` with the action `background` (HTTP `POST /sessions/{id}/respond`,
or the ws `respond` frame) refuses (400, "no command is running in the
foreground") when the hint is not on the screen. Otherwise it sends `C-b` with
`tmux send-keys -t PANE C-b`, which goes to the pane's program whatever tmux's
prefix is, and looks at the screen for up to 1.2 s: hint gone, success (204).
Still there (or Claude asked to press again), one more `C-b`, then the same
look; if the hint is still on the screen the answer is 400 "the command is
still in the foreground". At most two presses. A hook approval pending for the
pane refuses it like any answer that does not fit.

Per agent:

| Agent | Run in background | Why |
| --- | --- | --- |
| Claude, Claude Work | yes | Ctrl+B, hint above |
| agy | yes, unverified | Ctrl+B, hint from the binary |
| Codex | no | no key moves a running command to the background; "Run in background" in its exit dialog leaves the task running when quitting. Its unified exec backgrounds a command on its own |
| OpenCode | no | Ctrl+B pages the diff viewer; commands move to the background by themselves after their timeout, no user action |

Tests: `tests/screens.rs` (hint fixtures: cases, wrapping, colour codes, stale
hint), `tests/background.rs` (a stand-in program on a private tmux server: one
press, two presses, a command that stays, other agents).

## Panels

**Status: built (host side; the Chat View side is the app's).** A panel is a pane an agent opened next to
its own to show the user something live, typically a log (the `follow`
pattern: build, deploy, `rworker logs -f`, `journalctl -f`). On the laptop
it is the tmux pane itself; in the Chat View it is a chip in the composer that
opens a read-only drawer of that pane.

Decisions (2026-12-20):

- **Tagged panes only.** A pane is a panel when its pane option
  `@follow_owner` names an agent pane (`%12`). Other panes in the agent's
  window, such as one the user split themselves, never appear in the chat.
- **Read-only**, with one action: **Stop** (Ctrl-C, after a confirmation, as
  the composer's stop button). No typing into a panel; that is what the
  terminal is for.
- **Closed by default**: a new panel appears as a chip in the composer; one tap
  opens it as a drawer under the chip row, resizable.

### Host

- **Discovery, no extra call:** the pane listing the registry already runs
  (see [tmux](#tmux)) gains `#{@follow_owner}`, `#{pane_dead}` and
  `#{pane_dead_status}`. A row whose `@follow_owner` is a known agent pane
  becomes a panel of that session: `panels: [{paneId, title, running,
  exitStatus}]` on the session (`title` is the pane title without its
  `follow: ` prefix). Added, closed, retitled or finished panels publish a
  `SessionUpdated`; nothing else changes.
- **End of the command:** a panel's pane keeps its last screen after the
  command ends through `remain-on-exit` (set when the panel is opened), so
  `pane_dead` and `pane_dead_status` give the exit status without reading any
  text. The follow skill's `echo '[log ended]'; read -r _` tail is replaced by
  that.
- **Content, only while watched:** `GET /v1/panels/{pane}/stream`
  (WebSocket) sends the pane's scrollback and visible lines with their
  colours (ANSI) as one list, history first, when opened, then only the lines
  that changed, gated by the pane's activity
  stamp like every other capture (see [Performance](#performance)). Nothing
  is captured for a panel nobody has open. This is the one place the daemon
  reads a pane for its content rather than for a fact; it is the content the
  user asked to see, not a rule.
- **Stop:** `POST /v1/panels/{pane}/stop` sends `C-c` to that pane only.
- **Close:** `POST /v1/panels/{pane}/close` kills the panel's pane, running or not (what
  `panel close` does for the agent), so the user can get rid of a finished panel from the
  phone. Only a pane the registry knows as a panel of a known agent; anything else is 404.
- **Opening one:** `tmux-harness panel open [--title T] -- CMD` splits
  below the agent's pane (`$TMUX_PANE`, 35 % high) without taking the focus,
  tags it, sets `remain-on-exit` and the title `follow: T` (default: the
  command), prints the pane id, and reuses the agent's existing panel
  (`respawn-pane -k`) instead of stacking splits; `panel close` kills it.
  The command finds `TMUX_HARNESS_PANEL=1` in its environment. A full-screen
  program (alternate screen) has no history in tmux, so only the rows of the
  pane could be shown of it: one that can also print a stream does so then
  (`rworker logs -f`).
  Both act only on the caller's own panel and talk to tmux alone, not to the
  daemon. (`--icon` is not built.) The follow skill calls these instead of its own
  `split-window` lines. An MCP tool would only wrap the same command; every
  agent runs shell commands, so the CLI gives parity without a per-agent MCP
  configuration.
- **Nudge:** an agent that starts long-running work without a panel gets a
  one-per-turn reminder from `tmux-harness hook` (see [Panel nudge](#panel-nudge)).

### As built (host)

- `PaneRow` carries `follow_owner`, `dead` and `dead_status` (fields 16 to
  18 of `LIST_FORMAT`, before the prompt, which stays last because it may
  hold tabs). `panels_by_owner` maps the rows to `Panel`s; the registry keeps
  those whose owner is a known session (`session_panels`) in the hub
  (`Hub::set_panels`), and the hub applies them to every session it stores
  (`decorate`), so a panel change publishes a `SessionUpdated` through the
  usual diff in `replace_sessions` and no other code path loses them.
- A row with `@follow_owner` is never inspected as an agent, whatever runs
  in it (`build`, `inspect_pane`, `discover_sessions`).
- `panels` is on `SessionInfo`: `[{paneId, title, running, exitStatus}]`,
  camelCase, left out when empty; `exitStatus` is `null` while running (and
  for a pane killed by a signal, which has no status).
- The stream (`crates/tmux-harnessd/src/panels.rs`): the panel must exist
  (the registry's last listing, else one `list-panes` of that pane, so a panel
  opened a second ago works) and have a known owner, else 404; a pane id
  that is not `%N` is 400. The socket wakes on the registry's publication of
  stamps (the existing 2 s to 5 s listing, no timer of its own besides the
  20 s ping), looks the panel up again, and captures
  only when its `CaptureGate` says the stamp changed (minimum gap 500 ms,
  safety refresh 60 s).
- **Scrollback.** The list a stream shows is the kept history followed by
  the visible screen (trailing blank screen lines dropped). The snapshot reads
  the newest 5000 history lines (`capture-pane -e -p -S -5000 -E -1`) and the
  screen in one `tmux` process together with `#{history_size}`. Afterwards the
  `history_size` of the registry's listing says what to read: unchanged, the
  screen; grown by d, the d newest history lines too, which are appended to
  the kept history. Both read the last 200 kept lines again and compare them:
  a program that clears the pane and prints as many lines anew leaves the
  same `history_size`. A read whose `history_size`, line count or those lines
  do not fit (the pane moved meanwhile, or was printed anew) is repeated in full.
  A pane that was just cleared (its history shrank, or less than half of the
  lines are left) while its command runs is read again every 750 ms, at most
  4 times, until its output is back, so that a redraw loop does not flicker. A new
  `snapshot` replaces the list (the app accepts one at any time,
  `ChatPanelContent`) when the history shrank or was cleared or the kept
  history would pass 6000 lines (the front is then cut back to 5000; the slack
  keeps a busy log from sending a snapshot at every line). Otherwise the
  list is sent as the usual `update` diff by index, which for output that
  scrolls is only the new lines. A full read also runs every 60 s and is
  diffed, so a change further up than those 200 lines lasts at most a minute. tmux's own `history-limit` bounds the
  history anyway (2000 lines by default). A status change forces one last capture before the `status` frame.
  `window_activity` is per window, so output in the agent's own pane also
  makes the panel due once; the diff then sends nothing. While a stream is
  open the registry does not slow to the 5 s quiet poll (`Hub::panel_stream`),
  as for a followed pane. Frames: `snapshot`, `update` (`count`, `changes` =
  `[index, line]` pairs that differ, lines past the old end included; a
  shorter screen is an update with the new count and no changes), `status`;
  when the pane stops being a panel the socket closes normally.
- A dead pane has no pid, so the listing parser keeps a pid-less row only
  when it is a panel (pid 0). The listing now runs `tmux -u`: without a UTF-8
  locale (a service's environment) tmux prints the tabs between the fields
  as `_` and every row was lost.
- Stop sends `C-c` only to a running panel; a finished one answers 204 and
  does nothing.
- Not done here: the `--icon` of `panel open`.

### App (Chat View)

- The panels live in the composer. While the session has panels, a chip row
  sits at the top of the composer, one chip per panel in `panels[]` order:
  the kind's icon (a progress panel shows its `3/4` instead), the title cut
  at about 12 characters and, for a log, a status dot: pulsing while running,
  green after exit status 0, red otherwise. Without panels the row is gone.
- Tap a chip: the panel opens as a drawer in the composer, under the chip row
  and above the input, showing the stream in the terminal font (or the diff,
  image, file or steps of its kind); drag the handle at its bottom edge to
  resize it. Tapping the open chip again or the chevron at the end of the row
  closes it; another chip swaps the body, so one panel is open at a time.
  Only an open drawer holds a stream open or fetches content; with the soft
  keyboard up the drawer shrinks (and hides when there is no room) so the
  input stays on screen.
- Long-press a running log's chip for Stop: the chip asks for a second tap,
  which sends Ctrl-C to that pane only.
- The panel disappears when its pane closes. A finished panel keeps its exit
  status until the agent, the user or its [lifecycle](#lifecycle) closes it.

### Lifecycle

Agents open panels and forget to close them, so the daemon does
(`crates/tmux-harnessd/src/reaper.rs`), whatever agent opened them:

| Panel | Closed |
| --- | --- |
| ended with status 0, or all steps done | after 5 minutes |
| a log that was open when its agent's steps were done | together with the progress panel |
| failed | after 1 hour |
| still running (also a diff, image or file) without new output | after 1 hour |
| its agent is gone | 1 minute after it finished, or after 5 minutes without output |

- A progress panel with a running step stays, however long the step takes.
- A panel in use waits: it has the focus, is scrolled, or a client streams a
  panel.
- A new command in the pane (`panel open` again) starts over.
- The `[panels]` table of the config file sets `close-finished-after`,
  `close-failed-after` and `close-quiet-after` in seconds; 0 turns one off.
- Everything but the output comes from the listing the registry polls anyway.
  For the output, the screens of all running panels are compared with one
  `tmux` process a minute, and only when their window had activity since.
- The times count from when the daemon first saw it; a restart starts them
  over (not that of a progress panel, whose steps carry their times).

### Kinds

A panel shows a log by default. The agent gives it another kind with the pane
option `@harness_panel_kind` (`log`, `diff`, `image`, `file` or `progress`;
absent or unknown is a log). Every kind is still a tmux pane tagged
`@follow_owner`, so the laptop sees the same thing as the phone: a pager, an
image, a file, a progress view. An agent has **at most one panel per kind**:
opening a kind again respawns its pane (`respawn-pane -k`) instead of stacking
(`panel open` keeps reusing the log panel, as before). The first panel of an
agent splits below the agent's pane (35 %); another kind splits beside the
agent's existing panel (50 %), so the agent's own pane does not shrink twice.

Pane options a panel carries:

| Option | Meaning |
| --- | --- |
| `@follow_owner` | the agent pane (`%12`); what makes a pane a panel |
| `@harness_panel_kind` | `diff`, `image`, `file`, `progress`; unset for a log |
| `@harness_panel_src` | `diff`: the diff file the CLI wrote; `image`: the absolute path; `file`: the absolute path, with `:LINE` when a line was given |
| `@harness_panel_progress` | `progress`: the state as one line of JSON (below) |

`panels[]` of the session gains, next to `paneId`, `title`, `running` and
`exitStatus`: `kind` (always present, `log` by default), `src` (left out when
unset) and `progress` (left out when unset):

```json
{"paneId":"%31","title":"deploy","running":true,"exitStatus":null,
 "kind":"progress",
 "progress":{"current":1,"steps":[
   {"label":"fetch","startedAt":1766300000,"endedAt":1766300012},
   {"label":"build","startedAt":1766300012,"endedAt":null},
   {"label":"test","startedAt":null,"endedAt":null}]}}
```

`current` is the index of the running step, null once all are done;
`startedAt` and `endedAt` are Unix seconds. There is no percentage: the
measure is the count of finished steps. The time left is the average duration
of the finished steps times the steps to go (less what the running step has
used), and is the client's to work out
(`PanelProgress::eta_secs` in the core crate is the reference).

Discovery costs nothing extra: `@harness_panel_kind`, `@harness_panel_src` and
`@harness_panel_progress` are fields 20 to 22 of `LIST_FORMAT` (the prompt
stays last, now field 23), `PaneRow` carries them and `panel_of` turns them
into the `Panel`. A changed source or step publishes a `SessionUpdated` through
the usual diff. A `progress` option that does not parse is ignored.

**CLI** (all talk to tmux only, run in the agent's pane, print the panel's pane
id):

- `tmux-harness panel open [--title T] -- CMD`: the log panel, as before.
- `tmux-harness panel diff [--title T] [-- GIT-DIFF-ARGS]`: runs `git diff` in
  the agent's working directory (`pane_current_path`) with the extra
  arguments (`-- --staged`, `-- main...`; plain `git diff`, untracked files
  are not included), writes the plain diff (`.diff`, what `src` names) and a
  coloured copy (`.ansi`, what the pane pages with `less -R`, else `cat`)
  under `$XDG_STATE_HOME/tmux-harness/panels/` (`$TMUX_HARNESS_STATE_DIR`
  moves it), named `<agent pane number>-<unix time>`. Each run uses new names so
  that `src` changes, and removes the agent's earlier ones. An empty diff shows
  "(no changes)".
- `tmux-harness panel image PATH [--title T]`: the pane runs `timg`, else
  `chafa`, else prints the path.
- `tmux-harness panel file PATH[:LINE] [--title T]`: the pane runs `bat`
  (highlighting the line) else `less +LINE`. A file that really is named
  `x:12` wins over the line.
- `tmux-harness panel progress --title T --steps A B C` creates (or resets)
  the panel, the first step starts running. `panel progress next` ends the
  running step and starts the next, `set N [--label X]` makes step N (1-based)
  the running one (earlier steps done, later ones pending, optionally renamed),
  `done` finishes every step. The state is rewritten in the option and the
  pane's view is woken with `tmux wait-for -S tmux-harness-progress-<pane>`.
  The view (`panel progress-view`, hidden) redraws on that wake-up and on a
  resize (it blocks on the terminal's resize event) and, while a step runs,
  from the state it already has for the spinner and the elapsed times: every
  125 ms (8 fps); with nothing running it blocks and does not wake up. It
  never polls tmux. It draws a bold title, a dim `step 3/5 · ~5m 14s left`
  line, a `━`/`─` bar sized to the pane (green once done) and a row per step:
  a green `✓` done, a braille spinner in bright cyan running (label bold), a
  dim `○` pending, the time dim and right-aligned. A frame homes the cursor,
  clears each line to its end and the rest of the screen (no full clear, the
  cursor hidden), so it does not flicker. With `NO_COLOR` set it draws plain
  ASCII (`[x] label  10s`, `[#####---] 2/5`) and redraws every 5 s only.
  Ctrl-C in the pane closes it, whether the steps are done or not: the view
  reads the key itself (raw mode) and kills its pane. If the view dies any
  other way, `remain-on-exit` keeps the pane with its error.
- `tmux-harness panel close [--kind K]`: closes the panel of that kind (default
  `log`); `--kind all` closes the agent's panels.

**Daemon:** `GET /v1/panels/{pane}/content[?highlight=dark|light]` answers for
a diff, image or file panel in the shape of the file endpoints (`isText` and
`content`, or `imageUrl` for the image store, `highlight` for a file); it reads
only the panel's own `src`, never a path the client names, and answers 400 for
a log or progress panel. A diff's `src` must resolve (symlinks and `..`
included) to a file under the panel directory, else 403; a file or image `src`
is what its agent named, as for `GET /v1/panes/{pane}/file`, which confines
nothing either. Stop (`POST /v1/panels/{pane}/stop`) is for logs.

**App:** the chip shows the kind's icon (a log keeps its status
dot), progress the finished steps as `3/4`. In the drawer: the diff as a
colored unified diff per file (bar: `+N -M`), the image with pinch to
zoom, the file highlighted with the named line tinted (bar: `line N`),
progress with a bar, "Step 3 of 4 · label", the time left and the steps with
their durations (bar: `3/4`). A diff, image or file is fetched when
the drawer opens and when its `src` changes; progress is drawn from `panels[]`. Stop is
for a running log only.

**Order of deployment:** the daemon first (it adds fields and the route; an
older app ignores both and shows every panel as a log), the CLI with it, the
app after. A new app with an old daemon shows all panels as logs.

### Not done

Panels of panes outside the agent's window, and input into a panel.

## Compaction

When an agent compacts the conversation the chat view shows it: the `state`
frame carries `compacting: true` while it runs (omitted otherwise), and the
transcript gets one `system` item when it is done.

**Live.** Reading the pane is the last resort, so the hooks come first and the screen
is a fallback only for a pane that never delivered a hook (an agent started without them):

- Claude's `PreCompact` hook of a `/compact` (`trigger: "manual"`) sets it; `PostCompact`, the `SessionStart` with
  source `compact`, `UserPromptSubmit`, `Stop`, `StopFailure` and `SessionEnd`
  clear it (`state::compaction_of`, kept by `Hub::compaction` per pane, and
  lapsing after 30 minutes should no hook end it). `PreCompact` changes no
  state: a compaction is not a turn. Add `PreCompact` (and `PostCompact`) to the
  hooks in [claude-hooks.md](claude-hooks.md).
- An automatic compaction (`trigger: "auto"`) is prepared in the background: `PreCompact`
  fires when Claude starts on the summary, 5 to 12 minutes before the compaction in
  2.1.354 (`compactMetadata.precomputed`), and the turn goes on. So that hook sets nothing;
  until the `PostCompact` or `SessionStart` the spinner line below decides, which Claude
  shows only when it has to wait for the summary.
- FALLBACK while no hook ever arrived for the pane: the pane snapshot
  already taken for the `state` frame
  (`detect_compacting`, no extra tmux call): one of the last 15 non-empty lines
  starts with one of Claude's spinner glyphs (`·` `✢` `✳` `✶` `✻` `✽` `*`) and
  then `Compacting conversation`, as in `✶ Compacting conversation… (6m 20s ·
  ↓ 5.2k tokens)`. Prose that mentions compaction (a bullet, a quote, a
  continuation line) has no glyph first and does not match; neither does the
  finished `Conversation compacted (ctrl+o for history)`. This works for
  sessions without hooks.

Codex reports a `contextCompaction` item while it compacts. Neither OpenCode nor
agy expose a compaction in progress in their event
streams or files that we know of, and we do not read their screens for it: their
`compacting` stays absent (the finished compaction shows in the transcript).

**Transcript.** One `system` item with `status: "compacted"`, text
`Conversation compacted`, plus ` · auto` or ` · manual` and ` · 168k tokens`
(tokens before the compaction) where the record says so. The app draws it as a
divider.

| Agent | Live (`compacting`) | Record | Text |
| --- | --- | --- | --- |
| Claude, Claude Work | `PreCompact` hook (source); spinner line (FALLBACK, panes without hooks) | `{"type":"system","subtype":"compact_boundary","compactMetadata":{"trigger":"auto"\|"manual","preTokens":N}}`; the summary message after it (`isCompactSummary`) is not shown twice | `Conversation compacted · auto · 332k tokens` |
| Codex | app-server item `contextCompaction` | rollout item `{"type":"compacted",...}` and the event `{"type":"event_msg","payload":{"type":"context_compacted"}}`; Codex writes both for one compaction, one notice is shown. Taken from Codex's source, no rollout with a compaction was at hand: unverified against a real one | `Conversation compacted` |
| OpenCode | none | a message part `{"type":"compaction","auto":true\|false,"overflow":bool}`; the summary message (`summary: true`) stays hidden | `Conversation compacted · auto` |
| agy | none | no record of its own; the user input that carries the summary (`<CONTEXT_SUMMARY>`) is the notice | `Conversation compacted` |

Older Claude transcripts without the boundary record still get the notice from
their summary message. Tests: `tests/screens.rs` (screen cases, prose, stale
line), `state.rs` and `hub.rs` (hook mapping), `server.rs` (the frame),
`tests/transcripts.rs` goldens `compact_boundary` (Claude), `compacted_records`
(Codex) and `compaction` (OpenCode).

## Where each fact comes from, per agent

Reading the pane is the last resort (see `AGENTS.md`). Every screen rule in
the code carries a `Screen fallback: <why>` comment. One table for every agent:
the wire field (or frame) in the first column, then each agent's source.
"screen (no channel)" marks what no agent offers; "screen" for a column means
the fallback while the structured source is missing. Codex rows are from the
0.179.0 app-server schema, OpenCode rows from the 2.6.5 binary; details and
verification status in the Codex and OpenCode sections above.

| Fact (wire) | Claude (incl. Claude Work) | Codex | OpenCode | agy |
| --- | --- | --- | --- | --- |
| Approvals, questions | `PermissionRequest` and `Elicitation` hooks (screen only for sessions without them) | app-server requests (screen without the socket) | `permission.asked`, `form.created` (screen while the server is not followed) | questions: `PreToolUse` of `ask_question`; permission prompts: OSC 7501 says that and why, the options are on the screen (no channel). On the shared server: its stream has both |
| Startup dialogs (trust folder, resume, effort) | screen (no channel) | screen (no channel) | screen (no channel) | screen (no channel) |
| `limitHit` | `StopFailure` `rate_limit`, `quota_auto_resume_*` notifications, reset from the status line; the chooser's options stay on the screen (no channel) | a window of `account/rateLimits/updated` at 100 % (account-wide, so every Codex session), or a turn in the rollout that ended with `usage_limit_exceeded` (`detail` is Codex's words, `resetsAt` its "try again at"; it ends with that time, 5 hours without one, or when a Codex turn starts). A failed turn fires no `Stop` hook, so the daemon ends the session's work itself (`StopFailure`, state `error`). A rate-limit `error` notification is an error item only, no limit | no push channel: the allowance's `limited` and `percent` are read only when a client asks for `/v1/usage`, and `session.retry.scheduled` is an error item; `limitHit` stays absent | agy's log (`~/.gemini/antigravity-cli/log/cli-*.log`, watched, only new bytes read): an `errorreport.go` line with `ResourceExhausted` and "Resets in 4h45m9s" sets it account-wide (`since` is the line's time, `resetsAt` that plus the duration, `detail` agy's words); it ends when agy works again or that time has passed |
| Open picker or modal | screen (no channel) | screen (no channel) | screen (no channel) | screen (no channel) |
| Errors | typed records, `StopFailure`; the in-flight retry line stays on the screen (no channel) | `error` notification | `session.error`, `session.retry.scheduled` | transcript `ERROR_MESSAGE` steps (see Errors above); the retry line stays on the screen (no channel); agy's log `errorreport.go` lines serve `limitHit` only |
| Composer draft, image chips | screen (no channel) | screen (no channel) | screen (no channel) | screen (no channel) |
| `queueSize`, `queued`, `queue` (the prompts) | transcript `queue-operation` records; screen hint (counts as 1) only without a readable transcript | `thread/queue/*` | `session.inbox.*` | `history.jsonl` has a prompt once it is submitted, the transcript once it is delivered: the difference, by conversation, order and time. That any wait at all is a screen hint (no channel): one taken back to edit it stays in the history. Without a match the hint counts as 1 |
| `sendNow` | keybindings.json; the queue as above (see [Sending now](#sending-now)) | `thread/queue/list` ids | inbox items with `delivery: queue` | keybindings.json and settings.json; the queue as above |
| `takeBack` | keybindings.json; the prompts from the transcript's `popAll` records (see [Taking back](#taking-back)) | `thread/queue/list` ids | inbox items | keybindings.json; the prompts from `history.jsonl` and the transcript, that they are back also from the composer on the screen (no channel) |
| `canBackground` | `PreToolUse`/`PostToolUse` of a foreground `Bash`, `Agent` or `Task`; the screen hint without tool hooks | none (no key moves a running command) | tool events, `POST .../background` | screen hint (no channel) |
| `tasks` | transcript tool results and `task_status` attachments | `thread/backgroundTerminals/list` | `session.shell.*` | transcript: `run_command` and `schedule` steps, `invoke_subagent` results, `SYSTEM_MESSAGE` ends |
| `permissionMode` | hook `permission_mode`, transcript `permission-mode` record; footer only as fallback | `thread/settings/updated`, rollout (mapped); set with `thread/settings/update` | `session.agent.selected` (`plan` only) | none |
| `model` | status line `model.id`, `PostModelSwitch`, then the transcript | `thread/settings/updated`, rollout `turn_context` | `session.model.selected`, `GET /api/session/{id}` | transcript (`model` of each `PLANNER_RESPONSE` step) |
| Switching model and effort | `/model`, `/effort` typed, between turns | `thread/settings/update` | `POST /api/session/{id}/model` (effort is `variant`) | `/model`, `/effort` typed, also while it works |
| `effort` | status line `effort.level`, else the hook payloads | `thread/settings/updated`, rollout | model variant of `session.model.selected` | transcript: the last word of the `PLANNER_RESPONSE` `model` id (`gemini-4-neon-high` gives `high`; `low`, `medium`, `high`, `xhigh`, `max`, `minimal`; an id without one, such as `gemini-pro-orchestrator`, gives none); `model` stays the full id. A `/model` or `/effort` since then is in `history.jsonl` and wins until another model answers (`AgyChoice`): agy applies it with the next prompt |
| `title` (after the user's name and the [topic](#topics)) | transcript `custom-title` (not when it is the window's name), `ai-title`, `summary` | `thread/name/updated` and the thread object, `session_index.jsonl` | `session.title` in its database | `conversation_summaries.title` |
| `topic` | `tmux-harness topic`, run by the agent | the same | the same | the same |
| `agentName` | - | - | `session.agent.selected` | - |
| `tokens.contextPercent`, `tokens.window` | status line `context_window`; the window also from the hook payloads | `thread/tokenUsage/updated` (`last` over `modelContextWindow`), rollout `token_count` | none (the event carries no window) | none: agy states no window size, so no percentage is computed (`tokens.context` is set, see below) |
| `tokens.cost` | status line `cost.total_cost_usd` | none | `session.usage.updated` | none (agy reports no cost) |
| `tokens.total`, `tokens.context` | none | `thread/tokenUsage/updated` | `session.usage.updated` (`total`) | `context` only: the latest successful `PLANNER_RESPONSE`'s `input_tokens` plus `cache_read_tokens` (the prompt that call sent; `input_tokens` alone is only the uncached part). `output_tokens` is not summed into a `total` (the cached prefix would be counted on every call) |
| `/v1/usage`, pace | status line `rate_limits` (preferred), then the fetched numbers | `account/rateLimits/updated` | `/api/experimental/usage/limits` | `RetrieveUserQuotaSummary` of [its server](#agy-shared-server); `agy usage --json` without one, hourly at most |
| [Saved resets](#saved-resets) | in its terminal only (`/limit-reset`): no channel tells of them in a known form | app-server `account/rateLimits/read` and `account/rateLimitResetCredit/consume` | none: OpenCode has no such thing | `RetrieveUserQuotaSummary` and `ClaimBankedQuotaReset` of [its server](#agy-shared-server) |
| Working | hooks, registry file; transcript and screen only without both | app-server status | server events | hooks; OSC 7501 without them; the stream of [its server](#agy-shared-server) where reachable |
| Blocked on the user | hooks | app-server | server events | `PreToolUse` of `ask_question`, OSC 7501 `blocked`; else screen dialog; the stream of [its server](#agy-shared-server) where reachable |
| Send verification (composer before and after Enter) | screen (no channel) | app-server `turn/start` (screen when not taken) | prompt API (screen when not taken) | screen (no channel) |
| `compacting` | `PreCompact`/`PostCompact` hooks; spinner line only without hooks | `contextCompaction` item | none of its own | none (the summary input) |

## Claude's structured channels

What the daemon learns about a Claude session without the screen
(`tmux-harness-core/src/claude_facts.rs`, `tmux-harnessd/src/claude.rs`):

- **Hook payloads** (`HookFacts`, applied in the hook endpoint before the
  event is published, so a view that looks after a hook sees it): the common
  `permission_mode`; `PreToolUse`/`PostToolUse`/`PostToolUseFailure`/
  `PermissionDenied` of the main agent for the foreground `Bash` calls in
  flight (matched by `tool_use_id`; `tool_input.run_in_background: true` and
  subagent calls (`agent_id`) do not count; a turn's end, `Interrupt` and
  the session's start or end clear them); `StopFailure` with `error:
  rate_limit` and the `quota_auto_resume_fired|stale|disabled`
  notifications for a hit limit (`live.limitHit`; ends with the next prompt,
  `Stop` or `fired`); `PostModelSwitch.to_model` for the model.
- **The transcript tail** (`TranscriptTail`): a `stat` per pass, the appended
  whole lines only (a first look reads the last 256 KiB). It folds
  `queue-operation` (`enqueue` +1, `dequeue` and `remove` -1) into the queue
  size and `permission-mode` records into the mode. The queue size is
  `queueSize` next to `queued` on the pane `state` frame, the same field every
  agent uses.
- **The status line** (`tmux-harness statusline`, see
  [claude-hooks.md](claude-hooks.md)): `model.id`, `context_window`,
  `rate_limits.five_hour|seven_day`, `cost`, `effort`, kept per pane. It wins
  for the model, and for `GET /v1/usage`: the status line's windows replace
  the fetched numbers of the agent entry (a window past its `resets_at` is
  dropped) and the pace is computed from them; a configured Home Assistant
  override still wins over both. The context share and the cost reach the wire
  as `tokens.contextPercent` and `tokens.cost` (US dollars), the effort as
  `effort`, the same fields Codex and OpenCode fill.

- <a id="claude-registry"></a>**Its session registry** (`claude_registry.rs`):
  `$CLAUDE_CONFIG_DIR/sessions/PID.json`, one file per process, with `sessionId`,
  `status` (`busy`, `waiting`, `idle`, `shell`: at rest with background shells) and
  `statusUpdatedAt`. `claude agents --json` prints the same and is the documented
  form, but costs a process per read; the file costs a `stat` while nothing
  changed. It gives the session id of a pane, the state of a session whose hooks
  do not arrive, the end of a `working` that no hook ended (3 s after Claude
  went to rest), and the end of a `waiting` that was answered in the terminal (the
  next hook comes only when the tool ends). While the hooks work they stay the source: they are pushed and
  say more. The `.key` files next to it are credentials and are never read.

Permission mode precedence: the newest of hook payload and transcript record;
the footer only while neither has told. **Mode switching** reads back the mode
after every Shift-Tab: a transcript `permission-mode` record that appeared
since the press comes first, the footer is the fallback. Assumed, not
verified: that every Shift-Tab writes such a record (the transcripts show
records at session start and on changes, but a press was not captured); when
none arrives within the 1 s window the footer decides as before. The start of
a cycle is the footer's mode, the structured one when a custom status line
hides it (the default mode's `? for shortcuts` marker disappears with a custom
status line).

New hook events (payload fields checked against the hooks documentation, no
live capture): `PermissionDenied` (`tool_name`, `tool_use_id`, `reason`)
resumes the turn and withdraws a pending request; `Interrupt` (`source`,
`reason`, `via`) ends the turn (Claude fires no `Stop` for it) and withdraws
a request; `SubagentStop` is ignored for the state (the main turn goes on);
`Elicitation` (`mcp_server_name`, `message`, `mode`, `requested_schema`)
is held like a `PermissionRequest` (with `--wait`) when nobody looks at the pane:
Claude shows its own form only after the hook returned, so for a pane in view the
hook returns at once, and a held one after 120 s. The form becomes `questions` as
Codex's do, and the answer is the hook output (`action`, `content`); a `url`
request stays in the TUI;
`ElicitationResult` resumes; `PostModelSwitch` (`from_model`, `to_model`,
`source`) sets the model.

### Channels considered and not used

Sources looked at for more structured data, and why the daemon does not use
them (yet). Check here before evaluating one again.

| Source | What it would give | Why not (status) |
|---|---|---|
| Claude Code **channels** (`--channels`, an MCP server that pushes events into a session and can carry replies) | Prompts into a running session without pasting into the composer, and replies out of it, as a protocol instead of keystrokes | Research preview. Needs a claude.ai login, and on Team or Enterprise plans the organization must allow it (`channelsEnabled` in managed settings); one test account's organization blocks it ("--channels blocked by org policy"). Revisit when it is generally available. Would replace pasting for Claude only; parity needs the paste path for the others anyway |
| Claude Code **OpenTelemetry** (`CLAUDE_CODE_ENABLE_TELEMETRY`, metrics and log events such as `api_request` with tokens and cost, `api_error` with the status, `tool_result`) | Token use, cost and API errors per request | Mostly duplicates hooks (`StopFailure`, `PostToolUseFailure`), the transcript and the status line. Its exporters speak OTLP over HTTP or gRPC, so the daemon would have to listen on a TCP port, which it never does (Unix sockets only) |
| Claude Code **plugins** | Hooks, skills, MCP servers and commands in one package | Packaging only: a plugin's hooks receive the same payloads as hooks from the settings. Nothing new for the daemon |
| agy **plugins** (Agent Plugins `hooks.json`) | `SessionStart`, `PreToolUse`, `PostToolUse`, `Stop`, `UserPromptSubmit` | The same events as agy's settings hooks, which the daemon already gets; no error, limit or dialog event |
| agy **log** (`~/.gemini/antigravity-cli/log/cli-*.log`, glog) | `errorreport.go` lines with the gRPC status, e.g. a `ResourceExhausted` usage limit with "Resets in 4h45m9s" | **Used** for agy's `limitHit` (watched, new bytes only). Other errors in it are not used: they are not per conversation (a log line names no conversation), the transcript's `ERROR_MESSAGE` steps are; the format is agy's internal log and may change between versions |

| Claude Code **messaging sockets** (`messagingSocketPath` in the registry) | Text into a session without its composer | It arrives as a message of another session, not as the user's prompt. Not for sending prompts |
| agy **shared server** (`agy server`, also `--server` or the setting "Shared Server"; Connect-JSON on a loopback port, address and token in `~/.gemini/antigravity-cli/daemon/cli-server.json`) | Everything: `StreamAgentStateUpdates`, typed answers to questions and permissions (`HandleCascadeUserInteraction`), prompts, cancel, models | **Used**, except for prompts (see [the server inside agy](#agy-shared-server)). A window's own server has the same API and is used when the window was started with `ANTIGRAVITY_SERVER_CSRF_TOKEN` |

### OSC 7501 tap

agy reports its status in the terminal. The daemon opens `tmux pipe-pane
-o -O` on each agy pane, running `tmux-harness osc-tap`: it blocks on the
pane's output (no polling, no cost while the pane is quiet), feeds it to a
byte-wise parser and posts a changed report as an `OscState` event on the hook
endpoint. `-o` leaves a pipe the user opened alone. `[osc]` `tap = false` in the
config file turns it off.

agy 1.6.1 writes `ESC ] 7501 ; key=value : key=value ... ST` with `status`
(`working`, `blocked`, `done`, `idle`), `kind` (`question`, `permission`, `auth`)
and base64 `msg` and `title`. It does so only when the terminal answers its query
for the sequence, which tmux does not, or with `AGY_CLI_OSC7501=on` in its
environment. The daemon starts agy with that; set it in your shell or a wrapper
for an agy started by hand. How the reports and the hooks share the state is
under [State](#state) (`agy.rs` in the daemon).

## Sending a prompt

Typing into a TUI is blind by nature, so the tmux path (`tmux-harness-core`'s
`send` module, used for every agent; the extra checks below are written for
Claude Code) looks at the pane between its steps and says how far it got when
it fails. Ideas borrowed from the verified-delivery code of
[happier](https://github.com/happier-dev/happier), reimplemented.

1. **Prompt text.** CRLF becomes LF; then a prompt with a control byte (below
   0x20 except tab and LF, DEL, the C1 range) is refused with
   `invalid_prompt`: Escape sequences and Ctrl-C would reach the TUI as keys
   and a literal paste terminator would end the paste early.
2. **The paste.** The text goes into a paste buffer of its own (unique per
   send, so concurrent sends cannot swap each other's text), through the
   stdin of `load-buffer -b NAME -`, and `paste-buffer -p -r -d -b NAME` pastes
   it bracketed, without turning LF into CR, and drops the buffer. Enter is a
   separate `send-keys` about 50 ms later, so the TUI has finished with the
   paste (Enter inside it would be a newline). Keys (these and the answers to dialogs) first end
   the pane's copy mode: while the user has scrolled up, tmux would take them
   for itself.
   A screen without a composer is looked at a few times before that is believed: one that is just
   being drawn would otherwise pass for an empty composer, and the prompt would go into the draft
   in it. The same goes for a composer that is being emptied.
   **A subagent's view.** Claude's terminal can show a subagent, whose composer looks like the main
   agent's: a prompt typed there goes to the subagent, the session's transcript never has it, and the send
   ended as `delivery_unconfirmed` (2.1.358). The list of agents below the composer tells
   (`◯ main`, `● general-purpose`; `●` is the one shown); no hook, transcript or status line does. So
   before anything is typed, or a key for the queue is pressed, the daemon opens `main` with the arrow keys and
   Enter, each after a look at the screen. Never with Escape, which stops the subagent. A draft moves along and
   is treated as below. If `main` does not open, the send fails with `subagent_view`. The
   terminal stays at `main` afterwards.
3. **Verified submit.** After the paste the pane is captured until the composer
   holds exactly the prompt (whitespace aside: the composer wraps lines). Claude's
   collapsed paste, `[Pasted text #N +M lines]` (number and count may be
   missing), stands for any part of the text; the text around it must still
   match the start and end of the prompt. A `!` prompt shows as bash mode:
   the composer's prefix is `!` and the rest is its text. If the composer shows
   other text the send stops (`foreign_draft`, nothing sent); if it shows
   nothing, `paste_unverified`. Only then Enter. After Enter the prompt must
   leave the composer; an Enter the TUI swallowed is repeated once after half
   the timeout, and a prompt that stays gives `submit_unconfirmed`. A pane
   whose composer cannot be found on the screen (an unknown layout) cannot be
   verified: the prompt is pasted and sent as before and reported with
   `verified: false`. Claude writes the session's name into the upper rule of
   its composer (`──── my topic ─`); that is a composer like any other.
   Text that must not be there means no Enter: what we typed is taken out
   again when it stands whole at the end, and the rest stays.
4. **The agent took it.** The daemon subscribes to the transcript
   and the hook events before it sends and waits up to 10 s for the user item
   (or the `UserPromptSubmit` hook with the prompt, agy's `PreInvocation` with
   `lastUserInput`) that matches the prompt: the same text, one line of it, or for
   a prompt of 16 characters and more one contained in the other. The other
   agents get 4 s and are reported `delivered: false` after that, never as an
   error: only Claude's transcript is known to show every prompt at once.
   Without a transcript it waits 4 s for the hook only and then reports
   `delivered: false` instead of failing. A transcript that is followed and
   does not show the prompt gives `delivery_unconfirmed`. A prompt that went into
   Claude's queue meanwhile (its `queue-operation` records, looked at every
   200 ms for as long as a send waits; one more like it than before) is reported
   as `queued: true`.
5. **Steering.** A prompt may be sent while the agent generates (`esc to
   interrupt` on screen): Claude queues it. Dialogs and pickers still refuse
   (`modal_open`). When the screen shows the banner "Press up to edit queued
   messages" after Enter, the send reports `queued: true` and returns at once
   (Claude queues a prompt with a file only a moment after it cleared the
   composer, when there is no banner yet: step 4 finds it):
   the prompt is counted as `delivered` only when the transcript shows it, and
   a queued prompt reaches the transcript when the turn ends. The `queued`
   flag of the `state` frame says the same for a connection that was not the
   sender.
6. **Draft ownership.** While a dialog is open there is no composer and so no draft: a message
   in the chat can look like one (agy). The composer's text is read from `capture-pane -e`: dim
   text (SGR 2, bright black, a grey of the 256 colour palette or of true
   colour) is the placeholder or a suggestion and never a draft, also for the
   `draft` frames and the `GET .../messages` pending prompt; text typed by a
   person is not dim. The daemon keeps, per pane, a log of the text it pasted
   itself (`own-drafts.json` in the state directory, so it survives a restart;
   dropped when the composer is seen empty or the text is submitted). Claude
   shows a pasted image path as an `[Image #N]` chip, and a pasted block as
   `[Pasted text #N]`: both stand for some of the logged text. `clearFirst`
   clears only text that matches this log: with the line editing keys (End,
   Ctrl U, Backspace) and a new capture, a few times at most. Never with Escape,
   which interrupts a running turn: Claude 2.1.358 does not show that one runs
   while its composer has text. Nor with Ctrl E, which may be bound to an
   external editor. Any other text in the composer
   is a human's draft and is never destroyed: the send fails with
   `foreign_draft` before anything is written, also with `clearFirst`, with
   three exceptions. A `send` whose text the composer already shows exactly is
   submitted with Enter, nothing typed. And `replaces`, the draft the client
   showed the user and the user edited, lets `clearFirst` clear a composer
   that shows exactly that text, part of it typed in the terminal. A client may then offer to
   send all the same: with `force` any draft is erased, from the cursor in both directions
   (Ctrl K and Delete, then Ctrl U and Backspace: Claude, Codex, OpenCode and agy know them, and in an
   empty composer they do nothing). What the screen showed of it comes back as `erased`, in the
   delivery or in the error of a send that failed after that, so that it is not lost. A prompt
   that goes through the API of Codex or OpenCode is not in the way of a draft and never erases one. Before the
   new text is typed, each `[Image #N]` in it becomes the path of the image
   that chip shows (the chips of the composer, in order, against the image
   paths the daemon pasted); a chip of an image pasted in the terminal has no
   path, and the send fails with `image_unknown`.

   **Late answers of a terminal** are nobody's draft (`replies.rs`). tmux asks
   the terminal of a client for its device attributes, version and window size
   and takes the answers only while it waits for them (tmux 3.8: 5 s, once).
   Later ones, and a second set, which a terminal that connects again after a
   drop still has in its input, go to the pane as keys. With `extended-keys`
   the `ESC [` is a key of its own and the rest is text:
   `?64;1;2;22c>41;320;0c8;50;53t4;0;0t`. At the start and the end of a
   composer they are not reported as a draft, and they are cleared before
   anything is typed, for every agent. When they come with the paste, all of it is taken
   out and typed once more; the second time the send fails with
   `foreign_draft`. A single `8;50;53t` alone could be meant and counts as
   typed. In a composer that cannot be read Enter is not pressed when they
   stand right before the text. Prompts and commands that go through the
   agent's API (Codex, OpenCode) never meet them.

7. **An agent that starts.** What is typed before the TUI reads its input is
   lost or misread, and a composer that is not there cannot be verified. With
   `whenReady` (HTTP only) the send fails with `not_ready` then, nothing typed,
   and the client tries again; the web page sends the first message of a new
   conversation this way. Ready is when the composer shows (Claude, Codex, agy).
   OpenCode's composer cannot be read from the screen; there it is that the pane
   has bracketed paste on and its cursor shown (`#{bracket_paste_flag}`,
   `#{cursor_flag}`), which OpenCode does once its input has the focus. A tmux
   without that format never says ready. Prompts through an agent's API do not
   need it. Measured with Claude 2.1.358, Codex 0.180.0, OpenCode 2.6.7 and agy
   1.6.3: all turn bracketed paste on up to several seconds before the input is
   there, and also behind the question whether to trust the folder.

**Failures.** Every failed send (HTTP and WebSocket `send` or `draft`) is
`{"code":S,"message":S,"phase":P,"duplicateRisk":B}`, over HTTP with the status
below, over the WebSocket in an `error` frame. `phase` says how far the send
got, `duplicateRisk` whether sending the same prompt again could deliver it
twice, so a client may retry when it is false and must ask the user when it is
true.

| `phase` | Meaning | `duplicateRisk` |
| --- | --- | --- |
| `before_write` | nothing was written to the pane | false |
| `during_write` | the paste was in progress; text may be in the composer | false |
| `after_write_before_enter` | the text is in the composer, Enter was not sent | false |
| `after_enter_unknown` | Enter was sent (or the agent's API was called); whether the agent took the prompt is not known | true |

| `code` | Phase | HTTP | Cause |
| --- | --- | --- | --- |
| `invalid_prompt` | before_write | 400 | control byte in the text |
| `empty_message` | before_write | 400 | nothing to send |
| `session_not_found` | before_write | 404 | |
| `invalid_operation` | before_write | 400 | `operationId` is not 1 to 64 letters, digits, `-` and `_` |
| `outcome_unknown` | after_enter_unknown | 502 | the daemon ended during this send, see [Sending twice](#sending-twice) |
| `session_changed`, `session_busy` | before_write | 409 | see [Order and identity](#order-and-identity) |
| `registry_unavailable` | before_write | 503 | The registry could not complete a lookup rescan |
| `modal_open` | before_write | 409 | a menu or dialog is open |
| `not_ready` | before_write | 409 | the prompt was sent with `whenReady` and the agent still starts |
| `subagent_view` | before_write | 409 | Claude's terminal shows a subagent, and the main agent's view did not open |
| `foreign_draft` | before_write, or after_write_before_enter when it appeared during the paste | 409 | the composer holds text the daemon did not paste; `force` erases it |
| `clear_failed` | before_write | 409 | the daemon's own leftover would not clear |
| `pane_unavailable`, `write_failed` | before_write (`during_write` for a failed paste) | 500 | tmux failed |
| `paste_unverified` | after_write_before_enter | 500 | the paste did not show in the composer |
| `enter_failed`, `submit_unconfirmed` | after_enter_unknown | 500, 502 | Enter failed, or the prompt stays in the composer |
| `delivery_unconfirmed` | after_enter_unknown | 502 | left the composer, the transcript does not show it |
| `send_failed` | before_write, after_enter_unknown | 500 | the agent's own API (Codex app-server, OpenCode) refused the prompt, or gave no answer after it was sent. It is typed into the pane instead only when the API certainly did not take it |

A successful `POST /sessions/{id}/send` answers 200 with `{"delivered":B,
"confirmedBy":"transcript"|"hook"|"api","queued":B,"steered":B,"verified":B,"erased":S?}`
(a draft, `submit: false`, answers 204).

### Sending now

A prompt that waits for the end of a turn can be handed to the running one
instead. `"now": true` of a `send` (HTTP and WebSocket) does that for a new
prompt, `POST /v1/sessions/{id}/queue/send` for those that wait. The `state`
frame says what the second can do: `sendNow` is absent when nothing waits or
nothing can be done, else `{"scope":"all","interrupts":B}` (one call for all of
them) or `{"scope":"each","ids":[S|null, …]}` (the ids in the order of `queue`,
`null` for one that goes into the turn anyway; `{"id"}` picks one, without it
all go). The call goes through the pane's queue of actions and answers 204, or
the error JSON of a send: `nothing_queued`, `modal_open`, `foreign_draft` (the
composer holds text, which the agent's key would send along), `unsupported`
(all 409, nothing written).

| Agent | A queued prompt | A new prompt with `now` |
| --- | --- | --- |
| Claude (2.1.275 and later) | `chat:sendNow`, all of them at once. It moves a running command or subagent to the background, or **interrupts** the answer being written, so `interrupts` is true. Claude also passes queued messages on by itself once the running tool calls end | the text is pasted and `chat:sendNow` pressed instead of Enter |
| Codex (app-server) | one by one: `thread/queue/delete`, then `turn/steer` with its input, back with `thread/queue/add` when the server refuses the steer; on an idle thread `thread/queue/start`. Without the app-server there is no queue to read and nothing is offered | Enter and `turn/start`/`turn/steer` do it already |
| OpenCode | one by one: `PATCH /api/session/{s}/inbox/{id}` `{"delivery":"steer"}`, which the server delivers before the next model call. One that steers already has no id | the server's `prompt` steers by default |
| agy (1.6.4) | `prompt.submit_alternate` (Alt M) on the empty composer: all of them at once, as one message, into the running turn | the text is pasted and that key pressed instead of Enter; what waits goes with it |

The key is read from the agent's own configuration, the one that the session's
transcript lies in (`keybindings.json`; Claude's default is `ctrl+x ctrl+s`,
as a terminal cannot send Ctrl Enter apart from Enter), again only when the
file changes. No key a terminal can send means no offer. agy's setting
`queuedMessages: "send-immediately"` turns its two keys around: Enter sends at
once then, so `now` presses Enter and nothing is offered for what waits.
Commands (`/…`, `!…`) are sent with Enter whatever `now` says. The key is
pressed only when no dialog or menu is open.

agy 1.6.4 has nothing on Alt U (its input's upper-case-word key at most); its
Alt J jumps to a subagent that waits, which the web answers with its own Alt J
([web.md](web.md)).

### Taking back

A prompt that waits can be taken out of the agent's queue to edit it:
`POST /v1/sessions/{id}/queue/take` answers 200 with `{"prompts":[S, …]}`, what
they say, whole and oldest first. They are in no queue then and in no composer:
the client has them, and sends them again like any other prompt. `takeBack` of
the `state` frame says what can be taken: absent for nothing, `{"scope":"all"}`
(one call takes all of them) or `{"scope":"each","ids":[S|null, …]}` in the
order of `queue`, `null` for one that cannot be taken (`{"id"}` picks one). The
errors are those of [Sending now](#sending-now), and `outcome_unknown` (502).

| Agent | How | What says that it worked |
| --- | --- | --- |
| Claude (2.1.358) | Up on the empty composer takes all of them there, joined by line breaks; long pastes and images are only `[Pasted text #N]` and `[Image #N]` in it | a `queue-operation` record `popAll` for each, with the whole text. Without one and with an empty queue Claude had just taken them up |
| Codex (app-server) | one by one: `thread/queue/delete`. One with an image that is no file is not offered, it would be lost | the answer's `deleted` |
| OpenCode | one by one: `DELETE /api/session/{s}/inbox/{id}`, also one that steers. One with files, agents or skills is not offered | the server answers 204 also for one that was delivered: `GET …/message/{id}` finds that one (the ids are the same) |
| agy (1.6.4) | `navigation.up` (Up) on the empty composer takes all of them there, joined by line breaks | the composer shows them (of a long one the end, as it scrolls) and the transcript has not got them as input 400 ms later |

Up in a composer whose queue has just run empty brings back the last prompt of
the history, which may be the very one that waited. So the key alone proves
nothing: only the sources above decide. When they say that the agent took the
prompts up, the daemon clears what the key brought and answers
`nothing_queued`. When they say nothing within 3 seconds it leaves the composer
as it is and answers `outcome_unknown`: the prompts may be there and nowhere
else. After a success it clears the composer with the line editing keys.

Claude and agy give back everything or nothing. The daemon does not queue the
others again: the turn may end in between, an image pasted in the terminal
would be lost, and a failure half-way would leave some of them nowhere. Several
are therefore edited together, which is also how both agents hand them to the
model.

The answer is the only place where the prompts are. A client that loses it asks
again with the same `operationId` and gets the same prompts; the daemon keeps
the last 32 answers, in memory only.

What Tab queues in Codex's own TUI (0.180.0) stays in that TUI: the app-server
does not know it, so it is neither in `queue` nor can it be taken.

### Sending twice

A client that loses its connection during a send does not know whether the
prompt arrived. It gives each prompt an id of its own (`operationId`, over HTTP
and the WebSocket) and then either asks or sends again:

- `GET /v1/operations/{id}` answers `{"state":"running"}`,
  `{"state":"sent","result":{…}}` or `{"state":"failed","error":{…}}`, with the
  same bodies as the send itself. A 404 with `"code":"operation_unknown"` means
  that the prompt never came here: sending it is safe. A 404 without that code
  comes from an older daemon, which knows no ids.
- A send with a known id types nothing. It waits for the first one's end and
  gets the same answer. Only when that failed without a `duplicateRisk` is it
  tried again.

The outcomes are kept for an hour (256 at most) and survive a restart, in
`operations.json` in the state directory: ids, times and answers, no text. The id
is written before the first key. A daemon that is killed during a send finds
the id without an outcome when it starts again and answers `outcome_unknown`;
it never repeats such a send. Drafts have no id: the next one replaces them.

**Starting an agent** works the same way, for a client that queues starts while
it has no connection (the web UI). `POST /v1/sessions/new` takes an
`operationId`; a repeated one opens no second window and answers with the
session as it is now, which may have its own id by then. When the pane belongs to another
process since (tmux started anew), the answer is 410 `session_ended`. Errors
then come as the JSON above: 400 when nothing was started, 502 with
`duplicateRisk` when that is not known. `GET /v1/starts/{id}` answers like
`/v1/operations/{id}`; a 404 without a code comes from a daemon that would start
a second one. The outcomes are in `starts.json`, for an hour as well. Without an
`operationId` nothing has changed.

## Speech to text

Dictation is the page's, with what the phone or the browser has. A recognizer on
a host is a second, optional way, off by default ([Speech to text](speech.md)):

- **A program of its own**, `tmux-harness-speech` in `speech/`, a separate Cargo
  workspace. The daemon and the gateway get no engine, no model and no C++; without the option
  there is no process, no socket and no route.
- **It lives as long as somebody speaks.** systemd's socket starts it, and it ends
  ten minutes after the last one, which gives back all its memory (1.2 GB). Loading
  takes less than half a second, so nothing has to stay for that.
- **Engine and model** were chosen by measuring on a processor alone, with
  generated speech. Parakeet Ultra made no mistake in plain English and German; the
  streaming Nemotron 3.5 made 3 and 6 % at the same speed, and Whisper large v3 turbo took
  seven times as long. Technical English has 13 % wrong words, 8.5 % with the
  terms of the conversation, which Parakeet takes as hints.
- **Live words** although the model does not stream: the open sentence is
  recognized again every 0.6 seconds of audio, or later on a slow machine, so that
  at most a third of the time goes into it. A pause of 0.9 seconds ends a sentence; so does the
  next one, once two seconds of it are heard. The cut is where the audio is quietest, since the
  model's words last until the next one begins. Silence is not recognized at all.
- **The page records by itself** (`earline.ts`): an audio worklet, in the browser and in
  the app's WebView alike, so the app needs nothing but to let it. It is one more engine of `dictation.svelte.ts`. What is
  said before the server answers is kept and sent then. Whoever chose the server is never heard by another recognizer
  instead; only *Automatic* does that, and only before the first word.
- **The gateway passes it on** (`speech.rs`) and knows nothing of the engine: lines
  of JSON and raw samples over a Unix socket, so another program can take its place. On a
  `--remote` it goes through the SSH connection that is there anyway; the line between two
  gateways would hold up their other messages.

## Order and identity

Everything that changes an agent's terminal goes through one queue per pane
(`order.rs` of the daemon): prompts, drafts, answers, interrupts, mode and
model switches, closing. They run in the order in which the daemon got them,
over HTTP and the WebSocket alike. An action waits up to 30 s for its turn
(`session_busy` after that). A prompt holds its turn until it has left the
composer, not until the agent has confirmed it. Moving a window and focusing a
pane change no terminal and do not queue.

When its turn comes, the daemon makes sure that the action reaches the agent
it was meant for, before the first key:

- The registry remembers the agent's process (pid and start time) and the
  process tmux started in the pane. `/proc` says whether the agent still runs,
  and one `list-panes` whether it is still in this pane. A pane id alone says
  nothing: a new tmux server starts again at `%0`.
- A client that named a conversation means that conversation. After `/clear`
  or in another session of OpenCode the action is refused. The same
  conversation in a new process (the agent was restarted) is fine.
- A client that named a pane, or watches it over the WebSocket, means what the
  pane showed it last: another conversation in the same process is fine.

When the check fails, the sessions are read once more, as the registry can be a
moment behind. Then the action is refused with `session_changed` (409) or
`session_not_found` (404), or with `registry_unavailable` (503) when tmux does
not answer. Nothing was written in any of these cases.

An action runs to its end even when its client disconnects: a dropped request
must not leave a prompt half typed or let the next action in between.

## Testing

- Golden fixtures per agent and version: transcripts, backend event logs and
  pane captures, checked into the repository, with the expected items and
  states. A new agent version gets new fixtures, so format changes fail a test
  instead of a chat view.
- An end-to-end test against a private tmux server (`tmux -L`), like
  tmux-agentbar's smoke test. `tests/mode.rs` of the daemon drives stub agents
  (shell scripts named `claude`): one cycles a fake status line on Shift-Tab
  and counts the presses, plays a busy turn and the folder-trust prompt (and
  checks that the cursor is moved to answer it); another keeps a transcript
  and never calls a hook, with a stale state left in the pane options.
- The send path runs against a private tmux server and
  `tests/fixtures/stubs/fake_claude.sh`, a shell stand-in for Claude's composer
  (bracketed paste, collapsed pastes, bash mode, Escape, queueing while
  "generating", a swallowed Enter, a dropped paste); the pane captures with SGR
  for placeholder, typed text, markers and the queued banner are goldens under
  `tests/fixtures/screens/composer/`.

## Plan

1. **Move `tpp-chatd` over.** Bring `tpp-chatd`'s code into this repository
   as the starting point: split it into `tmux-harness-core` (discovery,
   transcript parsers, with fixtures) and the daemon (its server, as the phone
   module and the compatibility endpoints). TermuxPP builds and ships it
   instead of `tpp-chatd`; no change in behaviour.
2. **Hook and event sources.** `tmux-harness hook`, the tmux event source and
   the transcript followers replace the per-connection polling and the
   `/proc` walks; the event API next to the old endpoints.
3. **Structured backends.** Claude's `PermissionRequest` hook, Codex
   app-server (done), OpenCode server.
4. **Configuration and packaging.** The config file (done: the daemon and
   `pick` read the same agent entries, sessions carry their look and
   `GET /v1/agents` lists what clients can start), a Nix flake with a Home
   Manager module and the systemd user unit, the switch of the hook
   configuration.
5. **Chat view on events.** The TermuxPP app moves to the event stream;
   the old endpoints go. Done for the lists: the stream carries the
   summaries and the app no longer polls a daemon that announces them. Older
   apps used `/locate`, the SSE `/sessions/{id}/events` and the full-parse
   `summarize_session`; they are gone (the app's notification actions find a
   window's session in `GET /sessions`). `GET /sessions[?summary=1]` and
   `/sessions/{id}/messages` stay: the app asks them for a host without a
   live event stream and for the history page behind the WebSocket's replay.
6. **tmux-agentbar on the daemon (done).** agentbar dropped its own hook
   state (`@agb_state` and friends) and agent detection. Its sidebars read
   `GET /v1/sessions` over the socket at start, when `@harness-on-state-change`
   pokes them and at most every 30 s; a hidden sidebar only marks its copy
   stale. A WebSocket per sidebar was not worth it: one connection and thread
   in every window, mostly asleep, while the poke costs nothing when nothing
   changes.
