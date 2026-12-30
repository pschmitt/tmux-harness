//! The daemon's shared state: one registry of agent sessions and one event
//! bus. Event sources (tmux, agent hooks, transcript followers) publish into
//! it; the HTTP and WebSocket handlers read from it instead of polling tmux or
//! walking `/proc` per request or per connection.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use tmux_harness_core::gate::PaneStamp;

use crate::screens::ScreenCache;

use serde::Serialize;
use serde_json::Value;
use tokio::sync::{Notify, broadcast, watch};

use crate::model::{AgentKind, Dialog, LimitInfo, Live, Panel, PassFailures, SessionInfo};
use crate::overlay::Overlay;
use crate::permissions::Permissions;
use crate::transcript::{TranscriptSummary, apply_summary};
use tmux_harness_core::facts::AgentFacts;
use tmux_harness_core::run::TmuxError;

/// One event on the bus. Serialized as `{"type": "...", ...}` for the event
/// stream clients subscribe to.
#[derive(Clone, Debug, Serialize)]
#[serde(tag = "type", rename_all_fields = "camelCase")]
pub enum HubEvent {
    /// An agent hook fired in a pane (reported by `tmux-harness hook`).
    /// `event` is the hook's JSON payload as the agent sent it.
    #[serde(rename = "hook")]
    Hook { pane_id: String, event: Value },
    #[serde(rename = "session.added")]
    SessionAdded { session: SessionInfo },
    #[serde(rename = "session.updated")]
    SessionUpdated { session: SessionInfo },
    #[serde(rename = "session.removed")]
    SessionRemoved { id: String, pane_id: String },
    /// The session of a pane got another id (`pane-N` to the agent's own, or
    /// the agent switched conversation). `session.updated` follows with the
    /// session under its new id.
    /// The usage numbers changed (see `usage_pace`): the whole list, as
    /// `GET /v1/usage` answers.
    #[serde(rename = "usage.updated")]
    UsageUpdated {
        usage: Vec<tmux_harness_core::model::AgentUsage>,
    },
    /// A tmux window came, went or moved, or one without an agent shows another
    /// program, folder or name. Only says so: the web page's gateway lists them.
    #[serde(rename = "windows.changed")]
    WindowsChanged {},
    /// The shelf changed: the whole list, as `GET /v1/shelf` answers.
    #[serde(rename = "shelf.changed")]
    ShelfChanged { shelf: Vec<crate::shelf::ShelfItem> },
    #[serde(rename = "session.replaced")]
    SessionReplaced {
        old: String,
        new: String,
        pane_id: String,
    },
}

/// How long the id of a replaced session still answers with a hint.
pub const REPLACED_FOR: Duration = Duration::from_secs(600);

/// Requests accumulate as a generation instead of one queue entry per caller.
#[derive(Clone, Copy, Default)]
pub struct RescanRequest {
    pub generation: u64,
    pub interactive: u64,
}

/// Where the state of a session comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Source {
    /// The agent's own server.
    Server,
    Hook,
    /// Claude's registry file.
    Registry,
    /// The transcript grows, or stopped growing.
    Transcript,
    /// A dialog or the spinner on the screen.
    Screen,
    /// Nothing moved for so long that a turn cannot be running.
    Silence,
    /// The pane options: an earlier daemon wrote it.
    Restored,
}

struct Told {
    state: String,
    source: Source,
    at: Instant,
}

/// The panes in the middle of a compaction, as the hooks tell. A flag that no hook ended
/// (a crash) lapses after [`Compaction::MAX`].
#[derive(Default)]
pub struct Compaction {
    panes: Mutex<HashMap<String, Instant>>,
    /// Panes whose session delivered a compaction hook (`PreCompact` or `PostCompact`): for
    /// them the screen is not asked. A session started before those hooks were configured, or
    /// one that compacts across a daemon restart, still gets the screen.
    hooked: Mutex<HashSet<String>>,
    /// Panes whose Claude prepares an automatic compaction: `PreCompact` fires when it starts to
    /// write the summary in the background, minutes before the conversation is compacted
    /// (seen in 2.1.354: 5 to 12), and the turn goes on. The screen says when it waits for it.
    preparing: Mutex<HashSet<String>>,
}

impl Compaction {
    const MAX: Duration = Duration::from_secs(30 * 60);

    /// A hook event happened in `pane`: starts or ends its compaction when the event says so.
    pub fn on_hook(&self, pane: &str, event: &serde_json::Value) {
        let Some(on) = tmux_harness_core::state::compaction_of(event) else {
            return;
        };
        let name = event
            .get("hook_event_name")
            .or_else(|| event.get("hookEventName"))
            .and_then(serde_json::Value::as_str);
        if matches!(name, Some("PreCompact" | "PostCompact")) {
            self.hooked
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(pane.to_string());
        }
        let auto = event.get("trigger").and_then(serde_json::Value::as_str) == Some("auto");
        {
            let mut preparing = self.preparing.lock().unwrap_or_else(|e| e.into_inner());
            if on && auto {
                preparing.insert(pane.to_string());
            } else if matches!(name, Some("PostCompact" | "SessionStart" | "SessionEnd")) {
                // The end of a turn does not end it
                preparing.remove(pane);
            }
        }
        let mut panes = self.panes.lock().unwrap_or_else(|e| e.into_inner());
        if on && auto {
            return;
        }
        if on {
            panes.insert(pane.to_string(), Instant::now());
        } else {
            panes.remove(pane);
        }
    }

    /// Whether the pane compacts: what the hooks say. The screen's spinner line, `on_screen`,
    /// decides for an automatic compaction (its hook comes long before) and for a pane that
    /// never delivered a compaction hook (the fallback).
    pub fn compacting(&self, pane: &str, on_screen: bool) -> bool {
        let has = |set: &Mutex<HashSet<String>>| {
            set.lock().unwrap_or_else(|e| e.into_inner()).contains(pane)
        };
        self.is_active(pane) || (on_screen && (!has(&self.hooked) || has(&self.preparing)))
    }

    /// Forgets the panes that are gone: after a restart of tmux others get their ids.
    fn retain(&self, live: &HashSet<String>) {
        for set in [&self.hooked, &self.preparing] {
            let mut set = set.lock().unwrap_or_else(|e| e.into_inner());
            set.retain(|pane| live.contains(pane));
        }
        let mut panes = self.panes.lock().unwrap_or_else(|e| e.into_inner());
        panes.retain(|pane, _| live.contains(pane));
    }

    pub fn is_active(&self, pane: &str) -> bool {
        let panes = self.panes.lock().unwrap_or_else(|e| e.into_inner());
        panes.get(pane).is_some_and(|at| at.elapsed() < Self::MAX)
    }
}

