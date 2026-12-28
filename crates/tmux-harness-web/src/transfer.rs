//! Moves a conversation to another host: carries what its daemon packs up to
//! the one over there. It runs here and not in the page, so that a phone that
//! loses its connection leaves no half of a move behind. See `docs/web.md`,
//! "To another computer".

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use axum::body::Body;
use axum::extract::{Path, Request, State};
use axum::http::{Method, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::{Extension, Json};
use futures_util::StreamExt;
use http_body_util::{BodyExt, Limited};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::watch;
use tokio::time::{Instant, sleep, timeout};

use crate::Config;
use crate::peer::Peer;
use crate::proxy::pass_on;
use crate::remote::Lease;

/// How often it is asked whether the agent is done.
const LOOK: Duration = Duration::from_secs(2);
/// So often in a row it has to be done.
const CALM: u32 = 2;
const TRIES: u32 = 5;
/// For the agent to finish here, and for the user to answer over there.
const PATIENCE: Duration = Duration::from_secs(6 * 3600);
/// The daemon exports, or runs git, for an answer.
const ANSWER: Duration = Duration::from_secs(180);
/// To clone a large project, unpack and start.
const ARRIVE: Duration = Duration::from_secs(20 * 60);
/// Without a byte of the copy.
const STALLED: Duration = Duration::from_secs(120);
/// For an agent to show the conversation, before the user is asked to look.
const START: Duration = Duration::from_secs(20);
/// For a daemon or a connection to come back.
const BACK: Duration = Duration::from_secs(600);
/// For a daemon that has just started to know its sessions.
const KNOWS: Duration = Duration::from_secs(20);
/// How often the source is told that the move goes on; it waits for 3 minutes.
const RENEW: Duration = Duration::from_secs(15);
/// How long one that has ended is still told of.
const TOLD: u64 = 600;
/// And one that failed, unless somebody has read it: the phone may be in a pocket.
const FAILED: u64 = 24 * 3600;
/// A folder larger than this is worth a warning.
const LARGE: u64 = 256 << 20;
const LENGTH: &str = "x-tmux-harness-length";
/// How many files are named.
const NAMED: usize = 20;
/// What a daemon has to know for a move.
const PROTOCOL: u64 = 2;
/// And for one of a conversation without a window.
const CLOSED: u64 = 3;
/// How often it is asked how far the copy of such a one is, which no session tells.
const COUNT: Duration = Duration::from_secs(1);

/// The moves, each with the step it is in. They are kept in a file, so that a
/// gateway that starts again goes on with them.
#[derive(Clone)]
pub struct Moves {
    all: Arc<Mutex<Vec<Move>>>,
    /// Those that the other gateway runs, as it last told of them.
    theirs: Arc<Mutex<Vec<Move>>>,
    peer: Option<Arc<Peer>>,
    file: Option<PathBuf>,
    /// Changes with every step of any move.
    steps: Arc<watch::Sender<u64>>,
    /// Changes with whatever apps are told of them.
    news: Arc<watch::Sender<u64>>,
}

/// The first ones also name what to do after a restart of the gateway.
#[derive(Clone, Copy, PartialEq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Phase {
    /// Until the agent has finished its turn.
    Waiting,
    /// The other host has not got all of it.
    Copying,
    /// It has, or may have.
    Cloning,
    Starting,
    /// The agent over there asks something first.
    Asking,
    /// It runs over there, so the old one goes.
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

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Move {
    id: u64,
    from: String,
    to: String,
    /// The conversation, as its own host calls it.
    session: String,
    title: String,
    phase: Phase,
    /// Sent so far, compressed.
    #[serde(default)]
    bytes: u64,
    /// How much is copied, uncompressed, of how much and how fast: of a
    /// conversation without a window. Of the others their session says it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    copied: Option<Copied>,
    /// It has no window, here or there: it is only recorded, or on the shelf.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    kept: bool,
    /// What it is called over there, once it is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    arrived: Option<String>,
    /// Why it failed, or what there is to know.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    message: Option<String>,
    /// The last lines of an agent that ended over there.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    said: Vec<String>,
    own: Own,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
struct Copied {
    bytes: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    total: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    rate: Option<u64>,
}

/// What only the gateway needs of a move.
#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Own {
    /// Names it for the other host.
    token: String,
    accepted: Vec<String>,
    /// The other host's own name, and what the user calls it.
    host: String,
    label: String,
    conversation: String,
    clone: bool,
    /// The project's git state stays.
    leave: bool,
    /// It has no window here.
    closed: bool,
    /// The agent was at work: it has to be calm for a while.
    busy: bool,
    /// How long the conversation was when it was copied.
    length: u64,
    /// The other host may have something of it that has to go.
    litter: bool,
    /// In seconds since 1970.
    ended: Option<u64>,
    /// Somebody has read how it ended.
    read: bool,
}

fn now() -> u64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH);
    since.map_or(0, |d| d.as_secs())
}

impl Default for Moves {
    fn default() -> Self {
        Self::load(None, None)
    }
}

impl Moves {
    /// What the file has; without one they are gone with the gateway.
    pub fn load(file: Option<PathBuf>, peer: Option<Arc<Peer>>) -> Self {
        let read = file.as_ref().map(std::fs::read);
        let all = match read {
            Some(Ok(bytes)) => serde_json::from_slice(&bytes).unwrap_or_else(|error| {
                tracing::warn!(%error, "cannot read which conversations were being moved");
                Vec::new()
            }),
            _ => Vec::new(),
        };
        Self {
            all: Arc::new(Mutex::new(all)),
            theirs: Arc::default(),
            peer,
            file,
            steps: Arc::new(watch::channel(0).0),
            news: Arc::new(watch::channel(0).0),
        }
    }

    fn all(&self) -> MutexGuard<'_, Vec<Move>> {
        self.all.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Also while the lock is held: what is in the file is never older than
    /// what somebody acts on.
    fn save(&self, all: &[Move]) {
        let Some(file) = &self.file else { return };
        let new = file.with_extension("new");
        let written = serde_json::to_vec(all)
            .map_err(std::io::Error::from)
            .and_then(|bytes| std::fs::write(&new, bytes))
            .and_then(|()| std::fs::rename(&new, file));
        if let Err(error) = written {
            tracing::warn!(%error, file = %file.display(), "cannot note how far a move is");
        }
    }

