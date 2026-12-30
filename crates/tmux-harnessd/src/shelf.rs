//! The shelf: conversations whose window is closed and that are to be gone on
//! with later. Unlike a closed one's, their record never expires. See
//! "The shelf" in `docs/design.md`.

use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, RwLock};

use axum::extract::{Path as AxumPath, State};
use axum::http::{HeaderMap, StatusCode};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tmux_harness_core::model::{AgentKind, AgentLook, Moving, SessionInfo};
use tmux_harness_core::resume::{ClosedRecord, now_secs};
use tmux_harness_core::run::{TmuxError, failed};
use tmux_harness_core::tmux;
use tokio::sync::broadcast::error::RecvError;

use crate::hub::{Hub, HubEvent};
use crate::labels::LabelRequest;
use crate::order::{self, Target};
use crate::server::{self, AppState};

type Error = (StatusCode, String);

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/v1/sessions/{id}/shelve", post(shelve))
        .route("/v1/shelf", get(list))
        .route("/v1/shelf/{id}", delete(discard))
        .route("/v1/shelf/{id}/resume", post(resume))
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Entry {
    /// What starts it again; `closed_at` is when it was shelved.
    record: ClosedRecord,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    last_words: Option<String>,
    /// The pane it was closed in, which may still be listed for a moment.
    #[serde(skip)]
    pane: String,
}

impl Entry {
    /// The id its session had, and will have again.
    fn id(&self) -> String {
        format!(
            "{}:{}",
            self.record.kind.as_str(),
            self.record.agent_session
        )
    }
}

/// A shelved conversation as clients see it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ShelfItem {
    id: String,
    agent: AgentKind,
    #[serde(flatten)]
    look: AgentLook,
    title: String,
    cwd: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    model: Option<String>,
    tmux_session: String,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pinned: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    last_words: Option<String>,
    /// Unix seconds.
    shelved_at: u64,
    /// On its way to another host.
    #[serde(skip_serializing_if = "Option::is_none")]
    moving: Option<Moving>,
}

/// What another host needs to have it on its shelf as it was here.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Shelved {
    record: ClosedRecord,
    #[serde(default)]
    last_words: Option<String>,
    /// The name the user gave it.
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    pinned: bool,
}

/// Empty and in memory only until [`Shelf::open`].
#[derive(Default)]
pub struct Shelf {
    /// Newest first.
    all: RwLock<Vec<Entry>>,
    /// Where they are kept; held while they are changed and written.
    path: Mutex<Option<PathBuf>>,
}

impl Shelf {
    fn path(&self) -> MutexGuard<'_, Option<PathBuf>> {
        self.path.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn all(&self) -> Vec<Entry> {
        self.all.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Reads the file and keeps the shelf there from now on.
    pub fn open(&self, path: PathBuf) {
        let read = read(&path).unwrap_or_else(|e| {
            tracing::warn!("cannot read {}: {e}", path.display());
            Vec::new()
        });
        *self.all.write().unwrap_or_else(|e| e.into_inner()) = read;
        *self.path() = Some(path);
    }

    /// Changes the shelf; it only counts once it is written. The file is read
    /// again first: the daemon of another tmux server may share it.
    fn change<T>(&self, change: impl FnOnce(&mut Vec<Entry>) -> T) -> std::io::Result<T> {
        let path = self.path();
        let before = self.all();
        let (next, result) = match path.as_deref() {
            Some(path) => {
                let _lock = lock(path)?;
                let mut next = read(path)?;
                for entry in &mut next {
                    if let Some(known) = before.iter().find(|e| e.record == entry.record) {
                        entry.pane.clone_from(&known.pane);
                    }
                }
                let on_disk = next.clone();
                let result = change(&mut next);
                if next != on_disk {
                    write(path, &next)?;
                }
                (next, result)
            }
            None => {
                let mut next = before;
                let result = change(&mut next);
                (next, result)
            }
        };
        *self.all.write().unwrap_or_else(|e| e.into_inner()) = next;
        Ok(result)
    }

    fn put(&self, entry: Entry) -> std::io::Result<()> {
        self.change(|all| {
            all.retain(|e| e.id() != entry.id());
            all.insert(0, entry);
        })
    }

    /// Whether it was there.
    fn take(&self, id: &str) -> std::io::Result<bool> {
        self.change(|all| {
            let before = all.len();
            all.retain(|e| e.id() != id);
            all.len() != before
        })
    }

    fn find(&self, id: &str) -> Option<Entry> {
        let all = self.all.read().unwrap_or_else(|e| e.into_inner());
        all.iter().find(|e| e.id() == id).cloned()
    }

    /// Whether the session shows a shelved conversation in another pane than
    /// the one that was closed for it: somebody opened it by other means.
    fn opened_by(&self, session: &SessionInfo) -> bool {
        let all = self.all.read().unwrap_or_else(|e| e.into_inner());
        all.iter()
            .any(|e| e.pane != session.pane_id && e.id() == session.id)
    }
}

/// Serializes daemons that share the file.
fn lock(path: &Path) -> std::io::Result<std::fs::File> {
    if let Some(dir) = path.parent() {
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)?;
    }
    let file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(path.with_extension("json.lock"))?;
    file.lock()?;
    Ok(file)
}