pub struct Hub {
    /// What structured backends know about panes' sessions.
    pub overlay: Overlay,
    sessions: RwLock<Vec<SessionInfo>>,
    /// What the transcripts contribute to the sessions' `title`,
    /// `last_snippet` and `options`, by pane; kept current by the summary
    /// trackers. The sessions are stored with these applied.
    summaries: RwLock<HashMap<String, TranscriptSummary>>,
    /// What structured sources (the Codex app-server, OpenCode's server) say
    /// about the panes' sessions, by pane; applied over the summaries.
    facts: RwLock<HashMap<String, AgentFacts>>,
    /// The usage limit an account-wide source (Codex's rate limits) says is reached, per agent.
    limits: RwLock<HashMap<AgentKind, LimitInfo>>,
    /// Panes whose state and dialog a structured backend owns.
    backend_panes: RwLock<HashSet<String>>,
    /// Who told the state of each pane last.
    told: Mutex<HashMap<String, Told>>,
    /// Until when what a pane's transcript got came from the daemon's own keys, not from work.
    own_writes: Mutex<HashMap<String, std::time::SystemTime>>,
    /// The panels of the sessions by the pane of their agent, as the
    /// registry's last listing found them. The sessions are stored with these
    /// applied.
    panels: RwLock<HashMap<String, Vec<Panel>>>,
    events: broadcast::Sender<HubEvent>,
    rescan_tx: watch::Sender<RescanRequest>,
    rescan_rx: Mutex<Option<watch::Receiver<RescanRequest>>>,
    rescan_completed: watch::Sender<(u64, bool)>,
    /// Pending `PermissionRequest` hook requests (Claude).
    pub permissions: Permissions,
    /// What agy's hooks and OSC reports say about its questions (see `agy`).
    pub agy: crate::agy::Agy,
    /// Panes whose Claude announced a compaction (`PreCompact`) and has not ended it yet.
    pub compaction: Compaction,
    /// The daemon's socket path, for what the daemon starts (the OSC tap).
    pub socket: std::sync::OnceLock<std::path::PathBuf>,
    /// What Claude's structured channels say per pane (see `claude`).
    pub claude: crate::claude::ClaudeFacts,
    /// Ids that were replaced, with their successor and the time.
    replaced: Mutex<HashMap<String, (String, Instant)>>,
    pulse: Pulse,
    registry_progress: Mutex<Option<Instant>>,
    /// Whether tmux answers the registry's listing.
    pub tmux_answer: TmuxAnswer,
    failed_workers: Mutex<std::collections::BTreeSet<&'static str>>,
    worker_restarts: Mutex<std::collections::BTreeMap<&'static str, u64>>,
    pass_failures: Mutex<std::collections::BTreeMap<&'static str, PassFailures>>,
    /// The latest capture of each pane somebody reads (see `screens`).
    pub screens: ScreenCache,
    /// The names and pins the user gave.
    pub labels: crate::labels::Labels,
    /// Claude: the names its window has had, by pane, the latest last.
    window_names: Mutex<HashMap<String, Vec<String>>>,
    pub shelf: crate::shelf::Shelf,
    pub moves: crate::moving::Moves,
}

/// How tmux answered the registry's listings of the panes. While it does not,
/// the sessions are the last known ones ("stale").
#[derive(Default)]
pub struct TmuxAnswer(Mutex<Answer>);

#[derive(Default)]
struct Answer {
    /// `ok` or `none` (no server); nothing before the first answer.
    last: Option<&'static str>,
    stale_since: Option<Instant>,
    failures: u32,
}

impl TmuxAnswer {
    const MAX_RETRY: Duration = Duration::from_secs(30);

    fn lock(&self) -> std::sync::MutexGuard<'_, Answer> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Notes the outcome of a listing.
    pub fn note(&self, error: Option<&TmuxError>) {
        let mut answer = self.lock();
        let last = match error {
            None => "ok",
            Some(TmuxError::NoServer) => "none",
            Some(error) => {
                answer.failures = answer.failures.saturating_add(1);
                if answer.stale_since.is_none() {
                    answer.stale_since = Some(Instant::now());
                    tracing::warn!(%error, "tmux does not answer: keeping the last known sessions");
                }
                return;
            }
        };
        if let Some(since) = answer.stale_since {
            tracing::info!(
                stale_seconds = since.elapsed().as_secs(),
                "tmux answers again"
            );
        }
        *answer = Answer {
            last: Some(last),
            ..Answer::default()
        };
    }

    /// `ok`, `none` or `stale`; `None` before the first listing.
    pub fn state(&self) -> Option<&'static str> {
        let answer = self.lock();
        match answer.stale_since {
            Some(_) => Some("stale"),
            None => answer.last,
        }
    }

    pub fn stale_for(&self) -> Option<Duration> {
        self.lock().stale_since.map(|t| t.elapsed())
    }

    /// While stale: how long to wait before asking again (2, 4, 8 … 30 s).
    pub fn retry_delay(&self) -> Option<Duration> {
        let answer = self.lock();
        answer.stale_since?;
        Some(Duration::from_secs(1 << answer.failures.min(5)).min(Self::MAX_RETRY))
    }
}

/// How long after the last publication the stamps still count as live.
const STAMPS_LIVE_FOR: Duration = Duration::from_secs(15);
/// How long a prompt or a new follower keeps the registry's poll fast.
const NUDGE_FOR: Duration = Duration::from_secs(10);

/// What the registry's poll tells the pane pollers, and what they tell it.
///
/// The registry lists all panes with their [`PaneStamp`]s every poll and
/// publishes them here; a pane poller captures its pane only when its stamp
/// says the screen changed, so one `list-panes` serves every follower.
struct Pulse {
    stamps: RwLock<HashMap<String, PaneStamp>>,
    stamps_at: Mutex<Option<Instant>>,
    /// Counts publications.
    seq: watch::Sender<u64>,
    /// Panes a client follows.
    followed: Mutex<HashSet<String>>,
    /// Open panel streams (see [`Hub::panel_stream`]).
    panel_streams: AtomicUsize,
    nudge: Notify,
    nudged_until: Mutex<Option<Instant>>,
}

impl Default for Pulse {
    fn default() -> Self {
        Self {
            stamps: RwLock::new(HashMap::new()),
            stamps_at: Mutex::new(None),
            seq: watch::channel(0).0,
            followed: Mutex::new(HashSet::new()),
            panel_streams: AtomicUsize::new(0),
            nudge: Notify::new(),
            nudged_until: Mutex::new(None),
        }
    }
}

/// An open panel stream (see [`Hub::panel_stream`]).
pub struct PanelStream(Arc<Hub>);

impl Drop for PanelStream {
    fn drop(&mut self) {
        self.0.pulse.panel_streams.fetch_sub(1, Ordering::Relaxed);
    }
}

impl Default for Hub {
    fn default() -> Self {
        Self::new()
    }
}

impl Hub {
    pub fn new() -> Self {
        let (events, _) = broadcast::channel(1024);
        let (rescan_tx, rescan_rx) = watch::channel(RescanRequest::default());
        Self {
            overlay: Overlay::default(),
            sessions: RwLock::new(Vec::new()),
            summaries: RwLock::new(HashMap::new()),
            facts: RwLock::new(HashMap::new()),
            limits: RwLock::new(HashMap::new()),
            backend_panes: RwLock::new(HashSet::new()),
            told: Mutex::default(),
            own_writes: Mutex::default(),
            panels: RwLock::new(HashMap::new()),
            events,
            rescan_tx,
            rescan_rx: Mutex::new(Some(rescan_rx)),
            rescan_completed: watch::channel((0, false)).0,
            permissions: Permissions::default(),
            compaction: Compaction::default(),
            socket: std::sync::OnceLock::new(),
            claude: crate::claude::ClaudeFacts::default(),
            agy: crate::agy::Agy::default(),
            replaced: Mutex::new(HashMap::new()),
            pulse: Pulse::default(),
            registry_progress: Mutex::new(None),
            tmux_answer: TmuxAnswer::default(),
            failed_workers: Mutex::default(),
            worker_restarts: Mutex::default(),
            pass_failures: Mutex::default(),
            screens: ScreenCache::default(),
            labels: crate::labels::Labels::default(),
            window_names: Mutex::new(HashMap::new()),
            shelf: crate::shelf::Shelf::default(),
            moves: crate::moving::Moves::default(),
        }
    }

