//! Moves a conversation to another host: carries what its daemon packs up to
//! the one over there. It runs here and not in the page, so that a phone that
//! loses its connection leaves no half of a move behind. See `docs/web.md`,
//! "To another computer".

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use axum::body::Body;
use axum::extract::{Path, Request, State};
use axum::http::{Method, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::{Extension, Json};
use futures_util::StreamExt;
use http_body_util::{BodyExt, Limited};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::time::{Instant, sleep, timeout};

use crate::Config;
use crate::proxy::pass_on;
use crate::remote::{Lease, Remote};

/// How often it is asked whether the agent is done.
const LOOK: Duration = Duration::from_secs(2);
/// So often in a row it has to be done.
const CALM: u32 = 2;
const TRIES: u32 = 5;
const PATIENCE: Duration = Duration::from_secs(6 * 3600);
/// The daemon exports, or runs git, for an answer.
const ANSWER: Duration = Duration::from_secs(180);
/// To clone a large project, unpack and start.
const ARRIVE: Duration = Duration::from_secs(20 * 60);
/// For an agent to show the conversation, or to at least stay.
const START: Duration = Duration::from_secs(20);
/// How long one that has ended is still told of.
const TOLD: Duration = Duration::from_secs(600);
/// A folder larger than this is worth a warning.
const LARGE: u64 = 256 << 20;
const LENGTH: &str = "x-tmux-harness-length";

#[derive(Clone, Default)]
pub struct Moves(Arc<Mutex<Vec<Move>>>);

#[derive(Clone, Copy, PartialEq, Debug, Serialize)]
#[serde(rename_all = "lowercase")]
enum Phase {
    /// Until the agent has finished its turn.
    Waiting,
    Copying,
    Cloning,
    Starting,
    Closing,
    Done,
    Failed,
    Cancelled,
}

impl Phase {
    fn over(self) -> bool {
        matches!(self, Self::Done | Self::Failed | Self::Cancelled)
    }
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct Move {
    id: u64,
    from: String,
    to: String,
    /// The conversation, as its own host calls it.
    session: String,
    title: String,
    phase: Phase,
    /// Sent so far, compressed.
    bytes: u64,
    /// What it is called over there, once it is.
    #[serde(skip_serializing_if = "Option::is_none")]
    arrived: Option<String>,
    /// Why it failed, or what there is to know.
    #[serde(skip_serializing_if = "Option::is_none")]
    message: Option<String>,
    #[serde(skip)]
    ended: Option<Instant>,
}

impl Moves {
    fn all(&self) -> MutexGuard<'_, Vec<Move>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn change(&self, id: u64, change: impl FnOnce(&mut Move)) {
        if let Some(it) = self.all().iter_mut().find(|m| m.id == id) {
            change(it);
            if it.phase.over() {
                it.ended.get_or_insert_with(Instant::now);
            }
        }
    }

    /// Also when it is not in the list: another move of the conversation has
    /// taken its place, which only one that is over leaves.
    fn cancelled(&self, id: u64) -> bool {
        !self
            .all()
            .iter()
            .any(|m| m.id == id && m.phase != Phase::Cancelled)
    }

    /// On to the next step, unless it was called off.
    fn enter(&self, id: u64, phase: Phase) -> Result<(), String> {
        if self.cancelled(id) {
            return Err("cancelled".into());
        }
        self.change(id, |m| m.phase = phase);
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// The two daemons

/// A daemon, here or on another host.
struct Daemon {
    socket: PathBuf,
    lease: Option<Lease>,
}

impl Daemon {
    async fn of(config: &Config, name: &str) -> Result<Self, String> {
        if name.is_empty() {
            let socket = config.daemon.clone();
            return Ok(Self {
                socket,
                lease: None,
            });
        }
        let remote: &Arc<Remote> = config
            .remotes
            .iter()
            .find(|r| r.name == name)
            .ok_or("There is no such computer.")?;
        let lease = remote
            .ready()
            .await
            .map_err(|why| format!("{name} does not answer: {why}"))?;
        Ok(Self {
            socket: remote.socket(),
            lease: Some(lease),
        })
    }

    async fn send(&self, method: Method, path: &str, body: Body) -> Result<Response, String> {
        let request = Request::builder()
            .method(method)
            .uri(path)
            .header(header::CONTENT_TYPE, "application/json")
            .body(body)
            .map_err(|e| e.to_string())?;
        pass_on(&self.socket, self.lease.clone(), request)
            .await
            .map_err(|e| format!("tmux-harnessd does not answer: {e}"))
    }

    async fn ask(&self, method: Method, path: &str, body: Option<Value>) -> Result<Value, Refusal> {
        let body = body.map_or_else(Body::empty, |b| Body::from(b.to_string()));
        let answer = async { read(self.send(method, path, body).await?).await };
        timeout(ANSWER, answer)
            .await
            .unwrap_or_else(|_| Err("tmux-harnessd took too long".to_string().into()))
    }
}

#[derive(Debug)]
struct Refusal {
    status: Option<StatusCode>,
    code: String,
    message: String,
}

impl From<String> for Refusal {
    fn from(message: String) -> Self {
        Self {
            status: None,
            code: String::new(),
            message,
        }
    }
}

async fn read(response: Response) -> Result<Value, Refusal> {
    let status = response.status();
    let body = Limited::new(response.into_body(), 64 << 20);
    let bytes = body.collect().await.map_err(|e| e.to_string())?.to_bytes();
    let value: Value = serde_json::from_slice(&bytes).unwrap_or_default();
    if status.is_success() {
        return Ok(value);
    }
    let text = |key: &str| value[key].as_str().map(str::to_owned);
    let plain = || {
        let text = String::from_utf8_lossy(&bytes);
        let text: String = text.trim().chars().take(300).collect();
        if text.is_empty() {
            format!("it answered {status}")
        } else {
            text
        }
    };
    Err(Refusal {
        status: Some(status),
        code: text("code").unwrap_or_default(),
        message: text("message").unwrap_or_else(plain),
    })
}

fn session_path(session: &str) -> String {
    let mut path = String::from("/v1/sessions/");
    for byte in session.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
            path.push(char::from(byte));
        } else {
            path.push_str(&format!("%{byte:02X}"));
        }
    }
    path
}

// ---------------------------------------------------------------------------
// What a move would mean

#[derive(Clone, Deserialize)]
pub struct Wanted {
    /// The host's name; empty for this one.
    from: String,
    to: String,
    session: String,
    /// The `code`s of the notes the user has seen.
    #[serde(default)]
    accepted: Vec<String>,
}

#[derive(Serialize)]
struct Note {
    code: &'static str,
    text: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    items: Vec<String>,
}

#[derive(Serialize)]
pub struct Plan {
    title: String,
    /// It waits for the agent first.
    busy: Option<String>,
    bytes: u64,
    /// What the user has to know, and to agree to.
    notes: Vec<Note>,
    /// The project is cloned to this folder.
    #[serde(skip_serializing_if = "Option::is_none")]
    clone: Option<String>,
    /// The other host's own name.
    #[serde(skip)]
    host: String,
    #[serde(skip)]
    conversation: String,
    /// The folders that go along.
    #[serde(skip)]
    folders: Vec<String>,
}

fn strings(list: &Value) -> Vec<String> {
    let list = list.as_array().into_iter().flatten();
    list.filter_map(|v| v.as_str().map(str::to_owned)).collect()
}

fn label(config: &Config, name: &str, host: &str) -> String {
    let own = config.remotes.iter().any(|r| r.name == name);
    if own { name } else { host }.to_string()
}

async fn look(config: &Config, wanted: &Wanted) -> Result<Plan, String> {
    if wanted.from == wanted.to {
        return Err("It is on that computer already.".into());
    }
    let (from, to) = tokio::join!(
        Daemon::of(config, &wanted.from),
        Daemon::of(config, &wanted.to)
    );
    let (from, to) = (from?, to?);
    let outdated = |r: Refusal, name: &str| match (r.status, r.code.as_str()) {
        // A route it does not know yet
        (Some(StatusCode::NOT_FOUND | StatusCode::METHOD_NOT_ALLOWED), "") => {
            let name = if name.is_empty() {
                "This computer"
            } else {
                name
            };
            format!("{name} runs an older tmux-harness, which cannot do this yet.")
        }
        _ => format!("{}.", sentence(&r.message)),
    };
    let path = format!("{}/transfer", session_path(&wanted.session));
    let source = from
        .ask(Method::GET, &path, None)
        .await
        .map_err(|r| outdated(r, &wanted.from))?;
    let question = json!({
        "kind": source["kind"], "agent": source["agent"], "conversation": source["conversation"],
        "cwd": source["cwd"], "repo": source["repo"],
    });
    let target = to
        .ask(Method::POST, "/v1/transfers/check", Some(question))
        .await
        .map_err(|r| outdated(r, &wanted.to))?;
    let host = target["host"].as_str().unwrap_or_default().to_string();
    judge(&source, &target, &label(config, &wanted.to, &host), host)
}

fn size(bytes: u64) -> String {
    let megabytes = bytes >> 20;
    if megabytes < 1000 {
        return format!("{megabytes} MB");
    }
    format!("{:.1} GB", megabytes as f64 / 1024.0)
}

fn sentence(text: &str) -> String {
    let mut chars = text.trim_end_matches('.').chars();
    let first = chars.next().map(|c| c.to_uppercase().to_string());
    first.unwrap_or_default() + chars.as_str()
}

fn judge(source: &Value, target: &Value, there: &str, host: String) -> Result<Plan, String> {
    let text = |v: &Value| v.as_str().unwrap_or_default().to_string();
    let cwd = text(&source["cwd"]);
    let repo = &source["repo"];
    if target["agent"] != true {
        return Err(format!(
            "{there} has no agent “{}”.",
            text(&source["agent"])
        ));
    }
    if target["open"] == true {
        return Err(format!("It is open on {there} already."));
    }
    let clone = (target["directory"] != true).then(|| text(&repo["root"]));
    if clone.is_some() {
        let why = if repo.is_null() {
            "It is not a git repository, so it cannot be cloned there either."
        } else if repo["remote"].is_null() {
            "Its git repository has no remote to clone it from."
        } else if target["vacant"] != true {
            "The project is there, but not this folder in it."
        } else {
            ""
        };
        if !why.is_empty() {
            return Err(format!("{there} does not have {cwd}. {why}"));
        }
    }
    let mut notes = Vec::new();
    let mut note = |code, text, items| notes.push(Note { code, text, items });
    if let Some(root) = &clone {
        let from = text(&repo["remote"]);
        note(
            "clone",
            format!("{there} does not have {root}. It is cloned from {from} first."),
            vec![],
        );
    }
    let dirty = repo["dirtyCount"].as_u64().unwrap_or(0);
    if dirty > 0 {
        let mut items = strings(&repo["dirty"]);
        if dirty > items.len() as u64 {
            items.push(format!("and {} more", dirty - items.len() as u64));
        }
        let files = if dirty == 1 { "file is" } else { "files are" };
        note(
            "dirty",
            format!("{dirty} changed {files} not committed and will stay here."),
            items,
        );
    }
    let unpushed = repo["unpushed"].as_u64().unwrap_or(0);
    if unpushed > 0 {
        let commits = if unpushed == 1 {
            "commit is"
        } else {
            "commits are"
        };
        note(
            "unpushed",
            format!("{unpushed} {commits} not pushed and will stay here."),
            vec![],
        );
    }
    let commit = target["commit"].as_str();
    if commit == Some("other") && unpushed == 0 {
        note(
            "commit",
            format!("The project on {there} does not have the latest commit of this one."),
            vec![],
        );
    } else if commit == Some("none") {
        note(
            "commit",
            format!("The folder on {there} is not a git repository."),
            vec![],
        );
    }
    let tasks = strings(&source["tasks"]);
    if !tasks.is_empty() {
        note("tasks", "What runs in the background ends.".into(), tasks);
    }
    let folders = source["folders"].as_array().into_iter().flatten();
    let folders: Vec<(String, u64)> = folders
        .map(|f| (text(&f["path"]), f["bytes"].as_u64().unwrap_or(0)))
        .collect();
    let large = folders.iter().filter(|(_, bytes)| *bytes > LARGE);
    let large: Vec<String> = large
        .map(|(path, bytes)| format!("{path}, {}", size(*bytes)))
        .collect();
    if !large.is_empty() {
        let text = "Large folders go along, which can take a while.";
        note("folders", text.into(), large);
    }
    Ok(Plan {
        title: text(&source["title"]),
        busy: source["busy"].as_str().map(str::to_owned),
        bytes: source["bytes"].as_u64().unwrap_or(0),
        folders: folders.into_iter().map(|(path, _)| path).collect(),
        notes,
        clone,
        host,
        conversation: format!(
            "{}:{}",
            text(&source["kind"]),
            text(&source["conversation"])
        ),
    })
}

// ---------------------------------------------------------------------------
// The page's requests

fn refused(message: impl Into<String>) -> Response {
    let body = json!({ "code": "not_movable", "message": message.into() });
    (StatusCode::CONFLICT, Json(body)).into_response()
}

pub async fn plan(State(config): State<Arc<Config>>, Json(wanted): Json<Wanted>) -> Response {
    match look(&config, &wanted).await {
        Ok(plan) => Json(plan).into_response(),
        Err(why) => refused(why),
    }
}

pub async fn list(Extension(moves): Extension<Moves>) -> Response {
    let mut all = moves.all();
    all.retain(|m| m.ended.is_none_or(|at| at.elapsed() < TOLD));
    Json(&*all).into_response()
}

pub async fn start(
    State(config): State<Arc<Config>>,
    Extension(moves): Extension<Moves>,
    Json(wanted): Json<Wanted>,
) -> Response {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let plan = match look(&config, &wanted).await {
        Ok(plan) => plan,
        Err(why) => return refused(why),
    };
    if let Some(note) = unseen(&plan, &wanted) {
        return refused(note);
    }
    let it = Move {
        id: NEXT.fetch_add(1, Ordering::Relaxed),
        from: wanted.from.clone(),
        to: wanted.to.clone(),
        session: wanted.session.clone(),
        title: plan.title.clone(),
        phase: Phase::Waiting,
        bytes: 0,
        arrived: None,
        message: None,
        ended: None,
    };
    {
        let mut all = moves.all();
        let same = |m: &Move| m.from == it.from && m.session == it.session;
        if all.iter().any(|m| same(m) && !m.phase.over()) {
            return refused("It is being moved already.");
        }
        all.retain(|m| !same(m));
        all.push(it.clone());
    }
    let id = it.id;
    tokio::spawn(async move {
        // A task of its own: also a panic has to end the move
        let (shared, own) = (moves.clone(), config);
        let run = tokio::spawn(async move { carry(&own, &shared, id, &wanted, plan).await });
        let end = run.await.unwrap_or_else(|_| Err("it broke off".into()));
        moves.change(id, |m| match end {
            _ if m.phase == Phase::Cancelled => {}
            Ok((arrived, message)) => {
                m.phase = Phase::Done;
                m.arrived = Some(arrived);
                m.message = message;
            }
            Err(why) => {
                tracing::warn!(why, "a conversation was not moved");
                m.phase = Phase::Failed;
                m.message = Some(format!("{}.", sentence(&why)));
            }
        });
    });
    Json(it).into_response()
}

pub async fn cancel(Extension(moves): Extension<Moves>, Path(id): Path<u64>) -> Response {
    let mut late = true;
    moves.change(id, |m| {
        // What is on its way is let through: the other host acts on it
        if m.phase == Phase::Waiting {
            m.phase = Phase::Cancelled;
            late = false;
        }
    });
    if late {
        return refused("It is on its way already.");
    }
    StatusCode::NO_CONTENT.into_response()
}

/// Something the user has not agreed to yet.
fn unseen(plan: &Plan, wanted: &Wanted) -> Option<String> {
    let mut notes = plan.notes.iter();
    let note = notes.find(|n| !wanted.accepted.iter().any(|code| code == n.code))?;
    Some(note.text.clone())
}

// ---------------------------------------------------------------------------
// The move

/// Moves it, and again when it went on here meanwhile. Returns what the
/// conversation is called over there, and what there is to know.
async fn carry(
    config: &Config,
    moves: &Moves,
    id: u64,
    wanted: &Wanted,
    mut plan: Plan,
) -> Result<(String, Option<String>), String> {
    for _ in 0..TRIES {
        if let Some(end) = attempt(config, moves, id, wanted, &plan).await? {
            return Ok(end);
        }
        moves.change(id, |m| {
            m.phase = Phase::Waiting;
            m.bytes = 0;
        });
        // As if it were busy: something was going on just now
        plan.busy = Some("working".into());
    }
    Err("the conversation kept going on here".into())
}

/// Until the last step the old one stays as it is. `None`: it went on.
async fn attempt(
    config: &Config,
    moves: &Moves,
    id: u64,
    wanted: &Wanted,
    plan: &Plan,
) -> Result<Option<(String, Option<String>)>, String> {
    let from = Daemon::of(config, &wanted.from).await?;
    let path = session_path(&wanted.session);
    let until = Instant::now() + PATIENCE;
    let mut fresh = None;
    // Between two steps an agent can look done for a moment
    let mut calm = if plan.busy.is_some() { 0 } else { CALM };
    while calm < CALM {
        sleep(LOOK).await;
        if moves.cancelled(id) {
            return Err("cancelled".into());
        }
        if Instant::now() > until {
            return Err("the agent did not finish".into());
        }
        let brief = format!("{path}/transfer?brief=1");
        match from.ask(Method::GET, &brief, None).await {
            Ok(now) if now["busy"].is_null() => calm += 1,
            Ok(_) => calm = 0,
            Err(r) if r.status.is_some() => return Err(r.message),
            // A restart of the daemon
            Err(_) => {}
        }
        if calm == CALM {
            let now = look(config, wanted).await?;
            if let Some(note) = unseen(&now, wanted) {
                return Err(format!("something changed while the agent worked. {note}"));
            }
            if now.busy.is_some() {
                calm = 0;
            }
            fresh = Some(now);
        }
    }
    let plan = fresh.as_ref().unwrap_or(plan);

    moves.enter(id, Phase::Copying)?;
    let to = Daemon::of(config, &wanted.to).await?;
    let body = Body::from(json!({ "with": plan.folders }).to_string());
    let archive = from
        .send(Method::POST, &format!("{path}/transfer/archive"), body)
        .await?;
    if !archive.status().is_success() {
        let refusal = read(archive).await.err();
        if refusal.as_ref().is_some_and(|r| r.code == "busy") {
            return Ok(None);
        }
        return Err(refusal.map_or_else(String::new, |r| r.message));
    }
    let length = archive.headers().get(LENGTH);
    let length: u64 = length
        .and_then(|v| v.to_str().ok()?.parse().ok())
        .unwrap_or(0);
    let next = if plan.clone.is_some() {
        Phase::Cloning
    } else {
        Phase::Starting
    };
    let (counting, sent) = (moves.clone(), moves.clone());
    let stream = archive
        .into_body()
        .into_data_stream()
        .inspect(move |part| {
            let more = part.as_ref().map_or(0, |bytes| bytes.len() as u64);
            counting.change(id, |m| m.bytes += more);
        })
        .chain(futures_util::stream::poll_fn(move |_| {
            sent.change(id, |m| m.phase = next);
            std::task::Poll::Ready(None)
        }));
    let query = if plan.clone.is_some() { "?clone=1" } else { "" };
    let arriving = async {
        let path = format!("/v1/transfers{query}");
        read(
            to.send(Method::POST, &path, Body::from_stream(stream))
                .await?,
        )
        .await
    };
    let answer = timeout(ARRIVE, arriving)
        .await
        .unwrap_or_else(|_| Err("it took too long over there".to_string().into()));
    let pane = match answer {
        Ok(session) => session["paneId"].as_str().unwrap_or_default().to_string(),
        Err(r) if r.status.is_some() => return Err(r.message),
        // It may have opened it all the same: then there must not be two
        Err(r) => find(&to, &plan.conversation, "")
            .await
            .map(|(_, pane)| pane)
            .ok_or(r.message)?,
    };
    moves.change(id, |m| m.phase = Phase::Starting);
    let (arrived, message) = settled(&to, &plan.conversation, &pane).await?;

    moves.change(id, |m| m.phase = Phase::Closing);
    let body = json!({ "to": plan.host, "length": length });
    match from
        .ask(Method::POST, &format!("{path}/transfer/done"), Some(body))
        .await
    {
        Ok(_) => Ok(Some((arrived, message))),
        Err(r) if r.code == "changed" => {
            // The one here is ahead, so the copy goes
            let close = format!("{}/close", session_path(&pane));
            to.ask(Method::POST, &close, None).await.map_err(|c| {
                format!(
                    "it went on here, and the copy over there is still open: {}",
                    c.message
                )
            })?;
            tracing::info!("a conversation went on while it was moved, so once more");
            Ok(None)
        }
        // Closed by hand meanwhile
        Err(r) if r.code == "unknown_session" => Ok(Some((arrived, message))),
        Err(r) => Ok(Some((
            arrived,
            Some(format!(
                "The old one is still open, close it by hand: {}.",
                r.message
            )),
        ))),
    }
}

/// The conversation among those of a host, by its id or its pane.
async fn find(daemon: &Daemon, conversation: &str, pane: &str) -> Option<(String, String)> {
    let all = daemon.ask(Method::GET, "/v1/sessions", None).await.ok()?;
    let text = |v: &Value| v.as_str().unwrap_or_default().to_string();
    let all = all["sessions"].as_array()?.iter();
    all.map(|s| (text(&s["id"]), text(&s["paneId"])))
        .find(|(id, at)| id == conversation || (!pane.is_empty() && at == pane))
}

/// Waits until the agent shows the conversation. One that asks something first
/// (whether to trust the folder, say) does not yet, but stays.
async fn settled(
    daemon: &Daemon,
    conversation: &str,
    pane: &str,
) -> Result<(String, Option<String>), String> {
    let until = Instant::now() + START;
    let mut seen = None;
    let mut gone = 0;
    loop {
        match find(daemon, conversation, pane).await {
            Some((id, _)) if id == conversation => return Ok((id, None)),
            Some((id, _)) => {
                seen = Some(id);
                gone = 0;
            }
            None => gone += 1,
        }
        if gone > 5 {
            return Err("the agent ended right after its start over there".into());
        }
        if Instant::now() > until {
            // OpenCode's windows never say which conversation they show
            let quiet = conversation.starts_with("opencode:");
            let note = "It has not opened the conversation yet. Have a look at its terminal.";
            return seen
                .map(|id| (id, (!quiet).then(|| note.to_string())))
                .ok_or_else(|| "the agent did not start over there".into());
        }
        sleep(Duration::from_millis(500)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn source() -> Value {
        json!({
            "host": "here", "title": "Fix it", "tasks": [], "kind": "claude", "agent": "claude",
            "conversation": "a", "cwd": "/w/app", "bytes": 5, "folders": [],
            "repo": {"root": "/w/app", "remote": "https://example.org/app", "branch": "main",
                "head": "abc", "dirty": [], "dirtyCount": 0, "unpushed": 0},
        })
    }

    fn target() -> Value {
        json!({"host": "there", "agent": true, "open": false, "directory": true, "vacant": false, "commit": "same"})
    }

    fn codes(source: &Value, target: &Value) -> Vec<&'static str> {
        let plan = judge(source, target, "build", "there".into()).unwrap();
        plan.notes.iter().map(|n| n.code).collect()
    }

    fn with(mut value: Value, path: &str, to: Value) -> Value {
        *value.pointer_mut(path).unwrap() = to;
        value
    }

    #[test]
    fn a_cancelled_move_stays_so_when_another_replaces_it() {
        let moves = Moves::default();
        let one = |id, phase| Move {
            id,
            from: String::new(),
            to: "there".into(),
            session: "claude:x".into(),
            title: String::new(),
            phase,
            bytes: 0,
            arrived: None,
            message: None,
            ended: None,
        };
        moves.all().push(one(1, Phase::Waiting));
        assert!(!moves.cancelled(1));
        moves.change(1, |m| m.phase = Phase::Cancelled);
        assert!(moves.cancelled(1));
        *moves.all() = vec![one(2, Phase::Waiting)];
        assert!(moves.cancelled(1));
        assert!(moves.enter(1, Phase::Copying).is_err());
        assert!(!moves.cancelled(2));
    }

    #[test]
    fn nothing_is_asked_when_all_is_over_there() {
        assert!(codes(&source(), &target()).is_empty());
        let ahead = with(target(), "/commit", json!("newer"));
        assert!(codes(&source(), &ahead).is_empty());
    }

    #[test]
    fn what_stays_behind_is_told() {
        let s = with(source(), "/repo/dirtyCount", json!(3));
        let s = with(s, "/repo/dirty", json!(["a", "b"]));
        let plan = judge(&s, &target(), "build", "there".into()).unwrap();
        assert_eq!(plan.notes[0].items, ["a", "b", "and 1 more"]);
        let s = with(source(), "/repo/unpushed", json!(1));
        let t = with(target(), "/commit", json!("other"));
        assert_eq!(codes(&s, &t), ["unpushed"]);
        assert_eq!(codes(&source(), &t), ["commit"]);
        let s = with(source(), "/tasks", json!(["cargo test"]));
        assert_eq!(codes(&s, &target()), ["tasks"]);
        let s = with(
            source(),
            "/folders",
            json!([{"path": "/c", "bytes": LARGE + 1}, {"path": "/d", "bytes": 1}]),
        );
        let plan = judge(&s, &target(), "build", "there".into()).unwrap();
        assert_eq!(plan.notes[0].items, ["/c, 256 MB"]);
        assert_eq!(plan.folders, ["/c", "/d"]);
        assert_eq!(size(3 << 30), "3.0 GB");
    }

    #[test]
    fn a_missing_project_is_cloned_when_it_can_be() {
        let t = with(target(), "/directory", json!(false));
        let empty = with(t.clone(), "/vacant", json!(true));
        assert_eq!(codes(&source(), &empty), ["clone"]);
        let why = |s: &Value, t: &Value| judge(s, t, "build", "x".into()).err().unwrap();
        assert!(why(&with(source(), "/repo", Value::Null), &t).contains("not a git repository"));
        assert!(why(&with(source(), "/repo/remote", Value::Null), &empty).contains("no remote"));
        assert!(why(&source(), &t).contains("not this folder"));
        assert!(why(&source(), &with(target(), "/agent", json!(false))).contains("no agent"));
        assert!(why(&source(), &with(target(), "/open", json!(true))).contains("already"));
    }

    #[test]
    fn ids_are_escaped_in_a_path() {
        assert_eq!(
            session_path("claude:a/%1"),
            "/v1/sessions/claude%3Aa%2F%251"
        );
    }
}
