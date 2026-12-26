//! What became of each send, by the id its client gave it.
//!
//! A client that lost its connection during a send asks here, or sends again
//! with the same id: a prompt is typed once. The outcomes are kept for an hour
//! and survive a restart (`operations.json` in the state directory, without
//! any text). A send that a dying daemon cut off has an unknown outcome and is
//! never repeated by itself. See "Sending twice" in `docs/design.md`. The
//! starts of new agents are kept the same way (`starts.json`).

use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use axum::extract::Path as AxumPath;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::{Json, Router, routing::get};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::json;
use tmux_harness_core::send::SendError;
use tokio::sync::watch;

use crate::sending::Delivery;
use crate::server::AppState;

const KEEP: Duration = Duration::from_secs(3600);
const MOST: usize = 256;
const ID_LENGTH: usize = 64;

pub type Outcome<T = Delivery> = Result<T, SendError>;

/// What a repeated action answers with again.
pub trait Answer: Clone + Serialize + DeserializeOwned + Send + Sync + 'static {}
impl<T: Clone + Serialize + DeserializeOwned + Send + Sync + 'static> Answer for T {}

/// An agent that was started, by `POST /v1/sessions/new` with an `operationId`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Started {
    /// The session as it was answered.
    pub session: serde_json::Value,
    pub pane_id: String,
    /// Pane ids start again with the tmux server; this tells two of the same id apart.
    pub pane_pid: Option<u32>,
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/v1/operations/{id}", get(sends))
        .route("/v1/starts/{id}", get(started))
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(bound = "T: Answer")]
struct Record<T> {
    id: String,
    /// Unix seconds.
    started: u64,
    /// `None` in the file: it had not ended when the file was written.
    #[serde(default)]
    outcome: Option<Outcome<T>>,
}

struct Operation<T> {
    id: String,
    started: u64,
    outcome: watch::Sender<Option<Outcome<T>>>,
}

/// Oldest first.
pub struct Operations<T = Delivery> {
    path: PathBuf,
    all: Mutex<Vec<Arc<Operation<T>>>>,
}

fn unknown() -> SendError {
    SendError::after_enter(
        "outcome_unknown",
        "the daemon ended during this send; look whether the agent has the prompt",
    )
}

/// Nothing reached the agent: the same id may try again.
fn repeatable<T>(outcome: &Outcome<T>) -> bool {
    outcome.as_ref().is_err_and(|e| !e.duplicate_risk)
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

pub fn valid(id: &str) -> bool {
    (1..=ID_LENGTH).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

impl<T: Answer> Operations<T> {
    fn open(path: &Path) -> Self {
        let records: Vec<Record<T>> = match std::fs::read(path) {
            Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or_else(|error| {
                tracing::warn!(%error, "the outcomes of earlier sends cannot be read");
                Vec::new()
            }),
            Err(_) => Vec::new(),
        };
        let all = records.into_iter().map(|r| {
            let outcome = r.outcome.unwrap_or_else(|| Err(unknown()));
            Arc::new(Operation {
                id: r.id,
                started: r.started,
                outcome: watch::channel(Some(outcome)).0,
            })
        });
        Self {
            path: path.to_path_buf(),
            all: Mutex::new(all.collect()),
        }
    }

    /// Runs `send` under `id`, or gives the outcome of the send that had it before (waiting for
    /// its end). It goes on when the caller is dropped.
    pub async fn once(
        &'static self,
        id: String,
        send: impl Future<Output = Outcome<T>> + Send + 'static,
    ) -> Outcome<T> {
        let (operation, new) = self.begin(&id);
        let mut outcome = operation.outcome.subscribe();
        if new {
            tokio::spawn(crate::order::complete(async move {
                // Known to the file before the first key, or a restart would forget it
                self.save().await;
                // A panic must not leave others waiting
                let ended = tokio::spawn(send).await;
                let ended = ended.unwrap_or_else(|_| {
                    Err(SendError::after_enter("send_failed", "worker join error"))
                });
                operation.outcome.send_replace(Some(ended));
                self.save().await;
            }));
        }
        let ended = outcome.wait_for(Option::is_some).await;
        ended
            .ok()
            .and_then(|o| o.clone())
            .unwrap_or_else(|| Err(unknown()))
    }

    fn begin(&self, id: &str) -> (Arc<Operation<T>>, bool) {
        let mut all = self.all.lock().unwrap_or_else(|e| e.into_inner());
        let oldest = now().saturating_sub(KEEP.as_secs());
        all.retain(|o| {
            let ended = o.outcome.borrow();
            let again = o.id == id && ended.as_ref().is_some_and(repeatable);
            ended.is_none() || (o.started >= oldest && !again)
        });
        if let Some(known) = all.iter().find(|o| o.id == id) {
            return (known.clone(), false);
        }
        if all.len() >= MOST
            && let Some(ended) = all.iter().position(|o| o.outcome.borrow().is_some())
        {
            all.remove(ended);
        }
        let operation = Arc::new(Operation {
            id: id.to_string(),
            started: now(),
            outcome: watch::channel(None).0,
        });
        all.push(operation.clone());
        (operation, true)
    }

    fn find(&self, id: &str) -> Option<Option<Outcome<T>>> {
        let all = self.all.lock().unwrap_or_else(|e| e.into_inner());
        let found = all.iter().find(|o| o.id == id)?;
        let outcome = found.outcome.borrow().clone();
        Some(outcome)
    }

    async fn save(&'static self) {
        let written = tokio::task::spawn_blocking(move || self.write()).await;
        if let Ok(Err(error)) = written {
            tracing::warn!(%error, "the outcomes of sends cannot be saved");
        }
    }

    fn write(&self) -> std::io::Result<()> {
        use std::io::Write;
        use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
        static WRITING: Mutex<()> = Mutex::new(());
        // One after the other, each with what is known by then
        let _writing = WRITING.lock().unwrap_or_else(|e| e.into_inner());
        let records: Vec<Record<T>> = {
            let all = self.all.lock().unwrap_or_else(|e| e.into_inner());
            let record = |o: &Arc<Operation<T>>| Record {
                id: o.id.clone(),
                started: o.started,
                outcome: o.outcome.borrow().clone(),
            };
            all.iter().map(record).collect()
        };
        if let Some(dir) = self.path.parent() {
            std::fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(dir)?;
        }
        let new = self.path.with_extension("json.new");
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&new)?;
        file.write_all(&serde_json::to_vec(&records)?)?;
        std::fs::rename(new, &self.path)
    }
}

pub fn operations() -> &'static Operations {
    static OPERATIONS: OnceLock<Operations> = OnceLock::new();
    OPERATIONS.get_or_init(|| {
        Operations::open(&tmux_harness_core::resume::state_dir().join("operations.json"))
    })
}

