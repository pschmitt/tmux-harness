//! OpenCode's server API, without any I/O: parsing of the background
//! service's descriptor and of the server-sent event stream, the per-session
//! tracker that turns those events into the agent's state, and the mapping of
//! permission requests to the harness's [`Dialog`].
//!
//! Verified with OpenCode 2.5.1 (see `docs/design.md`, "Structured
//! backends"). The API is experimental: everything here tolerates unknown
//! events and fields.

use std::collections::HashMap;
use std::path::PathBuf;

use base64::Engine;
use serde::Deserialize;
use serde_json::Value;

use crate::model::{Dialog, DialogOption, DialogQuestion, QuestionAnswer, QuestionOption};
use crate::permission::split_recommended;
use crate::questions::{Picked, Rules, pick_all};

// ---------------------------------------------------------------------------
// The background service

/// `service.json`, the descriptor of the per-user background server that
/// every TUI (but not a `--standalone` one) talks to.
#[derive(Clone, PartialEq, Eq, Deserialize)]
pub struct Service {
    pub url: String,
    #[serde(default)]
    pub password: Option<String>,
    #[serde(default)]
    pub pid: Option<u32>,
}

// The password never shows up in logs.
impl std::fmt::Debug for Service {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Service")
            .field("url", &self.url)
            .field("pid", &self.pid)
            .finish_non_exhaustive()
    }
}

/// Where OpenCode keeps `service.json`: `$XDG_STATE_HOME/opencode/` or
/// `~/.local/state/opencode/`.
pub fn service_file() -> Option<PathBuf> {
    let state = match std::env::var_os("XDG_STATE_HOME").filter(|v| !v.is_empty()) {
        Some(dir) => PathBuf::from(dir),
        None => PathBuf::from(std::env::var_os("HOME")?).join(".local/state"),
    };
    Some(state.join("opencode/service.json"))
}

impl Service {
    pub fn parse(text: &str) -> Option<Self> {
        let service: Self = serde_json::from_str(text).ok()?;
        service.url.starts_with("http://").then_some(service)
    }

    /// The running service, if its descriptor exists and its process is alive.
    pub fn discover() -> Option<Self> {
        let service = Self::parse(&std::fs::read_to_string(service_file()?).ok()?)?;
        let alive = service
            .pid
            .is_none_or(|pid| std::path::Path::new(&format!("/proc/{pid}")).exists());
        alive.then_some(service)
    }

    /// `host:port` of the server, as `TcpStream::connect` takes it.
    pub fn address(&self) -> Option<String> {
        let rest = self.url.strip_prefix("http://")?;
        let host = rest.split('/').next()?;
        (!host.is_empty()).then(|| {
            if host.contains(':') {
                host.to_string()
            } else {
                format!("{host}:80")
            }
        })
    }

    /// The `Authorization` header value: Basic auth, user `opencode`.
    pub fn authorization(&self) -> Option<String> {
        let password = self.password.as_deref().filter(|p| !p.is_empty())?;
        let token =
            base64::engine::general_purpose::STANDARD.encode(format!("opencode:{password}"));
        Some(format!("Basic {token}"))
    }
}

// ---------------------------------------------------------------------------
// HTTP framing and server-sent events

/// The status and headers of an HTTP/1.1 response and where its body starts,
/// once `buf` holds the whole head. Header names are lowercased.
pub fn parse_response_head(buf: &[u8]) -> Option<(u16, HashMap<String, String>, usize)> {
    let end = buf.windows(4).position(|w| w == b"\r\n\r\n")?;
    let head = std::str::from_utf8(&buf[..end]).ok()?;
    let mut lines = head.split("\r\n");
    let status = lines.next()?.split(' ').nth(1)?.parse().ok()?;
    let headers = lines
        .filter_map(|l| l.split_once(':'))
        .map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_string()))
        .collect();
    Some((status, headers, end + 4))
}

/// Decodes a `Transfer-Encoding: chunked` body as it arrives.
#[derive(Default)]
pub struct ChunkDecoder {
    buf: Vec<u8>,
    state: ChunkState,
}

#[derive(Default, Clone, Copy)]
enum ChunkState {
    #[default]
    Size,
    Data(usize),
    DataEnd,
    Done,
}

