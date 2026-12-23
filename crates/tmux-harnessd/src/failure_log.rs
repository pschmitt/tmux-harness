//! Warnings and errors, counted by the place in the code they come from. The
//! same one is written at most [`MOST`] times a minute; the count goes on.
//!
//! What is kept has no text of the message: it may name a path or a session.
//! The place is enough to find it, also in a report given to somebody else.

use std::collections::BTreeMap;
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::Serialize;
use tracing::{Event, Level, Subscriber};
use tracing_subscriber::Layer;
use tracing_subscriber::layer::Context;

const MOST: u32 = 5;
const WINDOW: Duration = Duration::from_secs(60);

type Place = (&'static str, u32);

static SEEN: Mutex<BTreeMap<Place, Seen>> = Mutex::new(BTreeMap::new());

struct Seen {
    level: Level,
    count: u64,
    last: SystemTime,
    window: Instant,
    in_window: u32,
}

impl Seen {
    fn new(level: Level, now: Instant) -> Self {
        Self {
            level,
            count: 0,
            last: UNIX_EPOCH,
            window: now,
            in_window: 0,
        }
    }

    /// Counts one more; whether it is to be written.
    fn again(&mut self, now: Instant) -> bool {
        self.count += 1;
        self.last = SystemTime::now();
        if now.duration_since(self.window) >= WINDOW {
            (self.window, self.in_window) = (now, 0);
        }
        self.in_window += 1;
        self.in_window <= MOST
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Logged {
    /// `file:line`.
    at: String,
    level: &'static str,
    count: u64,
    /// Unix seconds.
    last: u64,
}

/// What was logged since the daemon started.
pub fn logged() -> Vec<Logged> {
    let seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
    let one = |((file, line), s): (&Place, &Seen)| Logged {
        // Of a dependency only the crate and below, not where it was built
        at: format!(
            "{}:{line}",
            file.rsplit("/registry/src/").next().unwrap_or(file)
        ),
        level: s.level.as_str(),
        count: s.count,
        last: s.last.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs()),
    };
    seen.iter().map(one).collect()
}

/// Goes above the layer that writes the log.
pub struct Limit;

impl<S: Subscriber> Layer<S> for Limit {
    fn event_enabled(&self, event: &Event<'_>, _: Context<'_, S>) -> bool {
        let meta = event.metadata();
        if *meta.level() > Level::WARN {
            return true;
        }
        let now = Instant::now();
        let place = (
            meta.file().unwrap_or(meta.target()),
            meta.line().unwrap_or(0),
        );
        let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
        let entry = seen.entry(place);
        entry
            .or_insert_with(|| Seen::new(*meta.level(), now))
            .again(now)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use tracing_subscriber::layer::SubscriberExt;

    use super::*;

    struct Count(Arc<AtomicUsize>);

    impl<S: Subscriber> Layer<S> for Count {
        fn on_event(&self, _: &Event<'_>, _: Context<'_, S>) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }

    #[test]
    fn the_same_warning_is_written_a_few_times_and_counted_always() {
        let written = Arc::new(AtomicUsize::new(0));
        let subscriber = tracing_subscriber::registry()
            .with(Count(written.clone()))
            .with(Limit);
        tracing::subscriber::with_default(subscriber, || {
            for i in 0..20 {
                tracing::warn!("private {i}");
                tracing::info!("not limited");
            }
        });
        assert_eq!(written.load(Ordering::SeqCst), 20 + MOST as usize);
        let logged = logged();
        let mine = logged.iter().find(|l| l.at.contains("failure_log.rs"));
        let mine = mine.expect("it was counted");
        assert_eq!((mine.count, mine.level), (20, "WARN"));
        assert!(!serde_json::to_string(&logged).unwrap().contains("private"));
    }

    #[test]
    fn it_is_written_again_later() {
        let start = Instant::now();
        let mut seen = Seen::new(Level::WARN, start);
        let written = (0..10).filter(|_| seen.again(start)).count();
        assert_eq!(written, MOST as usize);
        assert!(seen.again(start + WINDOW));
    }
}
