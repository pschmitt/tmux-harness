//! Ends a daemon that is stuck, so that the service manager starts a new one.
//!
//! A thread of its own looks at two heartbeats: the registry's loop and the
//! async runtime. A crash ends the process by itself; a lock that is never
//! released or a call that never returns does not. tmux that does not answer is
//! no reason: each command has a time limit, so the loop goes on. It is not
//! systemd's `WatchdogSec`, because the daemon also runs without systemd.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use tokio::sync::Notify;

const LOOK: Duration = Duration::from_secs(5);
/// Looks in a row without a beat, 3 minutes. Counted, not timed: a laptop that
/// slept or a stopped process has not missed any.
const MISSED: u32 = 36;
/// For the running requests to end, when the runtime still can.
const GRACE: Duration = Duration::from_secs(15);

static REGISTRY: AtomicU64 = AtomicU64::new(0);
static RUNTIME: AtomicU64 = AtomicU64::new(0);
static STUCK: Notify = Notify::const_new();

/// The registry's loop goes on.
pub fn registry_beat() {
    REGISTRY.fetch_add(1, Ordering::Relaxed);
}

/// Resolves when the registry is stuck.
pub async fn stuck() {
    STUCK.notified().await;
}

/// Starts looking. Call it inside the runtime.
pub fn spawn() -> std::io::Result<()> {
    tokio::spawn(async {
        loop {
            RUNTIME.fetch_add(1, Ordering::Relaxed);
            tokio::time::sleep(LOOK).await;
        }
    });
    let watch = || {
        let mut hearts = [
            ("registry", &REGISTRY, Heart::default()),
            ("runtime", &RUNTIME, Heart::default()),
        ];
        loop {
            std::thread::sleep(LOOK);
            for (name, beats, heart) in &mut hearts {
                if heart.stopped(beats.load(Ordering::Relaxed)) {
                    tracing::error!(stuck = name, "the daemon is stuck and ends");
                    STUCK.notify_one();
                    std::thread::sleep(GRACE);
                    std::process::exit(1);
                }
            }
        }
    };
    let thread = std::thread::Builder::new().name("watchdog".into());
    thread.spawn(watch).map(drop)
}

#[derive(Default)]
struct Heart {
    last: u64,
    missed: u32,
}

impl Heart {
    fn stopped(&mut self, beats: u64) -> bool {
        self.missed = if beats == self.last {
            self.missed + 1
        } else {
            0
        };
        self.last = beats;
        self.missed >= MISSED
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_long_silence_counts() {
        let mut heart = Heart::default();
        for _ in 0..MISSED - 1 {
            assert!(!heart.stopped(0));
        }
        // One beat, and the count starts over
        for _ in 0..MISSED {
            assert!(!heart.stopped(1));
        }
        assert!(heart.stopped(1));
    }
}
