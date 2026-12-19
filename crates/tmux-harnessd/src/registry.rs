//! The session registry: keeps [`Hub`]'s session list current, so no request
//! ever walks `/proc` or asks tmux.
//!
//! Sources:
//!
//! 1. **A poll every 2 s**: one `list-panes -a`. A pane's pid or current
//!    command changing (someone types `claude` in a shell), a new or a gone
//!    pane, window renames and the like all show up in it; structural changes
//!    are at most 2 s late. Only new panes, panes whose pid or command changed
//!    and panes with an unresolved session id are inspected, from their own
//!    process subtree; nothing walks all of `/proc` after the initial scan.
//!    When tmux does not answer (no server) the registry is emptied and the
//!    next tick tries again. The daemon only ever asks, so it never starts a
//!    tmux server and never keeps one alive.
//! 2. **Agent hooks** (`HubEvent::Hook`): the daemon owns the agent state. The
//!    event is mapped with `state::action_for` and applied with tmux-agentbar's
//!    semantics; a change is published as `session.updated` and mirrored into
//!    the pane options `@harness_state`, `@harness_since` and
//!    `@harness_prompt` (one tmux call, which then runs the global
//!    `@harness-on-state-change`), so a restarted daemon recovers it. The
//!    `@agb_*` options are never read or written. On `SessionStart`,
//!    `SessionEnd` or an unknown pane the pane is inspected again.
//! 3. **Explicit rescans** ([`Hub::rescan`]): after creating a session, and
//!    when a lookup misses. They also re-resolve every agent.
//!
//! tmux's control mode would deliver structural notifications at once, but it
//! needs a client attached to some session, and a hidden one becomes tmux's
//! default target for untargeted commands; see `docs/design.md`.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::Value;
use tokio::sync::{broadcast, mpsc};
use tokio::time::MissedTickBehavior;

use tmux_harness_core::state::{Action, State, action_for};

use crate::fallback;
use crate::hub::{Hub, HubEvent, RescanRequest};
use crate::model::SessionInfo;
use crate::tmux::{self, PaneRow};

/// The poll interval.
const POLL: Duration = Duration::from_secs(2);

/// Starts the registry. Call once, from within the runtime.
pub fn spawn(hub: Arc<Hub>) {
    let Some(rescans) = hub.take_rescan_requests() else {
        tracing::warn!("registry already running");
        return;
    };
    tokio::spawn(run(hub, rescans));
}

// ---------------------------------------------------------------------------
// Syncing the hub with tmux

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Mode {
    /// The safety poll: inspect only panes that changed.
    Poll,
    /// An explicit rescan: also re-resolve every agent.
    Full,
}

