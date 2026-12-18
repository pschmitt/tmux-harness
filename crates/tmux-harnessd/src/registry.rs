//! The session registry: keeps [`Hub`]'s session list current from events, so
//! no request ever walks `/proc` or asks tmux.
//!
//! Sources, from cheap to expensive:
//!
//! 1. **A control-mode client** in the hidden session `_harness`
//!    (`tmux -C new-session -A -s _harness`, then `refresh-client -f
//!    no-output,ignore-size`; it never sends `refresh-client -C`, which would
//!    resize windows, and never `-A '%N:off'`, which would stall the panes).
//!    Structural notifications (windows added, closed or renamed, sessions
//!    changed, layouts changed) schedule a sync after a 150 ms debounce.
//! 2. **Agent hooks** (`HubEvent::Hook`): the daemon owns the agent state. The
//!    event is mapped with `state::action_for` and applied with tmux-agentbar's
//!    semantics; a change is published as `session.updated` and mirrored into
//!    the pane options `@harness_state`, `@harness_since` and
//!    `@harness_prompt` (one tmux call, which then runs the global
//!    `@harness-on-state-change`), so a restarted daemon recovers it. The
//!    `@agb_*` options are never read or written. On `SessionStart`,
//!    `SessionEnd` or an unknown pane the pane is inspected again.
//! 3. **A safety poll every 2 s**: one `list-panes -a`. An agent can start in
//!    a pane with no structural event at all (someone types `claude` in a
//!    shell), and pane options change silently. Only panes whose pid or
//!    current command changed, new panes, and panes with an unresolved
//!    session id are inspected, from their own process subtree; nothing walks
//!    all of `/proc` after the initial scan.
//!
//! # The `_harness` session
//!
//! * It never shows up: `list-panes` filters it out ([`HARNESS_SESSION`]).
//! * The daemon never starts a tmux server. It connects only when a server
//!   accepts connections on the socket (`$TMUX`, else `$TMUX_TMPDIR` or
//!   `/tmp`, `tmux-UID/default`), and waits for it again after `%exit` or EOF,
//!   polling every 2 s. A stale socket file does not count.
//! * When no real session is left, the daemon kills `_harness`, so the server
//!   exits as it would without the daemon (`exit-empty`).
//! * It is created with `destroy-unattached`, so it disappears with the
//!   daemon's control client even if the daemon is killed.

use std::collections::HashMap;
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;
use tokio::sync::{broadcast, mpsc};
use tokio::time::{Instant, MissedTickBehavior};

use tmux_harness_core::state::{Action, State, action_for};

use crate::hub::{Hub, HubEvent, RescanRequest};
use crate::model::SessionInfo;
use crate::tmux::{self, HARNESS_SESSION, PaneRow};

/// How long structural notifications are collected before one sync.
const DEBOUNCE: Duration = Duration::from_millis(150);
/// A steady stream of notifications still syncs at least this often.
const DEBOUNCE_MAX: Duration = Duration::from_millis(750);
/// The safety poll, and the wait between server liveness checks.
const POLL: Duration = Duration::from_secs(2);

/// Starts the registry. Call once, from within the runtime.
pub fn spawn(hub: Arc<Hub>) {
    let Some(rescans) = hub.take_rescan_requests() else {
        tracing::warn!("registry already running");
        return;
    };
    tokio::spawn(run(hub, rescans, server_socket_path()));
}

// ---------------------------------------------------------------------------
// Control-mode notifications

#[derive(Debug, PartialEq, Eq)]
enum Notification {
    /// The window or pane layout of some session changed.
    Structural,
    /// The server detached the client or is exiting.
    Exit,
    Ignored,
}

/// Classifies the lines of a control-mode client. Command replies between
/// `%begin` and `%end` are skipped, as they can contain anything.
#[derive(Default)]
struct ControlParser {
    in_reply: bool,
}