pub fn starts() -> &'static Operations<Started> {
    static STARTS: OnceLock<Operations<Started>> = OnceLock::new();
    STARTS.get_or_init(|| {
        Operations::open(&tmux_harness_core::resume::state_dir().join("starts.json"))
    })
}

async fn sends(AxumPath(id): AxumPath<String>) -> Response {
    show(operations(), &id)
}

async fn started(AxumPath(id): AxumPath<String>) -> Response {
    show(starts(), &id)
}

/// 404 with this body: nothing with this id came here in the last hour.
fn show<T: Answer>(known: &Operations<T>, id: &str) -> Response {
    match known.find(id) {
        None => (
            StatusCode::NOT_FOUND,
            Json(json!({"code": "operation_unknown", "message": "nothing with this id came here"})),
        )
            .into_response(),
        Some(None) => Json(json!({"state": "running"})).into_response(),
        Some(Some(Ok(sent))) => Json(json!({"state": "sent", "result": sent})).into_response(),
        Some(Some(Err(e))) => Json(json!({"state": "failed", "error": e})).into_response(),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    fn at(path: &Path) -> &'static Operations {
        Box::leak(Box::new(Operations::open(path)))
    }

    fn sent() -> Outcome {
        Ok(Delivery {
            delivered: true,
            confirmed_by: Some("hook".into()),
            ..Delivery::default()
        })
    }

    #[tokio::test]
    async fn an_id_is_sent_once_and_remembered_across_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state/operations.json");
        let known = at(&path);
        let count = Arc::new(AtomicUsize::new(0));
        let send = |count: &Arc<AtomicUsize>| {
            let count = count.clone();
            async move {
                tokio::time::sleep(Duration::from_millis(100)).await;
                count.fetch_add(1, Ordering::SeqCst);
                sent()
            }
        };
        // The client goes away during the send, and comes back twice
        let gone = known.once("a".into(), send(&count));
        let gone = tokio::time::timeout(Duration::from_millis(20), gone).await;
        assert!(gone.is_err());
        assert_eq!(known.find("a"), Some(None));
        let (one, two) = tokio::join!(
            known.once("a".into(), send(&count)),
            known.once("a".into(), send(&count))
        );
        assert_eq!((one, two), (sent(), sent()));
        assert_eq!(count.load(Ordering::SeqCst), 1);
        assert_eq!(known.find("b"), None);

        // Saved right after the answer
        let end = std::time::Instant::now() + Duration::from_secs(5);
        while at(&path).find("a") != Some(Some(sent())) {
            assert!(std::time::Instant::now() < end);
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(at(&path).once("a".into(), send(&count)).await, sent());
        assert_eq!(count.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn a_send_cut_off_by_the_end_of_the_daemon_is_not_repeated() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("operations.json");
        let started = Arc::new(tokio::sync::Notify::new());
        let signal = started.clone();
        let hangs = async move {
            signal.notify_one();
            std::future::pending::<Outcome>().await
        };
        let sending = tokio::spawn(at(&path).once("a".into(), hangs));
        // The file knows of it before anything is typed
        started.notified().await;
        let after = at(&path);
        let answer = after
            .once("a".into(), async { panic!("sent again") })
            .await
            .unwrap_err();
        assert_eq!(answer.code, "outcome_unknown");
        assert!(answer.duplicate_risk);
        sending.abort();
    }

    #[tokio::test]
    async fn a_send_that_wrote_nothing_may_be_tried_again() {
        let dir = tempfile::tempdir().unwrap();
        let known = at(&dir.path().join("operations.json"));
        let open = SendError::before_write("modal_open", "a menu is open");
        let refused = Err(open.clone());
        assert_eq!(
            known.once("a".into(), async { Err(open) }).await,
            refused.clone()
        );
        assert_eq!(known.find("a"), Some(Some(refused)));
        assert_eq!(known.once("a".into(), async { sent() }).await, sent());
        // A panic is an outcome too
        let lost = known.once("b".into(), async { panic!("on purpose") }).await;
        assert!(lost.unwrap_err().duplicate_risk);
    }

    #[test]
    fn ids_are_short_and_plain() {
        assert!(valid("5b1f6a52-7d5c-4a43-9d4e-2f8a1f0c9b11"));
        for bad in ["", "a b", "../x", "ü", &"a".repeat(65)] {
            assert!(!valid(bad), "{bad}");
        }
    }
}