impl ChunkDecoder {
    /// Feeds bytes from the wire and appends the decoded body to `out`.
    pub fn feed(&mut self, bytes: &[u8], out: &mut Vec<u8>) -> Result<(), String> {
        self.buf.extend_from_slice(bytes);
        loop {
            match self.state {
                ChunkState::Done => {
                    self.buf.clear();
                    return Ok(());
                }
                ChunkState::Size => {
                    let Some(end) = self.buf.windows(2).position(|w| w == b"\r\n") else {
                        return Ok(());
                    };
                    let line = std::str::from_utf8(&self.buf[..end])
                        .map_err(|_| "chunk size is not text".to_string())?;
                    let size = line.split(';').next().unwrap_or("").trim();
                    let size = usize::from_str_radix(size, 16)
                        .map_err(|_| format!("bad chunk size {size:?}"))?;
                    self.buf.drain(..end + 2);
                    self.state = if size == 0 {
                        ChunkState::Done
                    } else {
                        ChunkState::Data(size)
                    };
                }
                ChunkState::Data(left) => {
                    let take = left.min(self.buf.len());
                    out.extend(self.buf.drain(..take));
                    if take < left {
                        self.state = ChunkState::Data(left - take);
                        return Ok(());
                    }
                    self.state = ChunkState::DataEnd;
                }
                ChunkState::DataEnd => {
                    if self.buf.len() < 2 {
                        return Ok(());
                    }
                    self.buf.drain(..2);
                    self.state = ChunkState::Size;
                }
            }
        }
    }

    pub fn finished(&self) -> bool {
        matches!(self.state, ChunkState::Done)
    }
}

/// Splits a server-sent event stream into the `data` of its events.
#[derive(Default)]
pub struct SseParser {
    buf: Vec<u8>,
    data: Vec<String>,
}

impl SseParser {
    /// Feeds bytes and returns the data of every event completed by them.
    /// Comments (`: heartbeat`) and other fields are dropped.
    pub fn feed(&mut self, bytes: &[u8]) -> Vec<String> {
        self.buf.extend_from_slice(bytes);
        let mut events = Vec::new();
        while let Some(end) = self.buf.iter().position(|&b| b == b'\n') {
            let raw: Vec<u8> = self.buf.drain(..=end).collect();
            let line = String::from_utf8_lossy(&raw);
            let line = line.trim_end_matches(['\n', '\r']);
            if line.is_empty() {
                if !self.data.is_empty() {
                    events.push(self.data.join("\n"));
                    self.data.clear();
                }
            } else if let Some(rest) = line.strip_prefix("data:") {
                self.data
                    .push(rest.strip_prefix(' ').unwrap_or(rest).to_string());
            }
        }
        events
    }
}

// ---------------------------------------------------------------------------
// Events

/// A permission request of the agent: it wants to run a tool.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PermissionRequest {
    pub id: String,
    pub session: String,
    /// What it wants: `shell`, `edit`, ...
    pub action: String,
    /// What it acts on: the command, the file paths.
    pub resources: Vec<String>,
    /// The patterns "always" would allow from now on.
    pub save: Vec<String>,
    pub message: Option<String>,
    /// The project directory of the session, when the event said.
    pub directory: Option<String>,
}

impl PermissionRequest {
    /// Reads a `Permission.Request` as `permission.asked` carries it and
    /// `GET /api/permission/request` lists it.
    pub fn from_value(v: &Value, directory: Option<&str>) -> Option<Self> {
        let strings = |key: &str| -> Vec<String> {
            v.get(key)
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default()
        };
        Some(Self {
            id: v.get("id")?.as_str()?.to_string(),
            session: v.get("sessionID")?.as_str()?.to_string(),
            action: v.get("action")?.as_str()?.to_string(),
            resources: strings("resources"),
            save: strings("save"),
            message: v.get("message").and_then(Value::as_str).map(str::to_string),
            directory: directory.map(str::to_string),
        })
    }
}

