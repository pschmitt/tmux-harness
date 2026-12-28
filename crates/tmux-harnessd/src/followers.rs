//! Shared watchers: what an open chat connection needs from the outside world,
//! computed once per transcript and once per pane however many clients look.
//!
//! - [`Followers`] keeps one [`TranscriptParser`] per followed transcript, one
//!   `notify` watcher for the whole daemon (parent directories, refcounted) and
//!   broadcasts the newly parsed items.
//! - [`PaneWatchers`] runs one screen poller per pane, only while somebody
//!   subscribes, and publishes the scraped state only when it changes.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::{Duration, Instant};

use notify::{EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use tokio::sync::{Notify, broadcast, watch};
use tokio::task::AbortHandle;
use tokio::time::MissedTickBehavior;

use tmux_harness_core::gate::CaptureGate;
use tmux_harness_core::send_now::{self, SendNow, TakeBack};

use crate::activity::Activity;
use crate::hub::{Hub, HubEvent};
use crate::images::ImageStore;
use crate::model::{AgentKind, ChatItem, Dialog, PendingAttachment};
use crate::registry::SAFETY_REFRESH;
use crate::screens::{Capture, Want};
use crate::supervise::until_done;
use crate::tmux;
use crate::transcript::TranscriptParser;

/// How many items a fresh connection (offset 0) gets as backlog.
pub const BACKLOG: usize = 50;
/// A watch that could not be set up (directory not there yet) is retried this
/// often; a missed inotify event costs at most `NET_EVERY` times as long.
const FALLBACK_INTERVAL: Duration = Duration::from_secs(5);
/// A followed pane counts as active this long after its last output (or a
/// send): it is captured every [`PANE_POLL_INTERVAL`] meanwhile.
const ACTIVE_FOR: Duration = Duration::from_secs(10);
/// The missed-event net runs every this many fallback ticks.
const NET_EVERY: u32 = 6;
/// Screen capture cadence of an active followed pane.
const PANE_POLL_INTERVAL: Duration = Duration::from_millis(750);
/// The age of a screen the chat view accepts of an active pane: a little
/// under [`PANE_POLL_INTERVAL`], so that a tick that comes a bit early still
/// captures.
const FOLLOW_AGE: Duration = Duration::from_millis(600);
/// History lines of the capture the draft and the dialogs are read from.
const SCRAPE_ROWS: u32 = 30;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

// ---------------------------------------------------------------------------
// Transcript followers
// ---------------------------------------------------------------------------

/// What a new subscriber gets before the live updates.
#[derive(Clone, Copy, Debug)]
pub enum Replay {
    /// The last `n` items (a fresh connection).
    Last(usize),
    /// Every item produced by lines that end after this byte offset (a
    /// reconnect, lossless like `TranscriptParser::read_new_after`).
    After(u64),
    /// Every item.
    All,
    /// Nothing; live updates only.
    Nothing,
}

/// Items parsed since the previous update, and the transcript offset after them.
#[derive(Clone, Debug)]
pub struct Update {
    pub items: Vec<ChatItem>,
    pub offset: u64,
}

/// Identity of a followed transcript. OpenCode sessions share one database, so
/// its session id is part of the key; for the JSONL agents the path says it all.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct FollowKey {
    path: PathBuf,
    session: Option<String>,
}

impl FollowKey {
    pub fn new(kind: AgentKind, path: &Path, session_id: &str) -> Self {
        let session = (kind == AgentKind::Opencode)
            .then(|| raw_session_id(session_id))
            .flatten();
        Self {
            path: path.to_path_buf(),
            session,
        }
    }
}

/// The session id as the parser stores it, or `None` for ids the parser
/// ignores (empty, or the `pane-` placeholders of agents without a session).
pub fn raw_session_id(session_id: &str) -> Option<String> {
    let raw = session_id.split_once(':').map_or(session_id, |(_, r)| r);
    (!raw.is_empty() && !raw.starts_with("pane-")).then(|| raw.to_string())
}

/// A parser for that file; one of Claude's subagents has only sidechain records.
pub(crate) fn parser(
    kind: AgentKind,
    path: &Path,
    session_id: &str,
    images: &ImageStore,
) -> TranscriptParser {
    let sidechain = kind == AgentKind::Claude
        && path.parent().and_then(Path::file_name) == Some("subagents".as_ref());
    TranscriptParser::new(kind, images.clone())
        .with_session_id(session_id)
        .with_sidechain(sidechain)
}

struct Follower {
    key: FollowKey,
    kind: AgentKind,
    session_id: String,
    images: ImageStore,
    parser: Mutex<TranscriptParser>,
    updates: broadcast::Sender<Update>,
    /// The model and tasks the transcript tells of; changes without items
    /// (a task's end is a record of no chat item) are published here.
    activity: watch::Sender<Activity>,
    /// Set by the directory watcher.
    wake: Notify,
    stop: Notify,
}

impl Follower {
    /// Reads what was appended and broadcasts it. Called with the parser lock
    /// held, so a subscriber attaching under the same lock sees every item
    /// exactly once: in its replay or on its receiver.
    fn advance(&self, parser: &mut TranscriptParser) {
        // Truncated or rotated: start over, so that everything in the new
        // content is emitted (the parser would only emit past the old offset).
        if self.kind != AgentKind::Opencode
            && std::fs::metadata(&self.key.path).is_ok_and(|m| m.len() < parser.byte_offset)
        {
            *parser = self::parser(self.kind, &self.key.path, &self.session_id, &self.images);
        }
        if let Ok(items) = parser.read_new(&self.key.path)
            && !items.is_empty()
        {
            let _ = self.updates.send(Update {
                items,
                offset: parser.byte_offset,
            });
        }
        let activity = parser.activity.activity();
        self.activity.send_if_modified(|current| {
            let changed = current != activity;
            if changed {
                current.clone_from(activity);
            }
            changed
        });
    }

    fn attach(&self, replay: Replay) -> Attached {
        let mut parser = lock(&self.parser);
        self.advance(&mut parser);
        let rx = self.updates.subscribe();
        let offset = parser.byte_offset;
        let items = match replay {
            Replay::Last(n) => parser.items[parser.items.len().saturating_sub(n)..].to_vec(),
            Replay::All => parser.items.clone(),
            Replay::Nothing => Vec::new(),
            Replay::After(after) if after >= offset => Vec::new(),
            Replay::After(after) => {
                // Items can change in place (a tool call completing), so which
                // ones changed after an offset only a parse from byte 0 knows.
                // Only a reconnect that missed something pays for it.
                let mut fresh =
                    self::parser(self.kind, &self.key.path, &self.session_id, &self.images);
                fresh
                    .read_new_after(&self.key.path, after)
                    .unwrap_or_default()
            }
        };
        Attached {
            items,
            offset,
            rx,
            activity: self.activity.subscribe(),
        }
    }
}