impl ControlParser {
    fn feed(&mut self, line: &str) -> Notification {
        let name = line.split_ascii_whitespace().next().unwrap_or("");
        if self.in_reply {
            if matches!(name, "%end" | "%error") {
                self.in_reply = false;
            }
            return Notification::Ignored;
        }
        match name {
            "%begin" => {
                self.in_reply = true;
                Notification::Ignored
            }
            "%exit" => Notification::Exit,
            // What tmux 3.5 and later send about windows, panes and sessions
            // of any session; `%output`, `%pane-mode-changed`, `%message`,
            // buffers and client notifications do not matter.
            "%window-add"
            | "%window-close"
            | "%window-renamed"
            | "%window-pane-changed"
            | "%unlinked-window-add"
            | "%unlinked-window-close"
            | "%unlinked-window-renamed"
            | "%layout-change"
            | "%session-window-changed"
            | "%session-renamed"
            | "%sessions-changed" => Notification::Structural,
            _ => Notification::Ignored,
        }
    }
}

// ---------------------------------------------------------------------------
// Debounce

/// Trailing-edge debounce with a cap, so a busy stream cannot starve the sync.
#[derive(Default)]
struct Debounce {
    first: Option<Instant>,
    last: Option<Instant>,
}

impl Debounce {
    fn mark(&mut self, now: Instant) {
        self.first.get_or_insert(now);
        self.last = Some(now);
    }

    /// When the pending sync is due, if one is pending.
    fn deadline(&self) -> Option<Instant> {
        Some((self.last? + DEBOUNCE).min(self.first? + DEBOUNCE_MAX))
    }

    /// True once, when the sync is due.
    fn fire(&mut self, now: Instant) -> bool {
        match self.deadline() {
            Some(d) if d <= now => {
                *self = Self::default();
                true
            }
            _ => false,
        }
    }
}

// ---------------------------------------------------------------------------
// Syncing the hub with tmux

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Mode {
    /// The safety poll: inspect only panes that changed.
    Poll,
    /// A structural event or an explicit rescan: also re-resolve every agent.
    Structural,
}

/// The id of a session that has no real agent session id yet.
fn is_fallback_id(session: &SessionInfo) -> bool {
    session
        .id
        .split_once(':')
        .is_some_and(|(_, sid)| sid.starts_with("pane-"))
}

/// Refreshes what `list-panes` knows from `row` in a known session. The state
/// is the registry's own: the daemon is the only writer of the options.
fn refreshed(prev: &SessionInfo, row: &PaneRow) -> SessionInfo {
    SessionInfo {
        tmux_session: row.tmux_session.clone(),
        window_id: row.window_id.clone(),
        window_index: row.window_index,
        window_name: row.window_name.clone(),
        cwd: row.cwd.clone(),
        ..prev.clone()
    }
}

/// The sessions after one pass over `rows`. `inspect` runs only for panes
/// that are new, whose pid or command changed (`seen`), or, in the structural
/// mode or while the session id is unresolved, that already hold a session.
fn build(
    rows: &[PaneRow],
    seen: &HashMap<String, (u32, String)>,
    prev: &[SessionInfo],
    mode: Mode,
    mut inspect: impl FnMut(&PaneRow) -> Option<SessionInfo>,
) -> Vec<SessionInfo> {
    let prev: HashMap<&str, &SessionInfo> = prev.iter().map(|s| (s.pane_id.as_str(), s)).collect();
    let mut fresh = Vec::new();
    for row in rows {
        let known = prev.get(row.pane_id.as_str());
        let changed = seen
            .get(&row.pane_id)
            .is_none_or(|(pid, cmd)| *pid != row.pane_pid || *cmd != row.command);
        let again = known.is_some_and(|s| {
            mode == Mode::Structural || is_fallback_id(s) || s.transcript_path.is_empty()
        });
        let session = if changed || again {
            inspect(row).map(|mut s| {
                if let Some(k) = known {
                    (s.state, s.since, s.prompt) = (k.state.clone(), k.since, k.prompt.clone());
                }
                s
            })
        } else {
            known.map(|s| refreshed(s, row))
        };
        fresh.extend(session);
    }
    fresh
}

/// What the registry remembers between syncs. Lives behind a mutex because
/// the work runs on blocking threads.
#[derive(Default)]
struct Syncer {
    /// Pane id to (pid, current command) as of the last pass.
    seen: HashMap<String, (u32, String)>,
}

