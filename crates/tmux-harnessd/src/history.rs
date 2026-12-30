//! `/v1/history`: the recorded conversations of the configured agents, also
//! the ones that no longer run, to look for one and open it again. See
//! "Recorded conversations" in `docs/design.md`.
//!
//! Nothing runs unless a client asks. A listing walks the agents' directories
//! once; what an unchanged transcript says about itself is remembered.

use std::collections::HashMap;
use std::sync::{
    Arc, LazyLock, Mutex, PoisonError,
    atomic::{AtomicBool, Ordering},
};
use std::time::{Duration, Instant};

use axum::{
    Json, Router,
    extract::{Path, Query, State},
    http::StatusCode,
    routing::{get, post},
};
use serde::{Deserialize, Serialize};
use tmux_harness_core::model::{CreateSessionRequest, SessionInfo};
use tmux_harness_core::{config, resume::is_plain_id, tmux};
use tmux_harness_history::{
    Agents, Cache, Message, Needle, Role, Session, SessionKey, Texts, active_sessions, agents_of,
    discover, preview, search_messages,
};
use tokio::sync::Semaphore;

use crate::server::AppState;

const PAGE: usize = 30;
const MAX_PAGE: usize = 100;
/// A page of a search that takes longer is answered with what it found, and
/// `next` goes on from there.
const SEARCH_FOR: Duration = Duration::from_secs(3);
/// A conversation opened this recently is not opened again: the registry may
/// not know yet which one the new window shows.
const JUST_OPENED: Duration = Duration::from_secs(60);

static CACHE: LazyLock<Cache> = LazyLock::new(Cache::default);
static TEXTS: LazyLock<Texts> = LazyLock::new(Texts::in_cache);
/// When and in which pane a conversation was opened.
type Opened = HashMap<SessionKey, (Instant, String)>;
static OPENED: LazyLock<Mutex<Opened>> = LazyLock::new(Mutex::default);
/// Listings and searches read many files: not more than two at a time.
static READERS: Semaphore = Semaphore::const_new(2);
static RESUMING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

type Error = (StatusCode, Json<serde_json::Value>);

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/v1/history", get(list))
        .route("/v1/history/resume", post(resume))
        .route("/v1/history/{agent}/{id}", get(show))
}

fn error(status: StatusCode, code: &str, message: impl Into<String>) -> Error {
    (
        status,
        Json(serde_json::json!({"code": code, "message": message.into()})),
    )
}

fn agents() -> Agents {
    config::refresh(false);
    agents_of(&config::current())
}