fn read(path: &Path) -> std::io::Result<Vec<Entry>> {
    match std::fs::read_to_string(path) {
        Ok(text) => Ok(serde_json::from_str(&text).unwrap_or_else(|e| {
            tracing::warn!("{} is not readable, kept aside: {e}", path.display());
            let _ = std::fs::rename(path, path.with_extension("json.corrupt"));
            Vec::new()
        })),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(e),
    }
}

fn write(path: &Path, entries: &[Entry]) -> std::io::Result<()> {
    let tmp = path.with_extension("json.tmp");
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&tmp)?;
    file.write_all(&serde_json::to_vec(entries)?)?;
    file.sync_all()?;
    std::fs::rename(&tmp, path)
}

impl Hub {
    fn shelf_item(&self, entry: &Entry) -> ShelfItem {
        let id = entry.id();
        let record = &entry.record;
        let config = tmux_harness_core::config::current();
        let look = config
            .entries()
            .iter()
            .find(|e| Some(&e.id) == record.agent_id.as_ref())
            .map_or_else(
                || AgentLook {
                    agent_id: record.agent_id.clone(),
                    ..AgentLook::default()
                },
                |e| e.look(),
            );
        ShelfItem {
            agent: record.kind,
            look,
            title: self
                .labels
                .title(&id)
                .unwrap_or_else(|| record.label.clone()),
            cwd: record.cwd.clone(),
            model: record.model.clone(),
            tmux_session: record.tmux_session.clone(),
            pinned: self.labels.pinned(&id),
            last_words: entry.last_words.clone(),
            shelved_at: record.closed_at,
            moving: self.moves.at(&id),
            id,
        }
    }

    /// The shelved conversations, newest first.
    pub fn shelf_items(&self) -> Vec<ShelfItem> {
        let all = self.shelf.all();
        all.iter().map(|e| self.shelf_item(e)).collect()
    }

    /// The shelved conversation as if its window were still there, but without
    /// a pane, and what the shelf of another host needs of it.
    pub fn shelved(&self, id: &str) -> Option<(SessionInfo, Shelved)> {
        let Entry {
            record, last_words, ..
        } = self.shelf.find(id)?;
        let mut session = SessionInfo::bare(record.kind, id, "");
        session.cwd.clone_from(&record.cwd);
        session.look.agent_id.clone_from(&record.agent_id);
        session.title = self.labels.title(id).or(Some(record.label.clone()));
        session.model.clone_from(&record.model);
        session.window_name.clone_from(&record.window_name);
        session.tmux_session_name.clone_from(&record.tmux_session);
        let shelved = Shelved {
            record,
            last_words,
            title: self.labels.title(id),
            pinned: self.labels.pinned(id),
        };
        Some((session, shelved))
    }

