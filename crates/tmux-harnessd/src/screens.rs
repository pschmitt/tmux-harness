//! The screen cache: one capture per pane per tick, shared by every consumer.
//!
//! The registry's rules (dialogs, permission mode, canary, spinner) and the
//! chat views' pane pollers (draft, queued banner, modal, dialog) read the
//! same screens. Instead of each capturing for itself, whoever needs a screen
//! calls [`ScreenCache::ensure`] with how old a capture it accepts; the
//! cache captures what is older (or missing) for all panes in one `tmux`
//! process, keeps the result as an [`Capture`] (SGR text, plain text,
//! cursor, when and under which stamp) and tells the readers it changed.
//!
//! One capture serves everybody: it holds the union of what the consumers
//! read ([`CACHE_ROWS`] history lines plus the visible pane, with SGR), the
//! plain text is derived from it by stripping the sequences, and a consumer
//! that wants fewer lines gets the tail of it.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use tokio::sync::{Notify, watch};

use tmux_harness_core::gate::PaneStamp;
use tmux_harness_core::tmux::{self, PaneCursor, RawScreen};

/// History lines kept per capture: the union of what the consumers read (the
/// registry's rules 60, the chat view's draft 30).
pub const CACHE_ROWS: u32 = 60;

/// One capture of a pane.
#[derive(Debug)]
pub struct Capture {
    /// `capture-pane -e` of the last [`CACHE_ROWS`] lines and the visible pane.
    pub raw: String,
    /// The same without SGR (what `capture-pane -p` shows).
    pub plain: String,
    pub cursor: Option<PaneCursor>,
    pub at: Instant,
    /// Unix second of the capture.
    pub unix: u64,
    /// The pane's stamp (from the registry's listing) when it was captured.
    pub stamp: Option<PaneStamp>,
}

impl Capture {
    pub fn new(screen: RawScreen, stamp: Option<PaneStamp>) -> Self {
        Self {
            plain: tmux::plain_of_raw(&screen.raw),
            raw: screen.raw,
            cursor: screen.cursor,
            at: Instant::now(),
            unix: unix_now(),
            stamp,
        }
    }

    fn height(&self) -> Option<usize> {
        self.cursor.map(|c| c.pane_height)
    }

    /// The SGR text of the last `lines` history lines and the visible pane,
    /// as `capture-pane -e -S -LINES` returns it.
    pub fn raw_rows(&self, lines: u32) -> &str {
        tmux::tail_rows(&self.raw, lines, self.height())
    }

    /// The plain text of the last `lines` history lines and the visible pane.
    pub fn plain_rows(&self, lines: u32) -> &str {
        tmux::tail_rows(&self.plain, lines, self.height())
    }

    pub fn age(&self) -> Duration {
        self.at.elapsed()
    }
}

/// A consumer's need for a pane: a capture no older than `max_age`.
#[derive(Clone, Debug)]
pub struct Want {
    pub pane: String,
    pub max_age: Duration,
}

impl Want {
    pub fn new(pane: impl Into<String>, max_age: Duration) -> Self {
        Self {
            pane: pane.into(),
            max_age,
        }
    }
}

/// The latest capture of each pane somebody reads. Lives in the hub.
pub struct ScreenCache {
    entries: RwLock<HashMap<String, Arc<Capture>>>,
    /// Panes that are recaptured whenever any capture goes out anyway and
    /// theirs is older than the given age (the followed panes that are
    /// active): they ride along in the registry's process instead of starting
    /// their own.
    standing: Mutex<HashMap<String, Duration>>,
    /// Serialises captures: a caller that waited for another one's finds its
    /// screens fresh and captures nothing.
    io: Mutex<()>,
    /// Counts the changes of the cache.
    seq: watch::Sender<u64>,
    /// Until when the followed-pane ticker is running fast, and so captures
    /// for the registry too (see [`defer`](Self::defer)).
    driving_until: Mutex<Option<Instant>>,
    /// Panes the registry wants captured by the ticker's next process.
    pending: Mutex<HashSet<String>>,
    /// Wakes the ticker: something was deferred to it.
    wake_ticker: Notify,
    /// Wakes the registry: the ticker captured what it deferred.
    ready: Notify,
    /// `tmux` processes started for captures.
    processes: AtomicU64,
    /// Panes captured, summed over those processes.
    captures: AtomicU64,
}

