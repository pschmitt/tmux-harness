//! What a session's background tasks do, live (see `docs/design.md`,
//! "Activity").
//!
//! `GET /v1/sessions/{id}/tasks/{task}/stream` is a WebSocket. For a subagent
//! it carries its conversation (`items` frames), for a command its output (the
//! frames of a panel's stream). The task is looked up in the session; a
//! request never names a file. Files are watched only while a stream is open,
//! and read only when they changed.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::extract::ws::{Message as WsMessage, WebSocket, WebSocketUpgrade};
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::get;
use notify::{EventKind, RecursiveMode, Watcher};
use serde_json::{Value, json};
use tokio::sync::Notify;

use crate::activity::{TaskKind, TaskStatus};
use crate::followers::{Followers, Replay};
use crate::model::{AgentKind, ChatItem, SessionInfo};
use crate::server::{AppState, lookup_session};

/// A subagent's messages in the first frame, unless the client asks for more.
const FIRST_ITEMS: usize = 300;
/// The longest body of a tool call, in characters.
pub(crate) const MAX_BODY: usize = 20_000;
/// How much of an output that is already long is shown.
const TAIL: u64 = 256 * 1024;
const KEEP_LINES: usize = 5000;
/// A line without an end is cut here.
const MAX_LINE: usize = 16 * 1024;
/// Changes are sent no more often than this.
const MIN_GAP: Duration = Duration::from_millis(250);

pub fn routes() -> Router<AppState> {
    Router::new().route("/v1/sessions/{id}/tasks/{task}/stream", get(stream))
}

/// A transcript that is not the session's own.
#[derive(Debug, PartialEq)]
pub struct Transcript {
    pub agent: AgentKind,
    pub path: PathBuf,
    /// For the parser: which conversation of a shared database it is.
    pub session: String,
}

#[derive(Debug, PartialEq)]
enum Source {
    Items(Transcript),
    Output(PathBuf),
}

