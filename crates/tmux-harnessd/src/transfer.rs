//! Taking a conversation to another host: this daemon packs up what the agent
//! recorded, the one over there unpacks it to the same places and opens it, and
//! then this one closes its window. The web gateway carries it across. See
//! "Moving to another host" in `docs/design.md`.

use std::ffi::OsStr;
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, UNIX_EPOCH};

use axum::{
    Json, Router,
    body::{Body, Bytes},
    extract::{Path as AxumPath, Query, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::{get, post},
};
use serde::{Deserialize, Serialize};
use tmux_harness_core::{
    activity::TaskStatus,
    config,
    model::{AgentKind, MovePhase, Moving, SessionInfo},
    resume::{agent_session_of, is_plain_id, now_secs, state_dir},
    run::Tool,
    tmux,
};
use tmux_harness_history::{Agent, Agents, active_sessions, agents_of};
use tokio::io::AsyncWriteExt;
use tokio_stream::{StreamExt, wrappers::ReceiverStream};

use crate::arrival::{Arriving, Cloned, Put, Receipt};
use crate::hub::Hub;
use crate::labels::Topic;
use crate::order::{self, Target};
use crate::server::{self, AppState};
use crate::shelf::Shelved;
use crate::tree::{self, Contents, Here, There, Tree};

const FORMAT: u32 = 1;
/// What both hosts have to know for a move. 2: its state, and what became of it
/// over there. 3: conversations without a window.
const PROTOCOL: u32 = 3;
const GIT: Duration = Duration::from_secs(15);
const CLONE: Duration = Duration::from_secs(15 * 60);
const EXPORT: Duration = Duration::from_secs(120);
/// Unpacked. More than this is not a conversation.
const MOST: u64 = 64 << 30;
/// How many changed files are named.
const NAMED: usize = 20;
/// Another scratch folder is the conversation's own when it is named this often.
const OFTEN: usize = 5;
/// How long what an import replaced is kept.
const KEEP: Duration = Duration::from_secs(30 * 24 * 3600);

pub(crate) static RECEIVING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

pub(crate) type Error = (StatusCode, Json<serde_json::Value>);

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/v1/sessions/{id}/transfer", get(look))
        .route("/v1/sessions/{id}/transfer/archive", post(archive))
        .route("/v1/sessions/{id}/transfer/done", post(done))
        .route("/v1/transfers", post(receive))
        .route("/v1/transfers/check", post(check))
        .route("/v1/transfers/arrival", post(crate::arrival::arrival))
        .route("/v1/transfers/abandon", post(crate::arrival::abandon))
        .route("/v1/transfers/settled", post(crate::arrival::settled))
        .route("/v1/sessions/{id}/transfer/state", post(state_is))
}

pub(crate) fn error(status: StatusCode, code: &str, message: impl Into<String>) -> Error {
    let body = serde_json::json!({ "code": code, "message": message.into() });
    (status, Json(body))
}

fn conflict(code: &str, message: impl Into<String>) -> Error {
    error(StatusCode::CONFLICT, code, message)
}

pub(crate) fn broken(what: impl std::fmt::Display) -> Error {
    error(
        StatusCode::INTERNAL_SERVER_ERROR,
        "failed",
        what.to_string(),
    )
}

fn invalid(what: impl std::fmt::Display) -> Error {
    error(StatusCode::BAD_REQUEST, "bad_archive", what.to_string())
}

pub(crate) async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, Error> + Send + 'static,
) -> Result<T, Error> {
    tokio::task::spawn_blocking(work)
        .await
        .unwrap_or_else(|_| Err(broken("the worker ended")))
}

fn agents() -> Agents {
    config::refresh(false);
    agents_of(&config::current())
}

/// An id that is also a harmless file name.
fn sound(id: &str) -> bool {
    is_plain_id(id) && id.starts_with(|c: char| c.is_ascii_alphanumeric())
}

/// Where `tmux-agents`, which opens agents again after a reboot, looks for
/// conversations that live on another host by now.
fn moved_marker(id: &str) -> Option<PathBuf> {
    let state = std::env::var_os("XDG_STATE_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| Some(PathBuf::from(std::env::var_os("HOME")?).join(".local/state")))?;
    sound(id).then(|| state.join("tmux-agents/moved").join(id))
}

/// The host a conversation of this one was moved to.
pub fn moved_to(id: &str) -> Option<String> {
    let note = fs::read_to_string(moved_marker(id)?).ok()?;
    let host = note.strip_prefix("to ")?.split_whitespace().next()?;
    Some(host.to_owned())
}

/// It is here again.
pub fn is_back(id: &str) {
    if let Some(marker) = moved_marker(id) {
        let _ = fs::remove_file(marker);
    }
}

// ---------------------------------------------------------------------------
// What a conversation consists of

/// The first entry of an archive.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Manifest {
    format: u32,
    kind: AgentKind,
    /// The configured agent.
    agent: String,
    /// The agent's own id of the conversation.
    id: String,
    cwd: String,
    title: String,
    model: Option<String>,
    window_name: String,
    tmux_session: String,
    repo: Option<Repo>,
    /// The folders whose contents follow as `with/N/…`.
    with: Vec<PathBuf>,
    /// It was on the shelf.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    shelved: Option<Shelved>,
    /// The project's git state, which goes along.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    tree: Option<Tree>,
    /// What it is about, as its agent said.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    topic: Option<Topic>,
}

/// The git checkout a conversation works in.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Repo {
    root: String,
    /// Where it can be cloned from, without credentials.
    remote: Option<String>,
    /// `None` when no branch is checked out.
    branch: Option<String>,
    head: Option<String>,
    /// Changed and untracked files, the first ones.
    dirty: Vec<String>,
    dirty_count: usize,
    /// Commits that no remote branch has.
    unpushed: u32,
}

/// A folder outside the project that the conversation works with.
#[derive(Clone, Debug, Serialize)]
struct Folder {
    path: PathBuf,
    bytes: u64,
    files: usize,
}

struct Part {
    from: PathBuf,
    /// Its place below the agent's directory.
    name: String,
}

struct Conversation {
    kind: AgentKind,
    agent: String,
    id: String,
    cwd: String,
    parts: Vec<Part>,
    /// What tells whether it went on: the transcript.
    transcript: Option<PathBuf>,
    folders: Vec<Folder>,
    /// Copies made for the archive.
    _made: Option<Made>,
}

/// A file or directory of ours that goes with this value.
struct Made(PathBuf);

impl Made {
    fn dir() -> io::Result<Self> {
        let mut random = [0u8; 8];
        File::open("/dev/urandom")?.read_exact(&mut random)?;
        // The pid tells what a daemon that was killed left behind
        let name = format!("{}-{:016x}", std::process::id(), u64::from_le_bytes(random));
        let path = state_dir().join("transfers").join(name);
        private_dirs(&path)?;
        Ok(Self(path))
    }
}

/// Archives and clones that a daemon had not finished when it was killed.
pub fn forget_leftovers() {
    for entry in fs::read_dir(state_dir().join("transfers"))
        .into_iter()
        .flatten()
        .flatten()
    {
        let name = entry.file_name();
        let pid = name.to_str().and_then(|n| n.split_once('-')).map(|n| n.0);
        if pid.is_some_and(is_dead) {
            let _ = fs::remove_dir_all(entry.path());
        }
    }
}

fn is_dead(pid: &str) -> bool {
    pid.parse::<u32>().is_ok() && !Path::new("/proc").join(pid).exists()
}

impl Drop for Made {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

pub(crate) fn private_dirs(path: &Path) -> io::Result<()> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(path)
}

fn unknown() -> Error {
    conflict(
        "unknown_conversation",
        "it is not known which conversation this window shows",
    )
}

/// The regular files below `dir`, with their paths from there, and the links.
fn walk(dir: &Path) -> (Vec<PathBuf>, Vec<PathBuf>) {
    let (mut files, mut links) = (Vec::new(), Vec::new());
    let mut open = vec![PathBuf::new()];
    while let Some(at) = open.pop() {
        for entry in fs::read_dir(dir.join(&at)).into_iter().flatten().flatten() {
            let path = at.join(entry.file_name());
            match entry.file_type() {
                Ok(t) if t.is_dir() => open.push(path),
                Ok(t) if t.is_file() => files.push(path),
                Ok(t) if t.is_symlink() => links.push(path),
                _ => {}
            }
        }
    }
    (files, links)
}

fn parts_below(parts: &mut Vec<Part>, root: &Path, name: &str) {
    for file in walk(root).0 {
        if let Some(file) = file.to_str() {
            parts.push(Part {
                from: root.join(file),
                name: format!("{name}/{file}"),
            });
        }
    }
}

fn found(root: &Path, pattern: &str) -> Option<PathBuf> {
    let root = glob::Pattern::escape(&root.to_string_lossy());
    glob::glob(&format!("{root}/{pattern}"))
        .ok()?
        .flatten()
        .next()
}