impl Default for ScreenCache {
    fn default() -> Self {
        Self {
            entries: RwLock::new(HashMap::new()),
            standing: Mutex::new(HashMap::new()),
            io: Mutex::new(()),
            seq: watch::channel(0).0,
            driving_until: Mutex::new(None),
            pending: Mutex::new(HashSet::new()),
            wake_ticker: Notify::new(),
            ready: Notify::new(),
            processes: AtomicU64::new(0),
            captures: AtomicU64::new(0),
        }
    }
}

impl ScreenCache {
    /// The latest capture of `pane`, however old.
    pub fn get(&self, pane: &str) -> Option<Arc<Capture>> {
        self.entries
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(pane)
            .cloned()
    }

    /// Wakes when a capture was stored or [`notify`](Self::notify) was called.
    pub fn subscribe(&self) -> watch::Receiver<u64> {
        self.seq.subscribe()
    }

    /// Wakes the readers without a new capture (something they combine the
    /// screen with, like a pending hook request, may have changed).
    pub fn notify(&self) {
        self.seq.send_modify(|n| *n += 1);
    }

    /// Says whether the ticker of the followed panes is running (it asks
    /// again within `for_`; without that the claim lapses, as if the ticker
    /// had died).
    pub fn set_driving(&self, driving: Option<Duration>) {
        *self.driving_until.lock().unwrap_or_else(|e| e.into_inner()) =
            driving.map(|d| Instant::now() + d);
    }

    /// Whether the ticker runs every few hundred milliseconds anyway: then
    /// the registry leaves its captures to it (see [`defer`](Self::defer))
    /// instead of starting processes of its own at other times.
    pub fn driven(&self) -> bool {
        self.driving_until
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_some_and(|t| Instant::now() < t)
    }

    /// The registry's panes that need a capture, to be taken with the
    /// ticker's next one. The registry is woken when that is done
    /// ([`ready`](Self::ready)).
    pub fn defer(&self, panes: &[String]) {
        self.pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .extend(panes.iter().cloned());
        self.wake_ticker.notify_one();
    }

    /// The deferred panes, cleared.
    pub fn take_pending(&self) -> Vec<String> {
        self.pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .drain()
            .collect()
    }

    /// Resolves when something was deferred to the ticker.
    pub async fn deferred(&self) {
        self.wake_ticker.notified().await;
    }

    /// Tells the registry that the panes it deferred were captured.
    pub fn notify_ready(&self) {
        self.ready.notify_one();
    }

    /// Resolves when the panes deferred to the ticker were captured.
    pub async fn ready(&self) {
        self.ready.notified().await;
    }

    /// Replaces the panes that ride along (see the field); each with the
    /// age past which its capture is renewed.
    pub fn set_standing(&self, panes: HashMap<String, Duration>) {
        *self.standing.lock().unwrap_or_else(|e| e.into_inner()) = panes;
    }