fn plain_id(id: &str) -> bool {
    !id.is_empty()
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

fn subagents(session: &SessionInfo) -> Option<PathBuf> {
    (session.agent == AgentKind::Claude && !session.transcript_path.is_empty()).then(|| {
        Path::new(&session.transcript_path)
            .with_extension("")
            .join("subagents")
    })
}

/// The transcript of a subagent by the id its task gives (`transcript`).
/// Blocking.
pub fn transcript(session: &SessionInfo, id: &str) -> Option<Transcript> {
    if !plain_id(id) {
        return None;
    }
    if let Some(dir) = subagents(session) {
        let path = dir.join(format!("agent-{id}.jsonl"));
        return path.is_file().then(|| Transcript {
            agent: AgentKind::Claude,
            path,
            session: String::new(),
        });
    }
    let task = session
        .tasks
        .iter()
        .find(|t| t.transcript.as_deref() == Some(id))?;
    match session.agent {
        AgentKind::Codex => Some(Transcript {
            agent: AgentKind::Codex,
            path: task.file.clone().filter(|p| p.is_file())?,
            session: String::new(),
        }),
        AgentKind::Agy => Some(Transcript {
            agent: AgentKind::Agy,
            path: agy_own(session, task.file.as_deref()?)?,
            session: String::new(),
        }),
        AgentKind::Opencode => Some(Transcript {
            agent: AgentKind::Opencode,
            path: PathBuf::from(&session.transcript_path),
            session: format!("opencode:{id}"),
        }),
        _ => None,
    }
}

/// `path` if it is a file in the folder of agy's conversations, which `session`'s transcript
/// (`<folder>/<id>/.system_generated/logs/transcript.jsonl`) lies in: a transcript names these
/// paths, and nothing it says makes the daemon read elsewhere, by a link either.
fn agy_own(session: &SessionInfo, path: &Path) -> Option<PathBuf> {
    let transcript = Path::new(&session.transcript_path);
    let folder = transcript.ancestors().nth(4)?;
    if transcript.ancestors().nth(2)?.file_name()? != ".system_generated" {
        return None;
    }
    let below = path.strip_prefix(folder).ok()?;
    let real = path.canonicalize().ok()?;
    (real == folder.canonicalize().ok()?.join(below) && real.is_file()).then_some(real)
}

/// The subagent a tool call started: Claude notes the call's id next to the
/// transcript from its start, long before the result names the subagent, and
/// also for one that is no longer in the session's list.
fn started_by(session: &SessionInfo, call: &str) -> Option<String> {
    let dir = subagents(session)?;
    std::fs::read_dir(dir).ok()?.flatten().find_map(|entry| {
        let name = entry.file_name();
        let id = name
            .to_str()?
            .strip_prefix("agent-")?
            .strip_suffix(".meta.json")?;
        let meta: Value = serde_json::from_slice(&std::fs::read(entry.path()).ok()?).ok()?;
        (meta.get("toolUseId").and_then(Value::as_str) == Some(call)).then(|| id.to_string())
    })
}

/// Where what `id` does is written; `id` is a task or the call that started it.
/// Blocking.
fn source(session: &SessionInfo, id: &str) -> Option<Source> {
    let task = session.tasks.iter().find(|t| t.id == id);
    if let Some(task) = task.filter(|t| t.kind != TaskKind::Agent) {
        let file = task.file.clone()?;
        return match session.agent {
            AgentKind::Agy => agy_own(session, &file),
            _ => Some(file),
        }
        .map(Source::Output);
    }
    let named = task
        .and_then(|t| t.transcript.clone())
        .or_else(|| started_by(session, id))?;
    transcript(session, &named).map(Source::Items)
}

/// The conversation of a subagent by its transcript, its task or the call that
/// started it. Blocking.
pub fn conversation(session: &SessionInfo, id: &str) -> Option<Transcript> {
    transcript(session, id).or_else(|| match source(session, id)? {
        Source::Items(from) => Some(from),
        Source::Output(_) => None,
    })
}

#[derive(Debug, Default, serde::Deserialize)]
struct StreamQuery {
    /// How many of the latest messages the first frame has.
    last: Option<usize>,
}

async fn stream(
    ws: WebSocketUpgrade,
    State(state): State<AppState>,
    AxumPath((id, task)): AxumPath<(String, String)>,
    Query(query): Query<StreamQuery>,
) -> Result<Response, StatusCode> {
    let session = lookup_session(&state.hub, &id).await?;
    Ok(ws.on_upgrade(move |mut socket| async move {
        let running = session
            .tasks
            .iter()
            .any(|t| t.id == task && t.status == TaskStatus::Running);
        let found = tokio::task::spawn_blocking(move || source(&session, &task)).await;
        match found.ok().flatten() {
            Some(Source::Items(t)) => {
                let last = query.last.unwrap_or(FIRST_ITEMS);
                items(&mut socket, &state.followers, &t, last).await;
            }
            Some(Source::Output(path)) => output(&mut socket, path, running).await,
            None => gone(&mut socket).await,
        }
        let _ = socket.send(WsMessage::Close(None)).await;
    }))
}

async fn send(socket: &mut WebSocket, frame: Value) -> bool {
    let text = WsMessage::Text(frame.to_string().into());
    socket.send(text).await.is_ok()
}

/// There is nothing to show (not yet, or not any more).
async fn gone(socket: &mut WebSocket) {
    send(socket, json!({"type": "gone"})).await;
}

/// Until the client is gone. Cancel safe.
async fn left(socket: &mut WebSocket) {
    while let Some(Ok(message)) = socket.recv().await {
        if matches!(message, WsMessage::Close(_)) {
            return;
        }
    }
}

fn items_frame(items: &[ChatItem]) -> Value {
    let items: Vec<ChatItem> = items
        .iter()
        .cloned()
        .map(|mut item| {
            item.compact(MAX_BODY);
            item
        })
        .collect();
    json!({"type": "items", "items": items})
}

async fn items(socket: &mut WebSocket, followers: &Followers, from: &Transcript, last: usize) {
    let followed = followers.follow(from.agent, &from.path, &from.session, Replay::All);
    let Some(mut subscription) = followed.await else {
        return gone(socket).await;
    };
    let all = std::mem::take(&mut subscription.replay);
    let skipped = all.len().saturating_sub(last);
    let mut first = items_frame(&all[skipped..]);
    first["reset"] = true.into();
    first["earlier"] = skipped.into();
    drop(all);
    if !send(socket, first).await {
        return;
    }
    let mut ping = tokio::time::interval(Duration::from_secs(20));
    loop {
        tokio::select! {
            update = subscription.recv() => {
                if !update.items.is_empty() && !send(socket, items_frame(&update.items)).await {
                    return;
                }
            }
            () = left(socket) => return,
            _ = ping.tick() => {
                if socket.send(WsMessage::Ping(Default::default())).await.is_err() {
                    return;
                }
            }
        }
    }
}

/// Opens an output for reading: a regular file of this user, no link.
fn open_output(path: &Path) -> std::io::Result<File> {
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    let meta = file.metadata()?;
    // SAFETY: geteuid cannot fail and touches no memory
    if !meta.is_file() || meta.uid() != unsafe { libc::geteuid() } {
        return Err(std::io::ErrorKind::PermissionDenied.into());
    }
    Ok(file)
}

/// The end of a growing file, as lines.
struct Tail {
    file: File,
    at: u64,
    lines: Vec<String>,
    /// The last line, while it has no end.
    open: Vec<u8>,
}

impl Tail {
    fn new(file: File) -> Self {
        Self {
            file,
            at: 0,
            lines: Vec::new(),
            open: Vec::new(),
        }
    }

    /// Reads what is new; `true` when that was anything.
    fn read(&mut self) -> std::io::Result<bool> {
        let size = self.file.metadata()?.len();
        if size < self.at {
            // Written anew
            self.at = 0;
            self.lines.clear();
            self.open.clear();
        }
        if size == self.at {
            return Ok(false);
        }
        let skip = size - self.at > TAIL;
        if skip {
            self.at = size - TAIL;
            self.lines.clear();
            self.open.clear();
        }
        self.file.seek(SeekFrom::Start(self.at))?;
        let mut new = Vec::new();
        (&self.file).take(size - self.at).read_to_end(&mut new)?;
        self.at += new.len() as u64;
        // The first line of a tail is most likely cut
        let start = match new.iter().position(|b| *b == b'\n') {
            Some(end) if skip => end + 1,
            _ => 0,
        };
        self.push(&new[start..]);
        Ok(true)
    }

    fn push(&mut self, bytes: &[u8]) {
        for part in bytes.split_inclusive(|b| *b == b'\n') {
            self.open.extend_from_slice(part);
            if part.ends_with(b"\n") || self.open.len() > MAX_LINE {
                let line = shown(&self.open);
                self.lines.push(line);
                self.open.clear();
            }
        }
        if self.lines.len() > KEEP_LINES + KEEP_LINES / 5 {
            self.lines.drain(..self.lines.len() - KEEP_LINES);
        }
    }

    fn all(&self) -> Vec<String> {
        let mut all = self.lines.clone();
        if !self.open.is_empty() {
            all.push(shown(&self.open));
        }
        all
    }
}

/// A line as a terminal leaves it: what follows the last carriage return.
fn shown(line: &[u8]) -> String {
    let text = String::from_utf8_lossy(line);
    let text = text.trim_end_matches(['\n', '\r']);
    text.rsplit('\r').next().unwrap_or_default().to_string()
}

async fn output(socket: &mut WebSocket, path: PathBuf, running: bool) {
    let changed = Arc::new(Notify::new());
    let wake = changed.clone();
    let watched = path.clone();
    // Watched before it is read, so that nothing falls in between
    let opened = tokio::task::spawn_blocking(move || {
        let mut tail = Tail::new(open_output(&watched)?);
        let watcher = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
            if event.is_ok_and(|e| matches!(e.kind, EventKind::Modify(_))) {
                wake.notify_one();
            }
        })
        .and_then(|mut w| w.watch(&watched, RecursiveMode::NonRecursive).map(|()| w))
        .map_err(std::io::Error::other)?;
        tail.read()?;
        Ok::<_, std::io::Error>((tail, watcher))
    });
    let Ok(Ok((mut tail, _watcher))) = opened.await else {
        return gone(socket).await;
    };
    let mut sent = tail.all();
    let first = json!({"type": "snapshot", "lines": sent, "running": running, "exitStatus": null});
    if !send(socket, first).await {
        return;
    }
    let mut ping = tokio::time::interval(Duration::from_secs(20));
    loop {
        tokio::select! {
            () = changed.notified() => {
                let read = tokio::task::spawn_blocking(move || {
                    let news = tail.read();
                    (tail, news)
                });
                let Ok((back, Ok(news))) = read.await else { return };
                tail = back;
                if news {
                    let now = tail.all();
                    let frame = if now.len() < sent.len() {
                        // Cut at the front: line numbers no longer match
                        Some(json!({"type": "snapshot", "lines": now, "running": running, "exitStatus": null}))
                    } else {
                        crate::panels::update_frame(&sent, &now)
                    };
                    sent = now;
                    if let Some(frame) = frame && !send(socket, frame).await {
                        return;
                    }
                }
                tokio::time::sleep(MIN_GAP).await;
            }
            () = left(socket) => return,
            _ = ping.tick() => {
                if socket.send(WsMessage::Ping(Default::default())).await.is_err() {
                    return;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::activity::Task;
    use std::io::Write;

    fn tail(path: &Path) -> Tail {
        Tail::new(open_output(path).unwrap())
    }

    #[test]
    fn an_output_grows_line_by_line_and_starts_over() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.output");
        std::fs::write(&path, "one\ntw").unwrap();
        let mut t = tail(&path);
        assert!(t.read().unwrap());
        assert_eq!(t.all(), ["one", "tw"]);
        assert!(!t.read().unwrap());
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap();
        // A progress bar redraws its line; an umlaut may come in two reads
        file.write_all(b"o\n10%\r50%\r99%\r\n\xc3").unwrap();
        t.read().unwrap();
        file.write_all(b"\xa4\n").unwrap();
        t.read().unwrap();
        assert_eq!(t.all(), ["one", "two", "99%", "ä"]);
        std::fs::write(&path, "new\n").unwrap();
        t.read().unwrap();
        assert_eq!(t.all(), ["new"]);
    }

    #[test]
    fn a_long_output_shows_its_end() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.output");
        let text: String = (0..60_000).map(|n| format!("line {n}\n")).collect();
        std::fs::write(&path, text).unwrap();
        let mut t = tail(&path);
        t.read().unwrap();
        assert_eq!(t.all().len(), KEEP_LINES);
        assert_eq!(t.all().last().unwrap(), "line 59999");
        assert!(t.all()[0].starts_with("line "));
    }

    #[test]
    fn only_plain_files_are_outputs() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a");
        std::fs::write(&file, "x").unwrap();
        let link = dir.path().join("b");
        std::os::unix::fs::symlink(&file, &link).unwrap();
        assert!(open_output(&file).is_ok());
        assert!(open_output(&link).is_err());
        assert!(open_output(dir.path()).is_err());
        assert!(open_output(&dir.path().join("none")).is_err());
    }

    fn session(agent: AgentKind, path: &Path, tasks: Vec<Task>) -> SessionInfo {
        let mut s = crate::server::activity_tests::session(agent, "%80", &path.to_string_lossy());
        s.tasks = tasks;
        s
    }

    #[test]
    fn a_running_subagent_is_found_by_its_call() {
        let dir = tempfile::tempdir().unwrap();
        let sub = dir.path().join("sess/subagents");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::write(sub.join("agent-a1.jsonl"), "").unwrap();
        std::fs::write(sub.join("agent-a1.meta.json"), r#"{"toolUseId":"tu_1"}"#).unwrap();
        let task = Task::running("tu_1", TaskKind::Agent, "Look".into(), 1);
        let s = session(
            AgentKind::Claude,
            &dir.path().join("sess.jsonl"),
            vec![task],
        );
        let found = Some(Source::Items(Transcript {
            agent: AgentKind::Claude,
            path: sub.join("agent-a1.jsonl"),
            session: String::new(),
        }));
        assert_eq!(source(&s, "tu_1"), found);
        // Also when the list has forgotten it
        let old = session(AgentKind::Claude, &dir.path().join("sess.jsonl"), vec![]);
        assert_eq!(source(&old, "tu_1"), found);
        assert_eq!(source(&old, "tu_2"), None);
        assert_eq!(transcript(&s, "../subagents/agent-a1"), None);
    }

    #[test]
    fn sources_of_the_other_agents() {
        let dir = tempfile::tempdir().unwrap();
        let rollout = dir.path().join("rollout.jsonl");
        std::fs::write(&rollout, "").unwrap();
        let child = |file: Option<PathBuf>| Task {
            transcript: Some("c1".into()),
            ..Task::running("c1", TaskKind::Agent, "Look".into(), 1).with_file(file)
        };
        let codex = session(
            AgentKind::Codex,
            &dir.path().join("main.jsonl"),
            vec![child(Some(rollout.clone()))],
        );
        assert!(matches!(source(&codex, "c1"), Some(Source::Items(t)) if t.path == rollout));
        let db = dir.path().join("opencode.db");
        let shell = Task::running("sh_1", TaskKind::Shell, "make".into(), 1)
            .with_file(Some(dir.path().join("sh_1.out")));
        let bare = Task::running("sh_2", TaskKind::Shell, "make".into(), 1);
        let open = session(AgentKind::Opencode, &db, vec![child(None), shell, bare]);
        assert!(
            matches!(source(&open, "c1"), Some(Source::Items(t)) if t.path == db && t.session == "opencode:c1")
        );
        assert_eq!(
            source(&open, "sh_1"),
            Some(Source::Output(dir.path().join("sh_1.out")))
        );
        assert_eq!(source(&open, "sh_2"), None);
        assert_eq!(source(&open, "nope"), None);
    }

    #[test]
    fn agy_is_read_only_from_its_own_folder() {
        let dir = tempfile::tempdir().unwrap();
        let brain = dir.path().join("brain");
        let generated = |id: &str, sub: &str| brain.join(id).join(".system_generated").join(sub);
        std::fs::create_dir_all(generated("main", "logs")).unwrap();
        std::fs::create_dir_all(generated("main", "tasks")).unwrap();
        std::fs::create_dir_all(generated("child", "logs")).unwrap();
        let child = generated("child", "logs").join("transcript.jsonl");
        let log = generated("main", "tasks").join("task-1.log");
        std::fs::write(&child, "").unwrap();
        std::fs::write(&log, "").unwrap();
        let outside = dir.path().join("secret");
        std::fs::write(&outside, "").unwrap();
        let link = generated("main", "tasks").join("task-2.log");
        std::os::unix::fs::symlink(&outside, &link).unwrap();

        let agent = Task {
            transcript: Some("child".into()),
            ..Task::running("child", TaskKind::Agent, "Look".into(), 1)
                .with_file(Some(child.clone()))
        };
        let shell = |id: &str, file: &Path| {
            Task::running(id, TaskKind::Shell, "make".into(), 1).with_file(Some(file.into()))
        };
        let s = session(
            AgentKind::Agy,
            &generated("main", "logs").join("transcript.jsonl"),
            vec![
                agent,
                shell("main/task-1", &log),
                shell("main/task-2", &link),
                shell("main/task-3", &outside),
            ],
        );
        let child = child.canonicalize().unwrap();
        assert!(matches!(source(&s, "child"), Some(Source::Items(t)) if t.path == child));
        let log = log.canonicalize().unwrap();
        assert_eq!(source(&s, "main/task-1"), Some(Source::Output(log)));
        assert_eq!(source(&s, "main/task-2"), None);
        assert_eq!(source(&s, "main/task-3"), None);
    }

    use futures_util::StreamExt;
    use tokio_tungstenite::tungstenite::Message;

    #[tokio::test]
    async fn streams_follow_a_subagent_and_an_output() {
        let dir = tempfile::tempdir().unwrap();
        let sub = dir.path().join("sess/subagents");
        std::fs::create_dir_all(&sub).unwrap();
        let line = |text: &str| {
            format!(
                "{}\n",
                json!({"type": "assistant", "isSidechain": true, "uuid": text,
                    "message": {"role": "assistant", "content": [{"type": "text", "text": text}]}})
            )
        };
        let transcript = sub.join("agent-a1.jsonl");
        std::fs::write(&transcript, line("First.") + &line("Second.")).unwrap();
        let out = dir.path().join("b1.output");
        std::fs::write(&out, "compiling\n").unwrap();
        let agent = Task {
            transcript: Some("a1".into()),
            ..Task::running("tu_1", TaskKind::Agent, "Look".into(), 1)
        };
        let shell =
            Task::running("tu_2", TaskKind::Shell, "make".into(), 1).with_file(Some(out.clone()));
        let state = crate::server::activity_tests::state(dir.path());
        let s = session(
            AgentKind::Claude,
            &dir.path().join("sess.jsonl"),
            vec![agent, shell],
        );
        let id = s.id.replace('%', "%25");
        // The hub takes the tasks from the transcript's summary
        let mut summary = crate::transcript::TranscriptSummary::default();
        summary.activity.tasks = s.tasks.clone();
        let pane = s.pane_id.clone();
        state.hub.upsert_session(s);
        assert!(state.hub.set_pane_summary(&pane, Some(summary)));

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = routes().with_state(state);
        tokio::spawn(async move { axum::serve(listener, app).await });
        let open = async |task: &str| {
            let url = format!("ws://{addr}/v1/sessions/{id}/tasks/{task}/stream?last=1");
            tokio_tungstenite::connect_async(url).await.unwrap().0
        };
        async fn next(
            c: &mut (
                     impl StreamExt<Item = Result<Message, tokio_tungstenite::tungstenite::Error>>
                     + Unpin
                 ),
        ) -> Value {
            let read = async {
                loop {
                    if let Message::Text(t) = c.next().await.unwrap().unwrap() {
                        return serde_json::from_str(&t).unwrap();
                    }
                }
            };
            tokio::time::timeout(Duration::from_secs(5), read)
                .await
                .expect("a frame within 5 s")
        }
        let append = |path: &Path, text: &str| {
            let mut f = std::fs::OpenOptions::new().append(true).open(path).unwrap();
            f.write_all(text.as_bytes()).unwrap();
        };

        let mut c = open("tu_1").await;
        let first = next(&mut c).await;
        assert_eq!(
            (&first["reset"], &first["earlier"]),
            (&json!(true), &json!(1)),
            "{first}"
        );
        assert_eq!(first["items"].as_array().unwrap().len(), 1);
        assert_eq!(first["items"][0]["markdown"], "Second.");
        append(&transcript, &line("Third."));
        assert_eq!(next(&mut c).await["items"][0]["markdown"], "Third.");

        let mut c = open("tu_2").await;
        let first = next(&mut c).await;
        assert_eq!(first["type"], "snapshot");
        assert_eq!(first["lines"], json!(["compiling"]));
        assert_eq!(first["running"], true);
        append(&out, "done\n");
        assert_eq!(
            next(&mut c).await,
            json!({"type": "update", "count": 2, "changes": [[1, "done"]]})
        );

        assert_eq!(next(&mut open("nope").await).await, json!({"type": "gone"}));
    }
}