#[derive(Deserialize, Default)]
struct ListQuery {
    /// Words that the title, the directory, the agent or the id contain, or
    /// with `messages` a text that a message contains.
    #[serde(default)]
    q: String,
    #[serde(default)]
    messages: bool,
    agent: Option<String>,
    cwd: Option<String>,
    limit: Option<usize>,
    /// `next` of the page before.
    before: Option<f64>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Item {
    /// The configured agent (`id` of `GET /v1/agents`).
    agent: String,
    kind: &'static str,
    id: String,
    title: String,
    cwd: String,
    /// Unix seconds of the last change.
    updated_at: f64,
    /// The session that shows it right now (`id` of `GET /v1/sessions`).
    #[serde(skip_serializing_if = "Option::is_none")]
    session: Option<String>,
    /// Its directory is gone, so it cannot be opened.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    missing: bool,
    /// Recorded on another host.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    remote: bool,
    /// The host it was moved to; this is the copy that stayed.
    #[serde(skip_serializing_if = "Option::is_none")]
    moved_to: Option<String>,
    /// The latest message that contains the searched text.
    #[serde(rename = "match", skip_serializing_if = "Option::is_none")]
    found: Option<Line>,
}

#[derive(Serialize)]
struct Line {
    role: &'static str,
    text: String,
}

impl From<Message> for Line {
    fn from(message: Message) -> Self {
        Self {
            role: match message.role {
                Role::User => "user",
                Role::Assistant => "assistant",
            },
            text: message.text,
        }
    }
}

#[derive(Serialize)]
struct Listing {
    items: Vec<Item>,
    /// `before` of the next page; absent at the end.
    #[serde(skip_serializing_if = "Option::is_none")]
    next: Option<f64>,
}

/// The open sessions by the conversation they show.
fn open_sessions(sessions: Vec<SessionInfo>) -> HashMap<String, SessionInfo> {
    sessions.into_iter().map(|s| (s.id.clone(), s)).collect()
}

fn registry_id(session: &Session) -> String {
    format!("{}:{}", session.kind.as_str(), session.key.1)
}

fn item(session: &Session, open: &HashMap<String, SessionInfo>, found: Option<Message>) -> Item {
    Item {
        agent: session.key.0.clone(),
        kind: session.kind.as_str(),
        id: session.key.1.clone(),
        title: session.title.chars().take(300).collect(),
        cwd: session.cwd.to_string_lossy().into_owned(),
        updated_at: session.stamp,
        session: open.get(&registry_id(session)).map(|s| s.id.clone()),
        missing: session.remote.is_none()
            && !tmux_harness_core::quick::could_be_there(&session.cwd),
        remote: session.remote.is_some(),
        moved_to: crate::transfer::moved_to(&session.key.1),
        found: found.map(Line::from),
    }
}

fn mentions(session: &Session, words: &[String]) -> bool {
    let text = format!(
        "{}\n{}\n{}\n{}",
        session.title,
        session.cwd.display(),
        session.key.0,
        session.key.1
    )
    .to_lowercase();
    words.iter().all(|word| text.contains(word))
}

fn in_directory(session: &Session, cwd: &str) -> bool {
    if cwd.starts_with('/') {
        session.cwd.as_os_str() == cwd
    } else {
        let directory = session.cwd.to_string_lossy().to_lowercase();
        directory.contains(&cwd.to_lowercase())
    }
}

/// What a listing reads, and remembers.
#[derive(Clone, Copy)]
struct Records<'a> {
    agents: &'a Agents,
    cache: &'a Cache,
    texts: &'a Texts,
}

fn page(
    records: Records,
    query: &ListQuery,
    open: &HashMap<String, SessionInfo>,
    named: &dyn Fn(&str) -> Option<String>,
    gone: &AtomicBool,
) -> Listing {
    let limit = query.limit.unwrap_or(PAGE).clamp(1, MAX_PAGE);
    let words: Vec<String> = query
        .q
        .to_lowercase()
        .split_whitespace()
        .map(str::to_owned)
        .collect();
    let needle = query.messages.then(|| Needle::new(&query.q)).flatten();
    let deadline = Instant::now() + SEARCH_FOR;
    let mut listing = Listing {
        items: Vec::new(),
        next: None,
    };
    let mut last = None;
    // The messages are searched once it is known where
    let mut unsure = Vec::new();
    discover(records.agents, records.cache, |mut session| {
        if gone.load(Ordering::Relaxed) {
            return false;
        }
        if let Some(name) = named(&registry_id(&session)) {
            session.title = name;
        }
        if query.before.is_some_and(|before| session.stamp >= before) {
            return true;
        }
        // There is more: this one and what follows belong to the next page.
        if needle.is_none() && listing.items.len() >= limit {
            listing.next = last;
            if listing.next.is_some() {
                return false;
            }
        }
        let before = last.replace(session.stamp);
        if query.agent.as_ref().is_some_and(|a| *a != session.key.0)
            || query
                .cwd
                .as_ref()
                .is_some_and(|c| !in_directory(&session, c))
        {
            return true;
        }
        let listed = mentions(&session, &words);
        if needle.is_some() {
            unsure.push(Unsure {
                session,
                before,
                listed,
            });
        } else if listed {
            listing.items.push(item(&session, open, None));
        }
        true
    });
    let Some(needle) = needle else {
        return listing;
    };
    let gone = || gone.load(Ordering::Relaxed);
    // What the title has needs no message
    let searched: Vec<_> = unsure
        .iter()
        .map(|one| (!one.listed).then_some(&one.session))
        .collect();
    search_messages(&searched, &needle, records.texts, gone, |i, found| {
        let one = &unsure[i];
        // A search without any progress in its time would never end.
        if (listing.items.len() >= limit || Instant::now() >= deadline)
            && let Some(before) = one.before
        {
            listing.next = Some(before);
            return false;
        }
        if one.listed {
            listing.items.push(item(&one.session, open, None));
        } else if let Some(found) = found {
            let found = Message {
                text: excerpt(&found.text, &needle),
                ..found
            };
            listing.items.push(item(&one.session, open, Some(found)));
        }
        true
    });
    listing
}

