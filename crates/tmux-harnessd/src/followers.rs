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

use crate::activity::Activity;
use crate::hub::{Hub, HubEvent};
use crate::images::ImageStore;
use crate::model::{AgentKind, ChatItem, Dialog, PendingAttachment};
use crate::registry::SAFETY_REFRESH;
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
/// Screen scrape cadence of a pane poller.
const PANE_POLL_INTERVAL: Duration = Duration::from_millis(750);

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
            *parser = TranscriptParser::new(self.kind, self.images.clone())
                .with_session_id(&self.session_id);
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
                let mut fresh = TranscriptParser::new(self.kind, self.images.clone())
                    .with_session_id(&self.session_id);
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
                        parser: Mutex::new(
                            TranscriptParser::new(kind, self.shared.images.clone())
                                .with_session_id(session_id),
                        ),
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
                    tokio::spawn(run_follower(follower.clone(), Arc::downgrade(&self.shared)));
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
                let mut parser = TranscriptParser::new(kind, images).with_session_id(&session_id);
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
                    let task = tokio::spawn(poll_pane(
                        pane_id.to_string(),
                        self.shared.images.clone(),
                        self.shared.hub.clone(),
                        tx,
                    ))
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

/// Looks at the pane's screen once and publishes what changed.
async fn scrape(pane_id: &str, images: &ImageStore, hub: &Hub, tx: &watch::Sender<PaneView>) {
    let (p, imgs) = (pane_id.to_string(), images.clone());
    let snap = tokio::task::spawn_blocking(move || tmux::poll_pane_snapshot(&p, &imgs, true))
        .await
        .unwrap_or_else(|_| tmux::PaneSnapshot::empty());
    // A pending hook request is the same dialog, structured
    let hook_dialog = hub.permissions.dialog(pane_id);
    tx.send_if_modified(|view| {
        let next = PaneView {
            polled: true,
            state: view.state.clone(),
            prompt: view.prompt.clone(),
            modal: snap.modal,
            // A structured backend's dialog replaces the screen's;
            // a pending hook request is the same dialog, structured.
            dialog: if hub.is_backend(pane_id) {
                hub.find(pane_id).and_then(|s| s.dialog)
            } else {
                hook_dialog.or(snap.dialog)
            },
            pane_error: snap.pane_error,
            draft: snap.draft,
            attachments: snap.attachments,
            queued: snap.queued,
        };
        let changed = *view != next;
        *view = next;
        changed
    });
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

/// The screen scrape of a followed pane. While the pane is active it captures
/// every [`PANE_POLL_INTERVAL`] (one `tmux` process: output is what the chat
/// view shows live). Once it is quiet it captures only when the registry's
/// listing says the screen changed, and as a safety net every
/// [`SAFETY_REFRESH`]: an idle pane costs nothing. Where no registry
/// publishes stamps (unit tests) it captures every [`PANE_POLL_INTERVAL`].
async fn poll_pane(
    pane_id: String,
    images: ImageStore,
    hub: Arc<Hub>,
    tx: watch::Sender<PaneView>,
) {
    let mut hub_events = hub.subscribe();
    let mut stamps = hub.subscribe_stamps();
    let mut gate = CaptureGate::new(SAFETY_REFRESH);
    // The agent state is not scraped: it comes from the registry, first as
    // its snapshot, then as `session.updated` events.
    if let Some(session) = hub.find(&pane_id) {
        tx.send_modify(|view| {
            view.state = session.state;
            view.prompt = session.prompt;
        });
    }
    let mut look = true;
    loop {
        if look {
            look = false;
            let (stamp, unix, now) = (hub.stamp(&pane_id), unix_now(), Instant::now());
            scrape(&pane_id, &images, &hub, &tx).await;
            gate.captured(&pane_id, stamp.as_ref(), unix, now);
        }
        let fast = !hub.stamps_live() || pane_active(&hub, &pane_id);
        let wait = if fast {
            PANE_POLL_INTERVAL
        } else {
            SAFETY_REFRESH
        };
        tokio::select! {
            _ = stamps.changed() => {
                look = !fast && gate.due(&pane_id, hub.stamp(&pane_id).as_ref(), Instant::now());
                // The pane just became active (or was nudged): look now
                look |= !fast && pane_active(&hub, &pane_id);
            }
            _ = tokio::time::sleep(wait) => {
                look = fast || gate.due(&pane_id, hub.stamp(&pane_id).as_ref(), Instant::now());
            }
            event = hub_events.recv() => {
                match event {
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
            look: Default::default(),
            live: Default::default(),
        }
    }
}