    fn change<T>(&self, id: u64, change: impl FnOnce(&mut Move) -> T) -> Option<T> {
        let mut all = self.all();
        let it = all.iter_mut().find(|m| m.id == id)?;
        let before = it.clone();
        let answer = change(it);
        if it.phase.over() {
            it.own.ended.get_or_insert_with(now);
        }
        let step = it.phase != before.phase || it.arrived != before.arrived;
        let news = for_app(it) != for_app(&before) || it.own.read != before.own.read;
        // Not for every part of the copy
        let bytes = Move {
            bytes: it.bytes,
            copied: it.copied.clone(),
            ..before
        };
        if *it != bytes {
            self.save(&all);
        }
        drop(all);
        if step {
            self.steps.send_modify(|n| *n += 1);
        }
        if news {
            self.tell();
        }
        Some(answer)
    }

    fn tell(&self) {
        self.news.send_modify(|n| *n += 1);
    }

    /// Tells when [`Self::for_apps`] is another.
    pub fn news(&self) -> watch::Receiver<u64> {
        self.news.subscribe()
    }

    /// Those of this gateway there is something to say of; the others are forgotten.
    pub fn own(&self) -> Vec<Move> {
        let mut all = self.all();
        all.retain(|m| m.own.litter || !m.old());
        all.iter().filter(|m| !m.old()).cloned().collect()
    }

    fn theirs(&self) -> MutexGuard<'_, Vec<Move>> {
        self.theirs.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Those of both gateways, for each conversation the last one.
    fn told(&self) -> Vec<Move> {
        let mut all = self.own();
        all.extend(self.theirs().iter().filter(|m| !m.old()).cloned());
        let last = |m: &Move| {
            let same = |o: &&Move| o.from == m.from && o.session == m.session;
            all.iter().filter(same).all(|o| o.id <= m.id)
        };
        all.iter().filter(|m| last(m)).cloned().collect()
    }

    /// What the other gateway moves. It stays when that one goes away: where a
    /// conversation went is still to be told.
    pub fn heard(&self, all: Vec<Move>) {
        let new = {
            let mut theirs = self.theirs();
            let new = *theirs != all;
            *theirs = all;
            new
        };
        if new {
            self.tell();
        }
    }

    fn their(&self, id: u64) -> Option<Move> {
        self.theirs().iter().find(|m| m.id == id).cloned()
    }

    /// Calls a move of this gateway off, or says why not.
    pub fn call_off(&self, id: u64) -> Result<(), String> {
        let off = self.change(id, |m| {
            // From then on there is only the one over there
            let on = !m.phase.over() && m.phase != Phase::Closing;
            if on {
                m.phase = Phase::Cancelled;
            }
            on
        });
        if off == Some(true) {
            Ok(())
        } else {
            Err("It has moved already.".into())
        }
    }

    /// Somebody has read how it ended; `false`: it has not ended yet.
    pub fn read(&self, id: u64) -> bool {
        let over = self.change(id, |m| {
            m.own.read |= m.phase.over();
            m.phase.over()
        });
        over != Some(false)
    }

    /// Never one that there was: a client may remember it. Of two gateways one
    /// has the even numbers, so that the id of the one never means a move of
    /// the other. Far below 2^53, up to which JavaScript counts.
    fn next_id(&self, all: &[Move]) -> u64 {
        let after = |least| all.iter().map(|m| m.id + 1).fold(least, u64::max);
        match &self.peer {
            None => after(now()),
            Some(peer) => {
                let id = after(now() * 2);
                id + u64::from(id % 2 != u64::from(!peer.preferred()))
            }
        }
    }

    /// As in the stream of an app.
    pub fn for_apps(&self) -> Vec<Value> {
        self.told().iter().map(for_app).collect()
    }

    fn get(&self, id: u64) -> Option<Move> {
        self.all().iter().find(|m| m.id == id).cloned()
    }

    /// Also when it is not in the list: another move of the conversation has
    /// taken its place, which only one that is over leaves.
    fn cancelled(&self, id: u64) -> bool {
        self.get(id).is_none_or(|m| m.phase == Phase::Cancelled)
    }

    /// On to the next step, unless it was called off.
    fn enter(&self, id: u64, phase: Phase) -> Result<(), Stop> {
        let entered = self.change(id, |m| {
            let on = m.phase != Phase::Cancelled;
            if on {
                m.phase = phase;
            }
            on
        });
        if entered == Some(true) {
            Ok(())
        } else {
            Err(Stop::Off)
        }
    }