/// The configured agent a session runs as.
fn agent_of<'a>(session: &SessionInfo, agents: &'a Agents) -> Option<(&'a String, &'a Agent)> {
    let fits = |agent: &Agent| agent.kind == session.agent;
    if let Some(id) = &session.look.agent_id {
        return agents.get_key_value(id).filter(|(_, a)| fits(a));
    }
    let holds = |agent: &Agent| {
        fs::canonicalize(&session.transcript_path)
            .is_ok_and(|t| fs::canonicalize(&agent.config_dir).is_ok_and(|dir| t.starts_with(dir)))
    };
    let mut same = agents.iter().filter(|(_, a)| fits(a));
    same.clone().find(|(_, a)| holds(a)).or_else(|| same.next())
}

/// Gathers what `session` consists of. Reads files and runs the agent's own
/// export where it has one.
fn conversation(session: &SessionInfo) -> Result<Conversation, Error> {
    let kind = session.agent;
    let id = match kind {
        _ if session.pane_id.is_empty() => session.id.split_once(':').map(|(_, id)| id.to_owned()),
        AgentKind::Opencode => tmux::opencode_exact_session(&session.pane_id, &session.cwd),
        _ => agent_session_of(kind, &session.id, &session.transcript_path),
    };
    let id = id.filter(|id| sound(id)).ok_or_else(unknown)?;
    let agents = agents();
    let (agent, entry) = agent_of(session, &agents).ok_or_else(|| {
        conflict(
            "unknown_agent",
            "the configuration does not say where this agent keeps its conversations",
        )
    })?;
    let dir = &entry.config_dir;
    let shown = Some(PathBuf::from(&session.transcript_path)).filter(|t| t.is_file());
    let mut parts = Vec::new();
    let mut made = None;
    let mut transcript = None;
    match kind {
        AgentKind::Claude => {
            let file = shown
                .or_else(|| found(dir, &format!("projects/*/{id}.jsonl")))
                .ok_or_else(nothing)?;
            let project = file.parent().ok_or_else(nothing)?;
            let folder = project
                .file_name()
                .and_then(OsStr::to_str)
                .ok_or_else(nothing)?;
            parts.push(Part {
                name: format!("projects/{folder}/{id}.jsonl"),
                from: file.clone(),
            });
            // Subagents, and results too long for the transcript
            parts_below(
                &mut parts,
                &project.join(&id),
                &format!("projects/{folder}/{id}"),
            );
            // What its /rewind goes back to
            let kept = format!("file-history/{id}");
            parts_below(&mut parts, &dir.join(&kept), &kept);
            transcript = Some(file);
        }
        AgentKind::Codex => {
            let below = |file: &PathBuf| {
                let sessions = fs::canonicalize(dir.join("sessions")).ok()?;
                let file = fs::canonicalize(file).ok()?;
                let name = file.strip_prefix(sessions).ok()?.to_str()?;
                Some(format!("sessions/{name}"))
            };
            let file = shown
                .filter(|file| below(file).is_some())
                .or_else(|| found(dir, &format!("sessions/*/*/*/rollout-*{id}.jsonl")))
                .ok_or_else(nothing)?;
            parts.push(Part {
                name: below(&file).ok_or_else(nothing)?,
                from: file.clone(),
            });
            transcript = Some(file);
        }
        AgentKind::Agy => {
            let db = dir.join(format!("conversations/{id}.db"));
            if !db.is_file() {
                return Err(nothing());
            }
            // The last steps may only be in the write-ahead log
            let copies = Made::dir().map_err(broken)?;
            let copy = copies.0.join("conversation.db");
            tmux_harness_history::snapshot(&db, &copy).map_err(broken)?;
            parts.push(Part {
                name: format!("conversations/{id}.db"),
                from: copy,
            });
            made = Some(copies);
            let brain = format!("brain/{id}");
            parts_below(&mut parts, &dir.join(&brain), &brain);
            let notes = format!("annotations/{id}.pbtxt");
            if dir.join(&notes).is_file() {
                parts.push(Part {
                    from: dir.join(&notes),
                    name: notes,
                });
            }
        }
        AgentKind::Opencode => {
            let answer = Tool::leaving_servers("opencode", EXPORT)
                .args(["session", "export", &id])
                .max_output(1 << 30)
                .run()
                .ok()
                .and_then(|answer| answer.complete())
                .filter(|text| serde_json::from_slice::<serde::de::IgnoredAny>(text).is_ok())
                .ok_or_else(|| broken("opencode did not export the conversation"))?;
            let copies = Made::dir().map_err(broken)?;
            let copy = copies.0.join("session.json");
            fs::write(&copy, answer).map_err(broken)?;
            parts.push(Part {
                name: OPENCODE.into(),
                from: copy,
            });
            made = Some(copies);
        }
    }
    let folders = folders(&parts[0].from);
    Ok(Conversation {
        kind,
        agent: agent.clone(),
        id,
        cwd: working_directory(kind, session, &parts[0]),
        parts,
        transcript,
        folders,
        _made: made,
    })
}

const OPENCODE: &str = "session.json";

fn nothing() -> Error {
    conflict("nothing_recorded", "nothing is recorded of it yet")
}

/// Claude looks for a conversation in the folder named after the directory it
/// is started in, which need not be the one it is in by now.
fn working_directory(kind: AgentKind, session: &SessionInfo, main: &Part) -> String {
    let folder = main.name.split('/').nth(1).unwrap_or_default();
    let named = |cwd: &str| cwd.replace(|c: char| !c.is_ascii_alphanumeric(), "-") == folder;
    if kind != AgentKind::Claude || named(&session.cwd) {
        return session.cwd.clone();
    }
    let started = File::open(&main.from).ok().and_then(|file| {
        BufReader::new(file)
            .lines()
            .take(200)
            .map_while(Result::ok)
            .filter_map(|line| serde_json::from_str::<serde_json::Value>(&line).ok())
            .filter_map(|record| Some(record["cwd"].as_str()?.to_owned()))
            .find(|cwd| named(cwd))
    });
    started.unwrap_or_else(|| session.cwd.clone())
}

// ---------------------------------------------------------------------------
// Folders outside the project

/// `/tmp/claude-UID`: below it Claude gives each conversation a scratch folder.
fn scratch_root() -> PathBuf {
    // SAFETY: getuid has no preconditions and cannot fail
    PathBuf::from(format!("/tmp/claude-{}", unsafe { libc::getuid() }))
}