/// What a sync found.
#[derive(PartialEq, Eq, Debug)]
enum Outcome {
    /// tmux could not be asked; the registry is untouched.
    Unavailable,
    /// The server has no pane outside `_harness`.
    NoSessions,
    Synced,
}

impl Syncer {
    fn remember(&mut self, rows: &[PaneRow]) {
        self.seen = rows
            .iter()
            .map(|r| (r.pane_id.clone(), (r.pane_pid, r.command.clone())))
            .collect();
    }

    /// The initial scan: the full `/proc` walk, once.
    fn initial(&mut self, hub: &Hub) {
        let Some(rows) = tmux::list_pane_rows(None) else {
            return;
        };
        hub.replace_sessions(tmux::discover_sessions());
        self.remember(&rows);
    }

    fn sync(&mut self, hub: &Hub, mode: Mode) -> Outcome {
        let Some(rows) = tmux::list_pane_rows(None) else {
            return Outcome::Unavailable;
        };
        let fresh = build(&rows, &self.seen, &hub.sessions(), mode, tmux::inspect_pane);
        self.remember(&rows);
        hub.replace_sessions(fresh);
        if rows.is_empty() {
            Outcome::NoSessions
        } else {
            Outcome::Synced
        }
    }

    /// The server is gone: so are its sessions.
    fn clear(&mut self, hub: &Hub) {
        self.seen.clear();
        hub.replace_sessions(Vec::new());
    }

    /// A hook fired in `pane_id`: re-inspect the pane when it is unknown or the
    /// session starts or ends, then apply the event to the agent's state.
    fn hook(&mut self, hub: &Hub, pane_id: &str, event: &Value) {
        let known = hub.find(pane_id).is_some();
        let restarts = matches!(
            event_name(event),
            Some("SessionStart" | "SessionEnd" | "sessionStart" | "sessionEnd")
        );
        if !known || restarts {
            self.reinspect(hub, pane_id, known);
        }
        let Some(session) = hub.find(pane_id) else {
            return;
        };
        let current = AgentState {
            state: session.state.clone(),
            since: session.since,
            prompt: session.prompt.clone(),
        };
        let Some(next) = next_state(&action_for(event), &current, unix_now(), || {
            tmux::pane_looked_at(pane_id)
        }) else {
            return;
        };
        tmux::write_pane_state(
            pane_id,
            next.state.as_deref(),
            next.since,
            next.prompt.as_deref(),
            next.state != current.state,
        );
        hub.set_pane_state(pane_id, next.state, next.since, next.prompt);
    }

    fn reinspect(&mut self, hub: &Hub, pane_id: &str, known: bool) {
        let Some(rows) = tmux::list_pane_rows(Some(pane_id)) else {
            return;
        };
        match rows.first() {
            Some(row) => {
                self.seen
                    .insert(row.pane_id.clone(), (row.pane_pid, row.command.clone()));
                match tmux::inspect_pane(row) {
                    Some(mut session) => {
                        // The registry's state outranks the options.
                        if let Some(k) = hub.find(pane_id) {
                            (session.state, session.since, session.prompt) =
                                (k.state, k.since, k.prompt);
                        }
                        hub.upsert_session(session)
                    }
                    None if known => hub.remove_pane(pane_id),
                    None => {}
                }
            }
            None => {
                self.seen.remove(pane_id);
                hub.remove_pane(pane_id);
            }
        }
    }
}

fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// An agent's state as the registry and the `@harness_*` options hold it.
#[derive(Clone, Debug, PartialEq, Eq)]
struct AgentState {
    state: Option<String>,
    since: Option<u64>,
    prompt: Option<String>,
}