struct Attached {
    items: Vec<ChatItem>,
    offset: u64,
    rx: broadcast::Receiver<Update>,
    activity: watch::Receiver<Activity>,
}

#[derive(Default)]
struct Registry {
    followers: HashMap<FollowKey, FollowerEntry>,
    dirs: HashMap<PathBuf, DirWatch>,
    watcher: Option<RecommendedWatcher>,
}

struct FollowerEntry {
    follower: Arc<Follower>,
    refs: usize,
}

struct DirWatch {
    refs: usize,
    watching: bool,
}

struct Shared {
    images: ImageStore,
    registry: Mutex<Registry>,
}

impl Shared {
    /// Wakes the followers of the files an event touched.
    fn wake(&self, paths: &[PathBuf]) {
        let registry = lock(&self.registry);
        for path in paths {
            let (Some(dir), Some(name)) =
                (path.parent(), path.file_name().and_then(|n| n.to_str()))
            else {
                continue;
            };
            for (key, entry) in &registry.followers {
                let target = key.path.file_name().and_then(|n| n.to_str());
                // `starts_with` also matches SQLite's `-wal` next to its database.
                if key.path.parent() == Some(dir) && target.is_some_and(|t| name.starts_with(t)) {
                    entry.follower.wake.notify_one();
                }
            }
        }
    }

    /// Sets up the daemon's watcher if needed and watches `dir`.
    fn watch_dir(self: &Arc<Self>, registry: &mut Registry, dir: &Path) {
        if registry.watcher.is_none() {
            let weak: Weak<Shared> = Arc::downgrade(self);
            // The watcher's event thread never takes the registry lock: we
            // hold it while (un)watching, and notify's `unwatch` waits for that
            // thread, so a callback that locked it deadlocked both. Events go
            // to a thread of their own, which ends with the watcher (its
            // sender lives in the callback).
            let (tx, rx) = std::sync::mpsc::channel::<Vec<PathBuf>>();
            let spawned = std::thread::Builder::new()
                .name("harness-wake".into())
                .spawn(move || {
                    while let Ok(paths) = rx.recv() {
                        let Some(shared) = weak.upgrade() else {
                            break;
                        };
                        shared.wake(&paths);
                    }
                });
            if let Err(e) = spawned {
                tracing::warn!("cannot start the file watcher thread: {e}");
            } else {
                // Only Modify and Create wake a follower, never Access, Open
                // or Close: reading the transcript would feed back on itself.
                registry.watcher =
                    notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
                        let Ok(event) = res else {
                            return;
                        };
                        if matches!(event.kind, EventKind::Modify(_) | EventKind::Create(_)) {
                            let _ = tx.send(event.paths);
                        }
                    })
                    .inspect_err(|e| tracing::warn!("cannot create the file watcher: {e}"))
                    .ok();
            }
        }
        let ok = registry
            .watcher
            .as_mut()
            .is_some_and(|w| w.watch(dir, RecursiveMode::NonRecursive).is_ok());
        if let Some(d) = registry.dirs.get_mut(dir) {
            d.watching = ok;
        }
    }

    /// Retries the directories that could not be watched when they were added.
    /// True when some directory was still unwatched.
    fn retry_watches(self: &Arc<Self>) -> bool {
        let mut registry = lock(&self.registry);
        let pending: Vec<PathBuf> = registry
            .dirs
            .iter()
            .filter(|(_, d)| !d.watching)
            .map(|(p, _)| p.clone())
            .collect();
        let any = !pending.is_empty();
        for dir in pending {
            self.watch_dir(&mut registry, &dir);
        }
        any
    }

    fn release(&self, key: &FollowKey) {
        let mut registry = lock(&self.registry);
        let Some(entry) = registry.followers.get_mut(key) else {
            return;
        };
        entry.refs -= 1;
        if entry.refs > 0 {
            return;
        }
        if let Some(entry) = registry.followers.remove(key) {
            entry.follower.stop.notify_one();
        }
        let Some(dir) = key.path.parent().map(Path::to_path_buf) else {
            return;
        };
        if let Some(d) = registry.dirs.get_mut(&dir) {
            d.refs -= 1;
            if d.refs == 0 {
                registry.dirs.remove(&dir);
                if let Some(w) = registry.watcher.as_mut() {
                    let _ = w.unwatch(&dir);
                }
            }
        }
        if registry.dirs.is_empty() {
            registry.watcher = None;
        }
    }
}

/// The transcript followers of the daemon. Cheap to clone.
#[derive(Clone)]
pub struct Followers {
    shared: Arc<Shared>,
}

/// Releases the follower when the last subscription of it goes.
struct Guard {
    shared: Arc<Shared>,
    key: FollowKey,
}

impl Drop for Guard {
    fn drop(&mut self) {
        self.shared.release(&self.key);
    }
}

/// A live view of one transcript: [`replay`](Self::replay) first, then
/// [`recv`](Self::recv) for what is appended. Dropping it unsubscribes.
pub struct Subscription {
    /// Items to send before the live updates; taken by the caller.
    pub replay: Vec<ChatItem>,
    /// The transcript offset the replay is current up to.
    pub offset: u64,
    /// The model and tasks; `borrow()` is current, `changed()` waits for the
    /// next change.
    pub activity: watch::Receiver<Activity>,
    rx: broadcast::Receiver<Update>,
    follower: Arc<Follower>,
    needs_resync: bool,
    _guard: Guard,
}

impl Subscription {
    /// The next update. A subscriber that fell behind gets one update with
    /// everything it missed, like a reconnect with its last offset would.
    /// Cancel safe.
    pub async fn recv(&mut self) -> Update {
        loop {
            if self.needs_resync {
                let follower = self.follower.clone();
                let after = self.offset;
                let attached =
                    tokio::task::spawn_blocking(move || follower.attach(Replay::After(after)))
                        .await;
                if let Ok(a) = attached {
                    self.rx = a.rx;
                    self.needs_resync = false;
                    self.offset = a.offset;
                    return Update {
                        items: a.items,
                        offset: a.offset,
                    };
                }
                continue;
            }
            match self.rx.recv().await {
                Ok(update) => {
                    self.offset = update.offset;
                    return update;
                }
                Err(broadcast::error::RecvError::Lagged(_)) => self.needs_resync = true,
                // The sender lives as long as `follower`, which we hold.
                Err(broadcast::error::RecvError::Closed) => std::future::pending().await,
            }
        }
    }
}