/// Where agents put what is too large for `/tmp`, a folder per project.
fn cache_root() -> Option<PathBuf> {
    let cache = std::env::var_os("XDG_CACHE_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| Some(PathBuf::from(std::env::var_os("HOME")?).join(".cache")))?;
    Some(cache.join("agents"))
}

/// Whether `path` is a scratch folder, or a project's folder in the cache.
fn is_folder(path: &Path) -> bool {
    let plain = path.is_absolute()
        && path
            .components()
            .all(|c| matches!(c, Component::RootDir | Component::Normal(_)));
    let scratch = path.starts_with(scratch_root()) && path.ends_with("scratchpad");
    let cache = cache_root().is_some_and(|root| path.parent() == Some(&*root));
    plain && (scratch || cache)
}

/// The folders that `text` names, with how often.
fn named(text: &[u8], count: &mut Vec<(PathBuf, usize)>) {
    let scratch = format!("{}/", scratch_root().display());
    let cache = cache_root().map(|root| format!("{}/", root.display()));
    let mut add = |path: PathBuf| match count.iter_mut().find(|(p, _)| *p == path) {
        Some((_, n)) => *n += 1,
        None => count.push((path, 1)),
    };
    let word = |from: &[u8]| {
        let plain = |c: &&u8| c.is_ascii_alphanumeric() || b"._-/".contains(c);
        let word: Vec<u8> = from.iter().take_while(plain).copied().collect();
        String::from_utf8(word).unwrap_or_default()
    };
    for at in finds(text, scratch.as_bytes()) {
        let rest = word(&text[at + scratch.len()..]);
        let mut path = PathBuf::from(&scratch);
        for part in rest.split('/') {
            path.push(part);
            if part == "scratchpad" {
                add(path);
                break;
            }
        }
    }
    let home = [cache.as_deref(), Some("~/.cache/agents/")];
    for prefix in home.into_iter().flatten() {
        for at in finds(text, prefix.as_bytes()) {
            let rest = word(&text[at + prefix.len()..]);
            let name = rest.split('/').next().unwrap_or_default();
            if let Some(root) = cache_root()
                && !name.is_empty()
            {
                add(root.join(name));
            }
        }
    }
}

fn finds<'a>(text: &'a [u8], what: &'a [u8]) -> impl Iterator<Item = usize> + 'a {
    let first = what[0];
    let mut from = 0;
    std::iter::from_fn(move || {
        while let Some(at) = text[from..].iter().position(|c| *c == first) {
            let at = from + at;
            from = at + 1;
            if text[at..].starts_with(what) {
                return Some(at);
            }
        }
        None
    })
}

/// The scratch folder and the cache folders that the conversation speaks of
/// and that are here.
fn folders(transcript: &Path) -> Vec<Folder> {
    let mut count = Vec::new();
    if let Ok(file) = File::open(transcript) {
        // A line at a time; a database has some that are long, too
        let mut lines = BufReader::with_capacity(1 << 20, file);
        let mut line = Vec::new();
        while lines.read_until(b'\n', &mut line).is_ok_and(|n| n > 0) {
            named(&line, &mut count);
            line.clear();
        }
    }
    let scratch = scratch_root();
    let mut own = false;
    count
        .into_iter()
        .filter(|(path, n)| {
            // Others are those of conversations that this one looked at
            let first = !path.starts_with(&scratch) || !std::mem::replace(&mut own, true);
            first || *n >= OFTEN
        })
        .filter(|(path, _)| is_folder(path) && path.is_dir() && !path.is_symlink())
        .map(|(path, _)| {
            let (files, _) = walk(&path);
            let size = |f: &PathBuf| fs::symlink_metadata(path.join(f)).map_or(0, |m| m.len());
            Folder {
                bytes: files.iter().map(size).sum(),
                files: files.len(),
                path,
            }
        })
        .filter(|folder| folder.files > 0)
        .collect()
}

// ---------------------------------------------------------------------------
// The project

pub(crate) fn git(dir: &str, args: &[&str]) -> Option<String> {
    let answer = Tool::new("git", GIT)
        .args(["--no-optional-locks", "-C", dir])
        .args(args)
        .run()
        .ok()?
        .complete()?;
    Some(String::from_utf8_lossy(&answer).trim_end().to_owned())
}

/// `url` when another host can clone from it, without a password in it.
fn portable(url: &str) -> Option<String> {
    let url = url.trim();
    if url.contains(|c: char| c.is_control() || c.is_whitespace()) || url.starts_with('-') {
        return None;
    }
    if let Some((scheme @ ("https" | "http"), rest)) = url.split_once("://") {
        let (host, path) = rest.split_once('/')?;
        let host = host.rsplit_once('@').map_or(host, |(_, host)| host);
        return Some(format!("{scheme}://{host}/{path}"));
    }
    if url.starts_with("ssh://") && !url.starts_with("ssh://-") {
        return Some(url.to_owned());
    }
    // `git@host:path`; anything else with a colon could name a helper program
    let (host, path) = url.split_once(':').filter(|_| !url.contains("://"))?;
    let plain = |c: char| c.is_ascii_alphanumeric() || "@._-".contains(c);
    (host.chars().all(plain) && !path.starts_with(':')).then(|| url.to_owned())
}

/// The name of the remote that a branch goes to.
fn remote_of(cwd: &str, branch: Option<&str>) -> String {
    branch
        .and_then(|b| git(cwd, &["config", &format!("branch.{b}.remote")]))
        .filter(|name| !name.is_empty() && name != ".")
        .unwrap_or_else(|| "origin".into())
}

fn repo(cwd: &str) -> Option<Repo> {
    let root = git(cwd, &["rev-parse", "--show-toplevel"])?;
    let one = |args: &[&str]| git(cwd, args).filter(|text| !text.is_empty());
    let branch = one(&["symbolic-ref", "-q", "--short", "HEAD"]);
    let remote = remote_of(cwd, branch.as_deref());
    let status = git(cwd, &["status", "--porcelain"]).unwrap_or_default();
    let dirty: Vec<String> = status
        .lines()
        .filter_map(|line| Some(line.get(3..)?.to_owned()))
        .collect();
    Some(Repo {
        remote: one(&["remote", "get-url", "--", &remote]).and_then(|url| portable(&url)),
        head: one(&["rev-parse", "HEAD"]),
        unpushed: one(&["rev-list", "--count", "HEAD", "--not", "--remotes"])
            .and_then(|n| n.parse().ok())
            .unwrap_or(0),
        dirty_count: dirty.len(),
        dirty: dirty.into_iter().take(NAMED).collect(),
        branch,
        root,
    })
}

/// How the checkout there relates to the commit here.
fn compare(cwd: &str, head: &str) -> &'static str {
    match git(cwd, &["rev-parse", "HEAD"]) {
        None => "none",
        Some(there) if there == head => "same",
        Some(_) if git(cwd, &["merge-base", "--is-ancestor", head, "HEAD"]).is_some() => "newer",
        Some(_) => "other",
    }
}

/// Clones `repo` to where it is on the other host, at the same commit.
fn clone(repo: &Repo) -> Result<(), Error> {
    let failed = |message: String| error(StatusCode::BAD_GATEWAY, "not_cloned", message);
    let root = Path::new(&repo.root);
    let (Some(remote), Some(parent), Some(name)) = (
        repo.remote.as_deref().and_then(portable),
        root.parent().filter(|_| root.is_absolute()),
        root.file_name(),
    ) else {
        return Err(failed("there is nowhere to clone it from".into()));
    };
    if fs::symlink_metadata(root).is_ok() {
        return Err(failed(format!("{} exists already", root.display())));
    }
    fs::create_dir_all(parent).map_err(broken)?;
    let mut hidden = std::ffi::OsString::from(".");
    hidden.push(name);
    hidden.push(".tmux-harness-");
    // Those of a daemon that was killed over it
    for entry in fs::read_dir(parent).into_iter().flatten().flatten() {
        let other = entry.file_name();
        let pid = other.to_str().zip(hidden.to_str());
        if pid
            .and_then(|(o, h)| o.strip_prefix(h))
            .is_some_and(is_dead)
        {
            let _ = fs::remove_dir_all(entry.path());
        }
    }
    hidden.push(std::process::id().to_string());
    // Whole or not there at all
    let made = Made(parent.join(hidden));
    let at = made.0.to_string_lossy().into_owned();
    let answer = Tool::new("sh", CLONE)
        .args(["-c", "exec git clone --quiet -- \"$1\" \"$2\" 2>&1", "sh"])
        .args([&remote, &at])
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("SSH_ASKPASS_REQUIRE", "never")
        .run()
        .map_err(|e| failed(format!("git clone: {e}")))?;
    if !answer.success {
        let text = String::from_utf8_lossy(&answer.stdout);
        let said = text.lines().rfind(|l| !l.trim().is_empty());
        return Err(failed(format!(
            "git clone: {}",
            said.unwrap_or("it failed")
        )));
    }
    let word = |w: &&String| !w.starts_with('-');
    let branch = repo.branch.as_ref().filter(word);
    let on_branch = branch.is_some_and(|b| git(&at, &["checkout", "-q", b, "--"]).is_some());
    let head = repo.head.as_ref().filter(word);
    let there = on_branch
        || head.is_some_and(|h| git(&at, &["checkout", "-q", "--detach", h, "--"]).is_some());
    // What was never pushed cannot be there, and the user was told
    if !there && repo.unpushed == 0 {
        return Err(failed("the clone does not have its commit".into()));
    }
    fs::rename(&made.0, root).map_err(broken)
}

// ---------------------------------------------------------------------------
// Leaving