/// A form the agent asks the user to fill in (OpenCode 2.6: the `question`
/// tool, and any other form a tool or plugin raises). `form.created` carries
/// it, `GET /api/session/{id}/form` lists the open ones, and
/// `POST /api/session/{id}/form/{form}/reply` answers it with
/// `{"answer": {key: value}}`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FormRequest {
    pub id: String,
    pub session: String,
    pub title: String,
    /// The project directory of the session, when the event said.
    pub directory: Option<String>,
    fields: Vec<FormField>,
    /// One per field, in the order of the fields.
    pub questions: Vec<DialogQuestion>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct FormField {
    key: String,
    kind: FieldKind,
    required: bool,
    /// Free text is accepted besides the options (`custom`).
    custom: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum FieldKind {
    Text,
    Number {
        integer: bool,
    },
    /// Options `1` true and `2` false.
    Bool,
    /// The option values, in the order of the options.
    Select(Vec<String>),
    Multi(Vec<String>),
}

impl FormRequest {
    /// Reads a `Form.Info`; `None` when it has a field that cannot be shown as
    /// a question (an `external` one, an unknown type): the TUI keeps it.
    pub fn from_value(v: &Value, directory: Option<&str>) -> Option<Self> {
        let text = |o: &Value, k: &str| {
            o.get(k)
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        };
        let mut fields = Vec::new();
        let mut questions = Vec::new();
        for f in v.get("fields")?.as_array()? {
            if f.get("hidden").and_then(Value::as_bool) == Some(true) {
                continue;
            }
            let key = text(f, "key")?;
            let options = f.get("options").and_then(Value::as_array);
            let option_list = |o: &[Value]| -> Option<Vec<(String, String, String)>> {
                o.iter()
                    .map(|o| {
                        let value = text(o, "value")?;
                        let label = text(o, "label").unwrap_or_else(|| value.clone());
                        Some((value, label, text(o, "description").unwrap_or_default()))
                    })
                    .collect()
            };
            let (kind, options) = match f.get("type")?.as_str()? {
                "string" => match options.filter(|o| !o.is_empty()) {
                    Some(o) => {
                        let list = option_list(o)?;
                        (
                            FieldKind::Select(list.iter().map(|o| o.0.clone()).collect()),
                            list,
                        )
                    }
                    None => (FieldKind::Text, Vec::new()),
                },
                "multiselect" => {
                    let list = option_list(options?)?;
                    (
                        FieldKind::Multi(list.iter().map(|o| o.0.clone()).collect()),
                        list,
                    )
                }
                "boolean" => (
                    FieldKind::Bool,
                    vec![
                        ("true".into(), "Yes".into(), String::new()),
                        ("false".into(), "No".into(), String::new()),
                    ],
                ),
                "number" => (FieldKind::Number { integer: false }, Vec::new()),
                "integer" => (FieldKind::Number { integer: true }, Vec::new()),
                _ => return None,
            };
            let title = text(f, "title");
            let question = text(f, "description")
                .or_else(|| title.clone())
                .unwrap_or_else(|| key.clone());
            let options = options
                .iter()
                .enumerate()
                .map(|(i, (_, label, description))| {
                    let (label, recommended) = split_recommended(label);
                    QuestionOption {
                        key: (i + 1).to_string(),
                        label,
                        description: description.clone(),
                        recommended,
                    }
                })
                .collect();
            questions.push(DialogQuestion {
                header: title,
                question,
                multi_select: matches!(kind, FieldKind::Multi(_)),
                options,
            });
            fields.push(FormField {
                key,
                kind,
                required: f.get("required").and_then(Value::as_bool) == Some(true),
                custom: f.get("custom").and_then(Value::as_bool) == Some(true),
            });
        }
        if fields.is_empty() {
            return None;
        }
        Some(Self {
            id: text(v, "id")?,
            session: text(v, "sessionID")?,
            title: text(v, "title").unwrap_or_else(|| "Questions".into()),
            directory: directory.map(str::to_string),
            fields,
            questions,
        })
    }

    /// The dialog of the form: its questions; the flat fields describe the
    /// first one.
    pub fn dialog(&self) -> Dialog {
        let first = &self.questions[0];
        Dialog {
            title: Some(self.title.clone()),
            question: first.question.clone(),
            options: first
                .options
                .iter()
                .enumerate()
                .map(|(i, o)| DialogOption {
                    key: o.key.clone(),
                    label: o.label.clone(),
                    selected: i == 0,
                })
                .collect(),
            questions: self.questions.clone(),
            ..Default::default()
        }
    }

    /// The body of the reply for the answers to all questions.
    pub fn reply(&self, given: &[QuestionAnswer]) -> Result<Value, String> {
        let rules: Vec<Rules> = self
            .fields
            .iter()
            .map(|f| Rules {
                other: f.custom || matches!(f.kind, FieldKind::Text | FieldKind::Number { .. }),
                optional: !f.required,
            })
            .collect();
        let picked = pick_all(&self.questions, given, &rules)?;
        let mut answer = serde_json::Map::new();
        for (f, p) in self.fields.iter().zip(picked) {
            let Some(p) = p else { continue };
            let value = match (&f.kind, p) {
                (FieldKind::Bool, Picked::Options(i)) => Value::Bool(i == [0]),
                (FieldKind::Select(values), Picked::Options(i)) => {
                    Value::from(values[i[0]].clone())
                }
                (FieldKind::Multi(values), Picked::Options(i)) => {
                    Value::from(i.iter().map(|&i| values[i].clone()).collect::<Vec<_>>())
                }
                (FieldKind::Multi(_), Picked::Text(t)) => Value::from(vec![t]),
                (FieldKind::Number { integer }, Picked::Text(t)) => {
                    match (integer, t.parse::<i64>(), t.parse::<f64>()) {
                        (_, Ok(n), _) => Value::from(n),
                        (false, _, Ok(n)) if n.is_finite() => Value::from(n),
                        _ => return Err(format!("{}: not a number: {t}", f.key)),
                    }
                }
                (_, Picked::Text(t)) => Value::from(t),
                _ => return Err(format!("{}: answer does not fit", f.key)),
            };
            answer.insert(f.key.clone(), value);
        }
        Ok(serde_json::json!({ "answer": answer }))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Succeeded,
    Failed,
    Interrupted,
}

/// The server events that matter for the state of a session.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    SessionCreated {
        session: String,
        directory: Option<String>,
    },
    SessionDeleted {
        session: String,
    },
    /// A user message arrived (typed in the TUI or sent through the API).
    PromptQueued {
        session: String,
        text: String,
    },
    ExecutionStarted {
        session: String,
    },
    ExecutionEnded {
        session: String,
        outcome: Outcome,
    },
    PermissionAsked(PermissionRequest),
    PermissionReplied {
        session: String,
        request: String,
    },
    FormAsked(FormRequest),
    /// A form was answered (`form.replied`) or cancelled (`form.cancelled`).
    FormSettled {
        session: String,
        form: String,
    },
}