impl Followers {
    pub fn new(images: ImageStore) -> Self {
        Self {
            shared: Arc::new(Shared {
                images,
                registry: Mutex::new(Registry::default()),
            }),
        }
    }

    /// Subscribes to a transcript, starting its follower if nobody follows it
    /// yet. The file does not have to exist: the follower picks it up when it
    /// appears. Returns `None` for an empty path.
    pub async fn follow(
        &self,
        kind: AgentKind,
        path: &Path,
        session_id: &str,
        replay: Replay,
    ) -> Option<Subscription> {
        if path.as_os_str().is_empty() {
            return None;
        }
        let key = FollowKey::new(kind, path, session_id);
        let follower = {
            let mut registry = lock(&self.shared.registry);
            match registry.followers.get_mut(&key) {
                Some(entry) => {
                    entry.refs += 1;
                    entry.follower.clone()
                }
                None => {
                    let follower = Arc::new(Follower {
                        key: key.clone(),
                        kind,
                        session_id: session_id.to_string(),
                        images: self.shared.images.clone(),
                        parser: Mutex::new(parser(kind, path, session_id, &self.shared.images)),
                        updates: broadcast::channel(256).0,
                        activity: watch::channel(Activity::default()).0,
                        wake: Notify::new(),
                        stop: Notify::new(),
                    });
                    registry.followers.insert(
                        key.clone(),
                        FollowerEntry {
                            follower: follower.clone(),
                            refs: 1,
                        },
                    );
                    let (f, shared) = (follower.clone(), Arc::downgrade(&self.shared));
                    tokio::spawn(until_done("follower", move || {
                        run_follower(f.clone(), shared.clone())
                    }));
                    if let Some(dir) = key.path.parent() {
                        let dir = dir.to_path_buf();
                        let fresh = !registry.dirs.contains_key(&dir);
                        registry
                            .dirs
                            .entry(dir.clone())
                            .or_insert(DirWatch {
                                refs: 0,
                                watching: false,
                            })
                            .refs += 1;
                        // Followers sharing a directory share its watch.
                        if fresh {
                            self.shared.watch_dir(&mut registry, &dir);
                        }
                    }
                    follower
                }
            }
        };
        let guard = Guard {
            shared: self.shared.clone(),
            key,
        };
        let f = follower.clone();
        let a = tokio::task::spawn_blocking(move || f.attach(replay))
            .await
            .ok()?;
        Some(Subscription {
            replay: a.items,
            offset: a.offset,
            activity: a.activity,
            rx: a.rx,
            follower,
            needs_resync: false,
            _guard: guard,
        })
    }

    /// Runs `f` on the items parsed so far and the offset after them, from the
    /// live follower when there is one, else from a one-off parse.
    pub async fn snapshot<R: Send + 'static>(
        &self,
        kind: AgentKind,
        path: &Path,
        session_id: &str,
        f: impl FnOnce(&[ChatItem], u64) -> R + Send + 'static,
    ) -> Option<R> {
        let key = FollowKey::new(kind, path, session_id);
        let live = lock(&self.shared.registry)
            .followers
            .get(&key)
            .map(|e| e.follower.clone());
        let images = self.shared.images.clone();
        let path = path.to_path_buf();
        let session_id = session_id.to_string();
        tokio::task::spawn_blocking(move || match live {
            Some(follower) => {
                let mut parser = lock(&follower.parser);
                follower.advance(&mut parser);
                f(&parser.items, parser.byte_offset)
            }
            None => {
                let mut parser = parser(kind, &path, &session_id, &images);
                let _ = parser.read_new(&path);
                f(&parser.items, parser.byte_offset)
            }
        })
        .await
        .ok()
    }

    #[cfg(test)]
    fn follower_count(&self) -> usize {
        lock(&self.shared.registry).followers.len()
    }

    #[cfg(test)]
    fn watched_dirs(&self) -> usize {
        lock(&self.shared.registry).dirs.len()
    }

    #[cfg(test)]
    fn has_watcher(&self) -> bool {
        lock(&self.shared.registry).watcher.is_some()
    }
}

async fn run_follower(follower: Arc<Follower>, shared: Weak<Shared>) {
    let mut fallback = tokio::time::interval(FALLBACK_INTERVAL);
    fallback.set_missed_tick_behavior(MissedTickBehavior::Skip);
    let mut ticks = 0u32;
    loop {
        tokio::select! {
            biased;
            _ = follower.stop.notified() => break,
            _ = follower.wake.notified() => {}
            _ = fallback.tick() => {
                // Watches that are in place deliver every change by inotify:
                // the stat of the transcript is only a net for a missed event,
                // so it runs every sixth tick, or at once when a watch had to
                // be retried.
                ticks = ticks.wrapping_add(1);
                let retried = shared.upgrade().is_some_and(|s| s.retry_watches());
                if !retried && !ticks.is_multiple_of(NET_EVERY) {
                    continue;
                }
            }
        }
        let f = follower.clone();
        // A stat when nothing changed; never opens the file then.
        let _ = tokio::task::spawn_blocking(move || {
            let mut parser = lock(&f.parser);
            f.advance(&mut parser);
        })
        .await;
    }
}

// ---------------------------------------------------------------------------
// Pane pollers
// ---------------------------------------------------------------------------

/// What is scraped from a pane, as published by its poller.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PaneView {
    /// False until the first poll finished.
    pub polled: bool,
    pub state: Option<String>,
    pub prompt: Option<String>,
    pub modal: Option<String>,
    /// The approval or choice dialog open in the pane.
    pub dialog: Option<Dialog>,
    pub pane_error: Option<String>,
    pub draft: Option<String>,
    pub attachments: Vec<PendingAttachment>,
    /// The agent holds queued prompts.
    pub queued: bool,
    /// How many, when a structured source says (Codex, OpenCode); 0 when
    /// none or unknown.
    pub queue_size: u32,
    /// What the queued prompts say, oldest first, as far as a structured source tells.
    pub queue: Vec<String>,
    /// How queued prompts can be handed to the running turn, when some can.
    pub send_now: Option<SendNow>,
    /// Which queued prompts can be taken back to edit them, when some can.
    pub take_back: Option<TakeBack>,
    /// A foreground command can be moved to the background (Claude).
    pub can_background: bool,
    /// The agent compacts the conversation (Claude: the `PreCompact` hook; the spinner line only
    /// for a pane without hooks).
    pub compacting: bool,
}