#[derive(Deserialize)]
struct LookQuery {
    /// Only whether it is busy.
    brief: Option<String>,
    closed: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Look {
    protocol: u32,
    host: String,
    title: String,
    /// `working`, or `waiting` for an answer; absent when it can go.
    #[serde(skip_serializing_if = "Option::is_none")]
    busy: Option<&'static str>,
    /// Background commands and subagents, which end here.
    tasks: Vec<String>,
    /// Somebody moves it already.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    moving: bool,
    #[serde(flatten)]
    more: Option<More>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct More {
    kind: AgentKind,
    agent: String,
    conversation: String,
    cwd: String,
    bytes: u64,
    folders: Vec<Folder>,
    repo: Option<Repo>,
    /// What of the project could go along.
    #[serde(skip_serializing_if = "Option::is_none")]
    tree: Option<Here>,
}

fn title(session: &SessionInfo) -> String {
    let title = session.title.as_deref().map(str::trim);
    let title = title.filter(|t| !t.is_empty());
    title.unwrap_or(&session.window_name).to_owned()
}

/// Also looks at the screen: a question is there before the registry knows.
async fn busy(session: &SessionInfo) -> Option<&'static str> {
    if session.pane_id.is_empty() {
        return None;
    }
    match session.state.as_deref() {
        _ if session.dialog.is_some() => return Some("waiting"),
        Some("working") => return Some("working"),
        Some("waiting") => return Some("waiting"),
        _ => {}
    }
    let pane = session.pane_id.clone();
    let asks = tokio::task::spawn_blocking(move || tmux::detect_pane_dialog(&pane).is_some());
    asks.await.unwrap_or(false).then_some("waiting")
}

async fn session_of(state: &AppState, id: &str) -> Result<SessionInfo, Error> {
    server::lookup_session(&state.hub, id)
        .await
        .map_err(|status| error(status, "unknown_session", "the conversation is not open"))
}

/// A conversation without a window, shelved or only recorded. It has no pane.
async fn closed(state: &AppState, id: &str) -> Result<(SessionInfo, Option<Shelved>), Error> {
    if state.hub.find(id).is_some() {
        return Err(conflict("opened", "it is open here by now"));
    }
    let (hub, id) = (state.hub.clone(), id.to_owned());
    blocking(move || {
        let (session, shelved) = if let Some((session, shelved)) = hub.shelved(&id) {
            (session, Some(shelved))
        } else {
            let found = crate::history::recorded(&id).ok_or_else(|| {
                error(
                    StatusCode::NOT_FOUND,
                    "unknown_conversation",
                    "there is no such conversation",
                )
            })?;
            if found.remote.is_some() {
                return Err(conflict("not_here", "it is recorded on another host"));
            }
            let mut session = SessionInfo::bare(found.kind, &id, "");
            session.cwd = found.cwd.to_string_lossy().into_owned();
            session.look.agent_id = Some(found.key.0);
            let folder = found.cwd.file_name().map(|n| n.to_string_lossy());
            session.window_name = folder.unwrap_or_default().into_owned();
            session.title = hub.labels.name(&id).or(Some(found.title));
            (session, None)
        };
        let agent = session.look.agent_id.clone().unwrap_or_default();
        let conversation = id.split_once(':').map_or("", |(_, id)| id);
        if active_sessions(&agents()).contains_key(&(agent, conversation.to_owned())) {
            return Err(conflict("opened", "it is open in a terminal here"));
        }
        Ok((session, shelved))
    })
    .await
}

#[derive(Deserialize, Default)]
struct Which {
    /// One without a window. It is said, not guessed: a daemon that has just
    /// started does not know yet what is open.
    closed: Option<String>,
}

async fn session_or_closed(
    state: &AppState,
    id: &str,
    which: &Which,
) -> Result<(SessionInfo, Option<Shelved>), Error> {
    if which.closed.is_some() {
        return closed(state, id).await;
    }
    Ok((session_of(state, id).await?, None))
}

async fn look(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    Query(query): Query<LookQuery>,
) -> Result<Json<Look>, Error> {
    let which = Which {
        closed: query.closed,
    };
    let (session, _) = session_or_closed(&state, &id, &which).await?;
    let running = |t: &&tmux_harness_core::activity::Task| t.status == TaskStatus::Running;
    let mut look = Look {
        protocol: PROTOCOL,
        host: state.host.clone(),
        title: title(&session),
        busy: busy(&session).await,
        tasks: session
            .tasks
            .iter()
            .filter(running)
            .map(|t| t.label.clone())
            .collect(),
        moving: match session.pane_id.as_str() {
            "" => state.hub.moves.at(&id).is_some(),
            _ => state.hub.moves.of(&session).is_some(),
        },
        more: None,
    };
    if query.brief.is_none() {
        let more = blocking(move || {
            let it = conversation(&session)?;
            let size = |p: &Part| p.from.metadata().map_or(0, |m| m.len());
            let repo = repo(&it.cwd);
            Ok(More {
                bytes: it.parts.iter().map(size).sum(),
                tree: repo.as_ref().and_then(|r| tree::here(&r.root)),
                repo,
                kind: it.kind,
                agent: it.agent,
                conversation: it.id,
                cwd: it.cwd,
                folders: it.folders,
            })
        });
        look.more = Some(more.await?);
    }
    Ok(Json(look))
}

#[derive(Deserialize)]
struct StateRequest {
    /// What the user calls the other host.
    to: String,
    /// `null`: the move has ended.
    phase: Option<MovePhase>,
    /// The session over there.
    arrived: Option<String>,
    /// One without a window.
    #[serde(default)]
    closed: bool,
    /// Which move it is. Of two gateways only one can move the conversation.
    by: Option<String>,
}

/// How far the move is, which the gateway repeats while it lasts.
async fn state_is(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    Json(request): Json<StateRequest>,
) -> Result<Json<Option<Moving>>, Error> {
    let hub = state.hub.clone();
    let Some(phase) = request.phase else {
        blocking(move || {
            hub.move_over(&id, request.by.as_deref());
            Ok(())
        })
        .await?;
        return Ok(Json(None));
    };
    let session = if request.closed {
        // Its id stands for the pane
        let kind = id
            .split_once(':')
            .and_then(|(kind, _)| AgentKind::parse(kind));
        SessionInfo::bare(kind.ok_or_else(unknown)?, &id, &id)
    } else {
        session_of(&state, &id).await?
    };
    let moving = blocking(move || {
        hub.move_is(&session, &request.to, phase, request.arrived, request.by)
            .map_err(|_| conflict("moving", "it is being moved already"))?;
        Ok(hub.moves.at(&session.pane_id))
    })
    .await?;
    crate::moving::expect_more(&state.hub);
    Ok(Json(moving))
}

#[derive(Deserialize)]
struct ArchiveRequest {
    /// Of the folders that `look` named, those to take along.
    #[serde(default)]
    with: Vec<PathBuf>,
    /// The project's git state too.
    tree: Option<TreeRequest>,
}

#[derive(Deserialize)]
struct TreeRequest {
    /// Commits that the other host has.
    #[serde(default)]
    have: Vec<String>,
    /// It is cloned there.
    #[serde(default)]
    clone: bool,
}

/// What goes along of the project.
struct Project {
    tree: Tree,
    /// The commits, a file in `made`.
    pack: Option<PathBuf>,
    _made: Made,
}

fn project(repo: &Repo, wanted: &TreeRequest) -> Result<Project, Error> {
    let made = Made::dir().map_err(broken)?;
    let remote = remote_of(&repo.root, repo.branch.as_deref());
    let clone = wanted.clone.then_some(remote.as_str());
    let left = tree::leave(
        &repo.root,
        repo.branch.clone(),
        &wanted.have,
        clone,
        &made.0,
    );
    let (tree, pack) = left.map_err(|e| conflict("tree", e.to_string()))?;
    Ok(Project {
        tree,
        pack,
        _made: made,
    })
}

/// Hands what is written to it on to a response.
struct Outlet(tokio::sync::mpsc::Sender<io::Result<Bytes>>);

impl Write for Outlet {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0
            .blocking_send(Ok(Bytes::copy_from_slice(bytes)))
            .map_err(|_| io::Error::from(io::ErrorKind::BrokenPipe))?;
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// How long the transcript was when it was packed up.
const LENGTH: &str = "x-tmux-harness-length";
/// The project's commits in an archive.
const COMMITS: &str = "commits";

async fn archive(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    Query(which): Query<Which>,
    Json(request): Json<ArchiveRequest>,
) -> Result<Response, Error> {
    let (session, shelved) = session_or_closed(&state, &id, &which).await?;
    if let Some(busy) = busy(&session).await {
        return Err(conflict("busy", format!("the agent is {busy}")));
    }
    let pane = match which.closed {
        Some(_) => id,
        None => session.pane_id.clone(),
    };
    let (name, window, tmux_session) = (
        title(&session),
        session.window_name.clone(),
        session.tmux_session_name.clone(),
    );
    let topic = state.hub.labels.topic(&session.id);
    let model = if which.closed.is_some() {
        session.model.clone()
    } else {
        let shown = server::exact_conversation(&session).await;
        server::resume_model(&session, shown.as_deref()).await
    };
    let (it, manifest, project, length) = blocking(move || {
        let it = conversation(&session)?;
        let repo = repo(&it.cwd);
        let project = match (&repo, &request.tree) {
            (Some(repo), Some(wanted)) => Some(project(repo, wanted)?),
            _ => None,
        };
        let with = request.with.into_iter();
        let manifest = Manifest {
            format: FORMAT,
            kind: it.kind,
            agent: it.agent.clone(),
            id: it.id.clone(),
            cwd: it.cwd.clone(),
            title: name,
            model,
            window_name: window,
            tmux_session,
            repo,
            tree: project.as_ref().map(|p| p.tree.clone()),
            with: with
                .filter(|path| it.folders.iter().any(|f| f.path == *path))
                .collect(),
            shelved,
            topic,
        };
        let length = it.transcript.as_ref().and_then(|t| t.metadata().ok());
        Ok((it, manifest, project, length.map_or(0, |m| m.len())))
    })
    .await?;
    let (sender, receiver) = tokio::sync::mpsc::channel(16);
    tokio::task::spawn_blocking(move || {
        let outlet = io::BufWriter::with_capacity(64 << 10, Outlet(sender.clone()));
        let total = volume(&it, &manifest, project.as_ref());
        let mut packed = 0;
        let copied = |more| {
            packed += more;
            state.hub.move_copied(&pane, packed, total);
        };
        if let Err(error) = pack(&it, &manifest, project.as_ref(), outlet, copied) {
            tracing::warn!(%error, "a conversation could not be packed up");
            // Ends the answer early, so that the other side drops it
            let _ = sender.blocking_send(Err(error));
        }
    });
    let body = Body::from_stream(ReceiverStream::new(receiver));
    let headers = [("content-type", "application/gzip".to_string())];
    let length = [(LENGTH, length.to_string())];
    Ok((headers, length, body).into_response())
}

/// How much there is to pack up.
fn volume(it: &Conversation, manifest: &Manifest, project: Option<&Project>) -> u64 {
    let size = |path: &Path| fs::symlink_metadata(path).map_or(0, |m| m.len());
    let files = project.map_or(0, |p| {
        let root = Path::new(&p.tree.root);
        let files = p.tree.changes.iter().filter(|c| !c.gone);
        let files: u64 = files.map(|c| size(&root.join(&c.path))).sum();
        files + p.pack.as_deref().map_or(0, size)
    });
    let parts = it
        .parts
        .iter()
        .map(|p| p.from.metadata().map_or(0, |m| m.len()));
    let folders = it
        .folders
        .iter()
        .filter(|f| manifest.with.contains(&f.path));
    parts.sum::<u64>() + folders.map(|f| f.bytes).sum::<u64>() + files
}

/// Tells how much is read of what goes through it.
struct Counting<'a, R> {
    from: R,
    copied: &'a mut dyn FnMut(u64),
}

impl<R: Read> Read for Counting<'_, R> {
    fn read(&mut self, to: &mut [u8]) -> io::Result<usize> {
        let n = self.from.read(to)?;
        (self.copied)(n as u64);
        Ok(n)
    }
}