/// What a hook event does to `cur`, with the semantics of tmux-agentbar's
/// hook: `None` when nothing changes. `looked_at` tells whether the user
/// watches the agent's window; it is asked only for `Finished`.
fn next_state(
    action: &Action,
    cur: &AgentState,
    now: u64,
    looked_at: impl FnOnce() -> bool,
) -> Option<AgentState> {
    let working = cur.state.as_deref() == Some(State::Working.as_str());
    let with = |state: State, prompt: Option<String>| AgentState {
        state: Some(state.as_str().into()),
        since: Some(now),
        prompt,
    };
    let next = match action {
        Action::Ignore => return None,
        Action::Set(s) if cur.state.as_deref() == Some(s.as_str()) => return None,
        Action::Set(s) => with(*s, cur.prompt.clone()),
        Action::Prompt(p) => with(State::Working, Some(p.clone())),
        Action::Begin(_) | Action::Resume if working => return None,
        Action::Begin(p) if !p.is_empty() => with(State::Working, Some(p.clone())),
        Action::Begin(_) | Action::Resume => with(State::Working, cur.prompt.clone()),
        Action::Finished => with(
            if looked_at() {
                State::Idle
            } else {
                State::Done
            },
            cur.prompt.clone(),
        ),
        Action::Clear => AgentState {
            state: None,
            since: None,
            prompt: None,
        },
    };
    (next != *cur).then_some(next)
}

/// The hook event's name, under the keys the agents and the hook CLI use.
fn event_name(event: &Value) -> Option<&str> {
    ["hook_event_name", "hookEventName", "event"]
        .iter()
        .find_map(|k| event.get(k).and_then(Value::as_str))
}

// ---------------------------------------------------------------------------
// The tmux server's socket

/// The socket tmux uses without `-S` or `-L`: from `$TMUX`, else
/// `$TMUX_TMPDIR` (default `/tmp`) / `tmux-UID` / `default`.
fn server_socket_path() -> PathBuf {
    let uid = std::fs::metadata("/proc/self")
        .map(|m| m.uid())
        .unwrap_or(0);
    socket_path_from(
        std::env::var("TMUX").ok().as_deref(),
        std::env::var_os("TMUX_TMPDIR").map(PathBuf::from),
        uid,
    )
}

fn socket_path_from(tmux_env: Option<&str>, tmpdir: Option<PathBuf>, uid: u32) -> PathBuf {
    if let Some(path) = tmux_env
        .and_then(|t| t.split(',').next())
        .filter(|p| !p.is_empty())
    {
        return PathBuf::from(path);
    }
    tmpdir
        .unwrap_or_else(|| PathBuf::from("/tmp"))
        .join(format!("tmux-{uid}"))
        .join("default")
}

/// True when a tmux server accepts connections on `socket`; a stale socket
/// file left by a crashed server is not a server.
async fn server_running(socket: &Path) -> bool {
    tokio::net::UnixStream::connect(socket).await.is_ok()
}

// ---------------------------------------------------------------------------
// The control-mode client

/// Keeps a control-mode client attached to `_harness` whenever a server runs.
/// Sends `()` whenever the sessions may have changed: a structural
/// notification, and the client attaching or detaching.
async fn run_control(
    socket: PathBuf,
    events: mpsc::UnboundedSender<()>,
    mut kill: mpsc::UnboundedReceiver<()>,
) {
    loop {
        while !server_running(&socket).await {
            tokio::time::sleep(POLL).await;
        }
        // A kill requested while detached refers to a world that is gone.
        while kill.try_recv().is_ok() {}
        if let Err(e) = control_session(&socket, &events, &mut kill).await {
            tracing::debug!(error = %e, "control client ended");
        }
        if events.send(()).is_err() {
            return;
        }
        // A server that just exited must be gone before the next check, or
        // `new-session -A` would start a new one.
        tokio::time::sleep(POLL).await;
    }
}

async fn control_session(
    socket: &Path,
    events: &mpsc::UnboundedSender<()>,
    kill: &mut mpsc::UnboundedReceiver<()>,
) -> io::Result<()> {
    let mut child = Command::new("tmux")
        .arg("-S")
        .arg(socket)
        .args(["-C", "new-session", "-A", "-s", HARNESS_SESSION, "cat"])
        .env_remove("TMUX")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()?;
    let mut stdin = child.stdin.take().ok_or(io::ErrorKind::BrokenPipe)?;
    let stdout = child.stdout.take().ok_or(io::ErrorKind::BrokenPipe)?;
    stdin
        .write_all(
            format!(
                "refresh-client -f no-output,ignore-size\n\
                 set-option -t {HARNESS_SESSION} destroy-unattached on\n"
            )
            .as_bytes(),
        )
        .await?;
    let _ = events.send(());
    let mut lines = BufReader::new(stdout).lines();
    let mut parser = ControlParser::default();
    loop {
        tokio::select! {
            line = lines.next_line() => match line? {
                None => break,
                Some(line) => match parser.feed(&line) {
                    Notification::Structural => {
                        let _ = events.send(());
                    }
                    Notification::Exit => break,
                    Notification::Ignored => {}
                },
            },
            Some(()) = kill.recv() => {
                stdin
                    .write_all(format!("kill-session -t {HARNESS_SESSION}\n").as_bytes())
                    .await?;
            }
        }
    }
    drop(stdin);
    let _ = tokio::time::timeout(Duration::from_secs(1), child.wait()).await;
    Ok(())
}

