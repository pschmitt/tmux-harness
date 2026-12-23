//! Ending on SIGTERM or Ctrl-C without cutting off an action half way.
//!
//! The daemon stops accepting and waits for the requests it is working on (a
//! send between its paste and its Enter, a close), up to [`LIMIT`]. Streams do
//! not count once they are open (their clients reconnect), what was sent over
//! them does.

use std::sync::{Arc, LazyLock};
use std::time::Duration;

use axum::extract::Request;
use axum::middleware::Next;
use axum::response::Response;
use tokio::signal::unix::{SignalKind, signal};
use tokio::sync::watch;

const LIMIT: Duration = Duration::from_secs(10);
/// For the last answers to leave after their handlers have returned.
const FLUSH: Duration = Duration::from_millis(200);

/// The requests without an answer and the actions without an end.
#[derive(Clone)]
struct InFlight(Arc<watch::Sender<usize>>);

/// Work a shutdown waits for, until it is dropped.
pub struct Counted(InFlight);

static WORK: LazyLock<InFlight> = LazyLock::new(InFlight::new);

/// Counts a piece of work of the daemon.
pub fn working() -> Counted {
    WORK.enter()
}

impl Drop for Counted {
    fn drop(&mut self) {
        self.0.0.send_modify(|n| *n -= 1);
    }
}

impl InFlight {
    fn new() -> Self {
        Self(Arc::new(watch::channel(0).0))
    }

    fn enter(&self) -> Counted {
        self.0.send_modify(|n| *n += 1);
        Counted(self.clone())
    }

    /// Waits for the requests to be answered; how many were not in `limit`.
    async fn drain(&self, limit: Duration) -> usize {
        let mut count = self.0.subscribe();
        let _ = tokio::time::timeout(limit, count.wait_for(|n| *n == 0)).await;
        *self.0.borrow()
    }
}

pub async fn count(request: Request, next: Next) -> Response {
    let _counted = working();
    next.run(request).await
}

/// Resolves when the process is told to end.
pub async fn requested() {
    let Ok(mut term) = signal(SignalKind::terminate()) else {
        return std::future::pending().await;
    };
    tokio::select! {
        _ = term.recv() => {}
        _ = tokio::signal::ctrl_c() => {}
    }
}

/// Resolves once the process is told to end and the running requests are done.
pub async fn finished() {
    requested().await;
    drained().await;
}

/// Resolves once the running requests are done, or their time is up.
pub async fn drained() {
    let left = WORK.drain(LIMIT).await;
    if left > 0 {
        tracing::warn!(left, "requests cut off by the shutdown");
    }
    tokio::time::sleep(FLUSH).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn draining_waits_for_requests_but_not_for_ever() {
        let requests = InFlight::new();
        assert_eq!(requests.drain(LIMIT).await, 0);
        let one = requests.enter();
        assert_eq!(requests.drain(FLUSH).await, 1);
        let drained = tokio::spawn({
            let requests = requests.clone();
            async move { requests.drain(LIMIT).await }
        });
        tokio::time::sleep(FLUSH).await;
        assert!(!drained.is_finished());
        drop(one);
        assert_eq!(drained.await.unwrap(), 0);
    }
}