fn pack(
    it: &Conversation,
    manifest: &Manifest,
    project: Option<&Project>,
    to: impl Write,
    mut copied: impl FnMut(u64),
) -> io::Result<()> {
    let fast = flate2::Compression::fast();
    let mut tar = tar::Builder::new(flate2::write::GzEncoder::new(to, fast));
    let text = serde_json::to_vec(manifest)?;
    append(
        &mut tar,
        "manifest.json",
        &text[..],
        text.len() as u64,
        0,
        0o600,
    )?;
    for part in &it.parts {
        append_file(
            &mut tar,
            &part.from,
            Path::new("agent").join(&part.name),
            &mut copied,
        )?;
    }
    for (n, folder) in manifest.with.iter().enumerate() {
        let at = PathBuf::from(format!("with/{n}"));
        let (files, links) = walk(folder);
        for file in files {
            match append_file(&mut tar, &folder.join(&file), at.join(&file), &mut copied) {
                // Others may work in it
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {}
                other => other?,
            }
        }
        for link in links {
            if let Ok(target) = fs::read_link(folder.join(&link)) {
                append_link(&mut tar, at.join(&link), &target)?;
            }
        }
    }
    if let Some(project) = project {
        if let Some(pack) = &project.pack {
            append_file(&mut tar, pack, PathBuf::from(COMMITS), &mut copied)?;
        }
        let root = Path::new(&project.tree.root);
        for change in project.tree.changes.iter().filter(|c| !c.gone) {
            let (from, name) = (
                root.join(&change.path),
                Path::new("tree").join(&change.path),
            );
            match fs::read_link(&from) {
                Ok(target) => append_link(&mut tar, name, &target)?,
                Err(_) => append_file(&mut tar, &from, name, &mut copied)?,
            }
        }
    }
    // An archive without it was cut off
    append(&mut tar, "end", io::empty(), 0, 0, 0o600)?;
    tar.into_inner()?.finish()?.flush()
}

fn append_link(tar: &mut tar::Builder<impl Write>, name: PathBuf, target: &Path) -> io::Result<()> {
    let mut header = tar::Header::new_gnu();
    header.set_entry_type(tar::EntryType::Symlink);
    header.set_size(0);
    header.set_mode(0o777);
    tar.append_link(&mut header, name, target)
}

fn append_file(
    tar: &mut tar::Builder<impl Write>,
    from: &Path,
    name: PathBuf,
    copied: &mut dyn FnMut(u64),
) -> io::Result<()> {
    let file = File::open(from)?;
    let meta = file.metadata()?;
    let changed = u64::try_from(meta.mtime()).unwrap_or(0);
    let length = meta.len();
    let from = Counting { from: file, copied };
    append(tar, name, from, length, changed, meta.mode() & 0o777)
}

fn append(
    tar: &mut tar::Builder<impl Write>,
    name: impl AsRef<Path>,
    from: impl Read,
    length: u64,
    changed: u64,
    mode: u32,
) -> io::Result<()> {
    let mut header = tar::Header::new_gnu();
    header.set_size(length);
    header.set_mtime(changed);
    header.set_mode(mode);
    // As long as the header says, also when it grows or shrinks meanwhile
    let from = from.take(length).chain(io::repeat(0)).take(length);
    tar.append_data(&mut header, name, from)
}

#[derive(Deserialize)]
struct DoneRequest {
    /// The host it is on now.
    to: String,
    /// `x-tmux-harness-length` of the archive.
    length: u64,
}

/// Whether the conversation went on after `length`. Claude also notes things
/// that are no part of it.
fn went_on(it: &Conversation, length: u64) -> io::Result<bool> {
    let Some(transcript) = &it.transcript else {
        return Ok(false);
    };
    let mut file = File::open(transcript)?;
    if file.metadata()?.len() < length {
        return Ok(true);
    }
    file.seek(SeekFrom::Start(length))?;
    let mut more = Vec::new();
    file.read_to_end(&mut more)?;
    Ok(more.split(|c| *c == b'\n').any(|line| {
        let record: serde_json::Value = serde_json::from_slice(line).unwrap_or_default();
        matches!(
            record["type"].as_str(),
            Some("user" | "assistant" | "response_item")
        )
    }))
}

/// Codex keeps a thread for a while, also when its window is closed.
async fn release(rollout: Option<&Path>, thread: &str) {
    let home = rollout.and_then(tmux_harness_core::branch::codex_home);
    if let Some(home) = home
        && let Err(error) = crate::codex::release(home, thread).await
    {
        tracing::warn!(%error, "Codex may keep a conversation that left for a while");
    }
}

fn has_left(session: &str) -> bool {
    let conversation = session.split_once(':').map_or("", |(_, id)| id);
    moved_marker(conversation).is_some_and(|marker| marker.exists())
}

/// The conversation runs on another host by now: closes it here, unless it
/// went on since it was packed up.
async fn done(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    Query(which): Query<Which>,
    Json(request): Json<DoneRequest>,
) -> Result<Response, Error> {
    let session = match session_or_closed(&state, &id, &which).await {
        Ok((session, _)) => session,
        // The gateway did not hear the answer, and says it once more
        Err(_) if which.closed.is_some() && state.hub.find(&id).is_none() && has_left(&id) => {
            return Ok(StatusCode::NO_CONTENT.into_response());
        }
        Err(error) => return Err(error),
    };
    let place = order::queue(&session.pane_id);
    let changed = || conflict("changed", "the conversation went on here meanwhile");
    if busy(&session).await.is_some() {
        return Err(changed());
    }
    let shown = session.clone();
    let (marker, codex) = blocking(move || {
        let it = conversation(&shown)?;
        if went_on(&it, request.length).map_err(broken)? {
            return Err(changed());
        }
        let marker = moved_marker(&it.id).ok_or_else(unknown)?;
        let host = request.to.replace(char::is_whitespace, "-");
        let note = format!("to {host} at {}\n", now_secs());
        let written = private_dirs(marker.parent().expect("has a parent"))
            .and_then(|()| fs::write(&marker, note));
        if let Err(error) = written {
            tracing::warn!(%error, "could not note where the conversation went");
        }
        let codex = it.transcript.filter(|_| it.kind == AgentKind::Codex);
        Ok((it.id, codex))
    })
    .await?;
    if which.closed.is_some() {
        let hub = state.hub.clone();
        blocking(move || {
            hub.off_the_shelf(&id).map_err(broken)?;
            hub.move_over(&id, None);
            Ok(())
        })
        .await?;
        release(codex.as_deref(), &marker).await;
        return Ok(StatusCode::NO_CONTENT.into_response());
    }
    let target = Target::named(session, &id).for_the_move();
    let (hub, pane) = (state.hub.clone(), target.session.pane_id.clone());
    let closed = order::complete(server::close(state, place, target)).await;
    match closed {
        Some(Ok(answer)) => {
            // Its window may have other panes
            let _ = blocking(move || {
                hub.move_over(&pane, None);
                Ok(())
            })
            .await;
            release(codex.as_deref(), &marker).await;
            Ok(answer.into_response())
        }
        other => {
            is_back(&marker);
            let why = other.and_then(Result::err).map(|(_, why)| why);
            Err(broken(why.unwrap_or_else(|| "it was not closed".into())))
        }
    }
}