    /// Puts one of another host on the shelf, under the agent it has here.
    pub fn shelve_arrived(&self, shelved: Shelved, agent: &str) -> std::io::Result<()> {
        let mut record = shelved.record;
        record.command = tmux::agent_command(record.kind, Some(agent));
        record.agent_id = Some(agent.into());
        record.token.clear();
        let entry = Entry {
            record,
            last_words: shelved.last_words,
            pane: String::new(),
        };
        let id = entry.id();
        self.shelf.put(entry)?;
        let change = LabelRequest {
            title: shelved.title,
            pinned: Some(shelved.pinned),
            ..LabelRequest::default()
        };
        if let Err(error) = self.labels.set(&id, &change, None, now_secs()) {
            tracing::warn!(%error, "a conversation arrived on the shelf without its name");
        }
        self.tell_shelf();
        Ok(())
    }

    /// How far the move of a conversation without a window is has changed.
    pub fn tell_moving(&self, id: &str) {
        if self.shelf.find(id).is_some() {
            self.tell_shelf();
        }
    }

    fn tell_shelf(&self) {
        self.publish(HubEvent::ShelfChanged {
            shelf: self.shelf_items(),
        });
    }

    pub fn off_the_shelf(&self, id: &str) -> std::io::Result<bool> {
        let was = self.shelf.take(id)?;
        if was {
            self.tell_shelf();
        }
        Ok(was)
    }
}

/// Takes conversations off the shelf that were opened by other means.
pub async fn watch(hub: Arc<Hub>) {
    let mut events = hub.subscribe();
    let mut seen = hub.sessions();
    loop {
        for session in seen.drain(..).filter(|s| hub.shelf.opened_by(s)) {
            let hub = hub.clone();
            let taken = tokio::task::spawn_blocking(move || hub.off_the_shelf(&session.id)).await;
            if let Ok(Err(error)) = taken {
                tracing::warn!(%error, "cannot take an open conversation off the shelf");
            }
        }
        match events.recv().await {
            Ok(HubEvent::SessionAdded { session } | HubEvent::SessionUpdated { session }) => {
                seen.push(session);
            }
            Ok(_) => {}
            Err(RecvError::Lagged(_)) => seen = hub.sessions(),
            Err(RecvError::Closed) => return,
        }
    }
}

fn internal(message: impl Into<String>) -> Error {
    (StatusCode::INTERNAL_SERVER_ERROR, message.into())
}

fn not_there() -> Error {
    (StatusCode::NOT_FOUND, "it is not on the shelf".into())
}

/// Not opened or thrown away while it is being copied.
fn stays_put(hub: &Hub, id: &str) -> Result<(), Error> {
    if hub.moves.at(id).is_some() {
        return Err((
            StatusCode::CONFLICT,
            "it is being moved to another host".into(),
        ));
    }
    Ok(())
}

async fn list(State(state): State<AppState>) -> Json<Value> {
    Json(json!({ "items": state.hub.shelf_items() }))
}

async fn discard(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
) -> Result<StatusCode, Error> {
    let hub = state.hub.clone();
    stays_put(&hub, &id)?;
    let was = tokio::task::spawn_blocking(move || hub.off_the_shelf(&id))
        .await
        .map_err(|_| internal("worker join error"))?
        .map_err(|e| internal(format!("not saved: {e}")))?;
    if was {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(not_there())
    }
}