impl PaneView {
    /// The agent state clients see: an open dialog means the agent waits for
    /// an answer, also when no hook said so (a session that started before
    /// the hooks were installed).
    pub fn effective_state(&self) -> Option<String> {
        waiting_if_dialog(self.state.as_deref(), self.dialog.is_some())
    }
}

/// `state`, or `waiting` when a dialog is open and the state is not already
/// `waiting` or `error`.
pub fn waiting_if_dialog(state: Option<&str>, dialog_open: bool) -> Option<String> {
    match state {
        Some("waiting" | "error") => state.map(str::to_string),
        _ if dialog_open => Some("waiting".into()),
        _ => state.map(str::to_string),
    }
}

struct PaneEntry {
    rx: watch::Receiver<PaneView>,
    refs: usize,
    task: AbortHandle,
}

struct PaneShared {
    images: ImageStore,
    hub: Arc<Hub>,
    panes: Mutex<HashMap<String, PaneEntry>>,
    /// The one task that captures the followed panes (see [`tick_panes`]);
    /// runs while any pane is followed.
    ticker: Mutex<Option<AbortHandle>>,
}

/// The pane pollers of the daemon: one per pane with subscribers. Cheap to clone.
#[derive(Clone)]
pub struct PaneWatchers {
    shared: Arc<PaneShared>,
}

pub struct PaneSub {
    pub rx: watch::Receiver<PaneView>,
    shared: Arc<PaneShared>,
    pane_id: String,
}

impl Drop for PaneSub {
    fn drop(&mut self) {
        let mut panes = lock(&self.shared.panes);
        if let Some(entry) = panes.get_mut(&self.pane_id) {
            entry.refs -= 1;
            if entry.refs == 0
                && let Some(entry) = panes.remove(&self.pane_id)
            {
                entry.task.abort();
                self.shared.hub.set_followed(&self.pane_id, false);
            }
            if panes.is_empty() {
                if let Some(ticker) = lock(&self.shared.ticker).take() {
                    ticker.abort();
                }
                self.shared.hub.screens.set_standing(HashMap::new());
                self.shared.hub.screens.set_driving(None);
            }
        }
    }
}

impl PaneWatchers {
    pub fn new(images: ImageStore, hub: Arc<Hub>) -> Self {
        Self {
            shared: Arc::new(PaneShared {
                images,
                hub,
                panes: Mutex::new(HashMap::new()),
                ticker: Mutex::new(None),
            }),
        }
    }

    /// Subscribes to a pane, starting its poller if nobody polls it yet. The
    /// returned view is already populated.
    pub async fn watch(&self, pane_id: &str) -> PaneSub {
        let mut rx = {
            let mut panes = lock(&self.shared.panes);
            match panes.get_mut(pane_id) {
                Some(entry) => {
                    entry.refs += 1;
                    entry.rx.clone()
                }
                None => {
                    let (tx, rx) = watch::channel(PaneView::default());
                    self.shared.hub.set_followed(pane_id, true);
                    if panes.is_empty() {
                        let hub = self.shared.hub.clone();
                        let ticker = until_done("screens", move || tick_panes(hub.clone()));
                        *lock(&self.shared.ticker) = Some(tokio::spawn(ticker).abort_handle());
                    }
                    let (pane, images) = (pane_id.to_string(), self.shared.images.clone());
                    let hub = self.shared.hub.clone();
                    let task = tokio::spawn(until_done("pane", move || {
                        poll_pane(pane.clone(), images.clone(), hub.clone(), tx.clone())
                    }))
                    .abort_handle();
                    panes.insert(
                        pane_id.to_string(),
                        PaneEntry {
                            rx: rx.clone(),
                            refs: 1,
                            task,
                        },
                    );
                    rx
                }
            }
        };
        let sub = PaneSub {
            rx: rx.clone(),
            shared: self.shared.clone(),
            pane_id: pane_id.to_string(),
        };
        let _ = tokio::time::timeout(Duration::from_secs(3), rx.wait_for(|v| v.polled)).await;
        sub
    }

    /// The current view of a pane that somebody is polling anyway.
    pub fn peek(&self, pane_id: &str) -> Option<PaneView> {
        let panes = lock(&self.shared.panes);
        let view = panes.get(pane_id)?.rx.borrow().clone();
        view.polled.then_some(view)
    }

    #[cfg(test)]
    fn poller_count(&self) -> usize {
        lock(&self.shared.panes).len()
    }
}

/// What the pane's capture says (nothing, when it could not be captured).
fn snapshot_of(capture: Option<&Capture>, images: &ImageStore) -> tmux::PaneSnapshot {
    match capture {
        Some(c) => tmux::snapshot_from_capture_at(
            c.raw_rows(SCRAPE_ROWS),
            c.cursor,
            (None, None),
            true,
            images,
        ),
        None => tmux::PaneSnapshot::empty(),
    }
}

/// Publishes what changed in the view: the screen's snapshot combined with
/// what the hub knows (a pending hook request, a backend's dialog).
fn publish(pane_id: &str, snap: &tmux::PaneSnapshot, hub: &Hub, tx: &watch::Sender<PaneView>) {
    let hook_dialog = hub.permissions.dialog(pane_id);
    let flags = structured_flags(pane_id, snap, hub);
    tx.send_if_modified(|view| {
        // A structured backend's dialog replaces the screen's;
        // a pending hook request is the same dialog, structured.
        let dialog = if hub.is_backend(pane_id) {
            hub.find(pane_id).and_then(|s| s.dialog)
        } else {
            hook_dialog
                .or_else(|| hub.agy.question(pane_id))
                .or_else(|| {
                    let seen = snap.dialog.clone()?.with_content_id();
                    Some(hub.permissions.complete(pane_id, seen))
                })
                .or_else(|| hub.agy.block(pane_id))
        };
        // A dialog stands in the place of the composer: what looks like one is a line of the chat
        let composer = dialog.is_none();
        let next = PaneView {
            polled: true,
            state: view.state.clone(),
            prompt: view.prompt.clone(),
            modal: snap.modal.clone(),
            dialog,
            pane_error: screen_pane_error(pane_id, snap, hub),
            draft: snap.draft.clone().filter(|_| composer),
            attachments: if composer {
                snap.attachments.clone()
            } else {
                Vec::new()
            },
            queued: flags.queue_size > 0,
            queue_size: flags.queue_size,
            queue: flags.queue,
            send_now: flags.send_now,
            take_back: flags.take_back,
            can_background: flags.can_background,
            compacting: hub.compaction.compacting(pane_id, snap.compacting),
        };
        let changed = *view != next;
        *view = next;
        changed
    });
}