// ---------------------------------------------------------------------------
// Arriving

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CheckRequest {
    kind: AgentKind,
    agent: String,
    conversation: String,
    cwd: String,
    repo: Option<Repo>,
    /// What of the project could go along.
    tree: Option<Here>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Checked {
    protocol: u32,
    host: String,
    /// The agent is configured here.
    agent: bool,
    /// The conversation is open here already.
    open: bool,
    directory: bool,
    /// The project's folder is not there, so it can be cloned.
    vacant: bool,
    /// `same`, `newer`, `other`, or `none` without a checkout.
    #[serde(skip_serializing_if = "Option::is_none")]
    commit: Option<&'static str>,
    /// How that goes with what is here.
    #[serde(skip_serializing_if = "Option::is_none")]
    tree: Option<There>,
}

fn is_open(state: &AppState, agent: &str, kind: AgentKind, id: &str, agents: &Agents) -> bool {
    let own = format!("{}:{id}", kind.as_str());
    if state.hub.find(&own).is_some()
        || active_sessions(agents).contains_key(&(agent.to_owned(), id.to_owned()))
    {
        return true;
    }
    // One that still asks whether to trust the folder has no name yet; one that
    // shows another conversation by now has another
    let unnamed = |pane: &str| {
        let session = state.hub.find(pane);
        session.is_none_or(|s| s.id.contains(":pane-"))
    };
    crate::arrival::panes_opening(id).iter().any(|p| unnamed(p))
}

async fn check(
    State(state): State<AppState>,
    Json(request): Json<CheckRequest>,
) -> Result<Json<Checked>, Error> {
    blocking(move || {
        let agents = agents();
        let agent = agents.get(&request.agent);
        let head = request.repo.as_ref().and_then(|r| r.head.as_deref());
        let head = head.filter(|h| h.chars().all(|c| c.is_ascii_hexdigit()));
        let directory = Path::new(&request.cwd).is_dir();
        let vacant = |repo: &Repo| fs::symlink_metadata(&repo.root).is_err();
        let vacant = request.repo.as_ref().is_some_and(vacant);
        let tree = request.repo.as_ref().zip(request.tree.as_ref());
        let tree = tree.zip(head).map(|((repo, tree), head)| {
            if vacant {
                return There::default();
            }
            tree::there(&repo.root, head, repo.branch.as_deref(), tree)
        });
        Ok(Json(Checked {
            tree,
            protocol: PROTOCOL,
            host: state.host.clone(),
            agent: agent.is_some_and(|a| a.kind == request.kind),
            open: is_open(
                &state,
                &request.agent,
                request.kind,
                &request.conversation,
                &agents,
            ),
            directory,
            vacant,
            commit: head
                .filter(|_| directory)
                .map(|head| compare(&request.cwd, head)),
        }))
    })
    .await
}

#[derive(Deserialize)]
struct ReceiveQuery {
    /// Clone the project when its folder is not here.
    clone: Option<String>,
    /// Which move it is, to ask about it and to take it back; a gateway before
    /// that does not say.
    #[serde(rename = "move")]
    token: Option<String>,
    /// Do not open it: it goes on the shelf if it was on one, else it is only recorded.
    keep: Option<String>,
}

/// Takes an archive, puts everything in its place and opens the conversation.
async fn receive(
    State(state): State<AppState>,
    Query(query): Query<ReceiveQuery>,
    body: Body,
) -> Result<Response, Error> {
    let arriving = query.token.as_deref().map(Arriving::of);
    let made = Made::dir().map_err(broken)?;
    let file = made.0.join("archive");
    let mut out = tokio::fs::File::create(&file).await.map_err(broken)?;
    let mut parts = body.into_data_stream();
    while let Some(part) = parts.next().await {
        let part = part.map_err(|e| invalid(format!("it did not arrive: {e}")))?;
        out.write_all(&part).await.map_err(broken)?;
    }
    out.flush().await.map_err(broken)?;
    drop(out);

    let _one = RECEIVING.lock().await;
    // What an earlier try of this move left, except for the clone
    let token = query.token.clone();
    let hub = state.hub.clone();
    let before = blocking(move || {
        let mut before = token.as_deref().and_then(Receipt::load);
        if let Some(before) = &mut before {
            before.undo(&hub, false);
            before.save().map_err(broken)?;
        }
        Ok(before)
    })
    .await?;
    if before.is_some() {
        state.hub.rescan().await;
    }
    let shared = state.clone();
    let (session, manifest) = blocking(move || {
        // The import goes on when the gateway hangs up
        let (_made, _arriving) = (made, arriving);
        let manifest = inspect(&file)?;
        let agents = agents();
        let agent = agents
            .get(&manifest.agent)
            .filter(|a| a.kind == manifest.kind)
            .ok_or_else(|| {
                conflict(
                    "unknown_agent",
                    format!("there is no agent {}", manifest.agent),
                )
            })?;
        if is_open(
            &shared,
            &manifest.agent,
            manifest.kind,
            &manifest.id,
            &agents,
        ) {
            return Err(conflict("open", "the conversation is open here already"));
        }
        forget_replaced();
        let mut receipt = Receipt {
            token: query.token.unwrap_or_default(),
            kind: Some(manifest.kind),
            conversation: manifest.id.clone(),
            cloned: before.and_then(|r| r.cloned),
            ..Receipt::default()
        };
        let noted = !receipt.token.is_empty();
        let clone = query.clone.is_some();
        let how = How {
            clone,
            keep: query.keep.is_some(),
        };
        let dir = &agent.config_dir;
        let settled = settle_in(&shared.hub, &file, &manifest, dir, how, &mut receipt);
        let session = settled.inspect_err(|_| {
            // Nothing half here
            if noted {
                receipt.undo(&shared.hub, true);
                receipt.forget();
            }
        })?;
        is_back(&manifest.id);
        Ok((session, manifest))
    })
    .await?;
    let Some(session) = session else {
        let id = format!("{}:{}", manifest.kind.as_str(), manifest.id);
        return Ok(Json(serde_json::json!({ "id": id })).into_response());
    };
    if manifest.kind == AgentKind::Opencode
        && let Some(model) = manifest.model
    {
        crate::opencode::restore_model(manifest.id, model);
    }
    state.hub.rescan().await;
    let session = state.hub.find(&session.pane_id).unwrap_or(session);
    Ok(Json(session).into_response())
}

struct How {
    clone: bool,
    /// Not to be opened.
    keep: bool,
}

/// Puts everything in its place and opens the conversation, if it is to be. What
/// it is about to do is in the receipt before it is done.
fn settle_in(
    hub: &Hub,
    file: &Path,
    manifest: &Manifest,
    config_dir: &Path,
    how: How,
    receipt: &mut Receipt,
) -> Result<Option<SessionInfo>, Error> {
    let noted = !receipt.token.is_empty();
    let note = |receipt: &Receipt| {
        if noted {
            receipt.save().map_err(broken)
        } else {
            Ok(())
        }
    };
    let cwd = Path::new(&manifest.cwd);
    if !cwd.is_dir()
        && how.clone
        && let Some(repo) = &manifest.repo
    {
        let root = Path::new(&repo.root);
        let made = first_missing(root).unwrap_or_else(|| root.into());
        not_abandoned(receipt)?;
        clone(repo)?;
        receipt.cloned = Some(Cloned {
            root: root.into(),
            head: git(&repo.root, &["rev-parse", "HEAD"]),
            made,
        });
        note(receipt)?;
    }
    if let Some(tree) = &manifest.tree {
        not_abandoned(receipt)?;
        bring(file, manifest, tree, receipt)?;
        // It may be empty over there, and git knows no empty folder
        fs::create_dir_all(cwd).map_err(broken)?;
    }
    if !cwd.is_dir() {
        return Err(conflict(
            "directory_gone",
            format!("{} does not exist", cwd.display()),
        ));
    }
    not_abandoned(receipt)?;
    if noted {
        plan(file, manifest, config_dir, receipt)?;
        note(receipt)?;
    }
    unpack(file, manifest, config_dir, &mut |from, kept| {
        receipt.aside.push((from, kept));
        note(receipt)
    })?;
    if let Some(topic) = manifest.topic.clone()
        && let Err(error) = hub.labels.put_topic(&receipt.session(), topic, now_secs())
    {
        tracing::warn!(%error, "a conversation arrived without its topic");
    }
    if how.keep {
        not_abandoned(receipt)?;
        if let Some(shelved) = &manifest.shelved {
            // One that is there from before stays when this comes to nothing
            receipt.shelved = hub.shelved(&receipt.session()).is_none();
            note(receipt)?;
            hub.shelve_arrived(shelved.clone(), &manifest.agent)
                .map_err(broken)?;
        }
        receipt.kept = true;
        note(receipt)?;
        return Ok(None);
    }
    receipt.others = Some(crate::arrival::panes_opening(&manifest.id));
    note(receipt)?;
    not_abandoned(receipt)?;
    // Should the agent end at once, its last words tell why
    let session = open(manifest, noted)?;
    if noted {
        receipt.pane = Some(session.pane_id.clone());
        note(receipt)?;
    }
    Ok(Some(session))
}

/// Brings the project's checkout to where it was over there.
fn bring(
    file: &Path,
    manifest: &Manifest,
    tree: &Tree,
    receipt: &mut Receipt,
) -> Result<(), Error> {
    let noted = !receipt.token.is_empty();
    let pack = file.with_file_name(COMMITS);
    let mut contents = Contents {
        pack: None,
        files: Vec::new(),
    };
    let mut archive = archive_at(file).map_err(invalid)?;
    for entry in archive.entries().map_err(invalid)? {
        let mut entry = entry.map_err(invalid)?;
        let name = entry.path().map_err(invalid)?.into_owned();
        match place(manifest, &name) {
            Some(Place::Commits) => {
                write(&pack, &mut entry).map_err(broken)?;
                contents.pack = Some(&pack);
            }
            Some(Place::Tree(path)) => {
                let mtime = entry.header().mtime().unwrap_or(0);
                contents.files.push((path, entry.size(), mtime));
            }
            _ => {}
        }
    }
    let kept = replaced_folder(&manifest.id).map_err(broken)?;
    let fresh = receipt.cloned.is_some();
    let arrived = tree::arrive(
        tree,
        &contents,
        fresh,
        &kept,
        &mut |done| {
            receipt.tree = Some(done.clone());
            if noted { receipt.save() } else { Ok(()) }
        },
        &mut |put| {
            for entry in archive_at(file)?.entries()? {
                let mut entry = entry?;
                let name = entry.path()?.into_owned();
                if let Some(Place::Tree(path)) = place(manifest, &name) {
                    put(&path, &mut entry)?;
                }
            }
            Ok(())
        },
    );
    arrived.map_err(|e| {
        // Without a receipt nobody else takes it back
        if !noted && let Some(done) = receipt.tree.take() {
            done.undo();
        }
        conflict("tree", e.to_string())
    })
}

fn not_abandoned(receipt: &Receipt) -> Result<(), Error> {
    if crate::arrival::is_abandoned(&receipt.token) {
        return Err(conflict("abandoned", "the move was called off"));
    }
    Ok(())
}

/// The topmost folder of `path` that is not there.
fn first_missing(path: &Path) -> Option<PathBuf> {
    let missing = path
        .ancestors()
        .take_while(|p| fs::symlink_metadata(p).is_err());
    missing.last().map(Path::to_path_buf)
}

/// Notes what `unpack` will make that is not here yet.
fn plan(
    file: &Path,
    manifest: &Manifest,
    config_dir: &Path,
    receipt: &mut Receipt,
) -> Result<(), Error> {
    let mut folders = std::collections::BTreeSet::new();
    let mut archive = archive_at(file).map_err(invalid)?;
    for entry in archive.entries().map_err(invalid)? {
        let entry = entry.map_err(invalid)?;
        let name = entry.path().map_err(invalid)?.into_owned();
        let path = match place(manifest, &name) {
            None => continue,
            Some(Place::Import) => {
                let mine = Tool::leaving_servers("opencode", EXPORT)
                    .args(["session", "export", &manifest.id])
                    .max_output(1 << 30)
                    .run();
                receipt.imported = !mine.is_ok_and(|answer| answer.success);
                continue;
            }
            Some(Place::Agent(path, main)) => {
                let path = config_dir.join(path);
                if main {
                    receipt.main = Some(path.clone());
                }
                path
            }
            Some(Place::With(n, path)) => manifest.with[n].join(path),
            Some(Place::Commits | Place::Tree(_)) => continue,
        };
        for dir in path.ancestors().skip(1) {
            if folders.contains(dir) || fs::symlink_metadata(dir).is_ok() {
                break;
            }
            folders.insert(dir.to_path_buf());
        }
        if receipt.main.as_ref() != Some(&path) && fs::symlink_metadata(&path).is_err() {
            receipt.files.push(Put {
                path,
                size: entry.size(),
                mtime: entry.header().mtime().unwrap_or(0),
            });
        }
    }
    receipt.folders = folders.into_iter().collect();
    Ok(())
}

fn open(manifest: &Manifest, keep_when_dead: bool) -> Result<SessionInfo, Error> {
    // In the tmux session of the same name, if there is one
    let name = Some(manifest.tmux_session.as_str()).filter(|name| !name.is_empty());
    let name = name.filter(|name| tmux::session_exists(name).unwrap_or(false));
    tmux::resume_conversation(
        manifest.kind,
        &manifest.agent,
        &manifest.id,
        &manifest.cwd,
        name,
        &tmux::Reopen {
            window_name: Some(&manifest.window_name),
            model: manifest.model.as_deref(),
            keep_when_dead,
        },
    )
    .map_err(|e| error(StatusCode::BAD_GATEWAY, "not_started", e))
}

type Archive = tar::Archive<flate2::read::GzDecoder<BufReader<File>>>;

fn archive_at(file: &Path) -> io::Result<Archive> {
    let file = BufReader::new(File::open(file)?);
    Ok(tar::Archive::new(flate2::read::GzDecoder::new(file)))
}

/// Reads all of it before anything is written, and says what it is.
fn inspect(file: &Path) -> Result<Manifest, Error> {
    let mut archive = archive_at(file).map_err(invalid)?;
    let mut manifest: Option<Manifest> = None;
    let mut size = 0u64;
    let mut complete = false;
    for entry in archive.entries().map_err(invalid)? {
        let mut entry = entry.map_err(invalid)?;
        if complete {
            return Err(invalid("something follows its end"));
        }
        size = size.saturating_add(entry.size());
        if size > MOST {
            return Err(invalid("it is too large"));
        }
        let name = entry.path().map_err(invalid)?.into_owned();
        match &manifest {
            None if name == Path::new("manifest.json") => {
                let read: Manifest =
                    serde_json::from_reader(entry.by_ref().take(8 << 20)).map_err(invalid)?;
                if read.format != FORMAT {
                    return Err(invalid("another version of tmux-harness made it"));
                }
                if !sound(&read.id)
                    || !read.with.iter().all(|path| is_folder(path))
                    || !read.tree.as_ref().is_none_or(Tree::is_sound)
                {
                    return Err(invalid("it names what is no conversation"));
                }
                manifest = Some(read);
            }
            None => return Err(invalid("it does not say what it is")),
            Some(_) if name == Path::new("end") => complete = true,
            Some(manifest) => {
                let kind = entry.header().entry_type();
                let place = place(manifest, &name);
                let link =
                    matches!(place, Some(Place::With(..) | Place::Tree(_))) && kind.is_symlink();
                if place.is_none() || !(kind.is_file() || link) {
                    return Err(invalid(format!("{} has no place", name.display())));
                }
            }
        }
        io::copy(&mut entry, &mut io::sink()).map_err(invalid)?;
    }
    // The checksum comes last
    io::copy(&mut archive.into_inner(), &mut io::sink()).map_err(invalid)?;
    manifest
        .filter(|_| complete)
        .ok_or_else(|| invalid("it is not complete"))
}

#[derive(Debug, PartialEq)]
enum Place {
    /// Below the agent's directory; whether it is the conversation itself.
    Agent(PathBuf, bool),
    /// What OpenCode imports.
    Import,
    /// In that folder of the manifest.
    With(usize, PathBuf),
    /// The project's commits.
    Commits,
    /// A changed file of the project.
    Tree(String),
}

/// Where an entry belongs; `None` for one that has no business here.
fn place(manifest: &Manifest, name: &Path) -> Option<Place> {
    let parts: Vec<&str> = name
        .components()
        .map(|c| match c {
            Component::Normal(part) => part.to_str(),
            _ => None,
        })
        .collect::<Option<_>>()?;
    let id = &manifest.id;
    if let Some(tree) = &manifest.tree {
        if parts == [COMMITS] {
            return Some(Place::Commits);
        }
        if let ["tree", rest @ ..] = &parts[..] {
            let path = rest.join("/");
            return tree.brings(&path).then_some(Place::Tree(path));
        }
    }
    if let ["with", n, rest @ ..] = &parts[..] {
        let n: usize = n.parse().ok()?;
        return (n < manifest.with.len() && !rest.is_empty())
            .then(|| Place::With(n, rest.iter().collect()));
    }
    let ["agent", rest @ ..] = &parts[..] else {
        return None;
    };
    let main = match (manifest.kind, rest) {
        (AgentKind::Opencode, [OPENCODE]) => return Some(Place::Import),
        (AgentKind::Claude, ["projects", _, file]) if *file == format!("{id}.jsonl") => true,
        (AgentKind::Claude, ["projects", _, own, _, ..]) if own == id => false,
        (AgentKind::Claude, ["file-history", own, _, ..]) if own == id => false,
        (AgentKind::Codex, ["sessions", _, _, _, file])
            if file.starts_with("rollout-") && file.ends_with(&format!("{id}.jsonl")) =>
        {
            true
        }
        (AgentKind::Agy, ["conversations", file]) if *file == format!("{id}.db") => true,
        (AgentKind::Agy, ["brain", own, _, ..]) if own == id => false,
        (AgentKind::Agy, ["annotations", file]) if *file == format!("{id}.pbtxt") => false,
        _ => return None,
    };
    Some(Place::Agent(rest.iter().collect(), main))
}

fn unpack(
    file: &Path,
    manifest: &Manifest,
    config_dir: &Path,
    aside: &mut dyn FnMut(PathBuf, PathBuf) -> Result<(), Error>,
) -> Result<(), Error> {
    for folder in &manifest.with {
        prepare(folder).map_err(broken)?;
    }
    let mut links = Vec::new();
    let mut archive = archive_at(file).map_err(invalid)?;
    for entry in archive.entries().map_err(invalid)? {
        let mut entry = entry.map_err(invalid)?;
        let name = entry.path().map_err(invalid)?.into_owned();
        let at = name.display().to_string();
        let result = match place(manifest, &name) {
            None | Some(Place::Commits | Place::Tree(_)) => Ok(()),
            Some(Place::Agent(path, main)) => {
                let path = config_dir.join(path);
                if main {
                    for (from, kept) in set_aside(&path, &manifest.id).map_err(broken)? {
                        aside(from, kept)?;
                    }
                }
                write(&path, &mut entry)
            }
            Some(Place::Import) => {
                let copy = file.with_file_name(OPENCODE);
                write(&copy, &mut entry).map_err(broken)?;
                import(&copy, &manifest.cwd)?;
                Ok(())
            }
            Some(Place::With(n, path)) => {
                let path = manifest.with[n].join(path);
                if entry.header().entry_type().is_symlink() {
                    if let Ok(Some(target)) = entry.link_name() {
                        links.push((path, target.into_owned()));
                    }
                    Ok(())
                } else if newer(&path, entry.header().mtime().unwrap_or(0)) {
                    Ok(())
                } else {
                    write(&path, &mut entry)
                }
            }
        };
        result.map_err(|e| broken(format!("{at}: {e}")))?;
    }
    // Last, so that nothing is written through one
    for (path, target) in links {
        if fs::symlink_metadata(&path).is_err() {
            let made = private_dirs(path.parent().unwrap_or(Path::new("/")))
                .and_then(|()| std::os::unix::fs::symlink(target, &path));
            made.map_err(|e| broken(format!("{}: {e}", path.display())))?;
        }
    }
    Ok(())
}

/// Makes `folder`. Anyone could have put something else in its place in `/tmp`.
fn prepare(folder: &Path) -> io::Result<()> {
    let scratch = scratch_root();
    if folder.starts_with(&scratch) {
        private_dirs(&scratch)?;
        let meta = fs::symlink_metadata(&scratch)?;
        // SAFETY: getuid has no preconditions and cannot fail
        if !meta.is_dir() || meta.uid() != unsafe { libc::getuid() } {
            return Err(io::Error::other(format!(
                "{} is not ours",
                scratch.display()
            )));
        }
    }
    private_dirs(folder)
}

fn newer(path: &Path, than: u64) -> bool {
    path.metadata()
        .is_ok_and(|meta| u64::try_from(meta.mtime()).unwrap_or(0) > than)
}

/// The whole file or none: it is written beside its place first.
pub(crate) fn write(path: &Path, entry: &mut tar::Entry<impl Read>) -> io::Result<()> {
    let dir = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
    private_dirs(dir)?;
    let mut name = std::ffi::OsString::from(".");
    name.push(path.file_name().ok_or(io::ErrorKind::InvalidInput)?);
    name.push(".part");
    let part = dir.join(name);
    let _ = fs::remove_file(&part);
    let written = (|| {
        let mut file = File::options()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&part)?;
        io::copy(entry, &mut file)?;
        let mode = entry.header().mode().unwrap_or(0) & 0o777 | 0o600;
        file.set_permissions(fs::Permissions::from_mode(mode))?;
        if let Ok(changed) = entry.header().mtime() {
            // The list of conversations goes by it
            file.set_modified(UNIX_EPOCH + Duration::from_secs(changed))?;
        }
        fs::rename(&part, path)
    })();
    if written.is_err() {
        let _ = fs::remove_file(&part);
    }
    written
}