/// What makes a pane worth inspecting again besides its pid: the foreground
/// command, the `@agent` option (a wrapper may set it after the agent
/// started, which changes the variant) and an OpenCode terminal title.
fn fingerprint(row: &PaneRow) -> String {
    let mut print = match &row.agent_option {
        Some(option) => format!("{}\u{1f}{option}", row.command),
        None => row.command.clone(),
    };
    // OpenCode names the session it shows in the terminal title, which
    // changes when the user switches session.
    if row.pane_title.starts_with("OC | ") {
        print.push('\u{1f}');
        print.push_str(&row.pane_title);
    }
    print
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
            .is_none_or(|(pid, cmd)| *pid != row.pane_pid || *cmd != fingerprint(row));
        let again = known.is_some_and(|s| {
            mode == Mode::Full || is_fallback_id(s) || s.transcript_path.is_empty()
        });
        let session = if changed || again {
            inspect(row).map(|mut s| {
                if let Some(k) = known {
                    (s.state, s.since, s.prompt) = (k.state.clone(), k.since, k.prompt.clone());
                    s.dialog = k.dialog.clone();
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
    /// Panes whose `waiting` state comes from a dialog on the screen, not
    /// from a hook.
    from_dialog: HashSet<String>,
    /// Panes whose `working` or `idle` state comes from their transcript
    /// growing (see `fallback`), not from a hook.
    fallback: HashSet<String>,
}

impl Syncer {
    fn remember(&mut self, rows: &[PaneRow]) {
        self.seen = rows
            .iter()
            .map(|r| (r.pane_id.clone(), (r.pane_pid, fingerprint(r))))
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

    fn sync(&mut self, hub: &Hub, mode: Mode) {
        let Some(rows) = tmux::list_pane_rows(None) else {
            // No server: no sessions. The next tick asks again.
            return self.clear(hub);
        };
        let inspect = |row: &PaneRow| tmux::inspect_pane(row).map(|s| hub.overlay.apply(s));
        let fresh = build(&rows, &self.seen, &hub.sessions(), mode, inspect);
        self.remember(&rows);
        hub.replace_sessions(fresh);
        self.apply_fallback(hub);
        self.scan_dialogs(hub);
    }

    /// Gives sessions no hook reports a state from their transcript: `working`
    /// while it grows, `idle` after it was quiet for a while. A state that
    /// anything else set is left alone; hooks always win.
    fn apply_fallback(&mut self, hub: &Hub) {
        let now = std::time::SystemTime::now();
        for s in hub.sessions() {
            let state = s.state.as_deref();
            let tracked = self.fallback.contains(&s.pane_id);
            let mine = tracked && matches!(state, Some("working" | "idle"));
            if !(mine || matches!(state, None | Some("unknown"))) || s.transcript_path.is_empty() {
                self.fallback.remove(&s.pane_id);
                continue;
            }
            let Some(age) = fallback::transcript_age(&s.transcript_path, now) else {
                continue;
            };
            let was_working = mine && state == Some("working");
            let Some(next) = fallback::state_for(age, was_working) else {
                continue;
            };
            self.fallback.insert(s.pane_id.clone());
            if state != Some(next.as_str()) {
                hub.set_pane_state(
                    &s.pane_id,
                    Some(next.as_str().into()),
                    Some(unix_now()),
                    s.prompt.clone(),
                );
            }
        }
    }

    /// Looks at the screen of every session that could be waiting for an
    /// answer without a hook telling so (no state yet, or `waiting`) and
    /// records the dialog it shows. A dialog makes the state `waiting` unless
    /// a hook said so already; when it closes, a state that only the dialog
    /// caused is cleared again.
    fn scan_dialogs(&mut self, hub: &Hub) {
        let sessions = hub.sessions();
        // A hook request of a pane that is gone can never be answered
        let live = sessions.iter().map(|s| s.pane_id.clone()).collect();
        hub.permissions.cancel_missing(&live);
        for session in sessions {
            // A structured backend owns the state and the dialog.
            if hub.is_backend(&session.pane_id) {
                continue;
            }
            let state = session.state.as_deref();
            let watch = matches!(state, None | Some("unknown" | "waiting"))
                || self.fallback.contains(&session.pane_id);
            let screen = if watch {
                tmux::detect_pane_dialog(&session.pane_id)
            } else {
                None
            };
            // A request that was on the screen and is not any more was
            // answered in the TUI
            if watch {
                hub.permissions
                    .note_screen(&session.pane_id, screen.is_some());
            }
            // The hook's dialog is the structured one: it wins over the
            // screen's, and so does a backend's own (Codex app-server)
            let dialog = hub
                .permissions
                .dialog(&session.pane_id)
                .or_else(|| hub.overlay.dialog(&session.pane_id))
                .or(screen);
            let mut next = session.clone();
            if dialog.is_some() {
                if !matches!(state, Some("waiting" | "error")) {
                    next.state = Some(State::Waiting.as_str().into());
                    next.since = Some(unix_now());
                    self.from_dialog.insert(session.pane_id.clone());
                    self.fallback.remove(&session.pane_id);
                }
            } else if self.from_dialog.remove(&session.pane_id) && state == Some("waiting") {
                next.state = None;
                next.since = None;
            }
            next.dialog = dialog;
            hub.upsert_session(next);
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
        if hub.overlay.is_foreign_hook(pane_id, event) {
            return;
        }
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
        // A structured backend outranks hooks.
        if hub.is_backend(pane_id) {
            return;
        }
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
        self.from_dialog.remove(pane_id);
        self.fallback.remove(pane_id);
    }

    fn reinspect(&mut self, hub: &Hub, pane_id: &str, known: bool) {
        let Some(rows) = tmux::list_pane_rows(Some(pane_id)) else {
            return;
        };
        match rows.first() {
            Some(row) => {
                self.seen
                    .insert(row.pane_id.clone(), (row.pane_pid, row.command.clone()));
                match tmux::inspect_pane(row).map(|s| hub.overlay.apply(s)) {
                    Some(mut session) => {
                        // The registry's state outranks the options.
                        if let Some(k) = hub.find(pane_id) {
                            (session.state, session.since, session.prompt) =
                                (k.state, k.since, k.prompt);
                            session.dialog = k.dialog;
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
pub(crate) struct AgentState {
    pub(crate) state: Option<String>,
    pub(crate) since: Option<u64>,
    pub(crate) prompt: Option<String>,
}

/// What a hook event does to `cur`, with the semantics of tmux-agentbar's
/// hook: `None` when nothing changes. `looked_at` tells whether the user
/// watches the agent's window; it is asked only for `Finished`.
pub(crate) fn next_state(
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
// The loop

/// A job for a blocking thread, with the syncer locked.
type Work = Box<dyn FnOnce(&mut Syncer, &Hub) + Send>;

async fn run(hub: Arc<Hub>, mut rescans: mpsc::UnboundedReceiver<RescanRequest>) {
    let syncer = Arc::new(Mutex::new(Syncer::default()));
    // Runs `f` on a blocking thread with the syncer's state locked.
    let work = |f: Work| {
        let (syncer, hub) = (syncer.clone(), hub.clone());
        async move {
            let _ = tokio::task::spawn_blocking(move || {
                f(&mut syncer.lock().unwrap_or_else(|e| e.into_inner()), &hub)
            })
            .await;
        }
    };
    let sync = |mode: Mode| work(Box::new(move |syncer, hub| syncer.sync(hub, mode)));

    reload_config(true);
    work(Box::new(|syncer, hub| syncer.initial(hub))).await;

    let mut hook_events = hub.subscribe();
    let mut poll = tokio::time::interval(POLL);
    poll.set_missed_tick_behavior(MissedTickBehavior::Delay);
    poll.tick().await;
    let mut hangup = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::hangup()).ok();
    loop {
        tokio::select! {
            Some(ack) = rescans.recv() => {
                sync(Mode::Full).await;
                let _ = ack.send(());
            }
            event = hook_events.recv() => match event {
                Ok(HubEvent::Hook { pane_id, event }) => {
                    work(Box::new(move |syncer, hub| syncer.hook(hub, &pane_id, &event))).await;
                }
                Ok(_) => {}
                Err(broadcast::error::RecvError::Lagged(_)) => sync(Mode::Full).await,
                Err(broadcast::error::RecvError::Closed) => return,
            },
            _ = poll.tick() => sync(reload_config(false)).await,
            _ = sighup(&mut hangup) => sync(reload_config(true)).await,
        }
    }
}

/// Waits for SIGHUP; never, where the signal cannot be had.
async fn sighup(stream: &mut Option<tokio::signal::unix::Signal>) {
    match stream {
        Some(stream) => {
            stream.recv().await;
        }
        None => std::future::pending().await,
    }
}

/// Re-reads the config file when it changed (or always with `force`). The
/// panes' agents are resolved again when the agents changed, because the
/// config decides the variant, label, icon and colour of every session.
fn reload_config(force: bool) -> Mode {
    let refresh = tmux_harness_core::config::refresh(force);
    if let Some(warning) = &refresh.warning {
        tracing::warn!("config: {warning}");
    }
    if refresh.changed {
        tracing::info!("config: agents reloaded");
        Mode::Full
    } else {
        Mode::Poll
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
            agent_option: None,
            pane_title: String::new(),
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
            dialog: None,
            model: None,
            tasks: Vec::new(),
            look: Default::default(),
        }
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
            Mode::Full,
            &mut inspect,
        );
        assert_eq!(*calls.borrow(), ["%2"]);
    }

    #[test]
    fn a_new_agent_option_inspects_the_pane_again() {
        let plain = row("%2", 20, "claude");
        let sb = session(&plain, "uuid-b");
        let seen: HashMap<_, _> = [(plain.pane_id.clone(), (20, fingerprint(&plain)))].into();
        let calls = std::cell::RefCell::new(0);
        let mut inspect = |_: &PaneRow| {
            *calls.borrow_mut() += 1;
            None
        };
        build(
            std::slice::from_ref(&plain),
            &seen,
            std::slice::from_ref(&sb),
            Mode::Poll,
            &mut inspect,
        );
        assert_eq!(*calls.borrow(), 0);
        let mut tagged = plain.clone();
        tagged.agent_option = Some("claude-work".into());
        build(&[tagged], &seen, &[sb], Mode::Poll, &mut inspect);
        assert_eq!(*calls.borrow(), 1);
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
    fn fallback_follows_the_transcript_and_yields_to_hooks() {
        use std::time::{Duration, SystemTime};

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.jsonl");
        std::fs::write(&path, "x").unwrap();
        let touch = |age: u64| {
            std::fs::OpenOptions::new()
                .write(true)
                .open(&path)
                .unwrap()
                .set_modified(SystemTime::now() - Duration::from_secs(age))
                .unwrap();
        };
        let state = |hub: &Hub| hub.find("%1").unwrap().state;

        let hub = Hub::new();
        let mut s = session(&row("%1", 1, "claude"), "uuid");
        s.transcript_path = path.to_string_lossy().into_owned();
        hub.upsert_session(s);
        let mut syncer = Syncer::default();

        // Quiet and never seen working: no opinion
        touch(60);
        syncer.apply_fallback(&hub);
        assert_eq!(state(&hub), None);

        // Growing: working; a short pause stays working; long quiet: idle
        touch(0);
        syncer.apply_fallback(&hub);
        assert_eq!(state(&hub).as_deref(), Some("working"));
        touch(fallback::WORKING_WITHIN.as_secs() + 1);
        syncer.apply_fallback(&hub);
        assert_eq!(state(&hub).as_deref(), Some("working"));
        touch(60);
        syncer.apply_fallback(&hub);
        assert_eq!(state(&hub).as_deref(), Some("idle"));
        syncer.apply_fallback(&hub);
        assert_eq!(state(&hub).as_deref(), Some("idle"));
        touch(0);
        syncer.apply_fallback(&hub);
        assert_eq!(state(&hub).as_deref(), Some("working"));

        // A hook's state is never overridden, growing transcript or not
        hub.set_pane_state("%1", Some("waiting".into()), Some(1), None);
        syncer.apply_fallback(&hub);
        assert_eq!(state(&hub).as_deref(), Some("waiting"));
        assert!(!syncer.fallback.contains("%1"));
        hub.set_pane_state("%1", Some("done".into()), Some(2), None);
        syncer.apply_fallback(&hub);
        assert_eq!(state(&hub).as_deref(), Some("done"));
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
}
