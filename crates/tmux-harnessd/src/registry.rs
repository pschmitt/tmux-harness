//! The session registry: keeps [`Hub`]'s session list current, so no request
//! ever walks `/proc` or asks tmux.
//!
//! Sources:
//!
//! 1. **A poll, 2 s by default**: one `list-panes -a`. A pane's pid or current
//!    command changing (someone types `claude` in a shell), a new or a gone
//!    pane, window renames and the like all show up in it; structural changes
//!    are at most 2 s late. Only new panes, panes whose pid or command changed
//!    and panes with an unresolved session id are inspected, from their own
//!    process subtree; nothing walks all of `/proc` after the initial scan.
//!    When tmux does not answer (no server) the registry is emptied and the
//!    next tick tries again. The daemon only ever asks, so it never starts a
//!    tmux server and never keeps one alive.
//!
//!    The same listing carries each pane's [`PaneStamp`] (what changes when the
//!    screen does), which gates every screen capture: a pane whose stamp is
//!    unchanged is not captured again (a safety refresh aside), and what must
//!    be captured goes out in one `tmux` process. The listing is published for
//!    the pane pollers of the chat view. The poll slows down to 5 s when
//!    nothing happened anywhere for 30 s and nobody follows a pane; see
//!    [`poll_delay`].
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

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::Value;
use tokio::sync::{broadcast, watch};

use tmux_harness_core::canary::{HookCanary, HooksStatus, PromptWatch, trusted_hook};
use tmux_harness_core::claude_registry::{ClaudeStatus, RegistryWatch};
use tmux_harness_core::gate::{CaptureGate, PaneStamp};
use tmux_harness_core::mode::{parse_permission_mode, screen_shows_working};
use tmux_harness_core::model::AgentKind;
use tmux_harness_core::run::TmuxError;
use tmux_harness_core::state::{Action, State, action_for, summarize};

use crate::fallback;
use crate::hub::{Hub, HubEvent, RescanRequest, Source};
use crate::model::SessionInfo;
use crate::screens::Want;
use crate::tmux::{self, PaneRow};

/// After this many passes in a row that panicked the registry gives up, and
/// the daemon with it (see `supervise`).
const GIVE_UP: u32 = 5;
/// The poll interval.
const POLL: Duration = Duration::from_secs(2);
/// Full rescans requested by user actions may run sooner than background scans.
const INTERACTIVE_RESCAN_GAP: Duration = Duration::from_millis(500);
/// The poll interval after [`QUIET_AFTER`] without any change in any pane.
const POLL_QUIET: Duration = Duration::from_secs(5);
const QUIET_AFTER: Duration = Duration::from_secs(30);
/// A pane is captured again after this long even if its stamp says nothing
/// changed.
pub(crate) const SAFETY_REFRESH: Duration = Duration::from_secs(60);
/// The registry captures no pane more often than this, however fast the poll.
const CAPTURE_GAP: Duration = Duration::from_millis(1900);

/// How long to wait before the next poll: slow when everything has been quiet
/// for a while and nobody follows a pane (a follower wants to see the first
/// output of an idle pane soon), the normal interval otherwise.
pub(crate) fn poll_delay(any_followed: bool, quiet_for: Duration) -> Duration {
    if !any_followed && quiet_for >= QUIET_AFTER {
        POLL_QUIET
    } else {
        POLL
    }
}