/// The queue and `canBackground` of a pane: Claude's structured channels first (the
/// transcript's `queue-operation` records; the hooks' `PreToolUse` and `PostToolUse` of a
/// foreground call), agy's files (`agy_queue`), the screen's hints (`snap`) for what has none (a
/// session without hooks or transcript).
/// The screen's error line, where no structured channel has it. Claude's API errors and usage
/// limits come from its transcript and the `StopFailure` hook, Codex's from its rollout,
/// OpenCode's from its database, agy's from the `ERROR_MESSAGE` steps of its transcript (the
/// usage limit also from its log); for them only a retry line ("Retrying in 12s · attempt 3/10")
/// is taken from the screen, the one thing none of them records. Everything else on their
/// screen is the agent's prose, which may well talk about usage limits.
fn screen_pane_error(pane_id: &str, snap: &tmux::PaneSnapshot, hub: &Hub) -> Option<String> {
    let line = snap.pane_error.as_ref()?;
    let structured = hub
        .find(pane_id)
        .is_some_and(|s| !s.transcript_path.is_empty());
    if structured && !tmux_harness_core::tmux::is_retry_line(line) {
        return None;
    }
    Some(line.clone())
}

#[derive(Debug, PartialEq)]
struct Flags {
    queue_size: u32,
    queue: Vec<String>,
    send_now: Option<SendNow>,
    take_back: Option<TakeBack>,
    can_background: bool,
}

/// Whether the agent's own key takes its queue back. Only prompts that a structured source names:
/// what cannot be read back whole stays where it is.
fn keyed_take_back(agent: AgentKind, transcript: &str, queue: &[String]) -> Option<TakeBack> {
    (!queue.is_empty() && send_now::take_back_key(agent, transcript).is_ok())
        .then_some(TakeBack::All)
}

/// What the agent's own key does with its queue: nothing when none is bound or Enter sends at
/// once anyway. Reads the configuration only while something waits, and only when it changed.
fn keyed_send_now(agent: AgentKind, transcript: &str, waiting: u32) -> Option<SendNow> {
    if waiting == 0 || !send_now::now_key(agent, transcript).is_ok_and(|k| !k.immediate) {
        return None;
    }
    Some(SendNow::All {
        interrupts: agent == AgentKind::Claude,
    })
}

fn structured_flags(pane_id: &str, snap: &tmux::PaneSnapshot, hub: &Hub) -> Flags {
    let screen = || Flags {
        queue_size: u32::from(snap.queued),
        queue: Vec::new(),
        send_now: None,
        take_back: None,
        can_background: snap.can_background,
    };
    let session = hub.find(pane_id);
    if let Some(s) = session.as_ref().filter(|s| s.agent == AgentKind::Agy) {
        hub.follow_agy_choice(pane_id, &s.transcript_path);
        let queue = hub.agy.queued(pane_id, &s.transcript_path, snap.queued);
        let mut flags = screen();
        flags.queue_size = flags.queue_size.max(queue.len() as u32);
        flags.queue = queue;
        flags.send_now = keyed_send_now(s.agent, &s.transcript_path, flags.queue_size);
        flags.take_back = keyed_take_back(s.agent, &s.transcript_path, &flags.queue);
        return flags;
    }
    let Some(session) = session.filter(|s| s.agent == AgentKind::Claude) else {
        // Codex's queue and OpenCode's inbox and foreground tools, through the facts laid over
        // the session (see `AgentFacts`)
        if let Some(facts) = hub.pane_facts(pane_id) {
            return Flags {
                queue_size: facts.queue.unwrap_or_else(|| u32::from(snap.queued)),
                queue: facts.queued,
                send_now: facts
                    .queued_ids
                    .iter()
                    .any(Option::is_some)
                    .then_some(SendNow::Each {
                        ids: facts.queued_ids,
                    }),
                take_back: facts
                    .take_ids
                    .iter()
                    .any(Option::is_some)
                    .then_some(TakeBack::Each {
                        ids: facts.take_ids,
                    }),
                can_background: facts.can_background,
            };
        }
        // Screen fallback: the agent's backend is not attached
        return screen();
    };
    let mut flags = screen();
    // Screen fallback while the transcript cannot be read
    if let Some(queue) = hub.claude.queued(pane_id, &session.transcript_path) {
        flags.queue_size = queue.len() as u32;
        flags.queue = queue;
    }
    flags.send_now = keyed_send_now(session.agent, &session.transcript_path, flags.queue_size);
    flags.take_back = keyed_take_back(session.agent, &session.transcript_path, &flags.queue);
    // The hooks say when a command runs; its hint may be scrolled away, cut off or folded into
    // "Running 4 commands". One that still waits for its approval does not run yet. Without tool
    // hooks (`None`) the screen alone decides
    if let Some(running) = hub.claude.foreground(pane_id) {
        let asks = snap.dialog.is_some() || hub.permissions.pending(pane_id);
        let settled = hub.claude.can_background(pane_id) == Some(true);
        flags.can_background = !running.is_empty() && !asks && (settled || snap.can_background);
    }
    flags
}

fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// Whether the pane showed output lately (the registry's listing says) or
/// something was just sent to a pane.
fn pane_active(hub: &Hub, pane_id: &str) -> bool {
    hub.nudged()
        || hub
            .stamp(pane_id)
            .is_some_and(|s| s.activity + ACTIVE_FOR.as_secs() >= unix_now())
}