/// Parses the JSON of one server-sent event; `None` for events that do not
/// matter (most of them) and for anything malformed.
pub fn parse_event(data: &str) -> Option<Event> {
    let v: Value = serde_json::from_str(data).ok()?;
    let kind = v.get("type")?.as_str()?;
    let body = v.get("data")?;
    let directory = v
        .pointer("/location/directory")
        .and_then(Value::as_str)
        .map(str::to_string);
    let session = || Some(body.get("sessionID")?.as_str()?.to_string());
    Some(match kind {
        "session.created" => Event::SessionCreated {
            session: session()?,
            directory,
        },
        "session.deleted" => Event::SessionDeleted {
            session: session()?,
        },
        "session.inbox.enqueued" => {
            let item = body.get("item")?;
            if item.get("type")?.as_str()? != "user" {
                return None;
            }
            Event::PromptQueued {
                session: session()?,
                text: item.pointer("/payload/text")?.as_str()?.to_string(),
            }
        }
        "session.execution.started" => Event::ExecutionStarted {
            session: session()?,
        },
        "session.execution.succeeded" => Event::ExecutionEnded {
            session: session()?,
            outcome: Outcome::Succeeded,
        },
        "session.execution.failed" => Event::ExecutionEnded {
            session: session()?,
            outcome: Outcome::Failed,
        },
        "session.execution.interrupted" => Event::ExecutionEnded {
            session: session()?,
            outcome: Outcome::Interrupted,
        },
        "permission.asked" => {
            Event::PermissionAsked(PermissionRequest::from_value(body, directory.as_deref())?)
        }
        "permission.replied" => Event::PermissionReplied {
            session: session()?,
            request: body.get("requestID")?.as_str()?.to_string(),
        },
        "form.created" => Event::FormAsked(FormRequest::from_value(
            body.get("form")?,
            directory.as_deref(),
        )?),
        "form.replied" | "form.cancelled" => Event::FormSettled {
            session: session()?,
            form: body.get("id")?.as_str()?.to_string(),
        },
        _ => return None,
    })
}

// ---------------------------------------------------------------------------
// Tracking

/// What the tracker knows about one session.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SessionTrack {
    pub directory: Option<String>,
    /// The agent is running a turn.
    pub running: bool,
    /// The last turn failed.
    pub failed: bool,
    /// The last user message.
    pub prompt: Option<String>,
    /// Open permission requests, oldest first; the first one is shown.
    pub pending: Vec<PermissionRequest>,
    /// Open forms (questions), oldest first; shown when no permission
    /// request is open.
    pub forms: Vec<FormRequest>,
}

impl SessionTrack {
    /// The dialog of the oldest open permission request, else of the oldest
    /// open form.
    pub fn dialog(&self) -> Option<Dialog> {
        self.pending
            .first()
            .map(permission_dialog)
            .or_else(|| self.forms.first().map(FormRequest::dialog))
    }
}

/// Folds the server's events into one [`SessionTrack`] per session.
#[derive(Default)]
pub struct Tracker {
    sessions: HashMap<String, SessionTrack>,
}

impl Tracker {
    pub fn get(&self, session: &str) -> Option<&SessionTrack> {
        self.sessions.get(session)
    }

    pub fn sessions(&self) -> impl Iterator<Item = (&String, &SessionTrack)> {
        self.sessions.iter()
    }

    fn entry(&mut self, session: &str) -> &mut SessionTrack {
        self.sessions.entry(session.to_string()).or_default()
    }