/// A conversation that a search through the messages comes to.
struct Unsure {
    session: Session,
    /// The stamp of the one before it.
    before: Option<f64>,
    /// Its title or folder has the words.
    listed: bool,
}

/// The part of `text` around the searched words, on one line.
fn excerpt(text: &str, needle: &Needle) -> String {
    const BEFORE: usize = 40;
    const LENGTH: usize = 200;
    let at = needle.pattern.find(text).map_or(0, |hit| hit.start());
    let start = text[..at]
        .char_indices()
        .rev()
        .nth(BEFORE)
        .map_or(0, |(i, _)| i);
    let mut shown = String::from(if start > 0 { "…" } else { "" });
    let part: String = text[start..].chars().take(LENGTH).collect();
    shown.push_str(&part.split_whitespace().collect::<Vec<_>>().join(" "));
    if start + part.len() < text.len() {
        shown.push('…');
    }
    shown
}

/// Tells the reading thread that nobody waits for its answer any more.
struct Gone(Arc<AtomicBool>);

impl Drop for Gone {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

async fn reading<T: Send + 'static>(
    read: impl FnOnce(&AtomicBool) -> T + Send + 'static,
) -> Result<T, Error> {
    let failed = |_| {
        error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "failed",
            "reading failed",
        )
    };
    let gone = Arc::new(AtomicBool::new(false));
    let _guard = Gone(gone.clone());
    let permit = READERS.acquire().await.expect("never closed");
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        read(&gone)
    })
    .await
    .map_err(failed)
}

async fn list(
    State(state): State<AppState>,
    Query(query): Query<ListQuery>,
) -> Result<Json<Listing>, Error> {
    let open = open_sessions(state.hub.sessions());
    let hub = state.hub.clone();
    reading(move |gone| {
        let named = |id: &str| hub.labels.name(id);
        let records = Records {
            agents: &agents(),
            cache: &CACHE,
            texts: &TEXTS,
        };
        page(records, &query, &open, &named, gone)
    })
    .await
    .map(Json)
}

fn find(agent: &str, id: &str, gone: &AtomicBool) -> Option<Session> {
    let mut found = None;
    discover(&agents(), &CACHE, |session| {
        if session.key.0 == agent && session.key.1 == id {
            found = Some(session);
        }
        found.is_none() && !gone.load(Ordering::Relaxed)
    });
    found
}

/// The recorded conversation with the id that its session had. Reads files.
pub(crate) fn recorded(id: &str) -> Option<Session> {
    let mut found = None;
    discover(&agents(), &CACHE, |session| {
        if registry_id(&session) == id {
            found = Some(session);
        }
        found.is_none()
    });
    found
}

fn unknown() -> Error {
    error(
        StatusCode::NOT_FOUND,
        "unknown_conversation",
        "no such conversation",
    )
}

#[derive(Serialize)]
struct Shown {
    #[serde(flatten)]
    item: Item,
    /// The last messages, oldest first.
    messages: Vec<Line>,
}