/// Captures the followed panes, all of them in one `tmux` process per tick,
/// through the hub's screen cache (see `screens`): a pane that is active (see
/// [`pane_active`]) every [`PANE_POLL_INTERVAL`]; once it is quiet only when
/// the registry's listing says the screen changed, and as a safety net every
/// [`SAFETY_REFRESH`]: an idle pane costs nothing. Where no registry
/// publishes stamps (unit tests) every pane is captured every
/// [`PANE_POLL_INTERVAL`].
///
/// The active panes are also handed to the cache as standing wants, so that
/// the registry's own captures take them along instead of starting a process
/// of their own, and a capture the registry just made is not taken again.
async fn tick_panes(hub: Arc<Hub>) {
    let mut stamps = hub.subscribe_stamps();
    let mut gate = CaptureGate::new(SAFETY_REFRESH);
    loop {
        let panes = hub.followed_panes();
        let (unix, now, live) = (unix_now(), Instant::now(), hub.stamps_live());
        gate.retain(|p| panes.iter().any(|q| q == p));
        let (mut wants, mut standing, mut any_fast) = (Vec::new(), HashMap::new(), false);
        for pane in &panes {
            let fast = !live || pane_active(&hub, pane);
            any_fast |= fast;
            if fast {
                standing.insert(pane.clone(), FOLLOW_AGE);
            }
            if fast || gate.due(pane, hub.stamp(pane).as_ref(), now) {
                wants.push(Want::new(pane.clone(), FOLLOW_AGE));
            }
        }
        hub.screens.set_standing(standing);
        // While the ticker runs fast it captures for the registry too: its
        // panes go into the same process (the registry gates them itself)
        let deferred = hub.screens.take_pending();
        wants.extend(
            deferred
                .iter()
                .map(|p| Want::new(p.clone(), Duration::ZERO)),
        );
        hub.screens
            .set_driving(any_fast.then_some(PANE_POLL_INTERVAL * 2));
        if !wants.is_empty() {
            let (h, w) = (hub.clone(), wants.clone());
            let _ = tokio::task::spawn_blocking(move || {
                h.screens.ensure(&w, |pane| h.stamp(pane));
            })
            .await;
            for want in &wants {
                match hub.screens.get(&want.pane) {
                    Some(c) => gate.captured(&want.pane, c.stamp.as_ref(), c.unix, c.at),
                    None => gate.captured(&want.pane, None, unix, now),
                }
            }
        }
        // The pollers also combine the screen with what the hub knows
        hub.screens.notify();
        if !deferred.is_empty() {
            hub.screens.notify_ready();
        }
        if any_fast {
            tokio::time::sleep(PANE_POLL_INTERVAL).await;
        } else {
            tokio::select! {
                _ = stamps.changed() => {}
                _ = hub.screens.deferred() => {}
                _ = tokio::time::sleep(SAFETY_REFRESH) => {}
            }
        }
    }
}

/// The view of one followed pane: rebuilt from the screen cache whenever a
/// capture of the pane arrives (taken by [`tick_panes`] or the registry), and
/// from the hub's events for the state.
async fn poll_pane(
    pane_id: String,
    images: ImageStore,
    hub: Arc<Hub>,
    tx: watch::Sender<PaneView>,
) {
    let mut hub_events = hub.subscribe();
    let mut screens = hub.screens.subscribe();
    // The agent state is not scraped: it comes from the registry, first as
    // its snapshot, then as `session.updated` events.
    if let Some(session) = hub.find(&pane_id) {
        tx.send_modify(|view| {
            view.state = session.state;
            view.prompt = session.prompt;
        });
    }
    // The first look does not wait for the next tick
    {
        let (h, p) = (hub.clone(), pane_id.clone());
        let _ = tokio::task::spawn_blocking(move || {
            h.screens
                .ensure(&[Want::new(p, FOLLOW_AGE)], |pane| h.stamp(pane));
        })
        .await;
    }
    let mut seen: Option<Instant> = None;
    let mut snap = tmux::PaneSnapshot::empty();
    let mut look = true;
    loop {
        if look {
            look = false;
            let capture = hub.screens.get(&pane_id);
            let at = capture.as_ref().map(|c| c.at);
            if at != seen {
                seen = at;
                snap = snapshot_of(capture.as_deref(), &images);
            }
            publish(&pane_id, &snap, &hub, &tx);
        }
        tokio::select! {
            changed = screens.changed() => {
                if changed.is_err() {
                    std::future::pending::<()>().await;
                }
                look = true;
            }
            event = hub_events.recv() => {
                match event {
                    // A hook may have changed what the view combines (a foreground command
                    // started or ended): look again, the screen's capture is cached
                    Ok(HubEvent::Hook { pane_id: p, .. }) if p == pane_id => look = true,
                    Ok(HubEvent::SessionAdded { session } | HubEvent::SessionUpdated { session })
                        if session.pane_id == pane_id =>
                    {
                        let backend = hub.is_backend(&pane_id);
                        tx.send_if_modified(|view| {
                            let mut changed = view.state != session.state || view.prompt != session.prompt;
                            view.state = session.state;
                            view.prompt = session.prompt;
                            if backend && view.dialog != session.dialog {
                                view.dialog = session.dialog;
                                changed = true;
                            }
                            changed
                        });
                    }
                    // Missed events: take the state from the registry again
                    Err(broadcast::error::RecvError::Lagged(_)) => {
                        if let Some(session) = hub.find(&pane_id) {
                            tx.send_if_modified(|view| {
                                let changed =
                                    view.state != session.state || view.prompt != session.prompt;
                                view.state = session.state;
                                view.prompt = session.prompt;
                                changed
                            });
                        }
                    }
                    Err(broadcast::error::RecvError::Closed) => std::future::pending().await,
                    _ => {}
                }
            }
        }
    }
}