/// Closes a conversation's window and puts it on the shelf. One that could not
/// be opened again stays open.
async fn shelve(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
) -> Result<(HeaderMap, Json<ShelfItem>), Error> {
    let session = server::lookup_session(&state.hub, &id)
        .await
        .map_err(server::session_lookup_error)?;
    let place = order::queue(&session.pane_id);
    let target = Target::named(session, &id);
    order::complete(async move {
        let (_turn, session) = order::admit(&state.hub, place, &target).await?;
        let mut record = server::closing_record(&session).await.ok_or((
            StatusCode::CONFLICT,
            "it is not known yet which conversation this is; send a first message".to_string(),
        ))?;
        record.closed_at = now_secs();
        // The number of a tmux session does not outlive its server
        if !session.tmux_session_name.is_empty() {
            record.tmux_session.clone_from(&session.tmux_session_name);
        }
        let entry = Entry {
            record,
            last_words: (session.live.last_words.clone()).or(session.last_snippet.clone()),
            pane: session.pane_id.clone(),
        };
        let hub = state.hub.clone();
        let item = tokio::task::spawn_blocking(move || {
            // On the shelf first: whatever happens then, it is not lost
            let (id, pane) = (entry.id(), entry.pane.clone());
            let item = hub.shelf_item(&entry);
            let saved = hub.shelf.put(entry);
            saved.map_err(|e| internal(format!("not saved, so it stays open: {e}")))?;
            if let Err(error) = tmux::kill_pane(&pane) {
                // After a timeout the pane may still go
                if error != TmuxError::TimedOut
                    && let Err(error) = hub.shelf.take(&id)
                {
                    tracing::warn!(%error, "cannot take a conversation that stays open off the shelf");
                }
                hub.tell_shelf();
                return Err((
                    StatusCode::BAD_GATEWAY,
                    failed("kill-pane", &error),
                ));
            }
            Ok(item)
        })
        .await
        .map_err(|_| internal("worker join error; outcome unknown"))??;
        state.hub.tell_shelf();
        state.hub.remove_pane(&session.pane_id);
        let headers = server::rescan_headers(state.hub.rescan().await);
        Ok((headers, Json(item)))
    })
    .await
    .ok_or_else(|| internal("worker join error; outcome unknown"))?
}