fn replaced_dir() -> PathBuf {
    state_dir().join("replaced")
}

/// One that is not there yet, for what this conversation replaces.
fn replaced_folder(id: &str) -> io::Result<PathBuf> {
    // One of the same second must not go for it
    let mut all = (0..).map(|n| replaced_dir().join(format!("{id}-{}.{n}", now_secs())));
    let free = all.find(|dir| !dir.exists());
    free.ok_or_else(|| io::ErrorKind::AlreadyExists.into())
}

/// Keeps what is about to be replaced: an older copy, from before the
/// conversation left this host. A database's log must not outlive it.
pub(crate) fn set_aside(path: &Path, id: &str) -> io::Result<Vec<(PathBuf, PathBuf)>> {
    let mut moved = Vec::new();
    let dir = replaced_folder(id)?;
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    for end in ["", "-wal", "-shm"] {
        let old = path.with_file_name(format!("{name}{end}"));
        if !old.is_file() {
            continue;
        }
        private_dirs(&dir)?;
        let kept = dir.join(format!("{name}{end}"));
        if fs::rename(&old, &kept).is_err() {
            fs::copy(&old, &kept)?;
            fs::remove_file(&old)?;
        }
        moved.push((old, kept));
    }
    Ok(moved)
}

fn forget_replaced() {
    for dir in [replaced_dir(), state_dir().join("transfers/receipts")] {
        for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
            let age = entry.metadata().and_then(|m| m.modified());
            if age.is_ok_and(|at| at.elapsed().is_ok_and(|age| age > KEEP)) {
                let path = entry.path();
                let _ = if path.is_dir() {
                    fs::remove_dir_all(path)
                } else {
                    fs::remove_file(path)
                };
            }
        }
    }
}