/// Points every `tmux` the tests run at an empty private socket directory, so
/// that nothing here can reach the user's tmux server.
#[cfg(test)]
pub(crate) fn isolate_tmux() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let dir = std::env::temp_dir().join(format!("tmux-harness-test-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        // SAFETY: runs once, before the tests that start `tmux` do; the
        // environment is only read afterwards.
        unsafe {
            std::env::set_var("TMUX_TMPDIR", &dir);
            std::env::remove_var("TMUX");
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::time::Instant;

    fn user_line(text: &str) -> String {
        format!("{{\"type\":\"user\",\"message\":{{\"content\":\"{text}\"}}}}\n")
    }

    fn append(path: &Path, text: &str) {
        let mut f = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .unwrap();
        f.write_all(text.as_bytes()).unwrap();
    }

    fn texts(items: &[ChatItem]) -> Vec<String> {
        items
            .iter()
            .filter_map(|i| match i {
                ChatItem::User { text, .. } => Some(text.clone()),
                _ => None,
            })
            .collect()
    }

    fn followers(dir: &Path) -> Followers {
        Followers::new(ImageStore::new(dir.join("images")))
    }

    async fn next(sub: &mut Subscription) -> Update {
        tokio::time::timeout(Duration::from_secs(3), sub.recv())
            .await
            .expect("no update within 3 s")
    }

    #[tokio::test]
    async fn two_subscribers_share_one_follower_and_get_items_once() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.jsonl");
        append(&path, &user_line("one"));
        let followers = followers(dir.path());
        let mut a = followers
            .follow(AgentKind::Claude, &path, "claude:s1", Replay::Last(BACKLOG))
            .await
            .unwrap();
        let mut b = followers
            .follow(AgentKind::Claude, &path, "claude:s1", Replay::Last(BACKLOG))
            .await
            .unwrap();
        assert_eq!(followers.follower_count(), 1);
        assert_eq!(followers.watched_dirs(), 1);
        assert_eq!(texts(&a.replay), ["one"]);
        assert_eq!(texts(&b.replay), ["one"]);

        append(&path, &user_line("two"));
        let (ua, ub) = (next(&mut a).await, next(&mut b).await);
        assert_eq!(texts(&ua.items), ["two"]);
        assert_eq!(texts(&ub.items), ["two"]);
        assert_eq!(ua.offset, ub.offset);

        // Nothing else queued for either: exactly once.
        for sub in [&mut a, &mut b] {
            assert!(
                tokio::time::timeout(Duration::from_millis(300), sub.recv())
                    .await
                    .is_err()
            );
        }
    }

    #[tokio::test]
    async fn late_subscriber_gets_replay_and_resumes_after_offset() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.jsonl");
        append(&path, &user_line("one"));
        let followers = followers(dir.path());
        let mut early = followers
            .follow(AgentKind::Claude, &path, "claude:s1", Replay::Nothing)
            .await
            .unwrap();
        let after_one = early.offset;
        append(&path, &user_line("two"));
        next(&mut early).await;

        let late = followers
            .follow(AgentKind::Claude, &path, "claude:s1", Replay::Last(BACKLOG))
            .await
            .unwrap();
        assert_eq!(texts(&late.replay), ["one", "two"]);
        let resumed = followers
            .follow(
                AgentKind::Claude,
                &path,
                "claude:s1",
                Replay::After(after_one),
            )
            .await
            .unwrap();
        assert_eq!(texts(&resumed.replay), ["two"]);
        let current = followers
            .follow(
                AgentKind::Claude,
                &path,
                "claude:s1",
                Replay::After(late.offset),
            )
            .await
            .unwrap();
        assert!(current.replay.is_empty());
        assert_eq!(followers.follower_count(), 1);
    }

    #[tokio::test]
    async fn last_unsubscribe_drops_follower_and_watcher() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.jsonl");
        append(&path, &user_line("one"));
        let followers = followers(dir.path());
        let a = followers
            .follow(AgentKind::Claude, &path, "claude:s1", Replay::Nothing)
            .await
            .unwrap();
        let b = followers
            .follow(AgentKind::Claude, &path, "claude:s1", Replay::Nothing)
            .await
            .unwrap();
        assert!(followers.has_watcher());
        drop(a);
        assert_eq!(followers.follower_count(), 1);
        assert!(followers.has_watcher());
        drop(b);
        assert_eq!(followers.follower_count(), 0);
        assert_eq!(followers.watched_dirs(), 0);
        assert!(!followers.has_watcher());
    }

    #[tokio::test]
    async fn truncation_restarts_from_the_top() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.jsonl");
        append(&path, &(user_line("one") + &user_line("two")));
        let followers = followers(dir.path());
        let mut sub = followers
            .follow(AgentKind::Claude, &path, "claude:s1", Replay::Last(BACKLOG))
            .await
            .unwrap();
        assert_eq!(texts(&sub.replay), ["one", "two"]);
        std::fs::write(&path, user_line("fresh")).unwrap();
        let update = next(&mut sub).await;
        assert_eq!(texts(&update.items), ["fresh"]);
        assert_eq!(update.offset, user_line("fresh").len() as u64);
    }

    #[tokio::test]
    async fn follows_a_transcript_that_does_not_exist_yet() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("later.jsonl");
        let followers = followers(dir.path());
        let mut sub = followers
            .follow(AgentKind::Claude, &path, "claude:s1", Replay::Last(BACKLOG))
            .await
            .unwrap();
        assert!(sub.replay.is_empty());
        assert_eq!(sub.offset, 0);
        append(&path, &user_line("hello"));
        assert_eq!(texts(&next(&mut sub).await.items), ["hello"]);
    }

    #[tokio::test]
    async fn empty_path_is_not_followed() {
        let dir = tempfile::tempdir().unwrap();
        let followers = followers(dir.path());
        assert!(
            followers
                .follow(AgentKind::Claude, Path::new(""), "claude:s1", Replay::All)
                .await
                .is_none()
        );
    }

    #[tokio::test]
    async fn snapshot_uses_the_live_follower_or_a_fresh_parse() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.jsonl");
        append(&path, &user_line("one"));
        let followers = followers(dir.path());
        let cold = followers
            .snapshot(AgentKind::Claude, &path, "claude:s1", |items, off| {
                (items.len(), off)
            })
            .await
            .unwrap();
        assert_eq!(cold.0, 1);
        assert_eq!(followers.follower_count(), 0);
        let _sub = followers
            .follow(AgentKind::Claude, &path, "claude:s1", Replay::Nothing)
            .await
            .unwrap();
        append(&path, &user_line("two"));
        let live = followers
            .snapshot(AgentKind::Claude, &path, "claude:s1", |items, off| {
                (items.len(), off)
            })
            .await
            .unwrap();
        assert_eq!(live.0, 2);
        assert!(live.1 > cold.1);
    }

    #[tokio::test]
    async fn pane_poller_runs_only_while_subscribed() {
        isolate_tmux();
        let dir = tempfile::tempdir().unwrap();
        let panes = PaneWatchers::new(
            ImageStore::new(dir.path().join("images")),
            Arc::new(Hub::new()),
        );
        let started = Instant::now();
        let a = panes.watch("%nonexistent-pane").await;
        let b = panes.watch("%nonexistent-pane").await;
        assert_eq!(panes.poller_count(), 1);
        assert!(a.rx.borrow().polled && b.rx.borrow().polled);
        assert!(started.elapsed() < Duration::from_secs(3));
        assert!(panes.peek("%nonexistent-pane").is_some());
        drop(a);
        assert_eq!(panes.poller_count(), 1);
        drop(b);
        assert_eq!(panes.poller_count(), 0);
        assert!(panes.peek("%nonexistent-pane").is_none());
    }

    #[tokio::test]
    async fn the_pane_view_is_built_from_the_screen_cache() {
        isolate_tmux();
        let dir = tempfile::tempdir().unwrap();
        let hub = Arc::new(Hub::new());
        let put = |raw: &str| {
            hub.screens.ensure_with(
                &[Want::new("%77", Duration::ZERO)],
                |_| None,
                |reqs| {
                    reqs.iter()
                        .map(|(p, _)| {
                            (
                                p.clone(),
                                tmux::RawScreen {
                                    raw: raw.to_string(),
                                    cursor: None,
                                },
                            )
                        })
                        .collect()
                },
            )
        };
        put("hello\n  Press up to edit queued messages\n");
        let panes = PaneWatchers::new(ImageStore::new(dir.path().join("images")), hub.clone());
        let mut sub = panes.watch("%77").await;
        // A capture somebody else took is the view: the poller took none
        assert!(sub.rx.borrow().queued);
        assert_eq!(hub.screens.counters().0, 1);
        // A newer capture (the registry's) reaches the view
        put("hello\n");
        tokio::time::timeout(Duration::from_secs(3), sub.rx.wait_for(|v| !v.queued))
            .await
            .unwrap()
            .unwrap();
    }

    #[tokio::test]
    async fn pane_state_comes_from_the_hub() {
        isolate_tmux();
        let dir = tempfile::tempdir().unwrap();
        let hub = Arc::new(Hub::new());
        let panes = PaneWatchers::new(ImageStore::new(dir.path().join("images")), hub.clone());
        let mut sub = panes.watch("%1").await;
        assert_eq!(sub.rx.borrow().state, None);
        hub.publish(HubEvent::SessionUpdated {
            session: session("%1", Some("working")),
        });
        // Another pane's event is not ours.
        hub.publish(HubEvent::SessionUpdated {
            session: session("%2", Some("idle")),
        });
        tokio::time::timeout(
            Duration::from_secs(3),
            sub.rx.wait_for(|v| v.state.is_some()),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(sub.rx.borrow().state.as_deref(), Some("working"));
    }

    fn session(pane: &str, state: Option<&str>) -> crate::model::SessionInfo {
        crate::model::SessionInfo {
            id: format!("claude:{pane}"),
            agent: AgentKind::Claude,
            tmux_session: "t".into(),
            tmux_session_name: "t".into(),
            window_id: "@0".into(),
            window_index: 0,
            window_name: "w".into(),
            pane_id: pane.into(),
            cwd: "/".into(),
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

    #[test]
    fn claude_flags_come_from_the_transcript_and_the_hooks() {
        use tmux_harness_core::model::AgentKind;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.jsonl");
        let op = |o: &str| format!("{{\"type\":\"queue-operation\",\"operation\":\"{o}\"}}\n");
        std::fs::write(&path, format!("{}{}", op("enqueue"), op("enqueue"))).unwrap();
        let hub = Hub::new();
        hub.upsert_session(tmux_harness_core::model::SessionInfo {
            id: "claude:s".into(),
            agent: AgentKind::Claude,
            tmux_session: "$1".into(),
            tmux_session_name: "$1".into(),
            window_id: "@1".into(),
            window_index: 0,
            window_name: "w".into(),
            pane_id: "%1".into(),
            cwd: "/".into(),
            state: None,
            since: None,
            prompt: None,
            transcript_path: path.to_str().unwrap().into(),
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
        });
        let mut snap = tmux::PaneSnapshot::empty();
        snap.can_background = true;
        // The transcript counts the queue although the screen shows no hint; no tool hooks
        // yet, so the screen's hint decides
        let flags = structured_flags("%1", &snap, &hub);
        assert_eq!((flags.queue_size, flags.can_background), (2, true));
        assert_eq!(flags.queue.len(), 2);
        // A foreground Bash is in flight: the hint counts
        let pre = serde_json::json!({"hook_event_name": "PreToolUse", "tool_name": "Bash",
            "tool_use_id": "t1", "tool_input": {"command": "sleep 9"}});
        hub.claude.on_hook("%1", &pre);
        assert!(structured_flags("%1", &snap, &hub).can_background);
        // It has run for a moment: no hint is needed
        assert_eq!(hub.claude.can_background("%1"), Some(false));
        std::thread::sleep(Duration::from_secs(3));
        snap.can_background = false;
        assert!(structured_flags("%1", &snap, &hub).can_background);
        snap.can_background = true;
        // It ended: a hint left on the screen is stale
        let post = serde_json::json!({"hook_event_name": "PostToolUse", "tool_use_id": "t1"});
        hub.claude.on_hook("%1", &post);
        assert!(!structured_flags("%1", &snap, &hub).can_background);
        // An agent without these channels keeps the screen's reading
        let mut other = tmux::PaneSnapshot::empty();
        other.queued = true;
        let flags = structured_flags("%9", &other, &hub);
        assert_eq!((flags.queue_size, flags.can_background), (1, false));

        // The agent's prose about a usage limit is no error: Claude's come from the transcript
        // and its hooks; only a retry line is taken from its screen
        let mut prose = tmux::PaneSnapshot::empty();
        prose.pane_error = Some("Usage limit: an amber card".into());
        assert_eq!(screen_pane_error("%1", &prose, &hub), None);
        let mut retry = tmux::PaneSnapshot::empty();
        retry.pane_error = Some("Retrying in 12s · attempt 3/10".into());
        assert_eq!(
            screen_pane_error("%1", &retry, &hub).as_deref(),
            Some("Retrying in 12s · attempt 3/10")
        );
        // agy's errors come from its transcript too: only a retry line is taken from its screen
        let mut agy = hub.find("%1").unwrap();
        agy.id = "agy:s".into();
        agy.pane_id = "%7".into();
        agy.agent = AgentKind::Agy;
        agy.transcript_path = "/x/transcript_full.jsonl".into();
        hub.upsert_session(agy);
        assert_eq!(screen_pane_error("%7", &prose, &hub), None);
        assert_eq!(
            screen_pane_error("%7", &retry, &hub).as_deref(),
            Some("Retrying in 12s · attempt 3/10")
        );
        // A pane without a structured source keeps the screen's error
        assert_eq!(
            screen_pane_error("%9", &prose, &hub).as_deref(),
            Some("Usage limit: an amber card")
        );
    }
}