// ---------------------------------------------------------------------------
// The loop

/// A job for a blocking thread, with the syncer's state locked.
type Work = Box<dyn FnOnce(&mut Syncer, &Hub) -> Outcome + Send>;

async fn run(hub: Arc<Hub>, mut rescans: mpsc::UnboundedReceiver<RescanRequest>, socket: PathBuf) {
    let syncer = Arc::new(Mutex::new(Syncer::default()));
    let (control_tx, mut control_rx) = mpsc::unbounded_channel();
    let (kill_tx, kill_rx) = mpsc::unbounded_channel();
    tokio::spawn(run_control(socket.clone(), control_tx, kill_rx));

    let work = |f: Work| {
        let (syncer, hub) = (syncer.clone(), hub.clone());
        async move {
            tokio::task::spawn_blocking(move || {
                let mut syncer = syncer.lock().unwrap_or_else(|e| e.into_inner());
                f(&mut syncer, &hub)
            })
            .await
            .unwrap_or(Outcome::Unavailable)
        }
    };
    // One sync of the given mode; kills `_harness` once nothing else is left.
    let sync = |mode: Mode| {
        let present = socket.exists();
        let kill_tx = kill_tx.clone();
        let task = work(Box::new(move |syncer, hub| {
            if present {
                syncer.sync(hub, mode)
            } else {
                syncer.clear(hub);
                Outcome::Unavailable
            }
        }));
        async move {
            if task.await == Outcome::NoSessions {
                let _ = kill_tx.send(());
            }
        }
    };

    if socket.exists() {
        work(Box::new(|syncer, hub| {
            syncer.initial(hub);
            Outcome::Synced
        }))
        .await;
    }

    let mut hook_events = hub.subscribe();
    let mut debounce = Debounce::default();
    let mut poll = tokio::time::interval(POLL);
    poll.set_missed_tick_behavior(MissedTickBehavior::Delay);
    poll.tick().await;
    loop {
        // Never fires while nothing is pending.
        let due = debounce.deadline();
        tokio::select! {
            Some(ack) = rescans.recv() => {
                sync(Mode::Structural).await;
                let _ = ack.send(());
            }
            event = hook_events.recv() => match event {
                Ok(HubEvent::Hook { pane_id, event }) => {
                    work(Box::new(move |syncer, hub| {
                        syncer.hook(hub, &pane_id, &event);
                        Outcome::Synced
                    }))
                    .await;
                }
                Ok(_) => {}
                Err(broadcast::error::RecvError::Lagged(_)) => sync(Mode::Structural).await,
                Err(broadcast::error::RecvError::Closed) => return,
            },
            Some(()) = control_rx.recv() => debounce.mark(Instant::now()),
            _ = tokio::time::sleep_until(due.unwrap_or_else(|| Instant::now() + POLL)), if due.is_some() => {
                if debounce.fire(Instant::now()) {
                    sync(Mode::Structural).await;
                }
            }
            _ = poll.tick() => sync(Mode::Poll).await,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::AgentKind;

    fn row(pane: &str, pid: u32, command: &str) -> PaneRow {
        PaneRow {
            tmux_session: "$1".into(),
            window_id: "@1".into(),
            window_index: 0,
            window_name: "w".into(),
            pane_id: pane.into(),
            pane_pid: pid,
            cwd: "/tmp".into(),
            command: command.into(),
            state: None,
            since: None,
            prompt: None,
        }
    }

    fn session(row: &PaneRow, sid: &str) -> SessionInfo {
        SessionInfo {
            id: format!("claude:{sid}"),
            agent: AgentKind::Claude,
            tmux_session: row.tmux_session.clone(),
            window_id: row.window_id.clone(),
            window_index: row.window_index,
            window_name: row.window_name.clone(),
            pane_id: row.pane_id.clone(),
            cwd: row.cwd.clone(),
            state: None,
            since: None,
            prompt: None,
            transcript_path: "/t.jsonl".into(),
            title: None,
            last_snippet: None,
            options: Vec::new(),
        }
    }

    #[test]
    fn parser_classifies_notifications() {
        let mut p = ControlParser::default();
        for line in [
            "%window-add @3",
            "%window-close @3",
            "%unlinked-window-close @3",
            "%sessions-changed",
            "%session-window-changed $1 @2",
            "%layout-change @1 a,b,c,d 0",
            "%window-renamed @1 name",
        ] {
            assert_eq!(p.feed(line), Notification::Structural, "{line}");
        }
        for line in [
            "%output %1 hello",
            "%pane-mode-changed %1",
            "%message hi",
            "%client-detached x",
            "",
            "garbage",
        ] {
            assert_eq!(p.feed(line), Notification::Ignored, "{line}");
        }
        assert_eq!(p.feed("%exit"), Notification::Exit);
    }

    #[test]
    fn parser_skips_command_replies() {
        let mut p = ControlParser::default();
        assert_eq!(p.feed("%begin 1 2 1"), Notification::Ignored);
        assert_eq!(p.feed("%window-add @9"), Notification::Ignored);
        assert_eq!(p.feed("%exit"), Notification::Ignored);
        assert_eq!(p.feed("%end 1 2 1"), Notification::Ignored);
        assert_eq!(p.feed("%window-add @9"), Notification::Structural);
        assert_eq!(p.feed("%begin 1 3 1"), Notification::Ignored);
        assert_eq!(p.feed("%error 1 3 1"), Notification::Ignored);
        assert_eq!(p.feed("%exit"), Notification::Exit);
    }

    #[test]
    fn debounce_waits_for_quiet_but_not_forever() {
        let t0 = Instant::now();
        let ms = Duration::from_millis;
        let mut d = Debounce::default();
        assert_eq!(d.deadline(), None);
        assert!(!d.fire(t0));

        d.mark(t0);
        d.mark(t0 + ms(100));
        assert_eq!(d.deadline(), Some(t0 + ms(250)));
        assert!(!d.fire(t0 + ms(200)));
        assert!(d.fire(t0 + ms(250)));
        assert!(!d.fire(t0 + ms(300)), "fires once");
        assert_eq!(d.deadline(), None);

        // A notification every 100 ms still syncs after the cap.
        for i in 0..20 {
            d.mark(t0 + ms(i * 100));
        }
        assert_eq!(d.deadline(), Some(t0 + DEBOUNCE_MAX));
    }

    #[test]
    fn build_inspects_only_what_changed() {
        let a = row("%1", 10, "zsh");
        let b = row("%2", 20, "claude");
        let sa = session(&a, "pane-1");
        let sb = session(&b, "uuid-b");
        let seen: HashMap<_, _> = [
            (a.pane_id.clone(), (10, "zsh".to_string())),
            (b.pane_id.clone(), (20, "claude".to_string())),
        ]
        .into();
        let calls = std::cell::RefCell::new(Vec::new());
        let mut inspect = |r: &PaneRow| {
            calls.borrow_mut().push(r.pane_id.clone());
            None
        };

        // Nothing changed, the one resolved agent stays: no inspection.
        let mut renamed = b.clone();
        renamed.window_name = "renamed".into();
        let fresh = build(
            &[renamed, row("%3", 30, "zsh")],
            &HashMap::from([
                ("%2".into(), (20, "claude".into())),
                ("%3".into(), (30, "zsh".into())),
            ]),
            std::slice::from_ref(&sb),
            Mode::Poll,
            &mut inspect,
        );
        assert!(calls.borrow().is_empty());
        assert_eq!(fresh.len(), 1);
        assert_eq!(fresh[0].window_name, "renamed", "metadata refreshed");
        assert_eq!(fresh[0].id, sb.id);

        // A new pane, a changed command and an unresolved id are inspected;
        // a gone pane drops out.
        let a2 = row("%1", 10, "claude");
        let new = row("%4", 40, "zsh");
        let fresh = build(
            &[a2, b.clone(), new],
            &seen,
            &[sa, sb.clone()],
            Mode::Poll,
            &mut inspect,
        );
        assert_eq!(*calls.borrow(), ["%1", "%4"]);
        assert_eq!(fresh.len(), 1, "inspect returned nothing for %1 and %4");
        assert_eq!(fresh[0].pane_id, "%2");

        // A structural pass re-resolves known agents too.
        calls.borrow_mut().clear();
        build(
            std::slice::from_ref(&b),
            &seen,
            &[sb],
            Mode::Structural,
            &mut inspect,
        );
        assert_eq!(*calls.borrow(), ["%2"]);
    }

    #[test]
    fn hook_events_move_the_state_like_agentbar() {
        let at = |state: Option<&str>, since, prompt: Option<&str>| AgentState {
            state: state.map(Into::into),
            since,
            prompt: prompt.map(Into::into),
        };
        let none = at(None, None, None);
        let working = at(Some("working"), Some(5), Some("fix"));
        let never = || -> bool { panic!("looked_at asked") };

        let next = |a: Action, cur: &AgentState, seen: bool| next_state(&a, cur, 10, || seen);
        assert_eq!(
            next(Action::Prompt("hi".into()), &working, false),
            Some(at(Some("working"), Some(10), Some("hi")))
        );
        assert_eq!(
            next(Action::Set(State::Waiting), &working, false),
            Some(at(Some("waiting"), Some(10), Some("fix")))
        );
        assert_eq!(
            next(
                Action::Set(State::Waiting),
                &at(Some("waiting"), Some(1), None),
                false
            ),
            None
        );
        // Resume and Begin keep a running clock; Begin never overwrites it.
        assert_eq!(next_state(&Action::Resume, &working, 10, never), None);
        assert_eq!(
            next_state(&Action::Begin("x".into()), &working, 10, never),
            None
        );
        assert_eq!(
            next(
                Action::Resume,
                &at(Some("waiting"), Some(1), Some("fix")),
                false
            ),
            Some(at(Some("working"), Some(10), Some("fix")))
        );
        assert_eq!(
            next(Action::Begin("new".into()), &none, false),
            Some(at(Some("working"), Some(10), Some("new")))
        );
        assert_eq!(
            next(
                Action::Begin(String::new()),
                &at(Some("idle"), Some(1), Some("old")),
                false
            ),
            Some(at(Some("working"), Some(10), Some("old")))
        );
        // Finished: idle when watched, done otherwise.
        assert_eq!(
            next(Action::Finished, &working, true),
            Some(at(Some("idle"), Some(10), Some("fix")))
        );
        assert_eq!(
            next(Action::Finished, &working, false),
            Some(at(Some("done"), Some(10), Some("fix")))
        );
        assert_eq!(next(Action::Clear, &working, false), Some(none.clone()));
        assert_eq!(next(Action::Clear, &none, false), None);
        assert_eq!(next(Action::Ignore, &working, false), None);
    }

    #[test]
    fn hook_event_names() {
        let v = |s: &str| serde_json::from_str::<Value>(s).unwrap();
        assert_eq!(
            event_name(&v(r#"{"hook_event_name":"SessionStart"}"#)),
            Some("SessionStart")
        );
        assert_eq!(event_name(&v(r#"{"event":"Stop"}"#)), Some("Stop"));
        assert_eq!(event_name(&v(r#"{}"#)), None);
    }

    #[test]
    fn socket_path_resolution() {
        assert_eq!(
            socket_path_from(Some("/run/x/sock,123,0"), None, 1000),
            PathBuf::from("/run/x/sock")
        );
        assert_eq!(
            socket_path_from(Some(""), Some("/var/tmp".into()), 1000),
            PathBuf::from("/var/tmp/tmux-1000/default")
        );
        assert_eq!(
            socket_path_from(None, None, 42),
            PathBuf::from("/tmp/tmux-42/default")
        );
    }
}