/// Starts the registry. Call once, from within the runtime.
pub fn spawn(hub: Arc<Hub>) -> tokio::task::JoinHandle<()> {
    let rescans = hub
        .take_rescan_requests()
        .expect("registry already running");
    tokio::spawn(run(hub, rescans))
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

/// Whether the session could show a question that no hook told of. agy says
/// that it is idle, or done when it resumes a finished conversation, before it
/// asks whether to trust the folder.
fn may_ask(s: &SessionInfo) -> bool {
    let state = s.state.as_deref();
    matches!(state, None | Some("unknown" | "waiting"))
        || (s.agent == AgentKind::Agy && matches!(state, Some("idle" | "done")))
}

/// Whether the dialog is an agent's question if it may work in this folder. It comes before
/// everything else, so no hook or server of the agent tells of it.
pub(crate) fn asks_for_folder(dialog: Option<&tmux_harness_core::model::Dialog>) -> bool {
    dialog.and_then(|d| d.kind.as_deref()) == Some("trust-folder")
}

/// Whether agy's server, which tells the rest, could miss a question for the folder.
fn may_ask_for_folder(s: &SessionInfo) -> bool {
    s.agent == AgentKind::Agy && s.state.as_deref() != Some("working")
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
        tmux_session_name: row.tmux_session_name.clone(),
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
        // A panel is never a conversation, whatever runs in it
        if row.follow_owner.is_some() {
            continue;
        }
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
                    carry_over(k, &mut s, tmux::still_runs);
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

/// What is known about the session `known` holds for `fresh`, a new look at the same pane,
/// unless another agent runs there now: then what the first one did is over.
fn carry_over(
    known: &SessionInfo,
    fresh: &mut SessionInfo,
    runs: impl Fn(&tmux_harness_core::model::Process) -> bool,
) {
    let replaced = match (&known.process, &fresh.process) {
        (Some(old), Some(new)) => old != new && !runs(old),
        _ => false,
    };
    if replaced || known.agent != fresh.agent {
        return;
    }
    fresh.state = known.state.clone();
    fresh.since = known.since;
    fresh.prompt = known.prompt.clone();
    fresh.dialog = known.dialog.clone();
    fresh.live = known.live.clone();
}

/// How often a pane without an agent is inspected before it counts as seen.
const TRIES: u8 = 4;

/// Notes the panes of a pass as seen, so that [`build`] inspects them again
/// only when they change. A pane that just changed and shows no agent is not
/// settled before a few passes: tmux names the command of a starting agent
/// before its process can be recognised, and it would never be looked at again.
fn settle(
    seen: &mut HashMap<String, (u32, String)>,
    misses: &mut HashMap<String, u8>,
    rows: &[PaneRow],
    sessions: &[SessionInfo],
) {
    let old = std::mem::take(seen);
    let mut counts = HashMap::new();
    for row in rows {
        let now = (row.pane_pid, fingerprint(row));
        let found = row.follow_owner.is_some() || sessions.iter().any(|s| s.pane_id == row.pane_id);
        if !found && old.get(&row.pane_id) != Some(&now) {
            let tries = misses.get(&row.pane_id).map_or(1, |n| n + 1);
            if tries < TRIES {
                counts.insert(row.pane_id.clone(), tries);
                continue;
            }
        }
        seen.insert(row.pane_id.clone(), now);
    }
    *misses = counts;
}

/// The panels of the sessions in `sessions`, by the pane of their agent: the
/// panes of `rows` tagged with one of those panes (a tag naming an unknown
/// pane makes no panel).
pub(crate) fn session_panels(
    rows: &[PaneRow],
    sessions: &[SessionInfo],
) -> HashMap<String, Vec<tmux_harness_core::model::Panel>> {
    let mut panels = tmux::panels_by_owner(rows);
    panels.retain(|owner, _| sessions.iter().any(|s| &s.pane_id == owner));
    panels
}

/// What the registry remembers between syncs. Lives behind a mutex because
/// the work runs on blocking threads.
#[derive(Default)]
struct Syncer {
    /// Pane id to (pid, current command) as of the last pass.
    seen: HashMap<String, (u32, String)>,
    /// Panes in which no agent was found, and how often in a row they were
    /// inspected for that (see [`settle`]).
    misses: HashMap<String, u8>,
    /// Panes whose `waiting` state comes from a dialog on the screen, not
    /// from a hook.
    from_dialog: HashSet<String>,
    /// Panes whose `working` or `idle` state comes from their transcript
    /// growing (see `fallback`), not from a hook.
    fallback: HashSet<String>,
    /// The hook canary of each Claude pane (see `docs/design.md`, "Hook
    /// activation").
    canaries: HashMap<String, PaneCanary>,
    /// What the last captures saw on the screens of the panes whose screen a
    /// rule reads (Claude panes, panes that may wait for an answer). A pane
    /// that was not captured again keeps its entry.
    screens: HashMap<String, Screen>,
    /// Which panes need a capture (see `tmux_harness_core::gate`).
    gate: ScreenGate,
    /// The session whose hooks were seen in each pane, as `@harness_hooks_seen` says.
    hooks_seen: HashMap<String, String>,
    /// agy panes whose output is tapped for OSC 7501 (see `tap_osc`).
    tapped: HashSet<String>,
    /// When the capture of each pane in `screens` was taken.
    consumed: HashMap<String, Instant>,
    /// The stamps of the last pass, to see whether anything changed.
    stamps: HashMap<String, PaneStamp>,
    /// When a stamp or the set of panes last changed.
    last_change: Option<Instant>,
    /// When each pane last showed a sign of life: output, or a hook.
    alive: HashMap<String, Instant>,
    /// The tmux windows of the last pass, once there was one.
    windows: Option<Windows>,
    /// Closes the panels nobody needs any more.
    reaper: crate::reaper::Reaper,
}

/// The registry's capture gate: at most one capture of a pane per
/// [`CAPTURE_GAP`], and the safety refresh.
struct ScreenGate(CaptureGate);

impl Default for ScreenGate {
    fn default() -> Self {
        Self(CaptureGate::new(SAFETY_REFRESH).with_min_gap(CAPTURE_GAP))
    }
}

/// How many lines of a pane the rules read (what the screen cache keeps).
const SCREEN_LINES: u32 = crate::screens::CACHE_ROWS;

/// A pane's canary and the transcript it counts prompts in.
#[derive(Default)]
struct PaneCanary {
    canary: HookCanary,
    prompts: PromptWatch,
    /// What Claude itself says it does.
    registry: RegistryWatch,
    status: Option<ClaudeStatus>,
    /// Claude said it waits, during the current `waiting` state.
    waited: bool,
}

/// One capture of a Claude pane, read once per pass for every rule.
struct Screen {
    text: String,
    mode: Option<tmux_harness_core::mode::PermissionMode>,
    working: bool,
}

impl Screen {
    fn of(text: String) -> Self {
        Self {
            mode: parse_permission_mode(&text),
            working: screen_shows_working(&text),
            text,
        }
    }
}

/// What a list of tmux windows shows, by window id: the place, and for one
/// without an agent the name and what runs where. An agent's title changes all
/// the time, and its session tells.
type Windows = BTreeMap<String, (String, u32, String, Vec<(String, String)>)>;

fn windows_of(rows: &[PaneRow], sessions: &[SessionInfo]) -> Windows {
    let agents: HashSet<&str> = sessions.iter().map(|s| s.window_id.as_str()).collect();
    let mut windows = Windows::new();
    let mut panes = HashSet::new();
    for row in rows {
        let window = windows.entry(row.window_id.clone()).or_insert_with(|| {
            let place = (row.tmux_session_name.clone(), row.window_index);
            (place.0, place.1, String::new(), Vec::new())
        });
        // A window linked into several sessions is listed in each
        if !agents.contains(row.window_id.as_str()) && panes.insert(&row.pane_id) {
            window.2.clone_from(&row.window_name);
            window.3.push((row.command.clone(), row.cwd.clone()));
        }
    }
    windows
}

impl Syncer {
    /// Tells when the list of tmux windows is another one. It costs no query:
    /// every pass has read them all.
    fn note_windows(&mut self, hub: &Hub, windows: Windows) {
        if self.windows.as_ref() == Some(&windows) {
            return;
        }
        if self.windows.replace(windows).is_some() {
            hub.publish(HubEvent::WindowsChanged {});
        }
    }

    fn remember(&mut self, rows: &[PaneRow], sessions: &[SessionInfo]) {
        settle(&mut self.seen, &mut self.misses, rows, sessions);
    }

    /// All panes. `None` when tmux did not say: then nothing may change.
    fn list(hub: &Hub) -> Option<Vec<PaneRow>> {
        let listed = tmux::list_pane_rows(None);
        hub.tmux_answer.note(listed.as_ref().err());
        match listed {
            // No server: no panes. The next tick asks again.
            Err(TmuxError::NoServer) => Some(Vec::new()),
            listed => listed.ok(),
        }
    }

    /// The initial scan: the full `/proc` walk, once.
    fn initial(&mut self, hub: &Hub) -> bool {
        let Some(rows) = Self::list(hub) else {
            return false;
        };
        let sessions = tmux::discover_sessions(&rows);
        hub.set_panels(session_panels(&rows, &sessions));
        self.remember(&rows, &sessions);
        hub.replace_sessions(sessions);
        true
    }

    /// One pass; `false` when tmux could not be asked. Everything then stays
    /// as it was last known.
    fn sync(&mut self, hub: &Hub, mode: Mode) -> bool {
        let Some(rows) = Self::list(hub) else {
            return false;
        };
        if hub.tmux_answer.state() == Some("none") {
            self.clear(hub);
            self.note_windows(hub, Windows::new());
            return true;
        }
        let inspect = |row: &PaneRow| tmux::inspect_pane(row).map(|s| hub.overlay.apply(s));
        let fresh = build(&rows, &self.seen, &hub.sessions(), mode, inspect);
        self.remember(&rows, &fresh);
        let windows = windows_of(&rows, &fresh);
        // The panels first: the sessions are decorated with them
        hub.set_panels(session_panels(&rows, &fresh));
        let owners = fresh.iter().map(|s| s.pane_id.clone()).collect();
        hub.replace_sessions(fresh);
        if !cfg!(test) {
            self.reaper
                .run(&rows, &owners, hub.panel_streams_open(), unix_now());
        }
        // The sessions first: a window with a new agent is no plain one any more
        self.note_windows(hub, windows);
        self.note_stamps(hub, &rows);
        self.observe_screens(hub);
        self.apply_canary(hub);
        self.apply_fallback(hub);
        self.end_silent_turns(hub);
        self.scan_dialogs(hub);
        self.tap_osc(hub);
        true
    }

    /// `[osc] tap` (default on): one `pipe-pane -O` per agy pane, read by
    /// `tmux-harness osc-tap`, which reports agy's OSC 7501 status. `-o` leaves a pipe the user
    /// opened alone. The tap costs a blocked process per pane and nothing while the pane is quiet.
    fn tap_osc(&mut self, hub: &Hub) {
        let enabled = tmux_harness_core::config::current().osc().tap;
        let panes: HashSet<String> = hub
            .sessions()
            .into_iter()
            .filter(|s| s.agent == AgentKind::Agy && !hub.is_backend(&s.pane_id))
            .map(|s| s.pane_id)
            .collect();
        self.tapped.retain(|p| enabled && panes.contains(p));
        if !enabled || cfg!(test) {
            return;
        }
        let Some(socket) = hub.socket.get() else {
            return;
        };
        for pane in panes {
            if self.tapped.insert(pane.clone()) {
                tmux::tap_pane_output(&pane, &osc_tap_command(&pane, socket));
            }
        }
    }

    /// Publishes the panes' stamps and notes whether anything changed since
    /// the last pass (the poll slows down when nothing does).
    fn note_stamps(&mut self, hub: &Hub, rows: &[PaneRow]) {
        let stamps: HashMap<String, PaneStamp> =
            rows.iter().map(|r| (r.pane_id.clone(), r.stamp)).collect();
        if stamps != self.stamps || self.last_change.is_none() {
            self.last_change = Some(Instant::now());
        }
        let now = Instant::now();
        self.alive.retain(|pane, _| stamps.contains_key(pane));
        for (pane, stamp) in &stamps {
            if self.stamps.get(pane) != Some(stamp) {
                self.alive.insert(pane.clone(), now);
            }
        }
        hub.publish_stamps(stamps.clone());
        // What an earlier daemon learned about the hooks
        for row in rows {
            if let Some(sid) = &row.hooks_seen {
                let pane = self.canaries.entry(row.pane_id.clone()).or_default();
                pane.canary.restore(sid);
                self.hooks_seen.insert(row.pane_id.clone(), sid.clone());
            }
        }
        self.hooks_seen.retain(|pane, _| stamps.contains_key(pane));
        self.stamps = stamps;
    }

    /// How long to wait before the next poll.
    fn next_delay(&self, hub: &Hub) -> Duration {
        if let Some(delay) = hub.tmux_answer.retry_delay() {
            return delay;
        }
        let quiet = self.last_change.map_or(Duration::ZERO, |t| t.elapsed());
        poll_delay(
            !hub.followed_panes().is_empty() || hub.panel_streams_open(),
            quiet,
        )
    }

    /// Whether a rule reads the screen of this session: the Claude panes
    /// (permission mode, working spinner, canary) and every pane that may
    /// wait for an answer without a hook telling so (see `scan_dialogs`).
    fn wants_screen(&self, hub: &Hub, s: &SessionInfo) -> bool {
        if hub.is_backend(&s.pane_id) {
            return may_ask_for_folder(s);
        }
        s.agent == AgentKind::Claude || may_ask(s) || self.fallback.contains(&s.pane_id)
    }

    /// Reads the screens that need it: the permission mode, the working
    /// spinner and the dialog rules read the same text. Only panes whose
    /// stamp changed are due (idle panes cost nothing, see [`CaptureGate`]);
    /// the others keep their last screen. What is due is asked of the hub's
    /// screen cache, which captures it in one `tmux` process together with
    /// whatever the chat views' pollers need, or serves a capture they took
    /// a moment ago.
    fn observe_screens(&mut self, hub: &Hub) {
        self.observe_screens_with(hub, |wants| {
            hub.screens.ensure(wants, |pane| hub.stamp(pane))
        });
    }

    fn observe_screens_with(&mut self, hub: &Hub, ensure: impl FnOnce(&[Want])) {
        let sessions: Vec<SessionInfo> = hub
            .sessions()
            .into_iter()
            .filter(|s| self.wants_screen(hub, s))
            .collect();
        let live = |pane: &str| sessions.iter().any(|s| s.pane_id == pane);
        self.screens.retain(|pane, _| live(pane));
        self.gate.0.retain(live);
        self.consumed.retain(|pane, _| live(pane));
        // Nobody reads the screen of a pane that is gone
        if !self.stamps.is_empty() {
            hub.screens.retain(|pane| self.stamps.contains_key(pane));
        }
        // Whatever somebody captured since the last look: the chat views'
        // ticker takes the screens of the followed panes, and ours
        for s in &sessions {
            self.take_capture(hub, &s.pane_id);
        }
        let now = Instant::now();
        let due: Vec<String> = sessions
            .iter()
            .filter(|s| {
                !self.screens.contains_key(&s.pane_id)
                    || self
                        .gate
                        .0
                        .due(&s.pane_id, self.stamps.get(&s.pane_id), now)
            })
            .map(|s| s.pane_id.clone())
            .collect();
        if due.is_empty() {
            return;
        }
        // The chat views' ticker runs every 750 ms anyway: it takes these
        // along in its next process and wakes us (`react`) when done. Else
        // they are captured now, in one process.
        if hub.screens.driven() {
            hub.screens.defer(&due);
            return;
        }
        let wants: Vec<Want> = due
            .iter()
            .map(|pane| Want::new(pane.clone(), CAPTURE_GAP))
            .collect();
        ensure(&wants);
        for pane in due {
            // (A capture that is not newer than the one read leaves the pane
            // due: the gap has not passed yet.)
            if !self.take_capture(hub, &pane) && hub.screens.get(&pane).is_none() {
                // Not capturable: no screen, and no new try before the gap
                self.gate.0.captured(&pane, None, unix_now(), now);
                self.screens.remove(&pane);
            }
        }
    }

    /// Reads the cache's capture of `pane` into the screen the rules read, if
    /// it is newer than the one read last. A capture is noted in the gate as
    /// of its own time and stamp: a change since then makes the pane due again.
    fn take_capture(&mut self, hub: &Hub, pane: &str) -> bool {
        let Some(capture) = hub.screens.get(pane) else {
            return false;
        };
        if self.consumed.get(pane) == Some(&capture.at) {
            return false;
        }
        self.consumed.insert(pane.to_string(), capture.at);
        self.gate
            .0
            .captured(pane, capture.stamp.as_ref(), capture.unix, capture.at);
        self.screens.insert(
            pane.to_string(),
            Screen::of(capture.plain_rows(SCREEN_LINES).to_string()),
        );
        true
    }

    /// The panes this registry deferred to the chat views' ticker were
    /// captured: apply the rules to the new screens, without a listing.
    fn react(&mut self, hub: &Hub) {
        self.observe_screens(hub);
        self.apply_canary(hub);
        self.apply_fallback(hub);
        self.scan_dialogs(hub);
    }

    /// Judges whether each Claude session's hooks reach the daemon and
    /// publishes it, with the permission mode, in the session. A session
    /// found to run without hooks loses the state some earlier hook left
    /// behind (a stale `idle`, say): `apply_fallback` takes over from the
    /// screen and the transcript.
    fn apply_canary(&mut self, hub: &Hub) {
        self.apply_canary_at(hub, unix_now());
    }

    fn apply_canary_at(&mut self, hub: &Hub, now: u64) {
        let sessions = hub.sessions();
        self.canaries
            .retain(|pane, _| sessions.iter().any(|s| s.pane_id == *pane));
        for s in sessions.into_iter().filter(|s| watches_hooks(hub, s)) {
            let screen = self.screens.get(&s.pane_id);
            let pane = self.canaries.entry(s.pane_id.clone()).or_default();
            let (sid, placeholder) = session_key(&s);
            pane.canary.watch(&sid, placeholder);
            if !s.transcript_path.is_empty() && pane.prompts.poll(&s.transcript_path) > 0 {
                pane.canary.prompt_accepted(now);
            }
            pane.canary
                .screen_working(screen.is_some_and(|x| x.working), now);
            let newly_missing = pane.canary.tick(now);
            pane.status = pane.registry.poll(&s.transcript_path, &sid).cloned();
            let at_rest = pane
                .status
                .as_ref()
                .is_some_and(|x| ended_unnoticed(&s, x, now));
            // Answered in the terminal: the next hook comes when the tool ends
            let claude = pane.status.as_ref().map(|x| x.state);
            let waiting = s.state.as_deref() == Some("waiting");
            pane.waited = waiting && (pane.waited || claude == Some(State::Waiting));
            let answered = waiting
                && claude == Some(State::Working)
                && if pane.waited {
                    // ... and the hook that holds the request does not learn it either
                    crate::permissions::withdraw(hub, &s.pane_id);
                    true
                } else {
                    let status = pane.status.as_ref().map(|x| x.since);
                    status > s.since && !hub.permissions.pending(&s.pane_id)
                };
            // The transcript's `permission-mode` records (a stat when nothing was appended)
            if !s.transcript_path.is_empty() {
                hub.claude.poll_transcript(&s.pane_id, &s.transcript_path);
            }
            let mut live = tmux_harness_core::model::Live {
                hooks: Some(pane.canary.status()),
                // Screen fallback: the footer says the mode only while no hook payload or
                // transcript record has (an agent started without hooks); a footer that is
                // hidden for a moment keeps the last mode
                permission_mode: screen.and_then(|x| x.mode).or(s.live.permission_mode),
                ..s.live.clone()
            };
            // The structured sources win: the mode, the limit, the status line's numbers
            hub.claude.fill_live(&s.pane_id, &mut live);
            // The transcript's queue-operation records (the state frame's `queueSize` too)
            if let Some(prompts) = hub.claude.queued(&s.pane_id, &s.transcript_path) {
                let n = prompts.len() as u32;
                live.queue_size = (n > 0).then_some(n);
            }
            hub.set_pane_live(&s.pane_id, live);
            hub.refresh_claude(&s.pane_id);
            if newly_missing {
                tracing::warn!(
                    pane = %s.pane_id,
                    "hooks missing: the session runs turns and no hook reached the daemon"
                );
                self.distrust_hooks(hub, &s);
            } else if at_rest {
                self.follow(hub, &s, &Action::Settle, Source::Registry, now);
            } else if answered {
                self.follow(hub, &s, &Action::Resume, Source::Registry, now);
            }
        }
    }

    /// Ends the `working` of a turn whose end nobody told (a lost hook, a server that went
    /// away): an agent at work keeps its screen moving. Only when neither the pane nor the
    /// transcript changed for [`SILENCE`], and then one capture has the last word.
    fn end_silent_turns(&mut self, hub: &Hub) {
        self.end_silent_turns_with(hub, |pane| {
            let want = Want::new(pane.to_string(), CAPTURE_GAP);
            hub.screens.ensure(&[want], |pane| hub.stamp(pane));
            let capture = hub.screens.get(pane)?;
            Some(capture.plain_rows(SCREEN_LINES).to_string())
        });
    }

    fn end_silent_turns_with(&mut self, hub: &Hub, screen: impl Fn(&str) -> Option<String>) {
        let now = std::time::SystemTime::now();
        for s in hub.sessions() {
            let pane = s.pane_id.as_str();
            let claude_works = self
                .canaries
                .get(pane)
                .and_then(|p| p.status.as_ref())
                .is_some_and(|c| c.state == State::Working);
            if s.state.as_deref() != Some("working")
                || hub.is_backend(pane)
                || self.fallback.contains(pane)
                || claude_works
                || self.alive.get(pane).is_none_or(|t| t.elapsed() < SILENCE)
                || fallback::transcript_age(&s.transcript_path, now).is_some_and(|a| a < SILENCE)
            {
                continue;
            }
            // Not capturable: no answer is no end. Ask again after another silence
            if screen(pane).is_none_or(|text| {
                screen_shows_working(&text) || text.to_lowercase().contains("esc to cancel")
            }) {
                self.alive.insert(pane.to_string(), Instant::now());
                continue;
            }
            tracing::info!(pane, "a silent turn is over: its end was not told");
            self.follow(hub, &s, &Action::Settle, Source::Silence, unix_now());
        }
    }

    /// The state moved on and no hook told: `source` did.
    fn follow(&mut self, hub: &Hub, s: &SessionInfo, action: &Action, source: Source, now: u64) {
        let current = AgentState {
            state: s.state.clone(),
            since: s.since,
            prompt: s.prompt.clone(),
        };
        let looked_at = || !cfg!(test) && tmux::pane_looked_at(&s.pane_id);
        let Some(next) = next_state(action, &current, now, looked_at) else {
            return;
        };
        if !cfg!(test) {
            tmux::write_pane_state(
                &s.pane_id,
                next.state.as_deref(),
                next.since,
                next.prompt.as_deref(),
                true,
            );
        }
        hub.set_pane_state(&s.pane_id, next.state, next.since, next.prompt);
        hub.note_source(&s.pane_id, source);
    }

    /// Forgets the state a hook set earlier for a session that turned out to
    /// run without hooks, and the copy in the pane options.
    fn distrust_hooks(&mut self, hub: &Hub, s: &SessionInfo) {
        if s.state.is_some() && !self.fallback.contains(&s.pane_id) {
            // The unit tests have no tmux server of their own; never touch
            // the default one
            if !cfg!(test) {
                tmux::write_pane_state(&s.pane_id, None, None, None, false);
            }
            hub.set_pane_state(&s.pane_id, None, None, s.prompt.clone());
        }
        self.from_dialog.remove(&s.pane_id);
    }

    fn hooks_missing(&self, pane_id: &str) -> bool {
        self.canaries
            .get(pane_id)
            .is_some_and(|p| p.canary.status() == HooksStatus::Missing)
    }

    /// Gives sessions no hook reports a state from their transcript: `working`
    /// while it grows, `idle` after it was quiet for a while. A state that
    /// anything else set is left alone; hooks always win.
    fn apply_fallback(&mut self, hub: &Hub) {
        let now = std::time::SystemTime::now();
        for s in hub.sessions() {
            let state = s.state.as_deref();
            let tracked = self.fallback.contains(&s.pane_id);
            // Claude's own word, where it gives one
            let said = self
                .canaries
                .get(&s.pane_id)
                .and_then(|p| p.status.as_ref())
                .map(|x| x.state);
            let mine = tracked
                && (matches!(state, Some("working" | "idle"))
                    || (said.is_some() && state == Some("waiting")));
            // Without hooks the spinner on the screen is as good as a
            // transcript that grows.
            let screen_working = self.hooks_missing(&s.pane_id)
                && self.screens.get(&s.pane_id).is_some_and(|x| x.working);
            if !(mine || matches!(state, None | Some("unknown")))
                || (s.transcript_path.is_empty() && !screen_working)
            {
                self.fallback.remove(&s.pane_id);
                continue;
            }
            if let Some(next) = said {
                self.fallback.insert(s.pane_id.clone());
                if state != Some(next.as_str()) {
                    hub.set_pane_state(
                        &s.pane_id,
                        Some(next.as_str().into()),
                        Some(unix_now()),
                        s.prompt.clone(),
                    );
                }
                hub.note_source(&s.pane_id, Source::Registry);
                continue;
            }
            let age = if screen_working {
                Some(std::time::Duration::ZERO)
            } else {
                fallback::transcript_age(&s.transcript_path, now)
            };
            let Some(age) = age else {
                continue;
            };
            let was_working = mine && state == Some("working");
            // A mode switch leaves a record too
            if !screen_working
                && !was_working
                && fallback::modified(&s.transcript_path)
                    .is_some_and(|at| hub.own_write(&s.pane_id, at))
            {
                continue;
            }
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
            let source = if screen_working {
                Source::Screen
            } else {
                Source::Transcript
            };
            hub.note_source(&s.pane_id, source);
        }
    }

    /// Looks at the screen of every session that could be waiting for an
    /// answer without a hook telling so (no state yet, or `waiting`) and
    /// records the dialog it shows. A dialog makes the state `waiting` unless
    /// a hook said so already; when it closes, a state that only the dialog
    /// caused is cleared again.
    fn scan_dialogs(&mut self, hub: &Hub) {
        let sessions = hub.sessions();
        self.scan_agy_quota(hub, &sessions);
        self.scan_codex_quota(hub, &sessions);
        // A hook request of a pane that is gone can never be answered
        let live = sessions.iter().map(|s| s.pane_id.clone()).collect();
        hub.permissions.cancel_missing(&live);
        hub.agy.retain(&live);
        for session in sessions {
            // A structured backend owns the state and the dialog, except for the question
            // before it all
            if hub.is_backend(&session.pane_id) {
                let asks = may_ask_for_folder(&session)
                    && self.screens.get(&session.pane_id).is_some_and(|seen| {
                        asks_for_folder(
                            tmux_harness_core::dialog::detect_dialog(&seen.text).as_ref(),
                        )
                    });
                if !asks {
                    continue;
                }
                hub.set_backend(&session.pane_id, false);
            }
            let state = session.state.as_deref();
            let watch = may_ask(&session) || self.fallback.contains(&session.pane_id);
            let screen = if watch {
                // (A pane that could not be captured shows no dialog.)
                self.screens
                    .get(&session.pane_id)
                    .and_then(|seen| tmux_harness_core::dialog::detect_dialog(&seen.text))
                    .map(|d| {
                        let mut d = d.with_content_id();
                        // agy's own permission prompt has no structured channel: its
                        // screen dialog is offered as one question, answered with its keys
                        if session.agent == AgentKind::Agy {
                            tmux_harness_core::questions::add_screen_question(&mut d);
                        }
                        d
                    })
            } else {
                None
            };
            // A request that was on the screen and is not any more was
            // answered in the TUI
            if watch {
                hub.permissions
                    .note_screen(&session.pane_id, screen.as_ref());
            }
            // The hook's dialog is the structured one: it wins over the
            // screen's, and so does a backend's own (Codex app-server)
            let dialog = hub
                .permissions
                .dialog(&session.pane_id)
                .or_else(|| hub.agy.question(&session.pane_id))
                .or_else(|| hub.overlay.dialog(&session.pane_id))
                .or(screen.map(|d| hub.permissions.complete(&session.pane_id, d)))
                .or_else(|| hub.agy.block(&session.pane_id));
            // Codex has no hook for the answer to its request: the dialog that was on the
            // screen is gone, and the tool runs (or the turn ends, which has a hook)
            if session.agent == AgentKind::Codex
                && state == Some("waiting")
                && session.dialog.is_some()
                && dialog.is_none()
                && self.screens.contains_key(&session.pane_id)
                && !self.from_dialog.contains(&session.pane_id)
            {
                hub.set_pane_dialog(&session.pane_id, None);
                self.follow(hub, &session, &Action::Resume, Source::Screen, unix_now());
                continue;
            }
            let mut next = session.clone();
            if dialog.is_some() {
                if !matches!(state, Some("waiting" | "error")) {
                    next.state = Some(State::Waiting.as_str().into());
                    next.since = Some(unix_now());
                    self.from_dialog.insert(session.pane_id.clone());
                    self.fallback.remove(&session.pane_id);
                }
            } else if self.from_dialog.remove(&session.pane_id) && state == Some("waiting") {
                // Behind the question for the folder is an empty prompt
                let idle = asks_for_folder(session.dialog.as_ref());
                next.state = idle.then(|| State::Idle.as_str().into());
                next.since = idle.then(unix_now);
            }
            next.dialog = dialog;
            let from_dialog = self.from_dialog.contains(&next.pane_id);
            let pane = next.pane_id.clone();
            hub.upsert_session(next);
            if from_dialog {
                hub.note_source(&pane, Source::Screen);
            }
        }
    }

    /// Ends agy's usage limit (set from agy's log, see `agy_log`) once agy works again or
    /// the reset time has passed.
    fn scan_agy_quota(&self, hub: &Hub, sessions: &[SessionInfo]) {
        let Some(held) = hub.agent_limit(AgentKind::Agy) else {
            return;
        };
        let working = sessions
            .iter()
            .any(|s| s.agent == AgentKind::Agy && s.state.as_deref() == Some("working"));
        if working || held.resets_at.is_some_and(|at| at <= unix_now()) {
            hub.set_agent_limit(AgentKind::Agy, None);
        }
    }

    /// Ends the usage limit a failed Codex turn told (it has Codex's words; one from the
    /// app-server ends with its next snapshot): a turn began since, or the reset has passed.
    fn scan_codex_quota(&self, hub: &Hub, sessions: &[SessionInfo]) {
        let Some(held) = hub
            .agent_limit(AgentKind::Codex)
            .filter(|l| l.detail.is_some())
        else {
            return;
        };
        let working = sessions.iter().any(|s| {
            s.agent == AgentKind::Codex
                && s.state.as_deref() == Some("working")
                && s.since.is_some_and(|since| since > held.since)
        });
        let end = held.resets_at.unwrap_or(held.since + 5 * 3600);
        if working || end <= unix_now() {
            hub.set_agent_limit(AgentKind::Codex, None);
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
        hub.compaction.on_hook(pane_id, event);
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
        // A structured backend outranks hooks. (agy's server does not tell the prompt.)
        if hub.is_backend(pane_id) {
            if session.agent == AgentKind::Agy
                && let Action::Begin(prompt) = agy_action(&session, event)
                && !prompt.is_empty()
                && session.prompt.as_ref() != Some(&prompt)
            {
                hub.upsert_session(tmux_harness_core::model::SessionInfo {
                    prompt: Some(prompt),
                    ..session
                });
            }
            return;
        }
        if watches_hooks(hub, &session) {
            let pane = self.canaries.entry(pane_id.to_string()).or_default();
            let (sid, placeholder) = session_key(&session);
            pane.canary.watch(&sid, placeholder);
            let ours = pane.canary.on_hook(event);
            if ours
                && let Some(seen) = trusted_hook(event)
                && self.hooks_seen.get(pane_id) != Some(&seen)
            {
                if !cfg!(test) {
                    tmux::write_hooks_seen(pane_id, &seen);
                }
                self.hooks_seen.insert(pane_id.to_string(), seen);
            }
            let live = tmux_harness_core::model::Live {
                hooks: Some(pane.canary.status()),
                ..session.live.clone()
            };
            hub.set_pane_live(pane_id, live);
            // A session found to run without hooks takes no state from the
            // events of another one (an agent run from its shell)
            if !ours && trusted_hook(event).is_some() && self.hooks_missing(pane_id) {
                return;
            }
        }
        let Some(session) = hub.find(pane_id) else {
            return;
        };
        let current = AgentState {
            state: session.state.clone(),
            since: session.since,
            prompt: session.prompt.clone(),
        };
        if session.agent == AgentKind::Agy {
            let before = hub.agy.question(pane_id);
            let moves = hub.agy.on_event(pane_id, event, session.state.as_deref());
            let after = hub.agy.question(pane_id);
            if before != after {
                hub.set_pane_dialog(pane_id, after);
            }
            if !moves {
                return;
            }
        }
        let action = if session.agent == AgentKind::Agy {
            agy_action(&session, event)
        } else {
            action_for(event)
        };
        // Another call of the same turn, or a subagent's: the open request still waits
        if matches!(action, Action::Resume | Action::Begin(_)) && hub.permissions.asks(pane_id) {
            return;
        }
        let source = match event.get("origin").and_then(Value::as_str) {
            Some("codex-app-server") => Source::Server,
            _ => Source::Hook,
        };
        self.alive.insert(pane_id.to_string(), Instant::now());
        let Some(next) = next_state(&action, &current, unix_now(), || {
            tmux::pane_looked_at(pane_id)
        }) else {
            // An event that says nothing about the state confirms nothing
            if !matches!(action, Action::Ignore) {
                hub.note_source(pane_id, source);
            }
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
        hub.note_source(pane_id, source);
        self.from_dialog.remove(pane_id);
        self.fallback.remove(pane_id);
    }

    fn reinspect(&mut self, hub: &Hub, pane_id: &str, known: bool) {
        let Ok(rows) = tmux::list_pane_rows(Some(pane_id)) else {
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
                            carry_over(&k, &mut session, tmux::still_runs);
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

/// What a hook event of agy does. The prompt of a model call is the user's last one, not one that
/// another hook injected.
fn agy_action(session: &SessionInfo, event: &Value) -> Action {
    match action_for(event) {
        Action::Begin(last) => {
            let path = event
                .get("transcriptPath")
                .and_then(Value::as_str)
                .unwrap_or(&session.transcript_path);
            let prompt = tmux_harness_core::transcript::last_agy_prompt(std::path::Path::new(path));
            Action::Begin(prompt.map_or(last, |p| summarize(&p, 160)))
        }
        other => other,
    }
}

/// Whether the canary watches the hooks of this session: Claude Code without
/// a structured backend (the only agent whose transcript the canary reads).
fn watches_hooks(hub: &Hub, s: &SessionInfo) -> bool {
    s.agent == AgentKind::Claude && !hub.is_backend(&s.pane_id)
}

/// How long a pane at work may show no sign of life before its screen is asked.
const SILENCE: Duration = Duration::from_secs(120);

/// How long Claude's hooks may lag behind its registry file.
const HOOK_LAG_SECS: u64 = 3;

/// Whether Claude went to rest after the `working` state of `s` began, long enough ago for the
/// `Stop` hook to have arrived.
fn ended_unnoticed(s: &SessionInfo, claude: &ClaudeStatus, now: u64) -> bool {
    s.state.as_deref() == Some("working")
        && claude.state == State::Idle
        && s.since.is_some_and(|since| claude.since > since)
        && now >= claude.since + HOOK_LAG_SECS
}

/// The agent's own session id (what follows `claude:`) and whether it is
/// only a placeholder (`pane-3`).
fn session_key(s: &SessionInfo) -> (String, bool) {
    let sid = s.id.split_once(':').map_or(s.id.as_str(), |(_, sid)| sid);
    (sid.to_string(), sid.starts_with("pane-"))
}

/// The command `pipe-pane` runs for a tap (run by `sh`, so everything is quoted).
fn osc_tap_command(pane: &str, socket: &std::path::Path) -> String {
    let quote = |s: &str| format!("'{}'", s.replace('\'', "'\\''"));
    format!(
        "exec tmux-harness osc-tap --pane {} --socket {}",
        quote(pane),
        quote(&socket.to_string_lossy())
    )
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
        Action::Settle => match cur.state.as_deref() {
            Some("idle" | "done") => return None,
            Some("working") if !looked_at() => with(State::Done, cur.prompt.clone()),
            _ => with(State::Idle, cur.prompt.clone()),
        },
        Action::Clear => AgentState {
            state: None,
            since: None,
            prompt: None,
        },
    };
    (next != *cur).then_some(next)
}

/// Writes what a structured backend (a server the daemon follows) says about a pane into the
/// registry and the pane options: the dialog, the prompt if it knows it, and the state that
/// `action` makes of the current one. False when the pane has no session. Blocking.
pub(crate) fn apply_backend_state(
    hub: &Hub,
    pane_id: &str,
    prompt: Option<String>,
    dialog: Option<tmux_harness_core::model::Dialog>,
    action: impl FnOnce(Option<&str>) -> Action,
) -> bool {
    let Some(mut session) = hub.find(pane_id) else {
        return false;
    };
    let before = session.prompt.clone();
    if prompt.is_some() {
        session.prompt = prompt;
    }
    let current = AgentState {
        state: session.state.clone(),
        since: session.since,
        prompt: session.prompt.clone(),
    };
    let action = action(current.state.as_deref());
    match next_state(&action, &current, unix_now(), || {
        tmux::pane_looked_at(pane_id)
    }) {
        Some(next) => {
            tmux::write_pane_state(
                pane_id,
                next.state.as_deref(),
                next.since,
                next.prompt.as_deref(),
                next.state != current.state,
            );
            (session.state, session.since, session.prompt) = (next.state, next.since, next.prompt);
        }
        None if session.prompt != before => tmux::write_pane_state(
            pane_id,
            session.state.as_deref(),
            session.since,
            session.prompt.as_deref(),
            false,
        ),
        None => {}
    }
    session.dialog = dialog;
    hub.upsert_session(session);
    hub.note_source(pane_id, Source::Server);
    true
}

/// A structured backend knows nothing about the pane any more (its server went away, or shows
/// another conversation). What it told of a turn in progress ends with it: hooks, the
/// transcript and the screen say what follows. Blocking.
pub(crate) fn release_backend(hub: &Hub, pane_id: &str) {
    hub.set_backend(pane_id, false);
    let Some(mut session) = hub.find(pane_id) else {
        return;
    };
    session.dialog = None;
    if matches!(session.state.as_deref(), Some("working" | "waiting")) {
        (session.state, session.since) = (None, None);
        if !cfg!(test) {
            tmux::write_pane_state(pane_id, None, None, session.prompt.as_deref(), false);
        }
    }
    hub.upsert_session(session);
}

/// The hook event's name, under the keys the agents and the hook CLI use.
fn event_name(event: &Value) -> Option<&str> {
    ["hook_event_name", "hookEventName", "event"]
        .iter()
        .find_map(|k| event.get(k).and_then(Value::as_str))
}

// ---------------------------------------------------------------------------
// The loop

/// A job for a blocking thread, with the syncer locked; `false` when tmux
/// could not be asked.
type Work = Box<dyn FnOnce(&mut Syncer, &Hub) -> bool + Send>;

async fn run(hub: Arc<Hub>, mut rescans: watch::Receiver<RescanRequest>) {
    let syncer = Arc::new(Mutex::new(Syncer::default()));
    // Runs `f` on a blocking thread with the syncer's state locked.
    let work = |f: Work| {
        let (syncer, hub) = (syncer.clone(), hub.clone());
        async move {
            let worker_hub = hub.clone();
            let result = tokio::task::spawn_blocking(move || {
                f(
                    &mut syncer.lock().unwrap_or_else(|e| e.into_inner()),
                    &worker_hub,
                )
            })
            .await;
            let successful = matches!(result, Ok(true));
            hub.note_pass_result("registry", result.map(|_| ()));
            crate::watchdog::registry_beat();
            successful
        }
    };
    let sync = |mode: Mode| {
        work(Box::new(move |syncer, hub| {
            let done = syncer.sync(hub, mode);
            if done {
                hub.note_registry_progress();
            }
            done
        }))
    };

    reload_config(true);
    work(Box::new(|syncer, hub| {
        let done = syncer.initial(hub);
        if done {
            hub.note_registry_progress();
        }
        done
    }))
    .await;

    let mut hook_events = hub.subscribe();
    let delay = || {
        let syncer = syncer.lock().unwrap_or_else(|e| e.into_inner());
        syncer.next_delay(&hub)
    };
    let mut next = tokio::time::Instant::now() + POLL;
    let mut last_rescan = tokio::time::Instant::now() - POLL;
    let mut completed = 0;
    let mut hangup = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::hangup()).ok();
    loop {
        crate::watchdog::registry_beat();
        if hub.failures_in_a_row("registry") >= GIVE_UP {
            return;
        }
        tokio::select! {
            Ok(generation) = wait_rescan(&mut rescans, completed, last_rescan) => {
                let successful = sync(Mode::Full).await;
                hub.complete_rescan(generation, successful);
                completed = generation;
                last_rescan = tokio::time::Instant::now();
                // A full pass also satisfies the ordinary polling deadline.
                next = tokio::time::Instant::now() + delay();
            }
            event = hook_events.recv() => match event {
                Ok(HubEvent::Hook { pane_id, event }) => {
                    work(Box::new(move |syncer, hub| {
                        syncer.hook(hub, &pane_id, &event);
                        true
                    }))
                    .await;
                }
                Ok(_) => {}
                Err(broadcast::error::RecvError::Lagged(_)) => { sync(Mode::Full).await; },
                Err(broadcast::error::RecvError::Closed) => return,
            },
            _ = tokio::time::sleep_until(next) => {
                sync(reload_config(false)).await;
                next = tokio::time::Instant::now() + delay();
            }
            // A follower attached or a prompt went out: look now
            _ = hub.nudged_notify() => {
                sync(Mode::Poll).await;
                next = tokio::time::Instant::now() + delay();
            }
            // The ticker captured the panes this registry deferred to it
            _ = hub.screens.ready() => {
                work(Box::new(|syncer, hub| {
                    syncer.react(hub);
                    true
                }))
                .await;
            }
            _ = sighup(&mut hangup) => { sync(reload_config(true)).await; },
        }
    }
}

/// Wait for a pending request and its cooldown. A new interactive request may
/// shorten a background deadline. The generation remains pending if select!
/// cancels this future, so another event cannot lose a rescan request.
async fn wait_rescan(
    requests: &mut watch::Receiver<RescanRequest>,
    completed: u64,
    last: tokio::time::Instant,
) -> Result<u64, watch::error::RecvError> {
    loop {
        let request = *requests.borrow_and_update();
        if request.generation <= completed {
            requests.changed().await?;
            continue;
        }
        let gap = if request.interactive > completed {
            INTERACTIVE_RESCAN_GAP
        } else {
            POLL
        };
        tokio::select! {
            _ = tokio::time::sleep_until(last + gap) => return Ok(requests.borrow_and_update().generation),
            changed = requests.changed() => changed?,
        }
    }
}

#[cfg(test)]
#[tokio::test]
async fn interactive_rescan_shortens_background_cooldown_without_losing_requests() {
    let (tx, mut rx) = watch::channel(RescanRequest {
        generation: 1,
        interactive: 0,
    });
    let last = tokio::time::Instant::now() - Duration::from_secs(1);
    // Cancellation by another event must leave the background request pending.
    assert!(
        tokio::time::timeout(Duration::from_millis(20), wait_rescan(&mut rx, 0, last))
            .await
            .is_err()
    );
    tx.send_replace(RescanRequest {
        generation: 2,
        interactive: 2,
    });
    assert_eq!(
        tokio::time::timeout(Duration::from_millis(200), wait_rescan(&mut rx, 0, last))
            .await
            .unwrap()
            .unwrap(),
        2
    );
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
pub(crate) mod tests {
    use super::*;
    use crate::model::AgentKind;

    pub(crate) fn row(pane: &str, pid: u32, command: &str) -> PaneRow {
        PaneRow {
            tmux_session: "$1".into(),
            tmux_session_name: "$1".into(),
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
            stamp: PaneStamp::default(),
            follow_owner: None,
            dead: false,
            dead_status: None,
            panel_kind: None,
            panel_src: None,
            panel_progress: None,
            hooks_seen: None,
        }
    }

    fn session(row: &PaneRow, sid: &str) -> SessionInfo {
        SessionInfo {
            id: format!("claude:{sid}"),
            agent: AgentKind::Claude,
            tmux_session: row.tmux_session.clone(),
            tmux_session_name: row.tmux_session_name.clone(),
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
            artifacts: Vec::new(),
            look: Default::default(),
            live: Default::default(),
            panels: Vec::new(),
            process: None,
        }
    }

    fn panel_row(pane: &str, owner: &str, title: &str) -> PaneRow {
        PaneRow {
            follow_owner: Some(owner.into()),
            pane_title: format!("follow: {title}"),
            ..row(pane, 50, "tail")
        }
    }

    #[test]
    fn an_agent_missed_while_it_started_is_found_by_a_later_pass() {
        let rows = [row("%1", 10, "claude"), row("%2", 20, "zsh")];
        let (mut seen, mut misses) = (HashMap::new(), HashMap::new());
        let mut inspected = Vec::new();
        for pass in 0..10 {
            let sessions = build(&rows, &seen, &[], Mode::Poll, |r| {
                inspected.push((pass, r.pane_id.clone()));
                (pass == 2 && r.pane_id == "%1").then(|| session(r, "s"))
            });
            settle(&mut seen, &mut misses, &rows, &sessions);
            if pass == 2 {
                assert_eq!(sessions.len(), 1);
            }
        }
        // The agent until it was found, the shell a few times, then neither
        let of = |pane: &str| inspected.iter().filter(|(_, p)| p == pane).count();
        assert_eq!(of("%1"), 3);
        assert_eq!(of("%2"), TRIES as usize);
        assert!(misses.is_empty());
    }

    #[test]
    fn panels_belong_to_the_session_of_their_owner() {
        let agent = row("%1", 10, "claude");
        let sessions = [session(&agent, "a")];
        let rows = [
            agent,
            panel_row("%2", "%1", "build"),
            panel_row("%3", "%9", "orphan"),
            row("%4", 40, "zsh"),
        ];
        let panels = session_panels(&rows, &sessions);
        assert_eq!(panels.len(), 1);
        assert_eq!(panels["%1"].len(), 1);
        assert_eq!(panels["%1"][0].pane_id, "%2");
        assert_eq!(panels["%1"][0].title, "build");
    }

    #[test]
    fn a_panel_row_is_never_a_session() {
        // Even a program the detection would take for an agent
        let mut inspected = Vec::new();
        let rows = [panel_row("%2", "%1", "claude --resume")];
        let fresh = build(&rows, &HashMap::new(), &[], Mode::Full, |r| {
            inspected.push(r.pane_id.clone());
            Some(session(r, "x"))
        });
        assert!(fresh.is_empty());
        assert!(inspected.is_empty());
    }

    #[test]
    fn a_changed_panel_publishes_the_session_as_updated() {
        let hub = Hub::new();
        let agent = row("%1", 10, "claude");
        let s = session(&agent, "a");
        hub.replace_sessions(vec![s.clone()]);
        let mut rx = hub.subscribe();
        let mut rows = vec![agent, panel_row("%2", "%1", "build")];
        hub.set_panels(session_panels(&rows, std::slice::from_ref(&s)));
        hub.replace_sessions(vec![s.clone()]);
        let Ok(crate::hub::HubEvent::SessionUpdated { session }) = rx.try_recv() else {
            panic!("no update");
        };
        assert_eq!(session.panels.len(), 1);
        assert!(session.panels[0].running);
        // Nothing changed: nothing published
        hub.replace_sessions(vec![s.clone()]);
        assert!(rx.try_recv().is_err());
        // The command ended
        rows[1].dead = true;
        rows[1].dead_status = Some(1);
        hub.set_panels(session_panels(&rows, std::slice::from_ref(&s)));
        hub.replace_sessions(vec![s.clone()]);
        let Ok(crate::hub::HubEvent::SessionUpdated { session }) = rx.try_recv() else {
            panic!("no update");
        };
        assert_eq!(session.panels[0].exit_status, Some(1));
        assert!(!session.panels[0].running);
        // The panel closed
        hub.set_panels(HashMap::new());
        hub.replace_sessions(vec![s]);
        let Ok(crate::hub::HubEvent::SessionUpdated { session }) = rx.try_recv() else {
            panic!("no update");
        };
        assert!(session.panels.is_empty());
        assert!(hub.panel("%2").is_none());
    }

    #[test]
    fn the_tap_command_is_quoted() {
        assert_eq!(
            osc_tap_command("%3", std::path::Path::new("/run/u 1/it's.sock")),
            "exec tmux-harness osc-tap --pane '%3' --socket '/run/u 1/it'\\''s.sock'"
        );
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

        // What the daemon's own keys wrote is no work, what comes after it is
        touch(60);
        syncer.apply_fallback(&hub);
        assert_eq!(state(&hub).as_deref(), Some("idle"));
        hub.note_own_write("%1");
        touch(0);
        syncer.apply_fallback(&hub);
        assert_eq!(state(&hub).as_deref(), Some("idle"));
        std::fs::OpenOptions::new()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(SystemTime::now() + Duration::from_secs(2))
            .unwrap();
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
    fn another_agent_in_the_pane_starts_without_the_old_state() {
        use tmux_harness_core::model::Process;
        let process = |pid| {
            Some(Process {
                pane_pid: 1,
                pid,
                started: 7,
            })
        };
        let mut known = session(&row("%1", 1, "claude"), "a");
        known.state = Some("working".into());
        known.process = process(10);
        let state_of = |fresh: &SessionInfo, old_runs: bool| {
            let mut fresh = fresh.clone();
            carry_over(&known, &mut fresh, |_| old_runs);
            fresh.state
        };
        let mut fresh = session(&row("%1", 1, "claude"), "b");
        // The same process (after `/clear`), or one that cannot be told
        fresh.process = process(10);
        assert_eq!(state_of(&fresh, true).as_deref(), Some("working"));
        fresh.process = None;
        assert_eq!(state_of(&fresh, true).as_deref(), Some("working"));
        // Another process of an agent that still runs, and one after it ended
        fresh.process = process(11);
        assert_eq!(state_of(&fresh, true).as_deref(), Some("working"));
        assert_eq!(state_of(&fresh, false), None);
        fresh.process = process(10);
        fresh.agent = AgentKind::Codex;
        assert_eq!(state_of(&fresh, true), None);
    }

    #[test]
    fn a_turn_without_a_sign_of_life_ends() {
        let hub = Hub::new();
        let mut s = session(&row("%1", 1, "codex"), "a");
        s.agent = AgentKind::Codex;
        s.state = Some("working".into());
        hub.upsert_session(s);
        let source = || hub.source_of(&hub.find("%1").unwrap()).unwrap().0;
        assert_eq!(source(), Source::Restored);
        let state = || hub.find("%1").unwrap().state;
        let mut syncer = Syncer::default();
        let long_ago = Instant::now().checked_sub(SILENCE).unwrap();
        let quiet = |_: &str| Some("› Ask anything".to_string());
        // Never seen, seen just now: nothing ends
        syncer.end_silent_turns_with(&hub, quiet);
        syncer.alive.insert("%1".into(), Instant::now());
        syncer.end_silent_turns_with(&hub, quiet);
        assert_eq!(state().as_deref(), Some("working"));
        // Silent, but the screen says it works, or cannot be read: asked again later
        for text in [Some("• Working (9m • esc to interrupt)".to_string()), None] {
            syncer.alive.insert("%1".into(), long_ago);
            syncer.end_silent_turns_with(&hub, |_| text.clone());
            assert_eq!(state().as_deref(), Some("working"));
            assert!(syncer.alive["%1"] > long_ago);
        }
        // A backend knows better
        syncer.alive.insert("%1".into(), long_ago);
        hub.set_backend("%1", true);
        syncer.end_silent_turns_with(&hub, quiet);
        assert_eq!(state().as_deref(), Some("working"));
        hub.set_backend("%1", false);
        syncer.end_silent_turns_with(&hub, quiet);
        assert_eq!(state().as_deref(), Some("done"));
        assert_eq!(source(), Source::Silence);
    }

    #[test]
    fn a_codex_request_answered_in_the_terminal_is_over() {
        let hub = Hub::new();
        let mut s = session(&row("%1", 1, "codex"), "a");
        s.agent = AgentKind::Codex;
        s.state = Some("waiting".into());
        hub.upsert_session(s);
        let mut syncer = Syncer::default();
        let mut look = |text: &str| {
            syncer.screens.insert("%1".into(), Screen::of(text.into()));
            syncer.scan_dialogs(&hub);
            let s = hub.find("%1").unwrap();
            (s.state.unwrap(), s.dialog.is_some())
        };
        // The hook comes before the dialog is drawn
        assert_eq!(look("› hi"), ("waiting".into(), false));
        let dialog = "  Would you like to run the following command?\n\n  $ touch a.txt\n\n\
                      › 1. Yes, proceed (y)\n  2. No, and tell Codex what to do differently (esc)\n\n\
                        Press enter to confirm or esc to cancel\n";
        assert_eq!(look(dialog), ("waiting".into(), true));
        assert_eq!(
            look("• Working (2s • esc to interrupt)"),
            ("working".into(), false)
        );
    }

    #[test]
    fn a_resumed_agy_that_asks_for_the_folder_waits() {
        let hub = Hub::new();
        let mut s = session(&row("%1", 1, "agy"), "a");
        s.agent = AgentKind::Agy;
        s.state = Some("idle".into());
        hub.upsert_session(s);
        let mut syncer = Syncer::default();
        let mut look = |text: &str| {
            syncer.screens.insert("%1".into(), Screen::of(text.into()));
            syncer.scan_dialogs(&hub);
            let s = hub.find("%1").unwrap();
            (s.state.unwrap(), s.dialog.is_some())
        };
        let trust = include_str!("../../tmux-harness-core/tests/fixtures/agy/trust-1.6.1.txt");
        assert_eq!(look(trust), ("waiting".into(), true));
        assert_eq!(look(">\n\n? for shortcuts"), ("idle".into(), false));

        // Its server came first and says that the conversation is done
        let mut s = hub.find("%1").unwrap();
        s.state = Some("done".into());
        hub.upsert_session(s);
        hub.set_backend("%1", true);
        assert_eq!(look(">\n\n? for shortcuts"), ("done".into(), false));
        assert!(hub.is_backend("%1"));
        assert_eq!(look(trust), ("waiting".into(), true));
        assert!(!hub.is_backend("%1"));
        assert_eq!(look(">\n\n? for shortcuts"), ("idle".into(), false));
    }

    #[test]
    fn a_backend_takes_the_turn_it_told_of_along() {
        let hub = Hub::new();
        for (state, left) in [("working", None), ("waiting", None), ("done", Some("done"))] {
            let mut s = session(&row("%1", 1, "opencode"), "a");
            s.state = Some(state.into());
            hub.upsert_session(s);
            hub.set_backend("%1", true);
            release_backend(&hub, "%1");
            assert!(!hub.is_backend("%1"));
            assert_eq!(hub.find("%1").unwrap().state.as_deref(), left);
        }
    }

    /// A Claude session of pane `%1` with a transcript in `dir`, in `state`.
    fn canary_session(hub: &Hub, dir: &std::path::Path, state: Option<&str>) -> String {
        let path = dir.join("t.jsonl");
        std::fs::write(&path, "").unwrap();
        let mut s = session(&row("%1", 1, "claude"), "uuid");
        s.transcript_path = path.to_string_lossy().into_owned();
        s.state = state.map(Into::into);
        s.since = state.map(|_| 1);
        hub.upsert_session(s);
        path.to_string_lossy().into_owned()
    }

    fn append_line(path: &str, line: &str) {
        use std::io::Write;
        let mut f = std::fs::OpenOptions::new().append(true).open(path).unwrap();
        writeln!(f, "{line}").unwrap();
    }

    const PROMPT: &str = r#"{"type":"user","message":{"role":"user","content":"fix it"}}"#;

    fn live(hub: &Hub) -> tmux_harness_core::model::Live {
        hub.find("%1").unwrap().live
    }

    #[test]
    fn a_prompt_without_a_hook_marks_the_hooks_missing_and_drops_the_stale_state() {
        let dir = tempfile::tempdir().unwrap();
        let hub = Hub::new();
        let path = canary_session(&hub, dir.path(), Some("idle"));
        let mut syncer = Syncer::default();
        let mut events = hub.subscribe();

        // The first look only marks the end of the transcript
        syncer.apply_canary_at(&hub, 100);
        assert_eq!(live(&hub).hooks, Some(HooksStatus::Unknown));
        append_line(&path, PROMPT);
        syncer.apply_canary_at(&hub, 102);
        syncer.apply_canary_at(&hub, 106);
        assert_eq!(live(&hub).hooks, Some(HooksStatus::Unknown));
        assert_eq!(hub.find("%1").unwrap().state.as_deref(), Some("idle"));

        syncer.apply_canary_at(&hub, 107);
        assert_eq!(live(&hub).hooks, Some(HooksStatus::Missing));
        // The hook-derived `idle` is gone; the transcript fallback decides
        assert_eq!(hub.find("%1").unwrap().state, None);
        syncer.apply_fallback(&hub);
        assert_eq!(hub.find("%1").unwrap().state.as_deref(), Some("working"));

        // The change reached the event stream
        let mut saw_missing = false;
        while let Ok(event) = events.try_recv() {
            if let HubEvent::SessionUpdated { session } = event {
                saw_missing |= session.live.hooks == Some(HooksStatus::Missing);
            }
        }
        assert!(saw_missing);
        let json = serde_json::to_value(hub.find("%1").unwrap()).unwrap();
        assert_eq!(json["hooks"], "missing");
    }

    #[test]
    fn a_hook_for_the_session_keeps_the_hooks_active() {
        let dir = tempfile::tempdir().unwrap();
        let hub = Hub::new();
        let path = canary_session(&hub, dir.path(), Some("idle"));
        let mut syncer = Syncer::default();
        syncer.apply_canary_at(&hub, 100);
        // The hook is a plain call: no tmux in the unit tests, so only the
        // canary's half of it
        let pane = syncer.canaries.get_mut("%1").unwrap();
        let hook = serde_json::json!({"hook_event_name": "UserPromptSubmit", "session_id": "uuid"});
        assert!(pane.canary.on_hook(&hook));
        append_line(&path, PROMPT);
        for now in [102, 110, 200] {
            syncer.apply_canary_at(&hub, now);
        }
        assert_eq!(live(&hub).hooks, Some(HooksStatus::Active));
        assert_eq!(hub.find("%1").unwrap().state.as_deref(), Some("idle"));
    }

    #[test]
    fn the_working_screen_stands_in_for_a_hook_after_a_longer_grace() {
        let hub = Hub::new();
        let mut s = session(&row("%1", 1, "claude"), "uuid");
        s.transcript_path = String::new();
        s.state = Some("idle".into());
        hub.upsert_session(s);
        let mut syncer = Syncer::default();
        let working = |text: &str| Screen {
            text: text.into(),
            mode: parse_permission_mode(text),
            working: screen_shows_working(text),
        };
        let spinner = "✶ Forging… (3s · esc to interrupt)\n────\n❯ \n────\n  ⏵⏵ accept edits on";
        for now in [100, 110, 119] {
            syncer.screens.insert("%1".into(), working(spinner));
            syncer.apply_canary_at(&hub, now);
        }
        assert_eq!(live(&hub).hooks, Some(HooksStatus::Unknown));
        assert_eq!(
            live(&hub).permission_mode,
            Some(tmux_harness_core::mode::PermissionMode::AcceptEdits)
        );
        syncer.screens.insert("%1".into(), working(spinner));
        syncer.apply_canary_at(&hub, 120);
        assert_eq!(live(&hub).hooks, Some(HooksStatus::Missing));

        // No transcript: the spinner alone says working; once it is gone and
        // the quiet has lasted, idle (the screen of a pane that finished)
        syncer.screens.insert("%1".into(), working(spinner));
        syncer.apply_fallback(&hub);
        assert_eq!(hub.find("%1").unwrap().state.as_deref(), Some("working"));
    }

    /// A Claude config directory in which session `uuid` has this status.
    fn claude_says(hub: &Hub, dir: &std::path::Path, state: &str, status: &str, at: u64) {
        let sessions = dir.join("sessions");
        std::fs::create_dir_all(&sessions).unwrap();
        std::fs::write(
            sessions.join("1.json"),
            format!(r#"{{"sessionId":"uuid","status":"{status}","statusUpdatedAt":{at}000}}"#),
        )
        .unwrap();
        let mut s = session(&row("%1", 1, "claude"), "uuid");
        s.transcript_path = dir.join("projects/x/uuid.jsonl").to_string_lossy().into();
        s.state = Some(state.into());
        s.since = Some(50);
        hub.upsert_session(s);
    }

    #[test]
    fn claudes_own_status_ends_a_turn_no_hook_ended() {
        let state = |status: &str, at: u64, now: u64| {
            let dir = tempfile::tempdir().unwrap();
            let hub = Hub::new();
            claude_says(&hub, dir.path(), "working", status, at);
            Syncer::default().apply_canary_at(&hub, now);
            hub.find("%1").unwrap().state.unwrap()
        };
        assert_eq!(state("idle", 60, 70), "done");
        assert_eq!(state("busy", 60, 70), "working");
        // The hook may still come; an older rest is not this turn's end
        assert_eq!(state("idle", 60, 61), "working");
        assert_eq!(state("idle", 40, 70), "working");
    }

    #[test]
    fn a_wait_answered_in_the_terminal_ends_at_once() {
        for (at, want) in [(60, "working"), (40, "waiting")] {
            let dir = tempfile::tempdir().unwrap();
            let hub = Hub::new();
            claude_says(&hub, dir.path(), "waiting", "busy", at);
            Syncer::default().apply_canary_at(&hub, 70);
            assert_eq!(hub.find("%1").unwrap().state.as_deref(), Some(want));
        }
    }

    #[test]
    fn without_hooks_claudes_own_status_is_the_state() {
        let dir = tempfile::tempdir().unwrap();
        let hub = Hub::new();
        claude_says(&hub, dir.path(), "idle", "waiting", 60);
        hub.set_pane_state("%1", None, None, None);
        let mut syncer = Syncer::default();
        syncer.apply_canary_at(&hub, 70);
        syncer.apply_fallback(&hub);
        assert_eq!(hub.find("%1").unwrap().state.as_deref(), Some("waiting"));
        // It ends a wait as well, which the transcript cannot
        claude_says(&hub, dir.path(), "waiting", "busy", 80);
        syncer.canaries.get_mut("%1").unwrap().registry = RegistryWatch::default();
        syncer.apply_canary_at(&hub, 90);
        syncer.apply_fallback(&hub);
        assert_eq!(hub.find("%1").unwrap().state.as_deref(), Some("working"));
    }

    #[test]
    fn a_restarted_daemon_knows_that_the_hooks_work() {
        let dir = tempfile::tempdir().unwrap();
        let hub = Hub::new();
        let path = canary_session(&hub, dir.path(), Some("idle"));
        let mut syncer = Syncer::default();
        syncer
            .canaries
            .entry("%1".into())
            .or_default()
            .canary
            .restore("uuid");
        syncer.apply_canary_at(&hub, 100);
        append_line(&path, PROMPT);
        syncer.apply_canary_at(&hub, 102);
        syncer.apply_canary_at(&hub, 200);
        assert_eq!(live(&hub).hooks, Some(HooksStatus::Active));
    }

    #[test]
    fn sessions_of_other_agents_get_no_hook_verdict() {
        let hub = Hub::new();
        let mut s = session(&row("%1", 1, "codex"), "uuid");
        s.agent = AgentKind::Codex;
        hub.upsert_session(s);
        let mut syncer = Syncer::default();
        syncer.apply_canary_at(&hub, 100);
        assert_eq!(live(&hub).hooks, None);
        assert_eq!(live(&hub).permission_mode, None);
    }

    #[test]
    fn the_prompt_of_agy_is_the_users_not_an_injected_one() {
        use serde_json::json;
        let path = std::env::temp_dir().join(format!("agy-prompt-{}.jsonl", std::process::id()));
        let input = |source: &str, text: &str| {
            json!({"type": "USER_INPUT", "source": source,
                "content": format!("<USER_REQUEST>\n{text}\n</USER_REQUEST>\n<ADDITIONAL_METADATA>x")})
            .to_string()
        };
        let lines = [
            input("USER_EXPLICIT", "old"),
            input("USER_EXPLICIT", "fix\nit"),
            input("SYSTEM_SDK", "watch the inbox"),
            json!({"type": "PLANNER_RESPONSE", "content": "USER_INPUT"}).to_string(),
        ];
        std::fs::write(&path, lines.join("\n") + "\n").unwrap();
        let session: SessionInfo = serde_json::from_value(json!({
            "id": "agy:c1", "agent": "agy", "tmuxSession": "$1", "windowId": "@1",
            "windowIndex": 0, "windowName": "a", "paneId": "%7", "cwd": "/w",
            "transcriptPath": path,
        }))
        .unwrap();
        let call = json!({"hookEventName": "PreInvocation", "lastUserInput": "watch the inbox"});
        assert_eq!(agy_action(&session, &call), Action::Begin("fix it".into()));
        std::fs::remove_file(&path).unwrap();
        // No transcript yet: what the hook says
        let hook = Action::Begin("watch the inbox".into());
        assert_eq!(agy_action(&session, &call), hook);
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

    /// What `observe_screens_with` asked a fake `tmux` for, pane by pane.
    fn observe(syncer: &mut Syncer, hub: &Hub, screen: &str) -> Vec<String> {
        let asked = std::cell::RefCell::new(Vec::new());
        let stamps = syncer.stamps.clone();
        syncer.observe_screens_with(hub, |wants| {
            hub.screens.ensure_with(
                wants,
                |pane| stamps.get(pane).copied(),
                |due| {
                    asked
                        .borrow_mut()
                        .extend(due.iter().map(|(p, _)| p.clone()));
                    due.iter()
                        .map(|(p, _)| {
                            (
                                p.clone(),
                                tmux_harness_core::tmux::RawScreen {
                                    raw: screen.to_string(),
                                    cursor: None,
                                },
                            )
                        })
                        .collect()
                },
            )
        });
        asked.into_inner()
    }

    #[test]
    fn a_changed_list_of_windows_is_told_once() {
        let hub = Hub::new();
        let mut events = hub.subscribe();
        let mut syncer = Syncer::default();
        let window = |n: u32, command: &str| PaneRow {
            window_id: format!("@{n}"),
            window_index: n,
            ..row(&format!("%{n}"), n, command)
        };
        let agent = PaneRow {
            window_name: "claude".into(),
            ..window(1, "claude")
        };
        let sessions = [SessionInfo {
            window_id: "@1".into(),
            ..session(&agent, "uuid")
        }];
        let mut told = |rows: &[PaneRow]| {
            syncer.note_windows(&hub, windows_of(rows, &sessions));
            let mut told = 0;
            while let Ok(event) = events.try_recv() {
                assert!(matches!(event, HubEvent::WindowsChanged {}));
                told += 1;
            }
            told
        };
        // What was there at the start is no news
        assert_eq!(told(std::slice::from_ref(&agent)), 0);
        assert_eq!(told(&[agent.clone(), window(2, "zsh")]), 1);
        assert_eq!(told(&[agent.clone(), window(2, "zsh")]), 0);
        assert_eq!(told(&[agent.clone(), window(2, "htop")]), 1);
        // The title of an agent
        let renamed = PaneRow {
            window_name: "* claude".into(),
            ..agent.clone()
        };
        assert_eq!(told(&[renamed.clone(), window(2, "htop")]), 0);
        assert_eq!(told(&[renamed]), 1);
    }

    #[test]
    fn an_idle_pane_is_not_captured_again_and_a_changed_one_is() {
        let hub = Hub::new();
        hub.upsert_session(session(&row("%1", 1, "claude"), "uuid"));
        hub.upsert_session(session(&row("%2", 2, "claude"), "uuid2"));
        let mut syncer = Syncer::default();
        let quiet = PaneStamp {
            activity: 1, // long before the first look
            history: 0,
            cursor_x: 4,
            cursor_y: 9,
        };
        syncer.stamps = HashMap::from([("%1".into(), quiet), ("%2".into(), quiet)]);

        // The first look captures every pane, in one batch
        assert_eq!(observe(&mut syncer, &hub, "one"), ["%1", "%2"]);
        assert_eq!(syncer.screens["%1"].text, "one");

        // Nothing changed: no capture at all, the screens stay
        for _ in 0..3 {
            assert!(observe(&mut syncer, &hub, "two").is_empty());
        }
        assert_eq!(syncer.screens["%1"].text, "one");

        // %2's cursor moved (typing): only %2 is due, once the gap is over
        syncer.stamps.insert(
            "%2".into(),
            PaneStamp {
                cursor_x: 5,
                ..quiet
            },
        );
        std::thread::sleep(CAPTURE_GAP + Duration::from_millis(50));
        assert_eq!(observe(&mut syncer, &hub, "three"), ["%2"]);
        assert_eq!(syncer.screens["%1"].text, "one");
        assert_eq!(syncer.screens["%2"].text, "three");
        assert!(observe(&mut syncer, &hub, "x").is_empty());
    }

    #[test]
    fn the_registry_reads_a_capture_a_follower_just_took() {
        let hub = Hub::new();
        hub.upsert_session(session(&row("%1", 1, "claude"), "uuid"));
        let mut syncer = Syncer::default();
        let quiet = PaneStamp {
            activity: 1,
            history: 0,
            cursor_x: 4,
            cursor_y: 9,
        };
        syncer.stamps = HashMap::from([("%1".into(), quiet)]);
        // The chat view's ticker captured the pane a moment ago
        hub.screens.ensure_with(
            &[Want::new("%1", Duration::ZERO)],
            |_| Some(quiet),
            |reqs| {
                reqs.iter()
                    .map(|(p, _)| {
                        (
                            p.clone(),
                            tmux_harness_core::tmux::RawScreen {
                                raw: "followed".into(),
                                cursor: None,
                            },
                        )
                    })
                    .collect()
            },
        );
        // The registry is due (never captured) but needs no process of its own
        assert!(observe(&mut syncer, &hub, "registry").is_empty());
        assert_eq!(syncer.screens["%1"].text, "followed");
        assert_eq!(hub.screens.counters(), (1, 1));
        // ... and it is not due again until the stamp changes
        assert!(observe(&mut syncer, &hub, "registry").is_empty());
    }

    #[test]
    fn while_the_ticker_runs_the_registry_defers_its_captures_to_it() {
        let hub = Hub::new();
        hub.upsert_session(session(&row("%1", 1, "claude"), "uuid"));
        let mut syncer = Syncer::default();
        let quiet = PaneStamp {
            activity: 1,
            history: 0,
            cursor_x: 0,
            cursor_y: 0,
        };
        syncer.stamps = HashMap::from([("%1".into(), quiet)]);
        hub.screens.set_driving(Some(Duration::from_secs(5)));
        // No process of its own: the pane is left to the ticker
        assert!(observe(&mut syncer, &hub, "x").is_empty());
        assert_eq!(hub.screens.take_pending(), ["%1"]);
        assert!(syncer.screens.is_empty());
        // The ticker captures it; the next look (`react`) reads it, once
        hub.screens.ensure_with(
            &[Want::new("%1", Duration::ZERO)],
            |_| Some(quiet),
            |reqs| {
                reqs.iter()
                    .map(|(p, _)| {
                        (
                            p.clone(),
                            tmux_harness_core::tmux::RawScreen {
                                raw: "ticked".into(),
                                cursor: None,
                            },
                        )
                    })
                    .collect()
            },
        );
        assert!(observe(&mut syncer, &hub, "x").is_empty());
        assert_eq!(syncer.screens["%1"].text, "ticked");
        assert!(hub.screens.take_pending().is_empty(), "not due again");
    }

    #[test]
    fn a_pane_that_stopped_being_watched_loses_its_screen() {
        let hub = Hub::new();
        let mut codex = session(&row("%1", 1, "codex"), "uuid");
        codex.agent = AgentKind::Codex;
        codex.state = Some("working".into());
        codex.since = Some(1);
        hub.upsert_session(codex.clone());
        let mut syncer = Syncer::default();
        // Not Claude, and its state came from a hook: nothing reads its screen
        assert!(observe(&mut syncer, &hub, "x").is_empty());
        // No state: a dialog could be open
        codex.state = None;
        codex.since = None;
        hub.upsert_session(codex);
        assert_eq!(observe(&mut syncer, &hub, "y"), ["%1"]);
        hub.remove_pane("%1");
        assert!(observe(&mut syncer, &hub, "z").is_empty());
        assert!(syncer.screens.is_empty());
    }

    #[test]
    fn the_poll_slows_down_when_quiet_and_nobody_follows() {
        let sec = Duration::from_secs;
        assert_eq!(poll_delay(false, sec(0)), POLL);
        assert_eq!(poll_delay(false, sec(29)), POLL);
        assert_eq!(poll_delay(false, sec(30)), POLL_QUIET);
        // A followed pane keeps the normal poll, however quiet
        assert_eq!(poll_delay(true, sec(300)), POLL);
    }

    #[test]
    fn publishing_stamps_tells_what_changed_and_next_delay_follows() {
        let hub = Hub::new();
        let mut syncer = Syncer::default();
        let a = row("%1", 1, "zsh");
        syncer.note_stamps(&hub, std::slice::from_ref(&a));
        assert!(hub.stamps_live());
        assert_eq!(hub.stamp("%1"), Some(PaneStamp::default()));
        assert_eq!(syncer.next_delay(&hub), POLL);
        // Quiet for long: slow, unless somebody follows a pane
        syncer.last_change = Some(Instant::now() - QUIET_AFTER);
        syncer.note_stamps(&hub, std::slice::from_ref(&a));
        assert_eq!(syncer.next_delay(&hub), POLL_QUIET);
        hub.set_followed("%1", true);
        assert_eq!(syncer.next_delay(&hub), POLL);
        assert!(!hub.nudged());
        hub.nudge();
        assert!(hub.nudged());
    }
}
