//! Keeps the daemon's background workers running.
//!
//! A worker (the summaries, one agent's backend) that ends is started again
//! alone, with a growing delay. The registry is what everything else builds on:
//! when it ends, the daemon does, and the service manager starts a new one.
//! See "Supervision" in `docs/design.md`.

use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use tokio::task::{JoinError, JoinHandle, JoinSet};
use tokio::time::Instant;

use crate::hub::Hub;

const FIRST_DELAY: Duration = Duration::from_secs(1);
const MOST_DELAY: Duration = Duration::from_secs(60);
/// A worker that ran this long before it ended starts over with the first delay.
const HEALTHY: Duration = Duration::from_secs(300);

fn next_delay(first: Duration, last: Option<Duration>, ran: Duration) -> Duration {
    match last {
        Some(delay) if ran < HEALTHY => (delay * 2).min(MOST_DELAY),
        _ => first,
    }
}

/// Runs what `start` starts, again and again. Until it runs again the health
/// check names it as failed.
pub fn keep(
    hub: &Arc<Hub>,
    name: &'static str,
    start: impl Fn() -> JoinHandle<()> + Send + 'static,
) {
    keep_after(FIRST_DELAY, hub, name, start);
}

fn keep_after(
    first: Duration,
    hub: &Arc<Hub>,
    name: &'static str,
    start: impl Fn() -> JoinHandle<()> + Send + 'static,
) {
    let hub = hub.clone();
    let mut worker = start();
    tokio::spawn(async move {
        let mut delay = None;
        loop {
            let started = Instant::now();
            let result = worker.await;
            let wait = next_delay(first, delay, started.elapsed());
            delay = Some(wait);
            hub.note_worker_failure(name);
            tracing::error!(
                worker = name,
                ?result,
                ?wait,
                "background worker ended, starting it again"
            );
            tokio::time::sleep(wait).await;
            worker = start();
            hub.note_worker_restart(name);
        }
    });
}

/// Runs `work` so that a panic in it is an answer, not the end of the caller.
/// It ends with the caller, like a future awaited directly.
pub async fn contained<T: Send + 'static>(
    work: impl Future<Output = T> + Send + 'static,
) -> Result<T, JoinError> {
    let mut set = JoinSet::new();
    set.spawn(work);
    set.join_next().await.expect("one task was started")
}

/// Runs one task of many (a follower, a pane's poller) to its end; after a panic
/// it is started again with a growing delay. It ends with the caller.
pub async fn until_done<F>(name: &'static str, start: impl Fn() -> F)
where
    F: Future<Output = ()> + Send + 'static,
{
    let mut delay = None;
    loop {
        let started = Instant::now();
        let Err(error) = contained(start()).await else {
            return;
        };
        let wait = next_delay(FIRST_DELAY, delay, started.elapsed());
        delay = Some(wait);
        tracing::error!(task = name, %error, ?wait, "task panicked, starting it again");
        tokio::time::sleep(wait).await;
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    #[tokio::test]
    async fn a_worker_that_ends_is_started_again_alone() {
        let hub = Arc::new(Hub::new());
        let starts = Arc::new(AtomicUsize::new(0));
        let count = starts.clone();
        keep_after(Duration::from_millis(200), &hub, "test", move || {
            let n = count.fetch_add(1, Ordering::SeqCst);
            tokio::spawn(async move {
                match n {
                    0 => panic!("on purpose"),
                    1 => {}
                    _ => std::future::pending().await,
                }
            })
        });
        keep(&hub, "other", || tokio::spawn(std::future::pending()));
        let until = async |done: &dyn Fn() -> bool| {
            tokio::time::timeout(Duration::from_secs(10), async {
                while !done() {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            })
            .await
            .unwrap();
        };
        until(&|| hub.failed_workers() == ["test"]).await;
        until(&|| hub.worker_restarts() == [("test", 2)].into()).await;
        assert_eq!(starts.load(Ordering::SeqCst), 3);
        assert!(hub.failed_workers().is_empty());
    }

    #[tokio::test]
    async fn a_task_runs_to_its_end_in_spite_of_a_panic() {
        let starts = Arc::new(AtomicUsize::new(0));
        let count = starts.clone();
        let task = until_done("test", move || {
            let n = count.fetch_add(1, Ordering::SeqCst);
            async move { assert!(n > 0, "on purpose") }
        });
        let limit = Duration::from_secs(10);
        tokio::time::timeout(limit, task).await.unwrap();
        assert_eq!(starts.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn the_delay_grows_until_the_worker_holds() {
        let short = Duration::from_secs(1);
        let mut delay = None;
        let mut delays = Vec::new();
        for _ in 0..8 {
            let next = next_delay(FIRST_DELAY, delay, short);
            delays.push(next.as_secs());
            delay = Some(next);
        }
        assert_eq!(delays, [1, 2, 4, 8, 16, 32, 60, 60]);
        assert_eq!(next_delay(FIRST_DELAY, delay, HEALTHY), FIRST_DELAY);
    }

    #[tokio::test]
    async fn contained_work_panics_alone_and_ends_with_its_caller() {
        assert!(contained(async { panic!("on purpose") }).await.is_err());
        assert_eq!(contained(async { 7 }).await.unwrap(), 7);
        let alive = Arc::new(());
        let held = alive.clone();
        let work = contained(async move {
            let _held = held;
            std::future::pending::<()>().await
        });
        let ended = tokio::time::timeout(Duration::from_millis(20), work).await;
        assert!(ended.is_err());
        tokio::time::timeout(Duration::from_secs(5), async {
            while Arc::strong_count(&alive) > 1 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
    }
}