/// Opens a shelved conversation in a new window, or answers with the session
/// that shows it already.
async fn resume(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
) -> Result<(HeaderMap, Json<SessionInfo>), Error> {
    // One at a time, so that two taps do not open it twice
    static ONE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let one = ONE.lock().await;
    let hub = state.hub.clone();
    // Goes on when the client hangs up: a window without its entry gone would be opened twice
    let work = tokio::spawn(async move {
        let _one = one;
        stays_put(&hub, &id)?;
        let entry = hub.shelf.find(&id);
        let open = hub.sessions().into_iter().find(|s| s.id == id);
        if let Some(open) = open.filter(|s| entry.as_ref().is_none_or(|e| e.pane != s.pane_id)) {
            let (hub, id) = (hub.clone(), id.clone());
            let _ = tokio::task::spawn_blocking(move || hub.off_the_shelf(&id)).await;
            return Ok((HeaderMap::new(), Json(open)));
        }
        let record = entry.ok_or_else(not_there)?.record;
        let (kind, conversation, model) = (
            record.kind,
            record.agent_session.clone(),
            record.model.clone(),
        );
        let shelf = hub.clone();
        let session = tokio::task::spawn_blocking(move || {
            if !tmux_harness_core::quick::there(Path::new(&record.cwd)) {
                let message = format!("{} no longer exists", record.cwd);
                return Err((StatusCode::CONFLICT, message));
            }
            let session =
                tmux::resume_session(&record).map_err(|e| (StatusCode::BAD_GATEWAY, e))?;
            if let Err(error) = shelf.off_the_shelf(&id) {
                // It is open; `watch` tries again when its session shows up
                tracing::warn!(%error, "resumed a conversation that stays on the shelf");
            }
            Ok(session)
        })
        .await
        .map_err(|_| internal("worker join error; outcome unknown"))??;
        // OpenCode's TUI takes no --model: switch it through the server.
        if kind == AgentKind::Opencode
            && let Some(model) = model
        {
            crate::opencode::restore_model(conversation, model);
        }
        let headers = server::rescan_headers(hub.rescan().await);
        let session = hub.find(&session.pane_id).unwrap_or(session);
        Ok((headers, Json(session)))
    });
    work.await
        .map_err(|_| internal("worker join error; outcome unknown"))?
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(conversation: &str, at: u64) -> Entry {
        Entry {
            record: ClosedRecord {
                token: String::new(),
                kind: AgentKind::Codex,
                agent_id: Some("codex".into()),
                command: "codex".into(),
                cwd: "/w".into(),
                agent_session: conversation.into(),
                model: Some("gpt-6".into()),
                tmux_session: "main".into(),
                window_name: "w".into(),
                window_index: 3,
                label: "Fix it".into(),
                closed_at: at,
            },
            last_words: Some("All green.".into()),
            pane: "%1".into(),
        }
    }

    #[test]
    fn it_is_kept_until_it_is_taken() {
        let dir = std::env::temp_dir().join(format!("tmux-harness-shelf-{}", std::process::id()));
        let path = dir.join("shelf.json");
        let (one, other) = (Shelf::default(), Shelf::default());
        one.open(path.clone());
        other.open(path.clone());
        one.put(entry("a", 1)).unwrap();
        // The daemon of another tmux server does not write over it
        other.put(entry("b", 2)).unwrap();
        one.put(entry("a", 3)).unwrap();
        let ids = |s: &Shelf| s.all().iter().map(Entry::id).collect::<Vec<_>>();
        assert_eq!(ids(&one), ["codex:a", "codex:b"]);

        let again = Shelf::default();
        again.open(path.clone());
        assert_eq!(ids(&again), ["codex:a", "codex:b"]);
        assert_eq!(again.find("codex:a").unwrap().record.closed_at, 3);
        assert!(again.take("codex:a").unwrap());
        assert!(!again.take("codex:a").unwrap());
        assert_eq!(ids(&again), ["codex:b"]);

        std::fs::write(&path, "broken").unwrap();
        let broken = Shelf::default();
        broken.open(path.clone());
        assert!(broken.all().is_empty());
        assert!(path.with_extension("json.corrupt").exists());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn clients_see_the_name_and_pin_it_has_now() {
        let hub = Hub::new();
        hub.shelf.put(entry("a", 7)).unwrap();
        let change = serde_json::from_value(json!({"title": "Mine", "pinned": true})).unwrap();
        hub.labels.set("codex:a", &change, None, 1).unwrap();
        let items = serde_json::to_value(hub.shelf_items()).unwrap();
        let item = &items[0];
        assert_eq!(item["id"], "codex:a");
        assert_eq!(item["agent"], "codex");
        assert_eq!(item["agentId"], "codex");
        assert_eq!(item["title"], "Mine");
        assert_eq!(item["pinned"], true);
        assert_eq!(item["tmuxSession"], "main");
        assert_eq!(item["lastWords"], "All green.");
        assert_eq!(item["shelvedAt"], 7);
    }

    #[tokio::test]
    async fn opened_by_other_means_it_leaves_the_shelf() {
        let hub = Arc::new(Hub::new());
        hub.shelf.put(entry("a", 1)).unwrap();
        // The pane that is being closed is still listed: that does not count
        hub.upsert_session(SessionInfo::bare(AgentKind::Codex, "codex:a", "%1"));
        let mut events = hub.subscribe();
        let watching = tokio::spawn(watch(hub.clone()));
        tokio::task::yield_now().await;
        assert_eq!(hub.shelf_items().len(), 1);
        hub.upsert_session(SessionInfo::bare(AgentKind::Codex, "codex:a", "%2"));
        let left = async {
            loop {
                if let HubEvent::ShelfChanged { shelf } = events.recv().await.unwrap() {
                    return shelf;
                }
            }
        };
        let wait = std::time::Duration::from_secs(5);
        assert!(tokio::time::timeout(wait, left).await.unwrap().is_empty());
        assert!(hub.shelf_items().is_empty());
        watching.abort();
    }
}