    /// Updated by the existing registry loop after completed work, including a
    /// successful check that no tmux server is running.
    pub fn note_registry_progress(&self) {
        *self
            .registry_progress
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(Instant::now());
    }

    pub fn registry_age(&self) -> Option<Duration> {
        self.registry_progress
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .map(|at| at.elapsed())
    }

    pub fn note_worker_failure(&self, name: &'static str) {
        self.failed_workers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(name);
    }

    /// It runs again.
    pub fn note_worker_restart(&self, name: &'static str) {
        self.failed_workers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(name);
        *self
            .worker_restarts
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entry(name)
            .or_default() += 1;
    }

    pub fn worker_restarts(&self) -> std::collections::BTreeMap<&'static str, u64> {
        self.worker_restarts
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn failed_workers(&self) -> Vec<&'static str> {
        self.failed_workers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .copied()
            .collect()
    }

    pub fn note_pass_result(
        &self,
        worker: &'static str,
        result: Result<(), tokio::task::JoinError>,
    ) {
        let mut failures = self.pass_failures.lock().unwrap_or_else(|e| e.into_inner());
        match result {
            Ok(()) => {
                if let Some(count) = failures.get_mut(worker) {
                    count.consecutive = 0;
                }
            }
            Err(error) => {
                let count = failures.entry(worker).or_default();
                count.total += 1;
                count.consecutive += 1;
                let count = *count;
                drop(failures);
                // Limit our own diagnostic line for repeated failures.
                if count.consecutive.is_power_of_two() {
                    tracing::error!(worker, total = count.total, consecutive = count.consecutive, %error, "background pass failed");
                }
            }
        }
    }

    /// How many passes of `worker` failed since the last that did not.
    pub fn failures_in_a_row(&self, worker: &str) -> u32 {
        let failures = self.pass_failures.lock().unwrap_or_else(|e| e.into_inner());
        failures.get(worker).map_or(0, |f| f.consecutive as u32)
    }

    pub fn pass_failures(&self) -> std::collections::BTreeMap<&'static str, PassFailures> {
        self.pass_failures
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Publishes the stamps of all panes as the registry's poll listed them.
    pub fn publish_stamps(&self, stamps: HashMap<String, PaneStamp>) {
        *self.pulse.stamps.write().unwrap_or_else(|e| e.into_inner()) = stamps;
        *self
            .pulse
            .stamps_at
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(Instant::now());
        self.pulse.seq.send_modify(|n| *n += 1);
    }

    /// The stamp of a pane in the last listing.
    pub fn stamp(&self, pane_id: &str) -> Option<PaneStamp> {
        self.pulse
            .stamps
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(pane_id)
            .copied()
    }

    /// Whether a registry publishes stamps (it does not in unit tests, where
    /// the pane pollers then run on a timer of their own).
    pub fn stamps_live(&self) -> bool {
        self.pulse
            .stamps_at
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_some_and(|t| t.elapsed() < STAMPS_LIVE_FOR)
    }

    /// Wakes on every publication of stamps.
    pub fn subscribe_stamps(&self) -> watch::Receiver<u64> {
        self.pulse.seq.subscribe()
    }

    /// Marks `pane_id` as followed (a client looks at it) or not.
    pub fn set_followed(&self, pane_id: &str, on: bool) {
        {
            let mut followed = self
                .pulse
                .followed
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if on {
                followed.insert(pane_id.to_string());
            } else {
                followed.remove(pane_id);
            }
        }
        if on {
            // The registry lists now, so the new follower has stamps
            self.pulse.nudge.notify_one();
        }
    }

    /// Notes an open panel stream until the guard drops: the registry polls
    /// at its normal pace meanwhile (the stream waits for the stamps of the
    /// listing), and lists at once now. Nothing else is done for a panel
    /// nobody has open.
    pub fn panel_stream(self: &Arc<Self>) -> PanelStream {
        self.pulse.panel_streams.fetch_add(1, Ordering::Relaxed);
        self.pulse.nudge.notify_one();
        PanelStream(self.clone())
    }

    /// Whether any panel stream is open.
    pub fn panel_streams_open(&self) -> bool {
        self.pulse.panel_streams.load(Ordering::Relaxed) > 0
    }

    /// Replaces the panels of the sessions (by agent pane), as the registry's
    /// listing found them. The sessions pick them up with the next
    /// [`replace_sessions`](Self::replace_sessions).
    pub fn set_panels(&self, panels: HashMap<String, Vec<Panel>>) {
        *self.panels.write().unwrap_or_else(|e| e.into_inner()) = panels;
    }

    /// The panel on `pane_id`, if the last listing found one.
    pub fn panel(&self, pane_id: &str) -> Option<Panel> {
        self.panels
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .flatten()
            .find(|p| p.pane_id == pane_id)
            .cloned()
    }

    pub fn followed_panes(&self) -> Vec<String> {
        self.pulse
            .followed
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .cloned()
            .collect()
    }

    /// Something was just sent to a pane, or a client began following one:
    /// the registry polls now and fast for a while.
    pub fn nudge(&self) {
        *self
            .pulse
            .nudged_until
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(Instant::now() + NUDGE_FOR);
        self.pulse.nudge.notify_one();
        // The pane pollers wake too
        self.pulse.seq.send_modify(|n| *n += 1);
    }

    /// Whether the last [`Hub::nudge`] is recent.
    pub fn nudged(&self) -> bool {
        self.pulse
            .nudged_until
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_some_and(|t| Instant::now() < t)
    }

    /// Resolves when somebody nudges.
    pub async fn nudged_notify(&self) {
        self.pulse.nudge.notified().await;
    }

    /// Notes that `old` became `new` and builds the event.
    fn replaced_event(&self, old: &SessionInfo, new: &SessionInfo) -> HubEvent {
        let now = Instant::now();
        let mut map = self.replaced.lock().unwrap_or_else(|e| e.into_inner());
        map.retain(|_, (_, at)| now.duration_since(*at) < REPLACED_FOR);
        map.insert(old.id.clone(), (new.id.clone(), now));
        HubEvent::SessionReplaced {
            old: old.id.clone(),
            new: new.id.clone(),
            pane_id: new.pane_id.clone(),
        }
    }

    /// The id that took the place of `id` in the last [`REPLACED_FOR`], when
    /// `id` is not a live session itself. Follows a chain to its end.
    pub fn replaced_by(&self, id: &str) -> Option<String> {
        if self.find(id).is_some() {
            return None;
        }
        let now = Instant::now();
        let map = self.replaced.lock().unwrap_or_else(|e| e.into_inner());
        let mut current = id.to_string();
        for _ in 0..8 {
            match map.get(&current) {
                Some((next, at)) if now.duration_since(*at) < REPLACED_FOR && *next != id => {
                    current = next.clone();
                }
                _ => break,
            }
        }
        (current != id).then_some(current)
    }

    /// Requests an interactive rescan and waits for a pass covering its generation.
    /// False means the registry did not complete successfully within ten seconds.
    pub async fn rescan(&self) -> bool {
        if self
            .rescan_rx
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_some()
        {
            // Some unit tests use a hub without a registry; no scan is necessary.
            return true;
        }
        if self.rescan_tx.is_closed() {
            return false;
        }
        let mut completed = self.rescan_completed.subscribe();
        let generation = self.queue_rescan(true);
        match tokio::time::timeout(
            Duration::from_secs(10),
            completed.wait_for(|(done, _)| *done >= generation),
        )
        .await
        {
            Ok(Ok(result)) => result.1,
            _ => false,
        }
    }

    /// Requests a background rescan without waiting.
    pub fn request_rescan(&self) {
        self.queue_rescan(false);
    }

    fn queue_rescan(&self, interactive: bool) -> u64 {
        let mut generation = 0;
        self.rescan_tx.send_modify(|current| {
            current.generation += 1;
            generation = current.generation;
            if interactive {
                current.interactive = generation;
            }
        });
        generation
    }

    pub fn complete_rescan(&self, generation: u64, successful: bool) {
        self.rescan_completed.send_replace((generation, successful));
    }

    /// The registry's end of [`Hub::rescan`]; only the first caller gets it.
    pub fn take_rescan_requests(&self) -> Option<watch::Receiver<RescanRequest>> {
        self.rescan_rx
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
    }

    /// Marks a pane as owned (or no longer owned) by a structured backend
    /// (OpenCode's server): the registry then neither scans its screen for
    /// dialogs nor applies its hooks, and the pane pollers report the
    /// session's dialog instead of the screen's.
    pub fn set_backend(&self, pane_id: &str, on: bool) {
        let mut panes = self
            .backend_panes
            .write()
            .unwrap_or_else(|e| e.into_inner());
        if on {
            panes.insert(pane_id.to_string());
        } else {
            panes.remove(pane_id);
        }
    }

    /// `source` just told, or confirmed, the state the pane has now.
    pub fn note_source(&self, pane_id: &str, source: Source) {
        let state = self.find(pane_id).and_then(|s| s.state);
        let mut told = self.told.lock().unwrap_or_else(|e| e.into_inner());
        match state {
            Some(state) => {
                let at = Instant::now();
                told.insert(pane_id.to_string(), Told { state, source, at });
            }
            None => {
                told.remove(pane_id);
            }
        }
    }

    /// Who told the state of this session, and how long ago. No time when an earlier daemon did.
    pub fn source_of(&self, session: &SessionInfo) -> Option<(Source, Option<Duration>)> {
        let state = session.state.as_deref()?;
        let told = self.told.lock().unwrap_or_else(|e| e.into_inner());
        Some(match told.get(&session.pane_id) {
            Some(t) if t.state == state => (t.source, Some(t.at.elapsed())),
            _ => (Source::Restored, None),
        })
    }

    pub fn is_backend(&self, pane_id: &str) -> bool {
        self.backend_panes
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .contains(pane_id)
    }

    /// The current sessions, as the registry last saw them.
    pub fn sessions(&self) -> Vec<SessionInfo> {
        self.sessions
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// A session by its id, window id or pane id.
    pub fn find(&self, id: &str) -> Option<SessionInfo> {
        self.sessions
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .find(|s| s.id == id || s.window_id == id || s.pane_id == id)
            .cloned()
    }

    pub fn subscribe(&self) -> broadcast::Receiver<HubEvent> {
        self.events.subscribe()
    }

    /// Sends an event to every subscriber; nobody listening is fine.
    pub fn publish(&self, event: HubEvent) {
        let _ = self.events.send(event);
    }

    /// Replaces the registry with `fresh` and publishes what changed, keyed
    /// by pane: added, updated (any field differs) and removed sessions.
    pub fn replace_sessions(&self, mut fresh: Vec<SessionInfo>) {
        let changes = {
            let mut current = self.sessions.write().unwrap_or_else(|e| e.into_inner());
            // Under the lock, so a summary set meanwhile is not overwritten.
            for s in &mut fresh {
                self.decorate(s);
            }
            let old: HashMap<&str, &SessionInfo> =
                current.iter().map(|s| (s.pane_id.as_str(), s)).collect();
            let new_panes: HashSet<&str> = fresh.iter().map(|s| s.pane_id.as_str()).collect();
            let mut changes = Vec::new();
            for s in &fresh {
                match old.get(s.pane_id.as_str()) {
                    None => changes.push(HubEvent::SessionAdded { session: s.clone() }),
                    Some(prev) if *prev != s => {
                        if prev.id != s.id {
                            changes.push(self.replaced_event(prev, s));
                        }
                        changes.push(HubEvent::SessionUpdated { session: s.clone() })
                    }
                    Some(_) => {}
                }
            }
            for s in current.iter() {
                if !new_panes.contains(s.pane_id.as_str()) {
                    changes.push(HubEvent::SessionRemoved {
                        id: s.id.clone(),
                        pane_id: s.pane_id.clone(),
                    });
                }
            }
            *current = fresh;
            changes
        };
        {
            let live: HashSet<String> = self
                .sessions
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .iter()
                .map(|s| s.pane_id.clone())
                .collect();
            self.summaries
                .write()
                .unwrap_or_else(|e| e.into_inner())
                .retain(|pane, _| live.contains(pane));
            self.window_names
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .retain(|pane, _| live.contains(pane));
            self.claude.retain(&live);
            self.compaction.retain(&live);
            self.own_writes
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .retain(|pane, _| live.contains(pane));
            self.told
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .retain(|pane, _| live.contains(pane));
            self.facts
                .write()
                .unwrap_or_else(|e| e.into_inner())
                .retain(|pane, _| live.contains(pane));
        }
        self.settle_topics();
        for change in changes {
            self.publish(change);
        }
    }

    /// Adds or replaces the session of one pane and publishes `session.added`
    /// or `session.updated`; nothing when it is unchanged.
    pub fn upsert_session(&self, mut session: SessionInfo) {
        let events = {
            let mut current = self.sessions.write().unwrap_or_else(|e| e.into_inner());
            self.decorate(&mut session);
            match current.iter_mut().find(|s| s.pane_id == session.pane_id) {
                Some(prev) if *prev == session => return,
                Some(prev) => {
                    let replaced =
                        (prev.id != session.id).then(|| self.replaced_event(prev, &session));
                    *prev = session.clone();
                    let mut events: Vec<HubEvent> = replaced.into_iter().collect();
                    events.push(HubEvent::SessionUpdated { session });
                    events
                }
                None => {
                    current.push(session.clone());
                    vec![HubEvent::SessionAdded { session }]
                }
            }
        };
        self.settle_topics();
        for event in events {
            self.publish(event);
        }
    }

    /// Topics that waited in a pane go to the conversations known by now.
    fn settle_topics(&self) {
        if self.labels.any_waiting() {
            self.labels
                .settle(&self.sessions(), crate::resume::now_secs());
        }
    }

    /// Drops the session of one pane and publishes `session.removed`.
    pub fn remove_pane(&self, pane_id: &str) {
        let removed = {
            let mut current = self.sessions.write().unwrap_or_else(|e| e.into_inner());
            current
                .iter()
                .position(|s| s.pane_id == pane_id)
                .map(|i| current.remove(i))
        };
        if let Some(s) = removed {
            self.forget_summary(&s.pane_id);
            self.window_names
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&s.pane_id);
            self.settle_topics();
            self.facts
                .write()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&s.pane_id);
            self.publish(HubEvent::SessionRemoved {
                id: s.id,
                pane_id: s.pane_id,
            });
        }
    }

    /// Applies the pane's transcript summary and the session's own state,
    /// prompt and dialog to its `title`, `last_snippet` and `options`.
    fn decorate(&self, session: &mut SessionInfo) {
        let summaries = self.summaries.read().unwrap_or_else(|e| e.into_inner());
        apply_summary(session, summaries.get(&session.pane_id));
        // The status line or a model switch names the model first; the transcript's is the
        // fallback
        if session.agent == tmux_harness_core::model::AgentKind::Claude
            && let Some(model) = self.claude.model(&session.pane_id)
        {
            session.model = Some(model);
        }
        if session.agent == AgentKind::Agy {
            self.agy.apply_choice(session);
        }
        let facts = self.facts.read().unwrap_or_else(|e| e.into_inner());
        if let Some(facts) = facts.get(&session.pane_id) {
            facts.apply(session);
        }
        session.panels = self
            .panels
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(&session.pane_id)
            .cloned()
            .unwrap_or_default();
        // Claude reports its limit per session (hooks); the others' is the account's
        if session.agent != AgentKind::Claude {
            session.live.limit_hit = self
                .limits
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .get(&session.agent)
                .cloned();
        }
        // A window's name that a hook made Claude's title is not the user's
        let own = summaries.get(&session.pane_id).map(|s| &s.activity);
        let own = own.filter(|_| session.agent == AgentKind::Claude);
        let mut renamed = own.and_then(|a| a.custom_title.as_deref());
        if self.was_window_name(session, renamed) {
            renamed = None;
            if let Some(title) = own.and_then(|a| a.ai_title.clone()) {
                session.title = Some(title);
            }
        }
        self.labels.apply(session, renamed);
        session.live.moving = self.moves.of(session);
        session.live.quick = tmux_harness_core::quick::holds(&session.tmux_session_name);
    }

    /// Notes the name of the session's window, and says whether `title` is one
    /// it has or had.
    fn was_window_name(&self, session: &SessionInfo, title: Option<&str>) -> bool {
        const KEPT: usize = 16;
        if session.agent != AgentKind::Claude {
            return false;
        }
        let mut all = self.window_names.lock().unwrap_or_else(|e| e.into_inner());
        let names = all.entry(session.pane_id.clone()).or_default();
        let name = session.window_name.trim();
        if !name.is_empty() && !names.iter().any(|n| n == name) {
            names.push(name.to_string());
            if names.len() > KEPT {
                names.remove(0);
            }
        }
        title.is_some_and(|title| names.iter().any(|n| n == title))
    }

    /// Publishes the session of the pane when what lies over it has changed.
    pub fn redecorate(&self, pane_id: &str) {
        let changed = {
            let mut current = self.sessions.write().unwrap_or_else(|e| e.into_inner());
            current
                .iter_mut()
                .find(|s| s.pane_id == pane_id)
                .and_then(|s| {
                    let mut next = s.clone();
                    self.decorate(&mut next);
                    (next != *s).then(|| {
                        *s = next.clone();
                        next
                    })
                })
        };
        if let Some(session) = changed {
            self.publish(HubEvent::SessionUpdated { session });
        }
    }

    /// Names or pins a conversation and publishes its sessions that changed.
    pub fn set_label(
        &self,
        id: &str,
        change: &crate::labels::LabelRequest,
        now: u64,
    ) -> std::io::Result<()> {
        let session = self.find(id);
        if let Some(session) = session.as_ref().filter(|s| !crate::labels::nameable(&s.id)) {
            if let Some(topic) = &change.topic {
                self.labels.set_waiting(session, topic);
            }
        } else {
            let title = session.and_then(|s| {
                let all = self.summaries.read().unwrap_or_else(|e| e.into_inner());
                all.get(&s.pane_id)?.activity.custom_title.clone()
            });
            self.labels.set(id, change, title.as_deref(), now)?;
        }
        let changed: Vec<SessionInfo> = {
            let mut current = self.sessions.write().unwrap_or_else(|e| e.into_inner());
            current
                .iter_mut()
                .filter(|s| s.id == id)
                .filter_map(|s| {
                    let mut next = s.clone();
                    self.decorate(&mut next);
                    (next != *s).then(|| {
                        *s = next.clone();
                        next
                    })
                })
                .collect()
        };
        for session in changed {
            self.publish(HubEvent::SessionUpdated { session });
        }
        Ok(())
    }

    /// The usage limit the account of `agent` has reached, if any.
    pub fn agent_limit(&self, agent: AgentKind) -> Option<LimitInfo> {
        self.limits
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(&agent)
            .cloned()
    }

    /// Sets the usage limit the account of `agent` has reached (`None`: it has room) and
    /// publishes the sessions of that agent whose `live.limitHit` changed.
    pub fn set_agent_limit(&self, agent: AgentKind, limit: Option<LimitInfo>) {
        {
            let mut map = self.limits.write().unwrap_or_else(|e| e.into_inner());
            let old = match &limit {
                Some(l) => {
                    // Keep the first `since` while the same limit holds
                    let mut l = l.clone();
                    if let Some(prev) = map.get(&agent) {
                        l.since = prev.since;
                    }
                    map.insert(agent, l)
                }
                None => map.remove(&agent),
            };
            if old.as_ref() == map.get(&agent) {
                return;
            }
        }
        let panes: Vec<String> = self
            .sessions
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .filter(|s| s.agent == agent)
            .map(|s| s.pane_id.clone())
            .collect();
        for pane in panes {
            let updated = {
                let mut current = self.sessions.write().unwrap_or_else(|e| e.into_inner());
                let Some(s) = current.iter_mut().find(|s| s.pane_id == pane) else {
                    continue;
                };
                let mut next = s.clone();
                self.decorate(&mut next);
                if next == *s {
                    continue;
                }
                *s = next.clone();
                next
            };
            self.publish(HubEvent::SessionUpdated { session: updated });
        }
    }

    /// Looks whether another model or effort was chosen in an agy pane, whose transcript names it
    /// only with the next answer.
    pub fn follow_agy_choice(&self, pane_id: &str, transcript: &str) {
        let answered = self
            .summaries
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(pane_id)
            .and_then(|s| s.activity.model.clone());
        if !self.agy.chosen(pane_id, transcript, answered.as_deref()) {
            return;
        }
        let updated = {
            let mut current = self.sessions.write().unwrap_or_else(|e| e.into_inner());
            let Some(s) = current.iter_mut().find(|s| s.pane_id == pane_id) else {
                return;
            };
            let mut next = s.clone();
            // Without an answer the transcript does not say it, and would leave the old one
            if answered.is_none() {
                next.live.effort = None;
            }
            self.decorate(&mut next);
            if next == *s {
                return;
            }
            *s = next.clone();
            next
        };
        self.publish(HubEvent::SessionUpdated { session: updated });
    }

    /// The daemon made the agent write to its transcript just now, which is no sign of work.
    pub fn note_own_write(&self, pane_id: &str) {
        // The record may come a moment after the screen shows what it is about
        let until = std::time::SystemTime::now() + Duration::from_secs(1);
        self.own_writes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(pane_id.to_string(), until);
    }

    /// Whether a transcript last written at `modified` has only what [`Self::note_own_write`] is about.
    pub fn own_write(&self, pane_id: &str, modified: std::time::SystemTime) -> bool {
        self.own_writes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(pane_id)
            .is_some_and(|until| modified <= *until)
    }

    /// What the pane's structured source says, `None` before it said anything
    /// (or after it went away).
    pub fn pane_facts(&self, pane_id: &str) -> Option<AgentFacts> {
        self.facts
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(pane_id)
            .cloned()
    }

    /// Sets what a structured source says about the pane's session (empty
    /// facts: it went away) and publishes `session.updated` when the session
    /// changed. False when the pane has no session.
    pub fn set_pane_facts(&self, pane_id: &str, facts: AgentFacts) -> bool {
        let cleared = facts.is_empty();
        {
            let mut map = self.facts.write().unwrap_or_else(|e| e.into_inner());
            let old = if cleared {
                map.remove(pane_id)
            } else {
                map.insert(pane_id.to_string(), facts.clone())
            };
            if old.as_ref() == Some(&facts) || (old.is_none() && cleared) {
                return true;
            }
        }
        let updated = {
            let mut current = self.sessions.write().unwrap_or_else(|e| e.into_inner());
            let Some(s) = current.iter_mut().find(|s| s.pane_id == pane_id) else {
                self.facts
                    .write()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(pane_id);
                return false;
            };
            let mut next = s.clone();
            if cleared && next.agent != AgentKind::Claude {
                // The facts are not laid over it any more: back to what the
                // rollout and the screen say
                next.live.permission_mode = None;
                next.live.queue_size = None;
                next.live.agent_name = None;
                next.live.effort = None;
                next.live.tokens = None;
            }
            self.decorate(&mut next);
            if next == *s {
                return true;
            }
            *s = next.clone();
            next
        };
        self.publish(HubEvent::SessionUpdated { session: updated });
        true
    }

    /// Applies what Claude's structured channels know to the pane's session (model, limit,
    /// context, cost, mode) and publishes `session.updated` when it changed.
    pub fn refresh_claude(&self, pane_id: &str) {
        let Some(session) = self.find(pane_id) else {
            return;
        };
        if session.agent != tmux_harness_core::model::AgentKind::Claude {
            return;
        }
        let mut live = session.live.clone();
        self.claude.fill_live(pane_id, &mut live);
        let updated = {
            let mut current = self.sessions.write().unwrap_or_else(|e| e.into_inner());
            let Some(s) = current.iter_mut().find(|s| s.pane_id == pane_id) else {
                return;
            };
            let mut next = s.clone();
            next.live = live;
            self.decorate(&mut next);
            if next == *s {
                return;
            }
            *s = next.clone();
            next
        };
        self.publish(HubEvent::SessionUpdated { session: updated });
    }

    fn forget_summary(&self, pane_id: &str) {
        self.summaries
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .remove(pane_id);
    }

    /// Sets what the transcript of a pane's session contributes to its
    /// summary (`None`: nothing yet, or no transcript any more) and publishes
    /// `session.updated` when the session's title, snippet or options changed.
    /// False when the pane has no session.
    pub fn set_pane_summary(&self, pane_id: &str, summary: Option<TranscriptSummary>) -> bool {
        {
            let mut summaries = self.summaries.write().unwrap_or_else(|e| e.into_inner());
            match summary {
                Some(summary) => summaries.insert(pane_id.to_string(), summary),
                None => summaries.remove(pane_id),
            };
        }
        let updated = {
            let mut current = self.sessions.write().unwrap_or_else(|e| e.into_inner());
            let Some(s) = current.iter_mut().find(|s| s.pane_id == pane_id) else {
                self.forget_summary(pane_id);
                return false;
            };
            let mut next = s.clone();
            self.decorate(&mut next);
            if next == *s {
                return true;
            }
            *s = next.clone();
            next
        };
        self.publish(HubEvent::SessionUpdated { session: updated });
        true
    }

    /// Sets the dialog of a known pane's session and publishes
    /// `session.updated` when it changed. False when the pane has no session.
    pub fn set_pane_dialog(&self, pane_id: &str, dialog: Option<Dialog>) -> bool {
        let updated = {
            let mut current = self.sessions.write().unwrap_or_else(|e| e.into_inner());
            let Some(s) = current.iter_mut().find(|s| s.pane_id == pane_id) else {
                return false;
            };
            if s.dialog == dialog {
                return true;
            }
            let mut next = s.clone();
            next.dialog = dialog;
            self.decorate(&mut next);
            *s = next.clone();
            next
        };
        self.publish(HubEvent::SessionUpdated { session: updated });
        true
    }

    /// Sets what the registry learned from the pane (hook status, permission
    /// mode) and publishes `session.updated` when it changed. False when the
    /// pane has no session.
    pub fn set_pane_live(&self, pane_id: &str, mut live: Live) -> bool {
        let updated = {
            let mut current = self.sessions.write().unwrap_or_else(|e| e.into_inner());
            let Some(s) = current.iter_mut().find(|s| s.pane_id == pane_id) else {
                return false;
            };
            // The user's, not the pane's
            (live.pinned, live.renamed) = (s.live.pinned, s.live.renamed);
            live.rank = s.live.rank;
            live.quick = s.live.quick;
            // The conversation's
            live.topic.clone_from(&s.live.topic);
            // The transcript's, which may have moved on since the caller read them
            (live.step, live.last_words) = (s.live.step.clone(), s.live.last_words.clone());
            if s.live == live {
                return true;
            }
            s.live = live;
            s.clone()
        };
        self.publish(HubEvent::SessionUpdated { session: updated });
        true
    }

    /// Sets the state, its start time and the prompt of a known pane's
    /// session and publishes `session.updated` when they changed. False when
    /// the pane has no session.
    pub fn set_pane_state(
        &self,
        pane_id: &str,
        state: Option<String>,
        since: Option<u64>,
        prompt: Option<String>,
    ) -> bool {
        let updated = {
            let mut current = self.sessions.write().unwrap_or_else(|e| e.into_inner());
            let Some(s) = current.iter_mut().find(|s| s.pane_id == pane_id) else {
                return false;
            };
            if s.state == state && s.since == since && s.prompt == prompt {
                return true;
            }
            let mut next = s.clone();
            next.state = state;
            next.since = since;
            next.prompt = prompt;
            self.decorate(&mut next);
            *s = next.clone();
            next
        };
        self.publish(HubEvent::SessionUpdated { session: updated });
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::AgentKind;

    fn session(pane: &str, state: Option<&str>) -> SessionInfo {
        SessionInfo {
            id: format!("claude:pane-{}", pane.trim_start_matches('%')),
            agent: AgentKind::Claude,
            tmux_session: "$1".into(),
            tmux_session_name: "$1".into(),
            window_id: "@1".into(),
            window_index: 0,
            window_name: "w".into(),
            pane_id: pane.into(),
            cwd: "/tmp".into(),
            state: state.map(str::to_string),
            since: None,
            prompt: None,
            transcript_path: String::new(),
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

    fn drain(rx: &mut broadcast::Receiver<HubEvent>) -> Vec<String> {
        let mut out = Vec::new();
        while let Ok(ev) = rx.try_recv() {
            out.push(match ev {
                HubEvent::SessionAdded { session } => format!("added {}", session.pane_id),
                HubEvent::SessionUpdated { session } => format!("updated {}", session.pane_id),
                HubEvent::SessionRemoved { pane_id, .. } => format!("removed {pane_id}"),
                HubEvent::Hook { pane_id, .. } => format!("hook {pane_id}"),
                HubEvent::SessionReplaced { old, new, .. } => format!("replaced {old} {new}"),
                HubEvent::UsageUpdated { .. } => "usage".into(),
                HubEvent::WindowsChanged {} => "windows".into(),
                HubEvent::ShelfChanged { .. } => "shelf".into(),
            });
        }
        out
    }

    #[tokio::test]
    async fn concurrent_rescans_share_a_generation_and_see_pass_outcome() {
        let hub = Arc::new(Hub::new());
        let mut requests = hub.take_rescan_requests().unwrap();
        hub.request_rescan();
        hub.request_rescan();
        requests.changed().await.unwrap();
        assert_eq!(requests.borrow().generation, 2);
        assert_eq!(requests.borrow().interactive, 0);
        let first = tokio::spawn({
            let hub = hub.clone();
            async move { hub.rescan().await }
        });
        requests.changed().await.unwrap();
        let second = tokio::spawn({
            let hub = hub.clone();
            async move { hub.rescan().await }
        });
        requests.changed().await.unwrap();
        let request = *requests.borrow_and_update();
        assert_eq!(request.generation, 4);
        assert_eq!(request.interactive, 4);
        hub.complete_rescan(2, true);
        assert!(!first.is_finished() && !second.is_finished());
        hub.complete_rescan(4, false);
        assert!(!first.await.unwrap());
        assert!(!second.await.unwrap());
        drop(requests);
        assert!(!hub.rescan().await);
    }

    #[test]
    fn a_failed_listing_is_stale_and_no_server_is_an_answer() {
        let tmux = TmuxAnswer::default();
        assert_eq!((tmux.state(), tmux.retry_delay()), (None, None));
        tmux.note(None);
        assert_eq!((tmux.state(), tmux.retry_delay()), (Some("ok"), None));
        let delays: Vec<u64> = (0..6)
            .map(|_| {
                tmux.note(Some(&TmuxError::TimedOut));
                tmux.retry_delay().unwrap().as_secs()
            })
            .collect();
        assert_eq!(delays, [2, 4, 8, 16, 30, 30]);
        assert_eq!(tmux.state(), Some("stale"));
        assert!(tmux.stale_for().is_some());
        tmux.note(Some(&TmuxError::NoServer));
        assert_eq!((tmux.state(), tmux.retry_delay()), (Some("none"), None));
        assert!(tmux.stale_for().is_none());
    }

    #[test]
    fn registry_age_is_unknown_until_the_first_pass() {
        let hub = Hub::new();
        assert!(hub.registry_age().is_none());
        hub.note_registry_progress();
        assert!(hub.registry_age().unwrap() < Duration::from_secs(1));
    }

    #[tokio::test]
    async fn pass_failures_are_counted_without_marking_worker_dead() {
        let hub = Hub::new();
        for _ in 0..2 {
            let failed = tokio::spawn(async { panic!("test failure") }).await;
            hub.note_pass_result("codex", failed);
        }
        assert_eq!(
            hub.pass_failures()["codex"],
            PassFailures {
                total: 2,
                consecutive: 2
            }
        );
        assert_eq!(hub.failures_in_a_row("codex"), 2);
        hub.note_pass_result("codex", Ok(()));
        assert_eq!(hub.failures_in_a_row("codex"), 0);
        assert_eq!(
            hub.pass_failures()["codex"],
            PassFailures {
                total: 2,
                consecutive: 0
            }
        );
        assert!(hub.failed_workers().is_empty());
        hub.note_worker_failure("codex");
        assert_eq!(hub.failed_workers(), ["codex"]);
    }

    #[test]
    fn facts_lay_over_the_session_and_leave_with_the_source() {
        use tmux_harness_core::mode::PermissionMode;
        let hub = Hub::new();
        let mut rx = hub.subscribe();
        let mut s = session("%1", Some("idle"));
        s.agent = AgentKind::Codex;
        s.model = None;
        hub.upsert_session(s);
        drain(&mut rx);

        let facts = AgentFacts {
            queue: Some(2),
            permission_mode: Some(PermissionMode::Plan),
            model: Some("gpt-test".into()),
            ..Default::default()
        };
        assert!(hub.set_pane_facts("%1", facts.clone()));
        assert_eq!(drain(&mut rx), ["updated %1"]);
        let s = hub.find("%1").unwrap();
        assert_eq!(s.live.queue_size, Some(2));
        assert_eq!(s.live.permission_mode, Some(PermissionMode::Plan));
        assert_eq!(s.model.as_deref(), Some("gpt-test"));
        assert_eq!(hub.pane_facts("%1"), Some(facts.clone()));

        // The same facts again: no event. A rebuilt session keeps them.
        hub.set_pane_facts("%1", facts);
        assert!(drain(&mut rx).is_empty());
        let mut rebuilt = session("%1", Some("idle"));
        rebuilt.agent = AgentKind::Codex;
        hub.replace_sessions(vec![rebuilt]);
        assert_eq!(hub.find("%1").unwrap().live.queue_size, Some(2));

        // The source goes away: the session is as without it
        hub.set_pane_facts("%1", AgentFacts::default());
        let s = hub.find("%1").unwrap();
        assert_eq!(
            (s.live.queue_size, s.live.permission_mode, s.model.clone()),
            (None, None, None)
        );
        assert_eq!(hub.pane_facts("%1"), None);
        assert!(!hub.set_pane_facts(
            "%9",
            AgentFacts {
                queue: Some(1),
                ..Default::default()
            }
        ));
        assert_eq!(hub.pane_facts("%9"), None);
    }

    #[test]
    fn an_account_limit_reaches_every_session_of_the_agent() {
        let hub = Hub::new();
        let mut rx = hub.subscribe();
        let mut codex = session("%1", Some("idle"));
        codex.agent = AgentKind::Codex;
        hub.upsert_session(codex);
        hub.upsert_session(session("%2", Some("idle")));
        drain(&mut rx);
        let limit = LimitInfo {
            since: 10,
            detail: None,
            auto_resume: None,
            resets_at: Some(99),
        };
        hub.set_agent_limit(AgentKind::Codex, Some(limit.clone()));
        assert_eq!(drain(&mut rx), ["updated %1"]);
        assert_eq!(hub.find("%1").unwrap().live.limit_hit, Some(limit.clone()));
        assert_eq!(hub.find("%2").unwrap().live.limit_hit, None);
        // The same limit again with a later `since`: nothing new, the first one stays
        hub.set_agent_limit(AgentKind::Codex, Some(LimitInfo { since: 20, ..limit }));
        assert!(drain(&mut rx).is_empty());
        assert_eq!(hub.find("%1").unwrap().live.limit_hit.unwrap().since, 10);
        hub.set_agent_limit(AgentKind::Codex, None);
        assert_eq!(drain(&mut rx), ["updated %1"]);
        assert_eq!(hub.find("%1").unwrap().live.limit_hit, None);
    }

    #[test]
    fn replace_sessions_diffs_by_pane() {
        let hub = Hub::new();
        let mut rx = hub.subscribe();
        hub.replace_sessions(vec![session("%1", None), session("%2", None)]);
        assert_eq!(drain(&mut rx), ["added %1", "added %2"]);
        hub.replace_sessions(vec![session("%1", Some("working")), session("%3", None)]);
        assert_eq!(drain(&mut rx), ["updated %1", "added %3", "removed %2"]);
        hub.replace_sessions(vec![session("%1", Some("working")), session("%3", None)]);
        assert!(drain(&mut rx).is_empty());
    }

    #[test]
    fn a_changed_id_is_announced_and_remembered() {
        let hub = Hub::new();
        let mut rx = hub.subscribe();
        let with_id = |id: &str| SessionInfo {
            id: id.into(),
            ..session("%1", None)
        };
        hub.upsert_session(with_id("opencode:pane-1"));
        hub.upsert_session(with_id("opencode:ses_a"));
        assert_eq!(
            drain(&mut rx),
            [
                "added %1",
                "replaced opencode:pane-1 opencode:ses_a",
                "updated %1"
            ]
        );
        assert_eq!(
            hub.replaced_by("opencode:pane-1").as_deref(),
            Some("opencode:ses_a")
        );
        // Through replace_sessions as well, and chains lead to the last id.
        hub.replace_sessions(vec![with_id("opencode:ses_b")]);
        assert_eq!(
            drain(&mut rx),
            ["replaced opencode:ses_a opencode:ses_b", "updated %1"]
        );
        assert_eq!(
            hub.replaced_by("opencode:pane-1").as_deref(),
            Some("opencode:ses_b")
        );
        // A live id and an unknown id have no successor.
        assert_eq!(hub.replaced_by("opencode:ses_b"), None);
        assert_eq!(hub.replaced_by("opencode:other"), None);
        // An unchanged id announces nothing.
        hub.upsert_session(SessionInfo {
            state: Some("idle".into()),
            ..with_id("opencode:ses_b")
        });
        assert_eq!(drain(&mut rx), ["updated %1"]);
    }

    #[test]
    fn incremental_updates_publish_only_changes() {
        let hub = Hub::new();
        let mut rx = hub.subscribe();
        hub.upsert_session(session("%1", None));
        hub.upsert_session(session("%1", None));
        assert!(!hub.set_pane_state("%9", None, None, None));
        assert!(hub.set_pane_state("%1", Some("waiting".into()), Some(7), Some("ok?".into())));
        assert!(hub.set_pane_state("%1", Some("waiting".into()), Some(7), Some("ok?".into())));
        assert_eq!(hub.find("%1").unwrap().state.as_deref(), Some("waiting"));
        hub.remove_pane("%1");
        hub.remove_pane("%1");
        assert_eq!(drain(&mut rx), ["added %1", "updated %1", "removed %1"]);
    }

    #[test]
    fn a_title_that_is_the_windows_name_gives_way() {
        let hub = Hub::new();
        let window = |name: &str| SessionInfo {
            id: "claude:abc".into(),
            window_name: name.into(),
            ..session("%1", None)
        };
        let titled = |custom: &str, ai: Option<&str>| {
            let mut summary = TranscriptSummary {
                title: Some(custom.into()),
                ..Default::default()
            };
            summary.activity.custom_title = Some(custom.into());
            summary.activity.ai_title = ai.map(str::to_string);
            hub.set_pane_summary("%1", Some(summary));
            hub.find("%1").unwrap().title.unwrap()
        };
        hub.upsert_session(window("web-keys"));
        assert_eq!(titled("web-keys", None), "web-keys");
        assert_eq!(
            titled("web-keys", Some("Keys of the page")),
            "Keys of the page"
        );
        // The window has another name by now, the title follows later
        hub.upsert_session(window("web-fonts"));
        assert_eq!(
            titled("web-keys", Some("Keys of the page")),
            "Keys of the page"
        );
        // The user's own
        assert_eq!(titled("My keys", Some("Keys of the page")), "My keys");

        let topic = |text: &str| crate::labels::LabelRequest {
            topic: Some(text.into()),
            ..Default::default()
        };
        hub.set_label("claude:abc", &topic("Fonts"), 1).unwrap();
        assert_eq!(titled("My keys", None), "Fonts", "the topic is newer");
        assert_eq!(titled("web-fonts", None), "Fonts");
        assert_eq!(titled("My fonts", None), "My fonts", "renamed since");
        hub.set_label("claude:abc", &topic(""), 2).unwrap();
        assert_eq!(titled("web-fonts", None), "web-fonts");

        hub.remove_pane("%1");
        assert!(hub.window_names.lock().unwrap().is_empty());
    }

    #[test]
    fn summary_survives_rescans_and_follows_state() {
        let hub = Hub::new();
        let mut rx = hub.subscribe();
        hub.upsert_session(session("%1", None));
        let summary = TranscriptSummary {
            title: Some("Fix it".into()),
            snippet: Some("Done.".into()),
            last_assistant: Some("Done. Proceed?\n1. Yes please\n2. Not now".into()),
            ..Default::default()
        };
        assert!(hub.set_pane_summary("%1", Some(summary.clone())));
        // Same summary again: no event.
        assert!(hub.set_pane_summary("%1", Some(summary.clone())));
        assert!(!hub.set_pane_summary("%9", Some(summary)));
        let s = hub.find("%1").unwrap();
        assert_eq!(s.title.as_deref(), Some("Fix it"));
        assert_eq!(s.last_snippet.as_deref(), Some("Done."));
        assert_eq!(s.options[0].label, "1 · Yes please");

        // The registry's rescans replace the sessions without a summary.
        hub.replace_sessions(vec![session("%1", None)]);
        assert_eq!(hub.find("%1").unwrap().title.as_deref(), Some("Fix it"));

        // State and prompt changes recompute the options and the snippet.
        hub.set_pane_state("%1", Some("waiting".into()), None, Some("Allow?".into()));
        let s = hub.find("%1").unwrap();
        assert_eq!(s.last_snippet.as_deref(), Some("Allow?"));
        assert_eq!(s.options.len(), 2);
        assert_eq!(drain(&mut rx), ["added %1", "updated %1", "updated %1"]);

        // Gone with the session.
        hub.remove_pane("%1");
        hub.upsert_session(session("%1", None));
        assert_eq!(hub.find("%1").unwrap().title, None);
    }
}

#[cfg(test)]
mod compaction_tests {
    use super::*;

    #[test]
    fn pre_compact_marks_the_pane_until_the_compaction_ends() {
        let c = Compaction::default();
        let ev = |name: &str| serde_json::json!({"hook_event_name": name});
        assert!(!c.is_active("%1"));
        c.on_hook("%1", &ev("PreCompact"));
        assert!(c.is_active("%1") && !c.is_active("%2"));
        c.on_hook("%1", &ev("PreToolUse"));
        assert!(c.is_active("%1"));
        c.on_hook(
            "%1",
            &serde_json::json!({"hook_event_name": "SessionStart", "source": "compact"}),
        );
        assert!(!c.is_active("%1"));
        c.on_hook("%1", &ev("PreCompact"));
        c.on_hook("%1", &ev("Stop"));
        assert!(!c.is_active("%1"));
    }

    #[test]
    fn an_automatic_compaction_is_prepared_long_before_it_happens() {
        let c = Compaction::default();
        let auto = serde_json::json!({"hook_event_name": "PreCompact", "trigger": "auto"});
        c.on_hook("%1", &auto);
        assert!(!c.compacting("%1", false), "the turn goes on");
        assert!(c.compacting("%1", true), "it waits for the summary");
        // The turn may end meanwhile
        c.on_hook("%1", &serde_json::json!({"hook_event_name": "Stop"}));
        assert!(!c.compacting("%1", false) && c.compacting("%1", true));
        c.on_hook("%1", &serde_json::json!({"hook_event_name": "PostCompact"}));
        assert!(!c.compacting("%1", true));
        // `/compact` starts at once
        c.on_hook(
            "%1",
            &serde_json::json!({"hook_event_name": "PreCompact", "trigger": "manual"}),
        );
        assert!(c.compacting("%1", false));
    }

    #[test]
    fn the_screen_is_the_fallback_for_panes_without_hooks() {
        let c = Compaction::default();
        assert!(c.compacting("%1", true));
        assert!(!c.compacting("%1", false));
        // Other hooks say nothing about compaction hooks: a session started before PreCompact
        // was configured still shows the screen's spinner
        c.on_hook("%1", &serde_json::json!({"hook_event_name": "PreToolUse"}));
        assert!(c.compacting("%1", true));
        // Once a compaction hook arrived the screen is not asked
        c.on_hook("%1", &serde_json::json!({"hook_event_name": "PreCompact"}));
        assert!(c.compacting("%1", false));
        c.on_hook("%1", &serde_json::json!({"hook_event_name": "PostCompact"}));
        assert!(!c.compacting("%1", true));
    }
}