async fn show(
    State(state): State<AppState>,
    Path((agent, id)): Path<(String, String)>,
) -> Result<Json<Shown>, Error> {
    let open = open_sessions(state.hub.sessions());
    let hub = state.hub.clone();
    reading(move |gone| {
        let mut session = find(&agent, &id, gone)?;
        if let Some(name) = hub.labels.name(&registry_id(&session)) {
            session.title = name;
        }
        Some(Shown {
            item: item(&session, &open, None),
            messages: preview(&session).into_iter().map(Line::from).collect(),
        })
    })
    .await?
    .map(Json)
    .ok_or_else(unknown)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ResumeRequest {
    agent: String,
    id: String,
    tmux_session: Option<String>,
    /// Open it although a process outside tmux has it open.
    #[serde(default)]
    force: bool,
}

/// Opens the conversation in a new window, or answers with the session that
/// shows it already.
async fn resume(
    State(state): State<AppState>,
    Json(request): Json<ResumeRequest>,
) -> Result<Json<SessionInfo>, Error> {
    // One at a time, so that two taps do not open it twice.
    let _one = RESUMING.lock().await;
    let key = (request.agent.clone(), request.id.clone());
    let key_id = key.1.clone();
    let just_opened = {
        let mut opened = OPENED.lock().unwrap_or_else(PoisonError::into_inner);
        opened.retain(|_, (at, _)| at.elapsed() < JUST_OPENED);
        opened.get(&key).map(|(_, pane)| pane.clone())
    };
    if let Some(session) = just_opened.and_then(|pane| state.hub.find(&pane)) {
        return Ok(Json(session));
    }
    let open = open_sessions(state.hub.sessions());
    let hub = state.hub.clone();
    let session = reading(move |gone| {
        let session = find(&request.agent, &request.id, gone).ok_or_else(unknown)?;
        if let Some(open) = open.get(&registry_id(&session)) {
            return Ok(open.clone());
        }
        if hub.moves.at(&registry_id(&session)).is_some() {
            return Err(error(
                StatusCode::CONFLICT,
                "moving",
                "it is being moved to another host",
            ));
        }
        launch(&session, request.tmux_session.as_deref(), request.force)
    })
    .await??;
    OPENED
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .insert(key, (Instant::now(), session.pane_id.clone()));
    // Wherever it went, it goes on here
    crate::transfer::is_back(&key_id);
    state.hub.rescan().await;
    Ok(Json(state.hub.find(&session.pane_id).unwrap_or(session)))
}

fn launch(
    session: &Session,
    tmux_session: Option<&str>,
    force: bool,
) -> Result<SessionInfo, Error> {
    let failed = |message| error(StatusCode::BAD_GATEWAY, "not_started", message);
    let agent = &session.key.0;
    if let Some(thread) = &session.remote {
        // atuin writes the transcript out here and starts the agent.
        if !is_plain_id(thread) {
            return Err(unknown());
        }
        let name = session.cwd.file_name().and_then(|name| name.to_str());
        return tmux::create_session(&CreateSessionRequest {
            command: Some(format!("atuin threads resume {thread}")),
            tmux_session: tmux_session.map(Into::into),
            window_name: name.map(Into::into),
            agent_id: Some(agent.clone()),
            ..CreateSessionRequest::of(session.kind)
        })
        .map_err(failed);
    }
    if !tmux_harness_core::quick::there(&session.cwd) {
        return Err(error(
            StatusCode::CONFLICT,
            "directory_gone",
            format!("{} no longer exists", session.cwd.display()),
        ));
    }
    if !force && active_sessions(&agents()).contains_key(&session.key) {
        return Err(error(
            StatusCode::CONFLICT,
            "open_elsewhere",
            "it is open in a terminal outside tmux",
        ));
    }
    tmux::resume_conversation(
        session.kind,
        agent,
        &session.key.1,
        &session.cwd.to_string_lossy(),
        tmux_session,
        &tmux::Reopen::default(),
    )
    .map_err(failed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tmux_harness_history::{Agent, Kind};

    fn conversations(root: &std::path::Path) -> Agents {
        let project = root.join("claude/projects/-work");
        fs::create_dir_all(&project).unwrap();
        for (n, (id, title, reply)) in [
            ("aaa", "Fix the login page", "Done, the needle is gone"),
            ("bbb", "Water the plants", "They are green"),
            ("ccc", "Another login problem", "Restart it"),
        ]
        .iter()
        .enumerate()
        {
            let path = project.join(format!("{id}.jsonl"));
            let cwd = root.display();
            fs::write(
                &path,
                format!(
                    "{{\"type\":\"user\",\"cwd\":\"{cwd}\",\"sessionId\":\"{id}\",\"message\":{{\"content\":\"{title}\"}}}}\n\
                     {{\"type\":\"assistant\",\"message\":{{\"content\":[{{\"type\":\"text\",\"text\":\"{reply}\"}}]}}}}\n"
                ),
            )
            .unwrap();
            let at = std::time::UNIX_EPOCH + Duration::from_secs(1_700_000_000 + n as u64);
            fs::File::open(&path).unwrap().set_modified(at).unwrap();
        }
        Agents::from([(
            "claude".into(),
            Agent {
                kind: Kind::Claude,
                config_dir: root.join("claude"),
                command: "claude".into(),
            },
        )])
    }

    /// The ids of a page without what atuin knows on the machine that runs this.
    fn ids(agents: &Agents, query: &ListQuery) -> (Vec<String>, Option<f64>) {
        let records = Records {
            agents,
            cache: &Cache::default(),
            texts: &Texts::default(),
        };
        let listing = page(
            records,
            query,
            &HashMap::new(),
            &|_| None,
            &AtomicBool::new(false),
        );
        let items = listing.items.into_iter().filter(|i| !i.remote);
        (items.map(|i| i.id).collect(), listing.next)
    }

    #[test]
    fn pages_go_from_the_latest_to_the_oldest() {
        let dir = tempfile::tempdir().unwrap();
        let agents = conversations(dir.path());
        let mut query = ListQuery {
            limit: Some(2),
            ..ListQuery::default()
        };
        let (first, next) = ids(&agents, &query);
        assert_eq!(first, ["ccc", "bbb"]);
        query.before = next;
        assert!(next.is_some());
        assert_eq!(ids(&agents, &query), (vec!["aaa".into()], None));
    }

    #[test]
    fn a_search_finds_words_of_the_title_and_text_of_the_messages() {
        let dir = tempfile::tempdir().unwrap();
        let agents = conversations(dir.path());
        let search = |q: &str, messages| {
            let query = ListQuery {
                q: q.into(),
                messages,
                ..ListQuery::default()
            };
            ids(&agents, &query).0
        };
        assert_eq!(search("LOGIN", false), ["ccc", "aaa"]);
        assert_eq!(search("page fix", false), ["aaa"]);
        assert!(search("needle", false).is_empty());
        assert_eq!(search("needle", true), ["aaa"]);
        assert!(search("nowhere", true).is_empty());
    }

    #[test]
    fn a_search_of_the_messages_has_pages_too() {
        let dir = tempfile::tempdir().unwrap();
        let agents = conversations(dir.path());
        let mut query = ListQuery {
            // Of a title, of a message and of a title
            q: "e".into(),
            messages: true,
            limit: Some(1),
            ..ListQuery::default()
        };
        let mut seen = Vec::new();
        loop {
            let (page, next) = ids(&agents, &query);
            seen.extend(page);
            query.before = next;
            if next.is_none() {
                break;
            }
        }
        assert_eq!(seen, ["ccc", "bbb", "aaa"]);
    }

    #[test]
    fn an_excerpt_shows_the_words_that_were_found() {
        let needle = Needle::new("höchst").unwrap();
        let text = format!(
            "{}Das ist\nHÖCHST selten. {}",
            "ä".repeat(300),
            "ö".repeat(300)
        );
        let shown = excerpt(&text, &needle);
        assert!(shown.starts_with("…ä") && shown.ends_with("ö…"));
        assert!(shown.contains("Das ist HÖCHST selten."));
        assert!(shown.chars().count() <= 202);
        assert_eq!(excerpt("Höchst", &needle), "Höchst");
    }

    #[test]
    fn a_conversation_whose_directory_is_gone_is_not_started() {
        let dir = tempfile::tempdir().unwrap();
        let agents = conversations(dir.path());
        let mut found = None;
        discover(&agents, &Cache::default(), |session| {
            found = Some(session);
            false
        });
        let mut session = found.unwrap();
        session.remote = None;
        session.cwd = dir.path().join("gone");
        assert!(item(&session, &HashMap::new(), None).missing);
        let (status, _) = launch(&session, None, false).unwrap_err();
        assert_eq!(status, StatusCode::CONFLICT);
    }
}