    async fn called_off(&self, id: u64) {
        let mut steps = self.steps.subscribe();
        while !self.cancelled(id) {
            if steps.changed().await.is_err() {
                std::future::pending::<()>().await;
            }
        }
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
    async fn of(config: &Config, name: &str) -> Result<Self, Refusal> {
        let at = config
            .at(name)
            .ok_or_else(|| Refusal::last("there is no such computer"))?;
        let lease = match &at.0 {
            Some(remote) => {
                let ready = remote.ready().await;
                let called = &remote.name;
                Some(ready.map_err(|why| format!("{called} does not answer: {why}"))?)
            }
            None => None,
        };
        Ok(Self {
            socket: at.daemon(config),
            lease,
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

impl Refusal {
    /// Asking again would not help.
    fn last(message: impl Into<String>) -> Self {
        Self {
            status: Some(StatusCode::CONFLICT),
            code: String::new(),
            message: message.into(),
        }
    }

    /// The daemon, or the way to it, may come back.
    fn passing(&self) -> bool {
        self.status
            .is_none_or(|s| s == StatusCode::SERVICE_UNAVAILABLE)
    }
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

/// The path of the source's part in a move.
fn transfer(session: &str, what: &str, closed: bool) -> String {
    let query = if closed { "?closed=1" } else { "" };
    format!("{}/transfer{what}{query}", session_path(session))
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
    /// It has no window: `session` is what its session was called.
    #[serde(default)]
    closed: bool,
    /// Such a one is to be opened over there.
    #[serde(default)]
    open: bool,
    /// The project's git state is not to go along.
    #[serde(default)]
    leave: bool,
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
    /// The project's git state `goes` along, or `stays` as the user wants it.
    /// Absent when there is nothing to choose.
    #[serde(skip_serializing_if = "Option::is_none")]
    tree: Option<&'static str>,
    /// Commits that the other host has.
    #[serde(skip)]
    have: Vec<String>,
    /// The other host's own name.
    #[serde(skip)]
    host: String,
    #[serde(skip)]
    label: String,
    #[serde(skip)]
    conversation: String,
    /// The folders that go along.
    #[serde(skip)]
    folders: Vec<String>,
    /// Somebody moves it: when it is not known here, another gateway.
    #[serde(skip)]
    moving: bool,
}

fn strings(list: &Value) -> Vec<String> {
    let list = list.as_array().into_iter().flatten();
    list.filter_map(|v| v.as_str().map(str::to_owned)).collect()
}

fn label(config: &Config, name: &str, host: &str) -> String {
    let hosts = config.everywhere();
    let label = hosts.into_iter().find(|h| h.name == name).map(|h| h.label);
    let known = label.filter(|label| !label.is_empty());
    known.unwrap_or_else(|| host.to_string())
}

impl Wanted {
    /// Also for whoever calls the unnamed host by its name.
    fn named(mut self, config: &Config) -> Self {
        self.from = config.named(&self.from);
        self.to = config.named(&self.to);
        self
    }
}

async fn look(config: &Config, wanted: &Wanted) -> Result<Plan, Refusal> {
    if wanted.from == wanted.to {
        return Err(Refusal::last("it is on that computer already"));
    }
    let (from, to) = tokio::join!(
        Daemon::of(config, &wanted.from),
        Daemon::of(config, &wanted.to)
    );
    let (from, to) = (from?, to?);
    let old = |name: &str| {
        let name = label(config, name, "This computer");
        Refusal::last(format!(
            "{name} runs an older tmux-harness, which cannot do this yet"
        ))
    };
    let outdated = |r: Refusal, name: &str| match (r.status, r.code.as_str()) {
        // A route it does not know yet
        (Some(StatusCode::NOT_FOUND | StatusCode::METHOD_NOT_ALLOWED), "") => old(name),
        _ => r,
    };
    let needed = if wanted.closed { CLOSED } else { PROTOCOL };
    let knows = |answer: &Value| answer["protocol"].as_u64().unwrap_or(1) >= needed;
    let path = transfer(&wanted.session, "", wanted.closed);
    let source = from.ask(Method::GET, &path, None).await.map_err(|r| {
        // An older one looks for an open session
        if wanted.closed && r.code == "unknown_session" {
            return old(&wanted.from);
        }
        outdated(r, &wanted.from)
    })?;
    if !knows(&source) {
        return Err(old(&wanted.from));
    }
    let question = json!({
        "kind": source["kind"], "agent": source["agent"], "conversation": source["conversation"],
        "cwd": source["cwd"], "repo": source["repo"], "tree": source["tree"],
    });
    let target = to
        .ask(Method::POST, "/v1/transfers/check", Some(question))
        .await
        .map_err(|r| outdated(r, &wanted.to))?;
    if !knows(&target) {
        return Err(old(&wanted.to));
    }
    let host = target["host"].as_str().unwrap_or_default().to_string();
    let there = label(config, &wanted.to, &host);
    judge(&source, &target, &there, host, wanted.leave).map_err(Refusal::last)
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

/// The first of them, and how many more there are.
fn some(all: &[String]) -> Vec<String> {
    let mut items: Vec<String> = all.iter().take(NAMED).cloned().collect();
    if all.len() > NAMED {
        items.push(format!("and {} more", all.len() - NAMED));
    }
    items
}

/// What becomes of the project's git state.
struct Tree {
    /// There is something, and nothing over there is in the way.
    goes: bool,
    notes: Vec<Note>,
}

fn tree(source: &Value, target: &Value, there: &str, clone: bool) -> Option<Tree> {
    let (here, other) = (&source["tree"], &target["tree"]);
    // One of them is older
    if here.is_null() || other.is_null() {
        return None;
    }
    let unpushed = source["repo"]["unpushed"].as_u64().unwrap_or(0);
    let clashes = strings(&other["clashes"]);
    let changes = here["changes"].as_array().into_iter().flatten();
    let paths = changes.filter_map(|c| c["path"].as_str().map(str::to_owned));
    let files: Vec<String> = paths.filter(|p| !clashes.contains(p)).collect();
    let lacks = other["lacks"] == true || (clone && unpushed > 0);
    let why = here["stuck"].as_str().or(other["why"].as_str());
    let mut notes = Vec::new();
    let mut note = |code, text, items| notes.push(Note { code, text, items });
    if let Some(why) = why {
        // Of no interest when all of it is there
        let differs = !files.is_empty() || unpushed > 0 || target["commit"] == "other";
        if differs {
            note(
                "tree_left",
                format!("The project on {there} stays as it is: {why}."),
                vec![],
            );
        }
        return Some(Tree { goes: false, notes });
    }
    let commits = match unpushed {
        _ if !lacks => None,
        0 => Some(format!("the commits that {there} lacks")),
        1 => Some("1 commit that is not pushed".to_string()),
        n => Some(format!("{n} commits that are not pushed")),
    };
    let changed = match files.len() {
        0 => None,
        1 => Some("1 file that is not committed".to_string()),
        n => Some(format!("{n} files that are not committed")),
    };
    let one = usize::from(lacks) * if unpushed == 1 { 1 } else { 2 } + files.len() == 1;
    let goes = lacks || !files.is_empty();
    if goes {
        let what: Vec<String> = commits.into_iter().chain(changed).collect();
        let bytes = here["bytes"].as_u64().unwrap_or(0);
        let large = if bytes > LARGE {
            format!(" The files have {}.", size(bytes))
        } else {
            String::new()
        };
        let verb = if one { "goes" } else { "go" };
        let text = format!("{} {verb} along.{large}", sentence(&what.join(" and ")));
        note("tree", text, some(&files));
    }
    if !clashes.is_empty() {
        let text = format!("{there} has files of its own by these names, which stay as they are.");
        note("clashes", sentence(&text) + ".", some(&clashes));
    }
    let stays = strings(&here["stays"]);
    if !stays.is_empty() {
        let text = "Changes in submodules, in repositories within this one and in files that cannot be read stay here.";
        note("stays", text.into(), some(&stays));
    }
    Some(Tree { goes, notes })
}

fn judge(
    source: &Value,
    target: &Value,
    there: &str,
    host: String,
    leave: bool,
) -> Result<Plan, String> {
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
    let mut tree = tree(source, target, there, clone.is_some());
    let can = tree.as_ref().is_some_and(|t| t.goes);
    if leave && can {
        tree = None;
    }
    // All of it is dealt with, or said to stay
    let goes = tree.as_ref().is_some_and(|t| t.goes);
    let told = goes
        || tree
            .as_ref()
            .is_some_and(|t| t.notes.iter().any(|n| n.code == "clashes"));
    for n in tree.into_iter().flat_map(|t| t.notes) {
        note(n.code, n.text, n.items);
    }
    let dirty = repo["dirtyCount"].as_u64().unwrap_or(0);
    if dirty > 0 && !told {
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
    if unpushed > 0 && !goes {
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
    if commit == Some("other") && unpushed == 0 && !goes {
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
        tree: can.then_some(if goes { "goes" } else { "stays" }),
        have: strings(&target["tree"]["have"]),
        host,
        label: there.to_string(),
        conversation: format!(
            "{}:{}",
            text(&source["kind"]),
            text(&source["conversation"])
        ),
        moving: source["moving"] == true,
    })
}

// ---------------------------------------------------------------------------
// The page's requests

fn refused(message: impl Into<String>) -> Response {
    let body = json!({ "code": "not_movable", "message": message.into() });
    (StatusCode::CONFLICT, Json(body)).into_response()
}

pub async fn plan(State(config): State<Arc<Config>>, Json(wanted): Json<Wanted>) -> Response {
    let wanted = wanted.named(&config);
    match look(&config, &wanted).await {
        Ok(plan) if plan.moving => refused("It is being moved already."),
        Ok(plan) => Json(plan).into_response(),
        Err(r) => refused(full(&r.message)),
    }
}

fn full(text: &str) -> String {
    let text = sentence(text);
    if text.ends_with(['?', '!']) {
        return text;
    }
    format!("{text}.")
}

fn shown(it: &Move) -> Value {
    let mut value = serde_json::to_value(it).unwrap_or_default();
    if let Some(fields) = value.as_object_mut() {
        fields.remove("own");
    }
    value
}

/// Without what changes with every part of the copy: its session says how much
/// that is, and `copied` does where there is no session.
fn for_app(it: &Move) -> Value {
    let mut value = shown(it);
    if let Some(fields) = value.as_object_mut() {
        fields.remove("bytes");
    }
    value
}

pub async fn list(Extension(moves): Extension<Moves>) -> Response {
    let told: Vec<Value> = moves.told().iter().map(shown).collect();
    Json(told).into_response()
}

/// Somebody has read how it ended: nobody needs to be told any more.
pub async fn dismiss(Extension(moves): Extension<Moves>, Path(id): Path<u64>) -> Response {
    let still = match (moves.their(id), &moves.peer) {
        (Some(it), Some(peer)) if it.phase.over() => {
            let mut theirs = moves.theirs();
            theirs.retain(|m| m.id != id);
            drop(theirs);
            moves.tell();
            peer.dismiss(id);
            false
        }
        (Some(_), _) => true,
        (None, _) => !moves.read(id),
    };
    if still {
        return refused("It is still being moved.");
    }
    StatusCode::NO_CONTENT.into_response()
}

pub async fn start(
    State(config): State<Arc<Config>>,
    Extension(moves): Extension<Moves>,
    Json(wanted): Json<Wanted>,
) -> Response {
    begin(config, moves, wanted).await
}

/// The same once more, after it failed.
pub async fn again(
    State(config): State<Arc<Config>>,
    Extension(moves): Extension<Moves>,
    Path(id): Path<u64>,
) -> Response {
    // One of the other gateway may as well go on here
    match moves.get(id).or_else(|| moves.their(id)) {
        Some(it) if it.phase.over() => begin(config, moves, it.wanted()).await,
        Some(_) => refused("It is being moved already."),
        None => refused("This was too long ago. Move it as before."),
    }
}

impl Move {
    /// Nobody needs to be told of it any more.
    fn old(&self) -> bool {
        let long = if self.phase == Phase::Failed {
            FAILED
        } else {
            TOLD
        };
        let since = |at| now().saturating_sub(at);
        self.phase.over() && (self.own.read || self.own.ended.is_some_and(|at| since(at) > long))
    }

    fn wanted(&self) -> Wanted {
        Wanted {
            from: self.from.clone(),
            to: self.to.clone(),
            session: self.session.clone(),
            accepted: self.own.accepted.clone(),
            closed: self.own.closed,
            open: !self.kept,
            leave: self.own.leave,
        }
    }
}

async fn begin(config: Arc<Config>, moves: Moves, wanted: Wanted) -> Response {
    let wanted = wanted.named(&config);
    let same = |m: &Move| m.from == wanted.from && m.session == wanted.session;
    let on = |all: &[Move]| all.iter().any(|m| same(m) && !m.phase.over());
    // Whether one that is away still moves it, the conversation's daemon knows
    let around = moves.peer.as_ref().is_some_and(|peer| peer.around());
    if on(&moves.all()) || around && on(&moves.theirs()) {
        return refused("It is being moved already.");
    }
    let plan = match look(&config, &wanted).await {
        Ok(plan) if plan.moving => return refused("It is being moved already."),
        Ok(plan) => plan,
        Err(r) => return refused(full(&r.message)),
    };
    if let Some(note) = unseen(&plan, &wanted) {
        return refused(note);
    }
    let it = {
        let mut all = moves.all();
        if all.iter().any(|m| same(m) && !m.phase.over()) {
            return refused("It is being moved already.");
        }
        let last = |m: &Move| same(m) && m.to == wanted.to && m.own.litter;
        if let Some(left) = all.iter().find(|m| last(m)) {
            // Whoever tried may have given up on a host that was away
            tokio::spawn(clean(config.clone(), moves.clone(), left.clone()));
            return refused(format!(
                "What the last try left on {} is still being removed. Try again in a moment.",
                plan.label
            ));
        }
        let id = moves.next_id(&all);
        let it = Move {
            id,
            from: wanted.from.clone(),
            to: wanted.to.clone(),
            session: wanted.session.clone(),
            title: plan.title,
            // Without a window there is nothing to wait for
            phase: if wanted.closed {
                Phase::Copying
            } else {
                Phase::Waiting
            },
            bytes: 0,
            copied: None,
            kept: wanted.closed && !wanted.open,
            arrived: None,
            message: None,
            said: Vec::new(),
            own: Own {
                token: format!("{}-{id}", now()),
                accepted: wanted.accepted.clone(),
                host: plan.host,
                label: plan.label,
                conversation: plan.conversation,
                closed: wanted.closed,
                leave: wanted.leave,
                litter: wanted.closed,
                busy: plan.busy.is_some(),
                ..Own::default()
            },
        };
        all.retain(|m| !same(m) || m.own.litter);
        all.push(it.clone());
        moves.save(&all);
        it
    };
    moves.tell();
    run(config, moves, it.id);
    Json(shown(&it)).into_response()
}

pub async fn cancel(Extension(moves): Extension<Moves>, Path(id): Path<u64>) -> Response {
    let off = match (moves.their(id), &moves.peer) {
        (Some(_), Some(peer)) => peer.cancel(id).await,
        _ => moves.call_off(id),
    };
    match off {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(why) => refused(why),
    }
}

/// Something the user has not agreed to yet.
fn unseen(plan: &Plan, wanted: &Wanted) -> Option<String> {
    let mut notes = plan.notes.iter();
    let note = notes.find(|n| !wanted.accepted.iter().any(|code| code == n.code))?;
    Some(note.text.clone())
}

// ---------------------------------------------------------------------------
// The move

/// Why a step did not lead to the next one.
enum Stop {
    /// It was called off.
    Off,
    /// The conversation went on here: from the start.
    WentOn,
    /// Nothing of it is over there: it is copied again.
    Lost(String),
    /// A daemon, or the way to it, is gone: the same step again, for a while.
    Broken(String),
    /// The conversation is not there. The daemon may only not have looked yet.
    Unknown,
    /// Why, and the last words of the agent over there.
    Failed(String, Vec<String>),
}

impl From<Refusal> for Stop {
    fn from(r: Refusal) -> Self {
        if r.passing() {
            Self::Broken(r.message)
        } else if r.code == "unknown_session" {
            Self::Unknown
        } else {
            Self::Failed(r.message, Vec::new())
        }
    }
}

fn failed(why: impl Into<String>) -> Stop {
    Stop::Failed(why.into(), Vec::new())
}

/// Goes on with the moves that a gateway before this one had not finished.
pub fn take_up(config: &Arc<Config>, moves: &Moves) {
    let all: Vec<Move> = moves.all().clone();
    for it in all {
        if !it.phase.over() {
            tracing::info!(phase = ?it.phase, "going on with moving a conversation");
            run(config.clone(), moves.clone(), it.id);
        } else if it.own.litter {
            tokio::spawn(clean(config.clone(), moves.clone(), it));
        }
    }
}

/// Everything of one move, in tasks of its own: also a panic has to end it.
fn run(config: Arc<Config>, moves: Moves, id: u64) {
    tokio::spawn(async move {
        let teller = Arc::new(Teller {
            config: config.clone(),
            moves: moves.clone(),
            id,
            one: tokio::sync::Mutex::default(),
        });
        let own = teller.clone();
        let work = tokio::spawn(async move {
            own.claim().await?;
            carry(&own).await
        });
        let stop = work.abort_handle();
        let own = teller.clone();
        let telling = tokio::spawn(async move { own.keep_telling().await });
        let end = tokio::select! {
            end = work => end.unwrap_or_else(|_| Err(failed("it broke off"))),
            () = moves.called_off(id) => {
                stop.abort();
                Err(Stop::Off)
            }
        };
        telling.abort();
        let Some(it) = moves.get(id) else { return };
        // The one here is free again before anything else
        let release = tokio::spawn(async move { teller.over().await });
        let _ = timeout(Duration::from_secs(5), release).await;
        if end.is_err() && it.own.litter {
            // Should it take long, it goes on by itself
            let cleaning = tokio::spawn(clean(config, moves.clone(), it));
            let _ = timeout(Duration::from_secs(15), cleaning).await;
        }
        moves.change(id, |m| match end {
            _ if m.phase == Phase::Cancelled => m.arrived = None,
            Ok(message) => {
                m.phase = Phase::Done;
                m.message = message;
                m.own.litter = false;
            }
            Err(stop) => {
                let (why, said) = match stop {
                    Stop::Failed(why, said) => (why, said),
                    Stop::Broken(why) | Stop::Lost(why) => (why, Vec::new()),
                    Stop::WentOn => ("the conversation kept going on here".into(), Vec::new()),
                    Stop::Unknown => {
                        let why = "the conversation is not open here any more";
                        (why.into(), Vec::new())
                    }
                    Stop::Off => ("it was called off".into(), Vec::new()),
                };
                tracing::warn!(why, said = said.join(" | "), "a conversation was not moved");
                m.phase = Phase::Failed;
                m.arrived = None;
                m.message = Some(full(&why));
                m.said = said;
            }
        });
    });
}

/// Takes back what a move that came to nothing left on the other host.
async fn clean(config: Arc<Config>, moves: Moves, it: Move) {
    let gone = there(&config, &it, "abandon").await;
    match gone {
        Ok(_) => {
            moves.change(it.id, |m| m.own.litter = false);
        }
        Err(r) => tracing::warn!(why = r.message, "a move left something on the other host"),
    }
}

/// Tells the source how far the move is: it shows that to everybody, and
/// takes nothing for the conversation meanwhile.
struct Teller {
    config: Arc<Config>,
    moves: Moves,
    id: u64,
    /// One at a time, so that the last one told is the last one true.
    one: tokio::sync::Mutex<()>,
}

impl Teller {
    async fn tell(&self) -> Result<(), Refusal> {
        let _one = self.one.lock().await;
        let Some(it) = self.moves.get(self.id).filter(|m| !m.phase.over()) else {
            return Ok(());
        };
        let body = json!({
            "to": it.own.label, "phase": it.phase, "arrived": it.arrived, "closed": it.own.closed,
            "by": it.own.token,
        });
        let now = self.send(&it, body).await?;
        if it.own.closed && it.phase == Phase::Copying {
            let copied: Option<Copied> = serde_json::from_value(now).ok();
            self.moves.change(self.id, |m| m.copied = copied);
        }
        Ok(())
    }

    /// Two gateways may be asked for the same at the same time: the daemon of
    /// the conversation lets one of them.
    async fn claim(&self) -> Result<(), Stop> {
        match self.tell().await {
            Err(r) if r.code == "moving" => Err(failed(r.message)),
            // All else is met again on the way
            _ => Ok(()),
        }
    }

    async fn send(&self, it: &Move, body: Value) -> Result<Value, Refusal> {
        let path = transfer(&it.session, "/state", false);
        let from = Daemon::of(&self.config, &it.from).await?;
        from.ask(Method::POST, &path, Some(body)).await
    }

    async fn keep_telling(&self) {
        let mut steps = self.moves.steps.subscribe();
        loop {
            steps.mark_unchanged();
            if let Err(r) = self.tell().await {
                tracing::debug!(why = r.message, "cannot tell how far the move is");
                sleep(LOOK).await;
                continue;
            }
            let counts = |m: Move| m.own.closed && m.phase == Phase::Copying;
            let counts = self.moves.get(self.id).is_some_and(counts);
            let pause = if counts { COUNT } else { RENEW };
            let _ = timeout(pause, steps.changed()).await;
        }
    }

    /// The conversation here takes prompts again. Were this not heard, it
    /// would be so by itself some minutes later.
    async fn over(&self) {
        let _one = self.one.lock().await;
        let Some(it) = self.moves.get(self.id) else {
            return;
        };
        let until = Instant::now() + BACK;
        while let Err(r) = self
            .send(
                &it,
                json!({ "to": it.own.label, "phase": null, "by": it.own.token }),
            )
            .await
        {
            if !r.passing() || Instant::now() > until {
                tracing::warn!(why = r.message, "cannot tell that the move is over");
                return;
            }
            sleep(LOOK).await;
        }
    }
}

/// Asks until there is an answer: a daemon that is being restarted comes back.
async fn insist(
    config: &Config,
    host: &str,
    path: &str,
    body: &Value,
    patience: Duration,
) -> Result<Value, Refusal> {
    let since = Instant::now();
    loop {
        let answer = async {
            let daemon = Daemon::of(config, host).await?;
            daemon.ask(Method::POST, path, Some(body.clone())).await
        };
        match answer.await {
            Err(r) if r.passing() && since.elapsed() < patience => {}
            // It may not have looked at its panes yet
            Err(r) if r.code == "unknown_session" && since.elapsed() < KNOWS => {}
            answer => return answer,
        }
        sleep(LOOK).await;
    }
}

async fn there(config: &Config, it: &Move, what: &str) -> Result<Value, Refusal> {
    let path = format!("/v1/transfers/{what}");
    insist(
        config,
        &it.to,
        &path,
        &json!({ "move": it.own.token }),
        BACK,
    )
    .await
}

/// From the step it is in to the end. Returns what there is to know.
async fn carry(teller: &Teller) -> Result<Option<String>, Stop> {
    let (config, moves, id) = (&*teller.config, &teller.moves, teller.id);
    let mut tries = 0;
    let mut broken: Option<Instant> = None;
    loop {
        let it = moves.get(id).ok_or(Stop::Off)?;
        let step = match it.phase {
            Phase::Waiting => wait(config, moves, &it).await,
            Phase::Copying => copy(teller, &it).await,
            Phase::Cloning | Phase::Starting | Phase::Asking => settle(config, moves, &it).await,
            Phase::Closing => match close(config, &it).await {
                Ok(message) => return Ok(message),
                Err(stop) => Err(stop),
            },
            Phase::Done | Phase::Failed | Phase::Cancelled => return Err(Stop::Off),
        };
        let since =
            |broken: &mut Option<Instant>| broken.get_or_insert_with(Instant::now).elapsed();
        match step {
            Ok(()) => broken = None,
            Err(Stop::WentOn) if tries + 1 < TRIES => {
                tries += 1;
                moves.change(id, |m| (m.bytes, m.own.busy, m.arrived) = (0, true, None));
                let again = if it.own.closed {
                    Phase::Copying
                } else {
                    Phase::Waiting
                };
                moves.enter(id, again)?;
            }
            Err(Stop::Lost(why)) if since(&mut broken) < BACK => {
                tracing::info!(why, "copying a conversation once more");
                sleep(LOOK).await;
                moves.change(id, |m| (m.bytes, m.arrived) = (0, None));
                moves.enter(id, Phase::Copying)?;
            }
            Err(Stop::Broken(why)) if since(&mut broken) < BACK => {
                tracing::info!(why, "a move is held up");
                sleep(LOOK).await;
            }
            Err(Stop::Unknown) if since(&mut broken) < KNOWS => sleep(LOOK).await,
            Err(stop) => return Err(stop),
        }
    }
}

/// Until the agent has finished its turn.
async fn wait(config: &Config, moves: &Moves, it: &Move) -> Result<(), Stop> {
    let path = transfer(&it.session, "?brief=1", false);
    let until = Instant::now() + PATIENCE;
    // Between two steps an agent can look done for a moment
    let mut calm = if it.own.busy { 0 } else { CALM };
    while calm < CALM {
        sleep(LOOK).await;
        if Instant::now() > until {
            return Err(failed("the agent did not finish"));
        }
        let now = async {
            let from = Daemon::of(config, &it.from).await?;
            from.ask(Method::GET, &path, None).await
        };
        match now.await {
            Ok(now) if now["busy"].is_null() => calm += 1,
            Ok(_) => calm = 0,
            // A restart of the daemon
            Err(r) if r.passing() => {}
            Err(r) => return Err(r.into()),
        }
    }
    moves.change(it.id, |m| m.own.litter = true);
    moves.enter(it.id, Phase::Copying)
}

/// Sends all of it. The next step is noted before the other host has the end
/// of it: what is noted as being copied has not arrived.
async fn copy(teller: &Teller, it: &Move) -> Result<(), Stop> {
    let (config, moves, id) = (&*teller.config, &teller.moves, it.id);
    // From here on nobody writes into it
    teller.tell().await?;
    let plan = look(config, &it.wanted()).await?;
    if let Some(note) = unseen(&plan, &it.wanted()) {
        return Err(failed(format!(
            "something changed while the agent worked. {note}"
        )));
    }
    if plan.busy.is_some() {
        return Err(Stop::WentOn);
    }
    let (from, to) = tokio::join!(Daemon::of(config, &it.from), Daemon::of(config, &it.to));
    let (from, to) = (from?, to?);
    let path = transfer(&it.session, "/archive", it.own.closed);
    let mut body = json!({ "with": plan.folders });
    if plan.tree == Some("goes") {
        body["tree"] = json!({ "have": plan.have, "clone": plan.clone.is_some() });
    }
    let body = Body::from(body.to_string());
    let archive = from
        .send(Method::POST, &path, body)
        .await
        .map_err(Stop::Broken)?;
    if !archive.status().is_success() {
        let refusal = read(archive).await.err();
        return Err(match refusal {
            Some(r) if r.code == "busy" => Stop::WentOn,
            Some(r) => r.into(),
            None => failed("it could not be packed up"),
        });
    }
    let length = archive.headers().get(LENGTH);
    let length: u64 = length
        .and_then(|v| v.to_str().ok()?.parse().ok())
        .unwrap_or(0);
    let clone = plan.clone.is_some();
    moves.change(id, |m| {
        (m.bytes, m.own.length, m.own.clone) = (0, length, clone);
    });
    let next = if clone {
        Phase::Cloning
    } else {
        Phase::Starting
    };
    let cut = Arc::new(AtomicBool::new(false));
    let stream = archive.into_body().into_data_stream();
    let state = (stream, moves.clone(), cut.clone());
    let stream = futures_util::stream::unfold(Some(state), move |state| async move {
        let (mut stream, moves, cut) = state?;
        let broken = |why: &str| Err(std::io::Error::other(why.to_string()));
        match stream.next().await {
            Some(Ok(part)) => {
                let on = moves.change(id, |m| {
                    m.bytes += part.len() as u64;
                    m.phase != Phase::Cancelled
                });
                if on != Some(true) {
                    return Some((broken("called off"), None));
                }
                Some((Ok(part), Some((stream, moves, cut))))
            }
            Some(Err(error)) => {
                cut.store(true, Ordering::Relaxed);
                Some((broken(&error.to_string()), None))
            }
            // Without its end the other host throws it away
            None => match moves.enter(id, next) {
                Ok(()) => None,
                Err(_) => Some((broken("called off"), None)),
            },
        }
    });
    let mut path = format!("/v1/transfers?move={}", it.own.token);
    if clone {
        path += "&clone=1";
    }
    if it.kept {
        path += "&keep=1";
    }
    let arriving = async {
        let answer = to
            .send(Method::POST, &path, Body::from_stream(stream))
            .await?;
        read(answer).await
    };
    let answer = watched(moves, id, arriving).await;
    let copied = moves.get(id).is_some_and(|m| m.phase != Phase::Copying);
    match answer {
        Ok(_) if copied => Ok(()),
        Ok(_) => Err(Stop::Lost("it answered before it had all of it".into())),
        Err(r) if cut.load(Ordering::Relaxed) => Err(Stop::Lost(r.message)),
        Err(r) if !r.passing() => Err(r.into()),
        // It may have opened it all the same, which the next step finds out
        Err(_) if copied => Ok(()),
        Err(r) => Err(Stop::Lost(r.message)),
    }
}

/// Gives up when nothing moves any more.
async fn watched(
    moves: &Moves,
    id: u64,
    work: impl Future<Output = Result<Value, Refusal>>,
) -> Result<Value, Refusal> {
    tokio::pin!(work);
    let mut last = (0, Phase::Copying, Instant::now());
    loop {
        tokio::select! {
            answer = &mut work => return answer,
            () = sleep(LOOK) => {}
        }
        let Some(it) = moves.get(id) else { continue };
        if (it.bytes, it.phase) != (last.0, last.1) {
            last = (it.bytes, it.phase, Instant::now());
        }
        let limit = if it.phase == Phase::Copying {
            STALLED
        } else {
            ARRIVE
        };
        if last.2.elapsed() > limit {
            return Err("nothing arrives over there any more".to_string().into());
        }
    }
}

/// Until the agent over there shows the conversation. What it asks before that
/// is for the user to answer.
async fn settle(config: &Config, moves: &Moves, it: &Move) -> Result<(), Stop> {
    let until = Instant::now() + PATIENCE;
    let mut quiet: Option<Instant> = None;
    loop {
        let now = there(config, it, "arrival").await?;
        let session = now["session"].as_str().map(str::to_owned);
        let asks = |question: String| {
            moves.change(it.id, |m| {
                (m.arrived, m.message) = (session.clone(), Some(question));
            });
            moves.enter(it.id, Phase::Asking)
        };
        let mut pause = Duration::from_millis(500);
        match now["state"].as_str().unwrap_or_default() {
            "running" | "kept" => return arrived(moves, it.id, session),
            "arriving" => pause = LOOK,
            "asking" => {
                quiet = None;
                asks(full(
                    now["question"].as_str().unwrap_or("it asks something"),
                ))?;
                pause = LOOK;
            }
            "starting" => {
                if quiet.get_or_insert_with(Instant::now).elapsed() < START {
                    // Also after its question was answered
                    if it.phase != Phase::Cloning || session.is_some() {
                        moves.enter(it.id, Phase::Starting)?;
                    }
                } else if session.is_some() && it.own.conversation.starts_with("opencode:") {
                    // Its windows never say which conversation they show
                    return arrived(moves, it.id, session);
                } else {
                    asks(
                        "It has not opened the conversation yet. Have a look at its terminal."
                            .into(),
                    )?;
                    pause = LOOK;
                }
            }
            "ended" => {
                let status = now["status"].as_i64();
                let status = status.map_or_else(String::new, |s| format!(" (exit status {s})"));
                let said = strings(&now["said"]);
                let early = quiet.is_none_or(|at| at.elapsed() < START);
                let when = if early { " right after its start" } else { "" };
                let why = format!("the agent ended{when} over there{status}");
                return Err(Stop::Failed(why, said));
            }
            _ => return Err(Stop::Lost("the other host has nothing of it".into())),
        }
        if Instant::now() > until {
            return Err(failed("nobody answered the agent over there"));
        }
        sleep(pause).await;
    }
}

fn arrived(moves: &Moves, id: u64, session: Option<String>) -> Result<(), Stop> {
    moves.change(id, |m| (m.arrived, m.message) = (session, None));
    moves.enter(id, Phase::Closing)
}

/// It runs over there: the one here goes.
async fn close(config: &Config, it: &Move) -> Result<Option<String>, Stop> {
    let path = transfer(&it.session, "/done", it.own.closed);
    let body = json!({ "to": it.own.host, "length": it.own.length });
    let message = match insist(config, &it.from, &path, &body, BACK).await {
        Ok(_) => None,
        Err(r) if r.code == "changed" => {
            // The one here is ahead, so the copy goes
            there(config, it, "abandon").await.map_err(|r| {
                failed(format!(
                    "it went on here, and the copy over there is still open: {}",
                    r.message
                ))
            })?;
            tracing::info!("a conversation went on while it was moved, so once more");
            return Err(Stop::WentOn);
        }
        // The one here is in use, so the copy goes
        Err(r) if r.code == "opened" => return Err(failed(r.message)),
        // Closed by hand, or before the gateway ended
        Err(r) if r.code == "unknown_session" => None,
        Err(r) => Some(format!(
            "The old one is still open, close it by hand: {}.",
            r.message
        )),
    };
    if let Err(r) = there(config, it, "settled").await {
        tracing::warn!(
            why = r.message,
            "cannot tell the other host that a move is done"
        );
    }
    Ok(message)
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
        let plan = judge(source, target, "build", "there".into(), false).unwrap();
        plan.notes.iter().map(|n| n.code).collect()
    }

    fn with(mut value: Value, path: &str, to: Value) -> Value {
        *value.pointer_mut(path).unwrap() = to;
        value
    }

    fn one(id: u64, phase: Phase) -> Move {
        Move {
            id,
            from: String::new(),
            to: "there".into(),
            session: "claude:x".into(),
            title: String::new(),
            phase,
            bytes: 0,
            copied: None,
            kept: false,
            arrived: None,
            message: None,
            said: Vec::new(),
            own: Own::default(),
        }
    }

    #[test]
    fn a_cancelled_move_stays_so_when_another_replaces_it() {
        let moves = Moves::default();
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
    fn another_gateway_finds_each_step() {
        let dir = tempfile::tempdir().unwrap();
        let file = Some(dir.path().join("moves.json"));
        let moves = Moves::load(file.clone(), None);
        moves.all().push(one(4, Phase::Waiting));
        assert!(moves.enter(4, Phase::Copying).is_ok());
        moves.change(4, |m| m.own.length = 7);
        // The copy itself is not worth a write
        moves.change(4, |m| m.bytes = 9);
        let next = Moves::load(file.clone(), None).get(4).unwrap();
        assert_eq!(
            (next.phase, next.bytes, next.own.length),
            (Phase::Copying, 0, 7)
        );
        moves.change(4, |m| m.phase = Phase::Done);
        assert!(
            Moves::load(file.clone(), None)
                .get(4)
                .unwrap()
                .own
                .ended
                .is_some()
        );
        // The page is not told what only we need
        assert!(shown(&moves.get(4).unwrap()).get("own").is_none());
        std::fs::write(file.as_ref().unwrap(), "{").unwrap();
        assert!(Moves::load(file, None).all().is_empty());
    }

    #[test]
    fn apps_hear_of_what_they_are_told_only() {
        let moves = Moves::default();
        moves.all().push(one(1, Phase::Copying));
        let mut news = moves.news();
        moves.change(1, |m| (m.bytes, m.own.length) = (9, 9));
        assert!(!news.has_changed().unwrap(), "every part of the copy");
        assert!(moves.for_apps()[0].get("bytes").is_none());
        moves.change(1, |m| {
            m.phase = Phase::Failed;
            m.message = Some("Why.".into());
            m.said = vec!["bye".into()];
        });
        assert!(news.has_changed().unwrap());
        news.mark_unchanged();
        let told = moves.for_apps();
        assert_eq!(
            (&told[0]["message"], &told[0]["said"][0]),
            (&"Why.".into(), &"bye".into())
        );
        moves.change(1, |m| m.own.ended = Some(now() - TOLD - 1));
        assert_eq!(moves.for_apps().len(), 1, "a failure is told for longer");
        moves.change(1, |m| m.own.read = true);
        assert!(news.has_changed().unwrap());
        assert!(moves.for_apps().is_empty());
        assert!(moves.all().is_empty(), "and forgotten");
    }

    #[test]
    fn what_passes_is_tried_again() {
        let refusal = |status| Refusal {
            status,
            code: String::new(),
            message: "x".into(),
        };
        assert!(refusal(None).passing());
        assert!(refusal(Some(StatusCode::SERVICE_UNAVAILABLE)).passing());
        assert!(!refusal(Some(StatusCode::CONFLICT)).passing());
        assert!(!Refusal::last("x").passing());
        assert_eq!(full("it is open"), "It is open.");
        assert_eq!(full("Trust this folder?"), "Trust this folder?");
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
        let plan = judge(&s, &target(), "build", "there".into(), false).unwrap();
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
        let plan = judge(&s, &target(), "build", "there".into(), false).unwrap();
        assert_eq!(plan.notes[0].items, ["/c, 256 MB"]);
        assert_eq!(plan.folders, ["/c", "/d"]);
        assert_eq!(size(3 << 30), "3.0 GB");
    }

    #[test]
    fn the_git_state_goes_along_unless_something_is_in_the_way() {
        let s = with(source(), "/repo/dirtyCount", json!(2));
        let mut s = with(s, "/repo/unpushed", json!(1));
        s["tree"] = json!({"changes": [{"path": "a"}, {"path": "b", "gone": true}], "bytes": 5});
        let mut t = with(target(), "/commit", json!("other"));
        // One that does not know of it
        assert_eq!(codes(&s, &t), ["dirty", "unpushed"]);
        t["tree"] = json!({"lacks": true, "have": ["abc"], "clashes": []});
        let plan = |s: &Value, t: &Value, leave| judge(s, t, "build", "x".into(), leave).unwrap();
        let all = plan(&s, &t, false);
        let text = "1 commit that is not pushed and 2 files that are not committed go along.";
        assert_eq!((all.notes.len(), all.notes[0].text.as_str()), (1, text));
        assert_eq!(
            (all.tree, &all.have),
            (Some("goes"), &vec!["abc".to_string()])
        );
        // As the user wants it
        let none = plan(&s, &t, true);
        assert_eq!(none.tree, Some("stays"));
        assert_eq!(
            none.notes.iter().map(|n| n.code).collect::<Vec<_>>(),
            ["dirty", "unpushed"]
        );
        // Files of its own over there
        let own = with(t.clone(), "/tree/clashes", json!(["a"]));
        assert_eq!(codes(&s, &own), ["tree", "clashes"]);
        assert_eq!(plan(&s, &own, false).notes[0].items, ["b"]);
        let mut only = with(source(), "/repo/dirtyCount", json!(1));
        only["tree"] = json!({"changes": [{"path": "a"}]});
        let same = with(own, "/tree/lacks", json!(false));
        assert_eq!(
            codes(&only, &with(same, "/commit", json!("same"))),
            ["clashes"]
        );
        // In the way
        t["tree"] = json!({"why": "it has changes"});
        assert_eq!(codes(&s, &t), ["tree_left", "dirty", "unpushed"]);
        assert_eq!(plan(&s, &t, false).tree, None);
        let mut clean = source();
        clean["tree"] = json!({"changes": []});
        assert!(codes(&clean, &with(t, "/commit", json!("same"))).is_empty());
        // Pushed, but not fetched over there
        let mut t = with(target(), "/commit", json!("other"));
        t["tree"] = json!({"lacks": true});
        assert_eq!(
            plan(&clean, &t, false).notes[0].text,
            "The commits that build lacks go along."
        );
    }

    #[test]
    fn a_missing_project_is_cloned_when_it_can_be() {
        let t = with(target(), "/directory", json!(false));
        let empty = with(t.clone(), "/vacant", json!(true));
        assert_eq!(codes(&source(), &empty), ["clone"]);
        let why = |s: &Value, t: &Value| judge(s, t, "build", "x".into(), false).err().unwrap();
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
