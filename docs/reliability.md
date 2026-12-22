# Production readiness roadmap

The harness is a long-lived per-user daemon sitting alongside interactive coding
agents. Its operational priorities are correct interaction, recovery without user
intervention, and effectively negligible overhead on tmux and the host.

Three rules decide between competing designs:

1. A fault stays as small as its cause. One bad pass costs that pass, one broken
   adapter costs that agent's structured data, and only a registry that cannot
   recover costs the daemon.
2. Restarting the daemon never harms an agent, or a server an agent uses.
3. "Could not ask" is never reported as "nothing there".

## Performance requirements

- Preserve the [idle and active budgets](design.md#performance). Idle panes must
  not be captured because a health check, client, or reconciliation runs.
- Batch tmux requests across panes. Bound concurrent commands per tmux server,
  coalesce rescans and prioritize interactive writes over background work.
- Gate observations on existing pane stamps, hooks, file notifications and
  structured streams. Back off and add jitter during failures or reconnects.
- Keep queues, request sizes, caches, file retention and subprocess output bounded.
  Apply backpressure to clients without blocking agents or tmux.
- Health reporting reads existing state in memory.

### Targets

Initial values, to be corrected by measurement. A change that affects activity or
scheduling records `scripts/bench-idle.sh` before and after.

| What | Target |
| --- | --- |
| tmux processes and captures, per bench phase | No increase over the baseline |
| tmux query, wall time before it is killed | 5 s |
| Concurrent background tmux commands | 4 |
| Gap between full rescans | 500 ms for user actions, 2 s for background callers |
| Daemon memory (its own RSS, not the unit's) | Under 150 MB with a dozen agents |
| Shutdown drain | 5 s |

## What already exists

Build on these; do not replace them.

| Mechanism | Remaining gap |
| --- | --- |
| Responses name their dialog (`dialogId`), and a stale one is refused | Clients that omit it; a pane or tmux server replaced in between |
| An event subscriber that lags gets a fresh snapshot | None known |
| Failed sends carry `phase` and `duplicateRisk` | The outcome is lost when the client disconnects or the daemon restarts |
| Sends to one pane are serialized | Dialog answers, mode changes and closing do not share that order |
| Closed sessions are kept in `closed.json` for resuming | Written only after the pane is killed; write errors are ignored |

## Milestones

Each one can ship alone and includes its own regression tests, for every agent
the change concerns. Later milestones may be reordered; 1 and 2 come first.

### 1. Contain faults

- [x] Exclusive Unix socket ownership and stale-socket recovery. The default
  socket directory must end up 0700 also when it already exists.
- [x] Keep the servers the daemon starts out of its cgroup: the shared OpenCode
  server (`opencode models` starts it when none runs) and the tmux server. They get
  a systemd scope of their own, or a session of their own without systemd. Not
  covered: `agy … usage`, in case agy ever leaves a shared server behind.
- [ ] Supervise the registry, summary manager and structured backends:
  - A panic in one pass is logged and counted, and the next pass runs.
  - A backend whose task ends is restarted alone, with backoff.
  - The daemon exits only when the registry task ends or fails several passes in
    a row, and the service must not restart forever at a fixed interval. Every
    other failure is logged and shown in health.
  - The same rules hold for Codex, OpenCode and agy.
- [x] Coalesce explicit rescans and bound the wait. A user action (open, close,
  move, mode) does not wait out a full poll interval, and a timed-out wait is
  visible to the caller.
- [x] Expose registry progress in `/v1/health` from existing passes.
- [x] Repair `scripts/bench-idle.sh` and record a baseline: its followed phases use
  an endpoint that is gone, and its `list-panes` count misses calls with `-u`.

### 2. Bounded tmux

- [x] A tmux stub that can be slow, hang, fail or lose its server, for the tests of
  this and all later milestones.
- [ ] Every subprocess has a wall-time and output limit. A child that exceeds it is
  killed and reaped; abandoning the thread that waits for it is not enough.
  Done: the runner (`run` in the core library) and the listing of the panes.
  Next: captures, then writes and launches, then git, sqlite3 and the agents' CLIs.
- [x] Separate "no server" from "the query failed". A failed query keeps the last
  known sessions, marked stale, instead of removing them all.
- [ ] Limit concurrent background commands; interactive writes go first.

### 3. Safe interaction across restarts

- [x] Crash-safe close: save the resume record before killing the pane, withdraw it
  when the kill fails, and report a failed write. Small and independent, so it
  may be done at any time.
- [ ] Graceful shutdown: stop accepting, drain active requests within the limit.
- [ ] Fence actions by tmux server incarnation, pane process and conversation ID.
- [ ] One order per session for all changes: sends, drafts, dialog answers, mode
  changes and closing.
- [ ] Idempotent sends with an operation ID from the client. Decide first:
  - whether outcomes survive a daemon restart, and for how long. Without that, a
    daemon killed during a send can only answer "unknown";
  - what the TermuxPP client sends, and how older clients behave.

  An operation with an unknown outcome is never replayed automatically.

### History in the Chat View

Independent of the other milestones, and visible every day: do it early. The app
asks for the newest 60 items and never for more, although the daemon pages
(`before`, `nextCursor`). In a Codex conversation most items are tool calls, so 60
items can hold only a prompt or two. Each reload, reconnects included, starts over
with those 60.

- [ ] App: load the previous page when scrolling up, as the subagent sheet does.
  The reading position stays, and the start of the conversation is marked.
- [ ] App: pages already loaded survive a reload or reconnect; the fresh page is
  merged into them by item id. When the two do not meet, the gap is loaded.
- [x] Daemon: a page can ask for a number of prompts instead of items (`turns=N`,
  at most 500 items), so the first page always shows some conversation. Older apps
  and daemons keep working with `limit`.
- [x] Decide what a cursor means after the transcript was replaced or shortened. A
  stale one must not show wrong or duplicate items: `beforeId`, see the design.

### 4. Trustworthy state

- [ ] Record where each observation came from and how fresh it is. Reconcile
  conflicting or delayed hooks, transcripts, API events and screen reads. Expire
  ownership on disconnection and pane reuse.
- [ ] Budgets for memory, uploads, watchers and clients. Free state when a session
  or subscriber disappears.
- [ ] Supervise child connections, followers and log watchers with backoff.

### 5. Operations

- [ ] `tmux-harness status`: uptime, registry freshness, adapter connectivity,
  failure counts and resource use, without querying tmux.
- [ ] `tmux-harness doctor`: checks socket, hooks, agent versions, adapters and
  transcript discovery, with a suggested fix for each finding.
- [ ] Watchdog that detects a blocked registry as well as a crash. Needs milestones
  1 and 2, or it turns one slow tmux into a restart loop.
- [ ] Protocol version and capabilities for clients and daemons upgraded separately.
- [ ] Rate-limited, structured failure logs. Diagnostic bundles without prompts,
  credentials, tool inputs or private paths.

## Not planned

Revisions on snapshots and replay of missed events: the socket is local and a
client that falls behind already gets a complete snapshot. Reconsider when a
failure is found that a new snapshot does not fix.

## Fault scenarios

Use private tmux servers and stub agent backends. Retain versioned golden fixtures
for Claude, Codex, OpenCode and agy, with real agent compatibility runs when their
interfaces change. A scenario is tested in the milestone that makes it pass.

| Scenario | Expected result | Milestone |
| --- | --- | --- |
| Duplicate daemon startup | Existing daemon and socket remain reachable | 1 |
| Daemon stopped or killed | Agents and their servers keep running | 1 |
| A pass panics every time | Other agents keep working; no restart loop | 1 |
| tmux slow, hung or failing | Bounded latency; no session is removed falsely | 2 |
| Slow clients, event bursts, reconnect storms | Bounded queues, no extra tmux commands | 2 |
| Daemon killed during a turn | The session is reconstructed on restart | 3 |
| tmux server replaced | Old pane identities and pending actions are invalid | 3 |
| Client disconnects during a send | Outcome can be recovered, nothing is sent twice | 3 |
| Disk full or daemon killed during close | Explicit failure, session can be resumed | 3 |
| Agent API disappears | Reconnect with backoff or degrade | 4 |
| Events dropped or reordered | Client converges to the current state | 4 |
| Reconnect after scrolling far up | Loaded history and reading position stay | History |
| Transcript truncated or rotated | History recovers without loss or duplicates | 4 |
| Hundreds of panes, long soak | Stable memory, CPU and tmux responsiveness | 4 |