fn import(file: &Path, cwd: &str) -> Result<(), Error> {
    let answer = Tool::leaving_servers("opencode", EXPORT)
        .args(["session", "import", "--directory", cwd])
        .args([file])
        .run()
        .map_err(|e| broken(format!("opencode: {e}")))?;
    if answer.success {
        Ok(())
    } else {
        Err(broken("opencode did not import the conversation"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manifest(kind: AgentKind) -> Manifest {
        Manifest {
            format: FORMAT,
            kind,
            agent: "a".into(),
            id: "id-1".into(),
            cwd: "/w".into(),
            title: String::new(),
            model: None,
            window_name: String::new(),
            tmux_session: String::new(),
            repo: None,
            with: vec!["/tmp/x".into()],
            shelved: None,
            topic: None,
            tree: None,
        }
    }

    #[test]
    fn only_the_conversation_itself_has_a_place() {
        let at = |kind, name: &str| place(&manifest(kind), Path::new(name));
        let own = |path: &str, main| Some(Place::Agent(path.into(), main));
        use AgentKind::{Agy, Claude, Codex, Opencode};
        assert_eq!(
            at(Claude, "agent/projects/-w/id-1.jsonl"),
            own("projects/-w/id-1.jsonl", true)
        );
        assert_eq!(
            at(Claude, "agent/projects/-w/id-1/subagents/a.jsonl"),
            own("projects/-w/id-1/subagents/a.jsonl", false)
        );
        assert_eq!(
            at(Codex, "agent/sessions/2026/01/02/rollout-x-id-1.jsonl"),
            own("sessions/2026/01/02/rollout-x-id-1.jsonl", true)
        );
        assert_eq!(
            at(Agy, "agent/conversations/id-1.db"),
            own("conversations/id-1.db", true)
        );
        assert_eq!(at(Opencode, "agent/session.json"), Some(Place::Import));
        assert_eq!(at(Claude, "with/0/a/b"), Some(Place::With(0, "a/b".into())));
        for bad in [
            "agent/settings.json",
            "agent/projects/-w/id-2.jsonl",
            "agent/projects/-w/id-1/../../../settings.json",
            "agent/../x",
            "/etc/passwd",
            "with/1/a",
            "with/0",
            "with/0/../a",
            "agent/session.json",
            "agent/conversations/id-1.db",
        ] {
            assert_eq!(at(Claude, bad), None, "{bad}");
        }
    }

    #[test]
    fn a_remote_is_told_without_its_password_and_runs_no_program() {
        let same = |url: &str| portable(url).as_deref() == Some(url);
        assert!(same("https://example.org/a/b.git"));
        assert!(same("git@example.org:a/b.git"));
        assert!(same("ssh://git@example.org:22/a/b"));
        assert_eq!(
            portable("https://me:secret@example.org/a").as_deref(),
            Some("https://example.org/a")
        );
        for bad in [
            "/srv/a.git",
            "file:///srv/a",
            "ext::sh -c x",
            "ext::sh",
            "--upload-pack=x:y",
            "ssh://-oProxyCommand=x/a",
            "",
        ] {
            assert_eq!(portable(bad), None, "{bad}");
        }
    }

    #[test]
    fn folders_are_found_where_the_transcript_names_them() {
        let scratch = scratch_root().join("s/1/scratchpad");
        let text = format!(
            "x {0}/a.sh and {0}/b, /tmp/claude-/no, {1}/foo/run.sh `~/.cache/agents/bar`, ~/.cache/agents/<NAME>",
            scratch.display(),
            cache_root().unwrap().display()
        );
        let mut count = Vec::new();
        named(text.as_bytes(), &mut count);
        assert_eq!(count[0], (scratch.clone(), 2));
        let cache = cache_root().unwrap();
        assert_eq!(count[1..], [(cache.join("foo"), 1), (cache.join("bar"), 1)]);
        assert!(is_folder(&scratch) && is_folder(&cache.join("foo")));
        for bad in [
            scratch_root().join("../x/scratchpad"),
            scratch_root(),
            cache.clone(),
            cache.join("a/b"),
            cache.join(".."),
        ] {
            assert!(!is_folder(&bad), "{}", bad.display());
        }
    }

    #[test]
    fn an_id_is_no_path() {
        assert!(sound("0b6d4a52-1111") && sound("ses_1"));
        assert!(!sound("..") && !sound(".a") && !sound("a/b") && !sound(""));
    }
}