    /// Applies an event; returns the session it changed, if any.
    pub fn apply(&mut self, event: &Event) -> Option<String> {
        match event {
            Event::SessionCreated { session, directory } => {
                let track = self.entry(session);
                track.directory = directory.clone().or(track.directory.take());
                Some(session.clone())
            }
            Event::SessionDeleted { session } => {
                self.sessions.remove(session).map(|_| session.clone())
            }
            Event::PromptQueued { session, text } => {
                self.entry(session).prompt = Some(text.clone());
                Some(session.clone())
            }
            Event::ExecutionStarted { session } => {
                let track = self.entry(session);
                track.running = true;
                track.failed = false;
                Some(session.clone())
            }
            Event::ExecutionEnded { session, outcome } => {
                let track = self.entry(session);
                track.running = false;
                track.failed = *outcome == Outcome::Failed;
                // Nothing can be answered once the turn is over.
                track.pending.clear();
                track.forms.clear();
                Some(session.clone())
            }
            Event::PermissionAsked(request) => {
                let track = self.entry(&request.session);
                if request.directory.is_some() {
                    track.directory = request.directory.clone();
                }
                if !track.pending.iter().any(|p| p.id == request.id) {
                    track.pending.push(request.clone());
                }
                // A request implies a running turn, also when the start was
                // missed (the stream is lossy).
                track.running = true;
                Some(request.session.clone())
            }
            Event::FormAsked(form) => {
                let track = self.entry(&form.session);
                if form.directory.is_some() {
                    track.directory = form.directory.clone();
                }
                if !track.forms.iter().any(|f| f.id == form.id) {
                    track.forms.push(form.clone());
                }
                track.running = true;
                Some(form.session.clone())
            }
            Event::FormSettled { session, form } => {
                let track = self.sessions.get_mut(session)?;
                let before = track.forms.len();
                track.forms.retain(|f| f.id != *form);
                (track.forms.len() != before).then(|| session.clone())
            }
            Event::PermissionReplied { session, request } => {
                let track = self.sessions.get_mut(session)?;
                let before = track.pending.len();
                track.pending.retain(|p| p.id != *request);
                (track.pending.len() != before).then(|| session.clone())
            }
        }
    }

    /// Sets which sessions run a turn right now (`GET /api/session/active`)
    /// and returns the sessions this changed.
    pub fn sync_active(&mut self, active: &[String]) -> Vec<String> {
        let mut changed = Vec::new();
        for (id, track) in &mut self.sessions {
            let now = active.contains(id);
            if track.running != now {
                track.running = now;
                if !now {
                    track.pending.clear();
                    track.forms.clear();
                }
                changed.push(id.clone());
            }
        }
        for id in active {
            if !self.sessions.contains_key(id) {
                self.entry(id).running = true;
                changed.push(id.clone());
            }
        }
        changed
    }

    /// Replaces the open forms of `session` with `open`
    /// (`GET /api/session/{id}/form`); `true` when that changed something.
    pub fn sync_forms(&mut self, session: &str, open: &[FormRequest]) -> bool {
        let Some(track) = self.sessions.get_mut(session) else {
            return false;
        };
        let before = track.forms.clone();
        track.forms.retain(|f| open.iter().any(|o| o.id == f.id));
        let directory = track.directory.clone();
        for form in open {
            if !track.forms.iter().any(|f| f.id == form.id) {
                let mut form = form.clone();
                form.directory = form.directory.or(directory.clone());
                track.forms.push(form);
            }
        }
        track.forms != before
    }

    /// Replaces the open requests of the sessions in `directory` with `open`
    /// (`GET /api/permission/request`) and returns the sessions this changed.
    pub fn sync_permissions(&mut self, directory: &str, open: &[PermissionRequest]) -> Vec<String> {
        let mut changed = Vec::new();
        for (id, track) in &mut self.sessions {
            if track.directory.as_deref() != Some(directory) {
                continue;
            }
            let before = track.pending.len();
            track.pending.retain(|p| open.iter().any(|o| o.id == p.id));
            if track.pending.len() != before {
                changed.push(id.clone());
            }
        }
        for request in open {
            let mut request = request.clone();
            request
                .directory
                .get_or_insert_with(|| directory.to_string());
            let known = self
                .sessions
                .get(&request.session)
                .is_some_and(|t| t.pending.iter().any(|p| p.id == request.id));
            if !known && let Some(session) = self.apply(&Event::PermissionAsked(request)) {
                changed.push(session);
            }
        }
        changed.sort();
        changed.dedup();
        changed
    }
}

// ---------------------------------------------------------------------------
// Dialogs

/// The decisions a permission request takes, in the order of the dialog's
/// options (`option:1`, `option:2`, `option:3`).
pub const DECISIONS: [&str; 3] = ["once", "always", "reject"];