    /// Forgets the panes `keep` says no to.
    pub fn retain(&self, mut keep: impl FnMut(&str) -> bool) {
        self.entries
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|pane, _| keep(pane));
    }

    /// `(tmux processes, pane captures)` since the start (the tests count
    /// them).
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn counters(&self) -> (u64, u64) {
        (
            self.processes.load(Ordering::Relaxed),
            self.captures.load(Ordering::Relaxed),
        )
    }

    /// Makes sure each wanted pane has a capture no older than its `max_age`,
    /// capturing what does not, with the standing panes that are due too, in
    /// one `tmux` process. `stamp` says the pane's stamp at the capture.
    /// Blocks on `tmux`: call it from a blocking thread.
    pub fn ensure(&self, wants: &[Want], stamp: impl Fn(&str) -> Option<PaneStamp>) {
        self.ensure_with(wants, stamp, tmux::capture_screens_many);
    }

    pub(crate) fn ensure_with(
        &self,
        wants: &[Want],
        stamp: impl Fn(&str) -> Option<PaneStamp>,
        capture: impl FnOnce(&[(String, u32)]) -> HashMap<String, RawScreen>,
    ) {
        let _io = self.io.lock().unwrap_or_else(|e| e.into_inner());
        let due = self.due(wants);
        if due.is_empty() {
            return;
        }
        let requests: Vec<(String, u32)> = due.into_iter().map(|p| (p, CACHE_ROWS)).collect();
        let mut got = capture(&requests);
        self.processes.fetch_add(1, Ordering::Relaxed);
        self.captures
            .fetch_add(requests.len() as u64, Ordering::Relaxed);
        {
            let mut entries = self.entries.write().unwrap_or_else(|e| e.into_inner());
            for (pane, _) in &requests {
                match got.remove(pane) {
                    Some(screen) => {
                        let s = stamp(pane);
                        entries.insert(pane.clone(), Arc::new(Capture::new(screen, s)));
                    }
                    // Gone, or not capturable: no screen (a stale one would
                    // look like the pane's)
                    None => {
                        entries.remove(pane);
                    }
                }
            }
        }
        self.notify();
    }

    /// The panes that need a capture, deduplicated, in the order asked.
    fn due(&self, wants: &[Want]) -> Vec<String> {
        let entries = self.entries.read().unwrap_or_else(|e| e.into_inner());
        let stale =
            |pane: &str, max_age: Duration| entries.get(pane).is_none_or(|c| c.age() >= max_age);
        let mut due: Vec<String> = Vec::new();
        for want in wants {
            if stale(&want.pane, want.max_age) && !due.contains(&want.pane) {
                due.push(want.pane.clone());
            }
        }
        // They ride along only when a process starts anyway
        if !due.is_empty() {
            let standing = self.standing.lock().unwrap_or_else(|e| e.into_inner());
            for (pane, max_age) in standing.iter() {
                if stale(pane, *max_age) && !due.contains(pane) {
                    due.push(pane.clone());
                }
            }
        }
        due
    }
}

fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    fn screen(text: &str) -> RawScreen {
        RawScreen {
            raw: text.to_string(),
            cursor: Some(PaneCursor {
                x: 0,
                y: 0,
                pane_height: 2,
            }),
        }
    }

    /// Runs `ensure_with` against a fake tmux; returns the panes it was asked.
    fn run(cache: &ScreenCache, wants: &[Want], text: &str) -> Vec<String> {
        let asked = RefCell::new(Vec::new());
        cache.ensure_with(
            wants,
            |_| None,
            |reqs| {
                asked
                    .borrow_mut()
                    .extend(reqs.iter().map(|(p, _)| p.clone()));
                reqs.iter()
                    .map(|(p, _)| (p.clone(), screen(text)))
                    .collect()
            },
        );
        asked.into_inner()
    }

    fn want(pane: &str, ms: u64) -> Want {
        Want::new(pane, Duration::from_millis(ms))
    }

    #[test]
    fn two_consumers_share_one_capture() {
        let cache = ScreenCache::default();
        // The registry looks first, the follower right after: one capture
        assert_eq!(run(&cache, &[want("%1", 1900)], "a"), ["%1"]);
        assert!(run(&cache, &[want("%1", 600)], "b").is_empty());
        assert_eq!(cache.get("%1").unwrap().plain, "a");
        assert_eq!(cache.counters(), (1, 1));
    }

    #[test]
    fn a_capture_older_than_the_max_age_is_renewed() {
        let cache = ScreenCache::default();
        run(&cache, &[want("%1", 50)], "a");
        std::thread::sleep(Duration::from_millis(70));
        // The strict consumer renews it, the lenient one would have kept it
        assert!(run(&cache, &[want("%1", 5000)], "b").is_empty());
        assert_eq!(run(&cache, &[want("%1", 50)], "c"), ["%1"]);
        assert_eq!(cache.get("%1").unwrap().plain, "c");
    }

    #[test]
    fn what_is_due_goes_out_as_one_batch_without_duplicates() {
        let cache = ScreenCache::default();
        let wants = [want("%1", 0), want("%2", 0), want("%1", 0)];
        assert_eq!(run(&cache, &wants, "x"), ["%1", "%2"]);
        assert_eq!(cache.counters(), (1, 2));
        // Only the stale one is asked again
        std::thread::sleep(Duration::from_millis(30));
        run(&cache, &[want("%2", 0)], "y");
        assert_eq!(
            run(&cache, &[want("%1", 20), want("%2", 5000)], "z"),
            ["%1"]
        );
    }

    #[test]
    fn standing_panes_ride_along_only_when_a_process_starts_anyway() {
        let cache = ScreenCache::default();
        run(&cache, &[want("%1", 0), want("%2", 0)], "x");
        cache.set_standing(HashMap::from([("%2".into(), Duration::from_millis(20))]));
        std::thread::sleep(Duration::from_millis(40));
        // %2 is due on its own, but nobody asked for a capture: nothing runs
        assert!(run(&cache, &[want("%1", 5000)], "y").is_empty());
        // %1 is wanted: %2 comes along in the same process
        assert_eq!(run(&cache, &[want("%1", 0)], "z"), ["%1", "%2"]);
        assert_eq!(cache.counters(), (2, 4));
    }

    #[test]
    fn deferred_panes_wait_for_the_ticker_and_the_claim_lapses() {
        let cache = ScreenCache::default();
        assert!(!cache.driven());
        cache.set_driving(Some(Duration::from_millis(40)));
        assert!(cache.driven());
        cache.defer(&["%1".into(), "%2".into()]);
        cache.defer(&["%1".into()]);
        let mut pending = cache.take_pending();
        pending.sort();
        assert_eq!(pending, ["%1", "%2"]);
        assert!(cache.take_pending().is_empty());
        std::thread::sleep(Duration::from_millis(60));
        assert!(
            !cache.driven(),
            "a ticker that stopped asking is not trusted"
        );
        cache.set_driving(Some(Duration::from_secs(5)));
        cache.set_driving(None);
        assert!(!cache.driven());
    }

    #[test]
    fn a_pane_that_cannot_be_captured_loses_its_screen() {
        let cache = ScreenCache::default();
        run(&cache, &[want("%1", 0)], "x");
        cache.ensure_with(&[want("%1", 0)], |_| None, |_| HashMap::new());
        assert!(cache.get("%1").is_none());
    }

    #[test]
    fn a_capture_tells_the_readers() {
        let cache = ScreenCache::default();
        let mut rx = cache.subscribe();
        run(&cache, &[want("%1", 0)], "x");
        assert!(rx.has_changed().unwrap());
        rx.borrow_and_update();
        // Served from the cache: nothing to tell
        run(&cache, &[want("%1", 5000)], "y");
        assert!(!rx.has_changed().unwrap());
    }

    #[test]
    fn rows_are_cut_from_the_tail() {
        let raw = "l1\nl2\nl3\nl4\nl5\n".to_string();
        let c = Capture::new(
            RawScreen {
                raw: raw.clone(),
                cursor: Some(PaneCursor {
                    x: 0,
                    y: 0,
                    pane_height: 2,
                }),
            },
            None,
        );
        assert_eq!(c.raw_rows(1), "l3\nl4\nl5\n");
        assert_eq!(c.plain_rows(60), raw);
        assert_eq!(c.raw_rows(0), "l4\nl5\n");
    }
}