/// The decision of the dialog option with this key.
pub fn decision_for_key(key: &str) -> Option<&'static str> {
    let index: usize = key.parse().ok()?;
    DECISIONS.get(index.checked_sub(1)?).copied()
}

fn clip(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        text.to_string()
    } else {
        let cut: String = text.chars().take(max).collect();
        format!("{cut}…")
    }
}

/// The dialog a permission request shows: what it wants, on what, and the
/// three answers the API takes.
pub fn permission_dialog(request: &PermissionRequest) -> Dialog {
    let title = match request.action.as_str() {
        "shell" => "Shell command".to_string(),
        "edit" => "Edit file".to_string(),
        other => {
            let mut chars = other.chars();
            chars
                .next()
                .map(|c| c.to_uppercase().chain(chars).collect())
                .unwrap_or_default()
        }
    };
    let always = if request.save.is_empty() {
        "Yes, and don't ask again".to_string()
    } else {
        format!("Yes, and don't ask again for {}", request.save.join(", "))
    };
    let labels = ["Yes", always.as_str(), "No"];
    Dialog {
        title: Some(title),
        question: request
            .message
            .clone()
            .unwrap_or_else(|| "Do you want to proceed?".to_string()),
        detail: request
            .resources
            .iter()
            .flat_map(|r| r.lines())
            .take(20)
            .map(|l| clip(l, 300))
            .collect(),
        options: labels
            .iter()
            .enumerate()
            .map(|(i, label)| DialogOption {
                key: (i + 1).to_string(),
                label: (*label).to_string(),
                selected: i == 0,
            })
            .collect(),
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn chunked_bodies_decode_across_arbitrary_splits() {
        let wire = b"5\r\nhello\r\n6;ext=1\r\n world\r\n0\r\n\r\n";
        for step in 1..wire.len() {
            let (mut dec, mut out) = (ChunkDecoder::default(), Vec::new());
            for piece in wire.chunks(step) {
                dec.feed(piece, &mut out).unwrap();
            }
            assert_eq!(out, b"hello world", "step {step}");
            assert!(dec.finished());
        }
        assert!(
            ChunkDecoder::default()
                .feed(b"zz\r\n", &mut Vec::new())
                .is_err()
        );
    }

    #[test]
    fn response_head_and_sse_framing() {
        let head = b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\n\r\nbody";
        let (status, headers, start) = parse_response_head(head).unwrap();
        assert_eq!(status, 200);
        assert_eq!(headers["transfer-encoding"], "chunked");
        assert_eq!(&head[start..], b"body");
        assert!(parse_response_head(b"HTTP/1.1 200 OK\r\nA: b").is_none());

        let mut sse = SseParser::default();
        let mut got = sse.feed(b": heartbeat\n\ndata: {\"a\":1}\n");
        assert!(got.is_empty());
        got.extend(sse.feed(b"\ndata: x\r\ndata: y\r\n\r\n"));
        assert_eq!(got, ["{\"a\":1}", "x\ny"]);
    }

    #[test]
    fn service_descriptor() {
        let service =
            Service::parse(r#"{"url":"http://127.0.0.1:4096","pid":12,"password":"pw","x":1}"#)
                .unwrap();
        assert_eq!(service.address().as_deref(), Some("127.0.0.1:4096"));
        assert_eq!(
            service.authorization().as_deref(),
            Some("Basic b3BlbmNvZGU6cHc=")
        );
        assert!(!format!("{service:?}").contains("pw"));
        assert!(Service::parse(r#"{"url":"https://example.org"}"#).is_none());
        assert!(Service::parse("nonsense").is_none());
    }

    #[test]
    fn permission_requests_become_dialogs() {
        let request = PermissionRequest {
            id: "per_1".into(),
            session: "ses_1".into(),
            action: "shell".into(),
            resources: vec!["echo hi > out.txt".into()],
            save: vec!["echo *".into()],
            message: None,
            directory: None,
        };
        let dialog = permission_dialog(&request);
        assert_eq!(dialog.title.as_deref(), Some("Shell command"));
        assert_eq!(dialog.detail, ["echo hi > out.txt"]);
        let keys: Vec<_> = dialog.options.iter().map(|o| o.key.as_str()).collect();
        assert_eq!(keys, ["1", "2", "3"]);
        assert_eq!(
            dialog.options[1].label,
            "Yes, and don't ask again for echo *"
        );
        assert_eq!(decision_for_key("1"), Some("once"));
        assert_eq!(decision_for_key("2"), Some("always"));
        assert_eq!(decision_for_key("3"), Some("reject"));
        assert_eq!(decision_for_key("4"), None);
        assert_eq!(decision_for_key("0"), None);
    }

    #[test]
    fn tracker_follows_a_turn_with_a_permission() {
        let mut t = Tracker::default();
        let ev = |json: &str| parse_event(json).unwrap();
        t.apply(&ev(
            r#"{"type":"session.inbox.enqueued","data":{"sessionID":"s","item":{"type":"user","payload":{"text":"hi"}}}}"#,
        ));
        t.apply(&ev(
            r#"{"type":"session.execution.started","data":{"sessionID":"s"}}"#,
        ));
        assert!(t.get("s").unwrap().running);
        t.apply(&ev(
            r#"{"type":"permission.asked","location":{"directory":"/w"},"data":{"id":"p","sessionID":"s","action":"edit","resources":["a"]}}"#,
        ));
        let track = t.get("s").unwrap();
        assert_eq!(track.prompt.as_deref(), Some("hi"));
        assert_eq!(track.directory.as_deref(), Some("/w"));
        assert!(track.dialog().is_some());
        // The same request again changes nothing.
        t.apply(&ev(
            r#"{"type":"permission.asked","data":{"id":"p","sessionID":"s","action":"edit","resources":["a"]}}"#,
        ));
        assert_eq!(t.get("s").unwrap().pending.len(), 1);
        t.apply(&ev(
            r#"{"type":"permission.replied","data":{"sessionID":"s","requestID":"p","reply":"once"}}"#,
        ));
        assert!(t.get("s").unwrap().pending.is_empty());
        assert!(t.get("s").unwrap().running);
        t.apply(&ev(
            r#"{"type":"session.execution.failed","data":{"sessionID":"s"}}"#,
        ));
        let track = t.get("s").unwrap();
        assert!(!track.running && track.failed);
    }

    #[test]
    fn reconciling_with_the_server() {
        let mut t = Tracker::default();
        let request = |id: &str| PermissionRequest {
            id: id.into(),
            session: "s".into(),
            action: "shell".into(),
            resources: vec![],
            save: vec![],
            message: None,
            directory: None,
        };
        assert_eq!(t.sync_active(&["s".into()]), ["s"]);
        assert!(t.sync_active(&["s".into()]).is_empty());
        assert_eq!(t.sync_permissions("/w", &[request("p")]), ["s"]);
        assert_eq!(t.get("s").unwrap().pending.len(), 1);
        assert!(t.sync_permissions("/w", &[request("p")]).is_empty());
        assert_eq!(t.sync_permissions("/w", &[]), ["s"]);
        assert!(t.get("s").unwrap().pending.is_empty());
        assert_eq!(t.sync_active(&[]), ["s"]);
        assert!(!t.get("s").unwrap().running);
    }

    /// What the `question` tool of OpenCode 2.6 raises: a field per question
    /// (`q0`, ...), `custom` for the free-text answer.
    const QUESTION_FORM: &str = r#"{"type":"form.created","location":{"directory":"/w"},"data":{"form":{
        "id":"frm_1","sessionID":"s","title":"Questions","metadata":{"kind":"question","tool":{"messageID":"m","id":"c"}},
        "fields":[
          {"key":"q0","title":"Color","description":"Which color?","type":"string","custom":true,
           "options":[{"value":"Red (Recommended)","label":"Red (Recommended)","description":"warm"},{"value":"Blue","label":"Blue","description":"cold"}]},
          {"key":"q1","title":"Hosts","description":"Which hosts?","type":"multiselect","custom":true,
           "options":[{"value":"a","label":"a","description":""},{"value":"b","label":"b","description":""},{"value":"c","label":"c","description":""}]}]}}}"#;

    fn form() -> FormRequest {
        match parse_event(QUESTION_FORM) {
            Some(Event::FormAsked(f)) => f,
            other => panic!("{other:?}"),
        }
    }

    fn pick(question: usize, keys: &[&str], text: Option<&str>) -> QuestionAnswer {
        QuestionAnswer {
            question,
            options: keys.iter().map(|k| k.to_string()).collect(),
            text: text.map(str::to_string),
        }
    }

    #[test]
    fn a_question_form_becomes_a_structured_dialog() {
        let f = form();
        assert_eq!(f.directory.as_deref(), Some("/w"));
        let d = f.dialog();
        assert_eq!(d.title.as_deref(), Some("Questions"));
        assert_eq!(d.question, "Which color?");
        assert_eq!(d.questions.len(), 2);
        assert_eq!(d.questions[0].header.as_deref(), Some("Color"));
        assert_eq!(d.questions[0].options[0].label, "Red");
        assert!(d.questions[0].options[0].recommended);
        assert_eq!(d.questions[0].options[1].description, "cold");
        assert!(d.questions[1].multi_select);
        // The flat options are the first question's
        assert_eq!(d.options.len(), 2);
    }

    #[test]
    fn form_answers_are_values_by_field_key() {
        let f = form();
        assert_eq!(
            f.reply(&[pick(0, &["1"], None), pick(1, &["3", "1"], None)])
                .unwrap(),
            // The value is the label as the model wrote it
            json!({"answer": {"q0": "Red (Recommended)", "q1": ["a", "c"]}})
        );
        assert_eq!(
            f.reply(&[pick(0, &[], Some("green")), pick(1, &[], Some("d"))])
                .unwrap(),
            json!({"answer": {"q0": "green", "q1": ["d"]}})
        );
        assert!(f.reply(&[pick(0, &["1", "2"], None)]).is_err());
        assert!(f.reply(&[pick(0, &["3"], None)]).is_err());
    }

    #[test]
    fn typed_fields_and_optional_ones() {
        let v: Value = serde_json::from_str(
            r#"{"id":"f","sessionID":"s","title":"Setup","fields":[
              {"key":"name","type":"string","title":"Name","required":true},
              {"key":"n","type":"integer","title":"Count"},
              {"key":"ok","type":"boolean","title":"Sure?"},
              {"key":"skip","type":"string","hidden":true}]}"#,
        )
        .unwrap();
        let f = FormRequest::from_value(&v, None).unwrap();
        assert_eq!(f.questions.len(), 3);
        assert_eq!(f.questions[2].options[0].label, "Yes");
        assert_eq!(
            f.reply(&[
                pick(0, &[], Some("x")),
                pick(2, &["2"], None),
                pick(1, &[], Some("4"))
            ])
            .unwrap(),
            json!({"answer": {"name": "x", "n": 4, "ok": false}})
        );
        assert_eq!(
            f.reply(&[pick(0, &[], Some("x"))]).unwrap(),
            json!({"answer": {"name": "x"}})
        );
        assert!(f.reply(&[pick(1, &[], Some("4"))]).is_err());
        assert!(
            f.reply(&[pick(0, &[], Some("x")), pick(1, &[], Some("4.5"))])
                .is_err()
        );
    }

    #[test]
    fn a_form_with_an_external_field_stays_with_the_tui() {
        let v: Value = serde_json::from_str(
            r#"{"id":"f","sessionID":"s","title":"Login","fields":[{"key":"u","type":"external","url":"https://example.com"}]}"#,
        )
        .unwrap();
        assert!(FormRequest::from_value(&v, None).is_none());
    }

    #[test]
    fn the_tracker_follows_a_form() {
        let mut t = Tracker::default();
        t.apply(
            &parse_event(r#"{"type":"session.execution.started","data":{"sessionID":"s"}}"#)
                .unwrap(),
        );
        assert_eq!(
            t.apply(&parse_event(QUESTION_FORM).unwrap()).as_deref(),
            Some("s")
        );
        // Twice is once
        t.apply(&parse_event(QUESTION_FORM).unwrap());
        let track = t.get("s").unwrap();
        assert_eq!(track.forms.len(), 1);
        assert_eq!(track.dialog().unwrap().questions.len(), 2);
        // A permission request comes first
        t.apply(
            &parse_event(
                r#"{"type":"permission.asked","data":{"id":"p","sessionID":"s","action":"edit","resources":["a"]}}"#,
            )
            .unwrap(),
        );
        assert!(t.get("s").unwrap().dialog().unwrap().questions.is_empty());
        t.apply(
            &parse_event(
                r#"{"type":"permission.replied","data":{"sessionID":"s","requestID":"p"}}"#,
            )
            .unwrap(),
        );
        assert_eq!(t.get("s").unwrap().dialog().unwrap().questions.len(), 2);
        for settled in ["form.replied", "form.cancelled"] {
            let mut t2 = Tracker::default();
            t2.apply(&parse_event(QUESTION_FORM).unwrap());
            let e = format!(
                r#"{{"type":"{settled}","data":{{"id":"frm_1","sessionID":"s","answer":{{}}}}}}"#
            );
            assert_eq!(t2.apply(&parse_event(&e).unwrap()).as_deref(), Some("s"));
            assert!(t2.get("s").unwrap().dialog().is_none());
        }
        // The list endpoint is the truth
        assert!(t.sync_forms("s", &[]));
        assert!(!t.sync_forms("s", &[]));
        assert!(t.get("s").unwrap().forms.is_empty());
        assert!(t.sync_forms("s", &[form()]));
        // A finished turn closes it
        t.apply(
            &parse_event(r#"{"type":"session.execution.succeeded","data":{"sessionID":"s"}}"#)
                .unwrap(),
        );
        assert!(t.get("s").unwrap().forms.is_empty());
    }
}
