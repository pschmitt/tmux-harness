//! The Codex app-server protocol as a second client sees it, without I/O.
//!
//! Codex's TUI attaches to a shared app-server daemon per `CODEX_HOME`
//! (`$CODEX_HOME/app-server-control/app-server-control.sock`, WebSocket over a
//! Unix socket, JSON-RPC). [`ClientCore`] is the state machine of one such
//! connection: it is fed the text frames the server sends and answers with
//! [`Effect`]s (frames to send, and what changed for which tmux pane), so the
//! protocol is tested on recorded frames. The daemon (`tmux-harnessd`) owns
//! the socket and applies the effects.
//!
//! What it does, see `docs/design.md`:
//!
//! - tracks the threads of the server (`thread/loaded/list`, `thread/read`,
//!   the broadcasts `thread/started`, `thread/status/changed`, `thread/closed`,
//!   `thread/name/updated`);
//! - maps a thread to the tmux pane of its TUI: the protocol does not say, so
//!   it is the working directory, and only where that is unambiguous;
//! - subscribes to the threads of mapped panes (`thread/resume` with
//!   `excludeTurns`, retried until the rollout exists) to get turns, items
//!   and approval requests;
//! - turns approval requests into the pane's [`Dialog`] and answers them;
//! - plans prompts (`turn/start`, `turn/steer`) and interrupts
//!   (`turn/interrupt`).

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value, json};

use crate::activity::{Task, TaskKind, TaskStatus, keep_latest};
use crate::facts::{
    AgentFacts, CodexSettings, PROMPTS, TokenInfo, codex_input_text, codex_queue_items,
    codex_queue_len, codex_queue_texts, codex_terminals, codex_tokens, merge_rate_limits,
};
use crate::mode::PermissionMode;
use crate::model::{Dialog, DialogOption, DialogQuestion, QuestionAnswer, QuestionOption};
use crate::questions::{Picked, Rules, pick_all};

/// The control socket below a `CODEX_HOME`.
pub fn socket_path(codex_home: &Path) -> PathBuf {
    codex_home
        .join("app-server-control")
        .join("app-server-control.sock")
}

/// The `CODEX_HOME` of the Codex TUI running below the pane process `pane_pid`,
/// from its environment; `~/.codex` (with the `HOME` of that process, else
/// ours) when unset. `None` when no Codex process runs in the pane or its
/// environment is not readable.
pub fn codex_home_of_pane(pane_pid: u32) -> Option<PathBuf> {
    let mut stack = vec![pane_pid];
    let mut seen = HashSet::new();
    while let Some(pid) = stack.pop() {
        if !seen.insert(pid) {
            continue;
        }
        let comm = fs::read_to_string(format!("/proc/{pid}/comm")).unwrap_or_default();
        if matches!(comm.trim(), "codex" | ".codex-wrapped")
            && let Some(home) = home_from_environ(&fs::read(format!("/proc/{pid}/environ")).ok()?)
        {
            return Some(home);
        }
        for task in fs::read_dir(format!("/proc/{pid}/task"))
            .into_iter()
            .flatten()
            .flatten()
        {
            let children = fs::read_to_string(task.path().join("children")).unwrap_or_default();
            stack.extend(
                children
                    .split_whitespace()
                    .filter_map(|c| c.parse::<u32>().ok()),
            );
        }
    }
    None
}

/// The thread whose rollout a Codex process under `pane_pid` has open: the
/// TUI writes its conversation there, so this is the pane's thread for sure
/// (`rollout-<time>-<thread id>.jsonl`). With several open, the one written
/// last. `None` when no Codex process or rollout is found.
pub fn codex_thread_of_pane(pane_pid: u32) -> Option<String> {
    let mut stack = vec![pane_pid];
    let mut seen = HashSet::new();
    let mut best: Option<(std::time::SystemTime, String)> = None;
    while let Some(pid) = stack.pop() {
        if !seen.insert(pid) {
            continue;
        }
        let comm = fs::read_to_string(format!("/proc/{pid}/comm")).unwrap_or_default();
        if matches!(comm.trim(), "codex" | ".codex-wrapped") {
            for fd in fs::read_dir(format!("/proc/{pid}/fd"))
                .into_iter()
                .flatten()
                .flatten()
            {
                let Ok(target) = fs::read_link(fd.path()) else {
                    continue;
                };
                let Some(id) = target
                    .file_name()
                    .and_then(|n| n.to_str())
                    .and_then(thread_of_rollout_name)
                else {
                    continue;
                };
                let at = fs::metadata(&target)
                    .and_then(|m| m.modified())
                    .unwrap_or(std::time::UNIX_EPOCH);
                if best.as_ref().is_none_or(|(b, _)| at > *b) {
                    best = Some((at, id));
                }
            }
        }
        for task in fs::read_dir(format!("/proc/{pid}/task"))
            .into_iter()
            .flatten()
            .flatten()
        {
            let children = fs::read_to_string(task.path().join("children")).unwrap_or_default();
            stack.extend(
                children
                    .split_whitespace()
                    .filter_map(|c| c.parse::<u32>().ok()),
            );
        }
    }
    best.map(|(_, id)| id)
}

/// The thread id in a rollout file name (`rollout-<time>-<uuid>.jsonl`).
fn thread_of_rollout_name(name: &str) -> Option<String> {
    let stem = name.strip_prefix("rollout-")?.strip_suffix(".jsonl")?;
    let id = stem.get(stem.len().checked_sub(36)?..)?;
    let ok = id.chars().enumerate().all(|(i, c)| {
        if matches!(i, 8 | 13 | 18 | 23) {
            c == '-'
        } else {
            c.is_ascii_hexdigit()
        }
    });
    ok.then(|| id.to_ascii_lowercase())
}

/// `CODEX_HOME` (else `$HOME/.codex`) from the bytes of a `/proc/PID/environ`.
fn home_from_environ(environ: &[u8]) -> Option<PathBuf> {
    let var = |name: &str| {
        environ
            .split(|b| *b == 0)
            .filter_map(|kv| std::str::from_utf8(kv).ok())
            .find_map(|kv| kv.strip_prefix(name)?.strip_prefix('='))
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    };
    var("CODEX_HOME").or_else(|| var("HOME").map(|h| h.join(".codex")))
}

// ---------------------------------------------------------------------------
// Frames

#[derive(Clone, Debug, PartialEq)]
pub struct RpcError {
    pub code: i64,
    pub message: String,
}

/// A frame from the server.
#[derive(Clone, Debug, PartialEq)]
pub enum Incoming {
    Response {
        id: Value,
        result: Result<Value, RpcError>,
    },
    /// A server-to-client request (approvals): needs a response with this id.
    Request {
        id: Value,
        method: String,
        params: Value,
    },
    Notification {
        method: String,
        params: Value,
    },
}

/// Parses one text frame; `None` for anything that is not JSON-RPC.
pub fn parse_frame(text: &str) -> Option<Incoming> {
    let v: Value = serde_json::from_str(text).ok()?;
    let obj = v.as_object()?;
    let method = obj.get("method").and_then(Value::as_str);
    let params = obj.get("params").cloned().unwrap_or(Value::Null);
    match (method, obj.get("id")) {
        (Some(method), Some(id)) => Some(Incoming::Request {
            id: id.clone(),
            method: method.to_string(),
            params,
        }),
        (Some(method), None) => Some(Incoming::Notification {
            method: method.to_string(),
            params,
        }),
        (None, Some(id)) => {
            let result = match obj.get("error") {
                Some(e) => Err(RpcError {
                    code: e.get("code").and_then(Value::as_i64).unwrap_or(0),
                    message: e
                        .get("message")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string(),
                }),
                None => Ok(obj.get("result").cloned().unwrap_or(Value::Null)),
            };
            Some(Incoming::Response {
                id: id.clone(),
                result,
            })
        }
        (None, None) => None,
    }
}

fn request(id: u64, method: &str, params: Value) -> Value {
    json!({"id": id, "method": method, "params": params})
}

// ---------------------------------------------------------------------------
// Threads

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ThreadStatus {
    NotLoaded,
    Idle,
    Active {
        waiting_approval: bool,
        waiting_input: bool,
    },
    SystemError,
}

impl ThreadStatus {
    pub fn parse(v: &Value) -> Option<Self> {
        Some(match v.get("type")?.as_str()? {
            "notLoaded" => Self::NotLoaded,
            "idle" => Self::Idle,
            "systemError" => Self::SystemError,
            "active" => {
                let flag = |name: &str| {
                    v.get("activeFlags")
                        .and_then(Value::as_array)
                        .is_some_and(|a| a.iter().any(|f| f.as_str() == Some(name)))
                };
                Self::Active {
                    waiting_approval: flag("waitingOnApproval"),
                    waiting_input: flag("waitingOnUserInput"),
                }
            }
            _ => return None,
        })
    }

    pub fn is_active(&self) -> bool {
        matches!(self, Self::Active { .. })
    }

    /// Needs the user: an approval or a question is open.
    pub fn is_waiting(&self) -> bool {
        matches!(
            self,
            Self::Active {
                waiting_approval: true,
                ..
            } | Self::Active {
                waiting_input: true,
                ..
            }
        )
    }
}

/// What a `Thread` object says about itself.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ThreadMeta {
    pub id: String,
    pub cwd: Option<String>,
    /// The rollout file; null until the first prompt.
    pub path: Option<String>,
    pub name: Option<String>,
    /// Helper threads (titles) are ephemeral.
    pub ephemeral: bool,
    /// Sub-agent threads belong to another thread.
    pub parent: Option<String>,
    /// A sub-agent's role and nickname, and what it was asked.
    pub role: Option<String>,
    pub nickname: Option<String>,
    pub preview: Option<String>,
    /// Unix seconds.
    pub created_at: u64,
    pub updated_at: u64,
}

impl ThreadMeta {
    pub fn parse(v: &Value) -> Option<Self> {
        let text = |k: &str| {
            v.get(k)
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        };
        Some(Self {
            id: text("id")?,
            cwd: text("cwd"),
            path: text("path"),
            name: text("name"),
            ephemeral: v.get("ephemeral").and_then(Value::as_bool).unwrap_or(false),
            parent: text("parentThreadId"),
            role: text("agentRole"),
            nickname: text("agentNickname"),
            preview: text("preview"),
            created_at: v.get("createdAt").and_then(Value::as_u64).unwrap_or(0),
            updated_at: v.get("updatedAt").and_then(Value::as_u64).unwrap_or(0),
        })
    }

    /// A thread a TUI in a pane can own.
    fn eligible(&self) -> bool {
        !self.ephemeral && self.parent.is_none() && self.cwd.is_some()
    }
}

/// A tmux pane that runs Codex and uses this server.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PaneCand {
    pub pane_id: String,
    pub cwd: String,
    /// The thread whose rollout the pane's Codex process has open, when
    /// known ([`codex_thread_of_pane`]): it decides, the directory does not.
    pub thread: Option<String>,
}

fn same_dir(a: &str, b: &str) -> bool {
    a.trim_end_matches('/') == b.trim_end_matches('/')
}

/// Seconds a new thread waits before it may take over a pane that already
/// has a thread: the pane of a second TUI in the same directory may not be
/// known yet, and must not lose to the first one.
const REBIND_GRACE: u64 = 4;

/// One thread of the assignment: id, directory, when it appeared.
pub struct ThreadRef<'a> {
    pub id: &'a str,
    pub cwd: &'a str,
    pub seen_at: u64,
}

/// The pane of every thread, given the current assignment `current` (pane to
/// thread).
///
/// A pane whose Codex process has a thread's rollout open
/// ([`PaneCand::thread`]) gets that thread, whatever else shares its
/// directory: the shared app-server keeps old threads of the same directory
/// loaded. Only the other panes are guessed by directory, when that is
/// unambiguous: exactly one such pane of that directory has no thread. A pane
/// keeps its thread while the thread lives; a newer thread of the same
/// directory replaces it only when it is the only pane there and the thread
/// is [`REBIND_GRACE`] old (the user ran `/new`, or the old one is gone). An
/// older thread never takes a pane back from a newer one.
pub fn assign_threads(
    threads: &[ThreadRef],
    panes: &[PaneCand],
    current: &HashMap<String, String>,
    now: u64,
) -> HashMap<String, String> {
    let alive: HashSet<&str> = threads.iter().map(|t| t.id).collect();
    let seen_at = |id: &str| threads.iter().find(|t| t.id == id).map(|t| t.seen_at);
    // Panes that say which thread they run
    let known: HashMap<&str, &str> = panes
        .iter()
        .filter_map(|p| Some((p.pane_id.as_str(), p.thread.as_deref()?)))
        .collect();
    let pinned: HashSet<&str> = known.values().copied().collect();
    let mut map: HashMap<String, String> = known
        .iter()
        .filter(|(_, t)| alive.contains(**t))
        .map(|(p, t)| (p.to_string(), t.to_string()))
        .collect();
    for (pane, thread) in current {
        if !known.contains_key(pane.as_str())
            && !pinned.contains(thread.as_str())
            && panes.iter().any(|p| p.pane_id == *pane)
            && alive.contains(thread.as_str())
        {
            map.insert(pane.clone(), thread.clone());
        }
    }
    let mut unbound: Vec<&ThreadRef> = threads
        .iter()
        .filter(|t| !pinned.contains(t.id) && !map.values().any(|b| b == t.id))
        .collect();
    unbound.sort_by_key(|t| (t.seen_at, t.id));
    for t in unbound {
        let same: Vec<&PaneCand> = panes
            .iter()
            .filter(|p| p.thread.is_none() && same_dir(&p.cwd, t.cwd))
            .collect();
        let free: Vec<&&PaneCand> = same
            .iter()
            .filter(|p| !map.contains_key(&p.pane_id))
            .collect();
        let target = match (free.as_slice(), same.as_slice()) {
            ([one], _) => Some(one.pane_id.clone()),
            ([], [only])
                if now.saturating_sub(t.seen_at) >= REBIND_GRACE
                    && map
                        .get(&only.pane_id)
                        .and_then(|cur| seen_at(cur))
                        .is_none_or(|cur| cur < t.seen_at) =>
            {
                Some(only.pane_id.clone())
            }
            _ => None,
        };
        if let Some(pane) = target {
            map.insert(pane, t.id.to_string());
        }
    }
    map
}

// ---------------------------------------------------------------------------
// Approvals

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ApprovalKind {
    Command,
    FileChange,
    Permissions,
    /// `item/tool/requestUserInput`: the agent asks questions.
    UserInput,
    /// `mcpServer/elicitation/request`: an MCP server asks for input.
    Elicitation,
}

/// A pending server-to-client approval request and what each option of its
/// dialog answers.
#[derive(Clone, Debug, PartialEq)]
pub struct Approval {
    pub request_id: Value,
    pub thread_id: String,
    pub kind: ApprovalKind,
    pub dialog: Dialog,
    /// The `result` to send for option `i` (key `i + 1`).
    results: Vec<Value>,
    approve: usize,
    deny: usize,
    /// The option `escape` answers with (an approval's `cancel`, else its
    /// `deny`).
    cancel: usize,
    /// Set for requests that are answered with `answers`.
    ask: Option<Ask>,
}

/// A request that asks questions: how its answers become the `result`.
#[derive(Clone, Debug, PartialEq)]
struct Ask {
    shape: Shape,
    /// The `result` for `deny`, and for `escape`.
    decline: Value,
    cancel: Value,
}

#[derive(Clone, Debug, PartialEq)]
enum Shape {
    /// `item/tool/requestUserInput`: question ids, and whether free text
    /// ("Other") is accepted on each.
    UserInput { ids: Vec<String>, other: Vec<bool> },
    /// A simple MCP elicitation form, one question per property.
    Form(Vec<FormField>),
    /// An elicitation form that does not map to questions: free text that is
    /// a JSON object, sent as the content.
    Raw,
}

#[derive(Clone, Debug, PartialEq)]
struct FormField {
    name: String,
    kind: FieldKind,
    required: bool,
}

#[derive(Clone, Debug, PartialEq)]
enum FieldKind {
    /// Options `1` true and `2` false.
    Bool,
    Single(Vec<String>),
    Multi(Vec<String>),
    Text,
    Number {
        integer: bool,
    },
}

impl Approval {
    /// The `result` for a response action: `approve`, `deny`, `escape` or
    /// `option:N`; an error when the action does not name an option. A
    /// request that asks questions takes `deny` (decline), `escape` (cancel)
    /// and, with one question, `option:N`; use [`Approval::answer_questions`]
    /// for the rest.
    pub fn answer(&self, action: &str) -> Result<Value, String> {
        if let Some(ask) = &self.ask {
            return match action {
                "deny" => Ok(ask.decline.clone()),
                "escape" => Ok(ask.cancel.clone()),
                other => match other.strip_prefix("option:") {
                    Some(key) if self.dialog.questions.len() == 1 => {
                        self.answer_questions(&[QuestionAnswer {
                            question: 0,
                            options: vec![key.to_string()],
                            text: None,
                        }])
                    }
                    Some(_) => Err("answer all questions at once".into()),
                    None => Err(format!("not an answer: {other}")),
                },
            };
        }
        let index = match action {
            "approve" => self.approve,
            "deny" => self.deny,
            "escape" => self.cancel,
            other => match other.strip_prefix("option:").map(str::parse::<usize>) {
                Some(Ok(n)) if (1..=self.results.len()).contains(&n) => n - 1,
                Some(_) => return Err(format!("invalid option: {other}")),
                None => return Err(format!("not an approval answer: {other}")),
            },
        };
        Ok(self.results[index].clone())
    }

    /// Whether the request asks questions (`answers` applies).
    pub fn asks(&self) -> bool {
        self.ask.is_some()
    }

    /// The `result` for the answers to all questions of the request.
    pub fn answer_questions(&self, given: &[QuestionAnswer]) -> Result<Value, String> {
        let Some(ask) = &self.ask else {
            return Err("answers need a question".into());
        };
        let questions = &self.dialog.questions;
        match &ask.shape {
            Shape::UserInput { ids, other } => {
                let rules: Vec<Rules> = other
                    .iter()
                    .map(|&other| Rules {
                        other,
                        optional: false,
                    })
                    .collect();
                let picked = pick_all(questions, given, &rules)?;
                let mut answers = Map::new();
                for ((id, q), p) in ids.iter().zip(questions).zip(picked) {
                    let list: Vec<String> = match p {
                        Some(Picked::Options(i)) => {
                            i.into_iter().map(|i| q.options[i].label.clone()).collect()
                        }
                        // How Codex's own composer reports a typed note
                        Some(Picked::Text(t)) => vec![format!("user_note: {t}")],
                        None => Vec::new(),
                    };
                    answers.insert(id.clone(), json!({"answers": list}));
                }
                Ok(json!({"answers": answers}))
            }
            Shape::Form(fields) => {
                let rules: Vec<Rules> = fields
                    .iter()
                    .map(|f| Rules {
                        other: matches!(f.kind, FieldKind::Text | FieldKind::Number { .. }),
                        optional: !f.required,
                    })
                    .collect();
                let picked = pick_all(questions, given, &rules)?;
                let mut content = Map::new();
                for (f, p) in fields.iter().zip(picked) {
                    let Some(p) = p else { continue };
                    let value = match (&f.kind, p) {
                        (FieldKind::Bool, Picked::Options(i)) => json!(i == [0]),
                        (FieldKind::Single(values), Picked::Options(i)) => json!(values[i[0]]),
                        (FieldKind::Multi(values), Picked::Options(i)) => {
                            json!(i.iter().map(|&i| &values[i]).collect::<Vec<_>>())
                        }
                        (FieldKind::Text, Picked::Text(t)) => json!(t),
                        (FieldKind::Number { integer }, Picked::Text(t)) => {
                            match (integer, t.parse::<i64>(), t.parse::<f64>()) {
                                (_, Ok(n), _) => json!(n),
                                (false, _, Ok(n)) if n.is_finite() => json!(n),
                                _ => return Err(format!("{}: not a number: {t}", f.name)),
                            }
                        }
                        _ => return Err(format!("{}: answer does not fit", f.name)),
                    };
                    content.insert(f.name.clone(), value);
                }
                Ok(json!({"action": "accept", "content": content}))
            }
            Shape::Raw => {
                let rules = [Rules {
                    other: true,
                    optional: false,
                }];
                let picked = pick_all(questions, given, &rules)?;
                let Some(Some(Picked::Text(text))) = picked.into_iter().next() else {
                    return Err("the question takes text".into());
                };
                match serde_json::from_str::<Value>(&text) {
                    Ok(v) if v.is_object() => Ok(json!({"action": "accept", "content": v})),
                    _ => Err("answer with a JSON object".into()),
                }
            }
        }
    }
}

/// Parses a server request that needs the user: the approvals of
/// [`parse_approval`], `item/tool/requestUserInput` and
/// `mcpServer/elicitation/request`. `None` for any other.
pub fn parse_request(id: &Value, method: &str, params: &Value) -> Option<Approval> {
    let mut request = match method {
        "item/tool/requestUserInput" => parse_user_input(id, params),
        "mcpServer/elicitation/request" => parse_elicitation(id, params),
        _ => parse_approval(id, method, params),
    }?;
    // JSON-RPC ids count from 0 per app-server: the thread makes them unique
    let id = id.as_str().map_or_else(|| id.to_string(), str::to_string);
    request.dialog.id = Some(format!("codex-{}-{id}", request.thread_id));
    Some(request)
}

/// Claude's `Elicitation` hook payload: the same MCP request as Codex's, in
/// other words. `None` for a URL request: its dialog opens the URL, and an
/// answer of the hook would skip the dialog.
pub fn parse_claude_elicitation(event: &Value) -> Option<Approval> {
    let mode = event.get("mode").and_then(Value::as_str).unwrap_or("form");
    if mode == "url" {
        return None;
    }
    parse_elicitation(
        &Value::Null,
        &json!({
            "threadId": "",
            "serverName": event.get("mcp_server_name"),
            "message": event.get("message"),
            "mode": mode,
            "requestedSchema": event.get("requested_schema"),
        }),
    )
}

fn flat_dialog(title: &str, message: &str, questions: Vec<DialogQuestion>) -> Dialog {
    let first = questions.first();
    Dialog {
        title: Some(title.to_string()),
        question: message.to_string(),
        options: first
            .map(|q| {
                q.options
                    .iter()
                    .enumerate()
                    .map(|(i, o)| DialogOption {
                        key: o.key.clone(),
                        label: o.label.clone(),
                        selected: i == 0,
                    })
                    .collect()
            })
            .unwrap_or_default(),
        questions,
        ..Default::default()
    }
}

fn question_option(i: usize, label: &str, description: &str) -> QuestionOption {
    QuestionOption {
        key: (i + 1).to_string(),
        label: label.to_string(),
        description: description.to_string(),
        recommended: false,
    }
}

/// `item/tool/requestUserInput`: the questions with their options. A
/// question that asks for a secret stays with the TUI (`None`), so that the
/// secret does not travel through the app.
fn parse_user_input(id: &Value, params: &Value) -> Option<Approval> {
    let thread_id = params.get("threadId")?.as_str()?.to_string();
    let list = params.get("questions")?.as_array()?;
    let mut ids = Vec::new();
    let mut other = Vec::new();
    let mut questions = Vec::new();
    for q in list {
        if q.get("isSecret").and_then(Value::as_bool) == Some(true) {
            return None;
        }
        let options: Vec<QuestionOption> = q
            .get("options")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .enumerate()
            .map(|(i, o)| {
                let text = |k: &str| o.get(k).and_then(Value::as_str).unwrap_or_default();
                question_option(i, text("label"), text("description"))
            })
            .collect();
        let isother = q.get("isOther").and_then(Value::as_bool) == Some(true);
        ids.push(q.get("id")?.as_str()?.to_string());
        // Without options the question is free text
        other.push(isother || options.is_empty());
        questions.push(DialogQuestion {
            header: q
                .get("header")
                .and_then(Value::as_str)
                .filter(|h| !h.is_empty())
                .map(str::to_string),
            question: q.get("question")?.as_str()?.to_string(),
            multi_select: false,
            options,
        });
    }
    if questions.is_empty() {
        return None;
    }
    let message = questions[0].question.clone();
    Some(Approval {
        request_id: id.clone(),
        thread_id,
        kind: ApprovalKind::UserInput,
        dialog: flat_dialog("Question", &message, questions),
        results: Vec::new(),
        approve: 0,
        deny: 0,
        cancel: 0,
        ask: Some(Ask {
            shape: Shape::UserInput { ids, other },
            // The schema has no decline: no answers
            decline: json!({"answers": {}}),
            cancel: json!({"answers": {}}),
        }),
    })
}

fn string_of<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get(key).and_then(Value::as_str).filter(|s| !s.is_empty())
}

/// The `(value, title)` pairs of a titled enum (`oneOf`, `anyOf`).
fn titled(list: &Value) -> Option<Vec<(String, String)>> {
    list.as_array()?
        .iter()
        .map(|o| {
            let value = o.get("const")?.as_str()?.to_string();
            let title = string_of(o, "title").unwrap_or(&value).to_string();
            Some((value, title))
        })
        .collect()
}

/// One property of an elicitation schema as a question; `None` for a shape
/// that is not a simple enum, boolean, string or number.
fn elicit_field(name: &str, schema: &Value, required: bool) -> Option<(DialogQuestion, FormField)> {
    let strings = |v: &Value| -> Option<Vec<String>> {
        v.as_array()?
            .iter()
            .map(|s| s.as_str().map(str::to_string))
            .collect()
    };
    let (kind, options): (FieldKind, Vec<(String, String)>) = match schema.get("type")?.as_str()? {
        "boolean" => (
            FieldKind::Bool,
            vec![("true".into(), "Yes".into()), ("false".into(), "No".into())],
        ),
        "number" => (FieldKind::Number { integer: false }, Vec::new()),
        "integer" => (FieldKind::Number { integer: true }, Vec::new()),
        "string" => {
            let pairs = if let Some(list) = schema.get("enum") {
                let values = strings(list)?;
                let names = schema.get("enumNames").and_then(strings);
                Some(
                    values
                        .iter()
                        .enumerate()
                        .map(|(i, v)| {
                            let title = names.as_ref().and_then(|n| n.get(i)).unwrap_or(v);
                            (v.clone(), title.clone())
                        })
                        .collect::<Vec<_>>(),
                )
            } else if let Some(list) = schema.get("oneOf") {
                Some(titled(list)?)
            } else {
                None
            };
            match pairs {
                Some(p) => (
                    FieldKind::Single(p.iter().map(|(v, _)| v.clone()).collect()),
                    p,
                ),
                None => (FieldKind::Text, Vec::new()),
            }
        }
        "array" => {
            let items = schema.get("items")?;
            let pairs = if let Some(list) = items.get("enum") {
                strings(list)?.into_iter().map(|v| (v.clone(), v)).collect()
            } else {
                titled(items.get("anyOf")?)?
            };
            (
                FieldKind::Multi(pairs.iter().map(|(v, _)| v.clone()).collect()),
                pairs,
            )
        }
        _ => return None,
    };
    let title = string_of(schema, "title");
    let question = match (title, string_of(schema, "description")) {
        (Some(t), Some(d)) => format!("{t} - {d}"),
        (Some(t), None) => t.to_string(),
        (None, Some(d)) => d.to_string(),
        (None, None) => name.to_string(),
    };
    let question = DialogQuestion {
        header: Some(title.unwrap_or(name).to_string()),
        question,
        multi_select: matches!(kind, FieldKind::Multi(_)),
        options: options
            .iter()
            .enumerate()
            .map(|(i, (_, label))| question_option(i, label, ""))
            .collect(),
    };
    Some((
        question,
        FormField {
            name: name.to_string(),
            kind,
            required,
        },
    ))
}

/// `mcpServer/elicitation/request`: a simple form becomes one question per
/// property; any other form one free-text question (a JSON object); a `url`
/// request asks to continue or decline.
fn parse_elicitation(id: &Value, params: &Value) -> Option<Approval> {
    let thread_id = params.get("threadId")?.as_str()?.to_string();
    let server = string_of(params, "serverName").unwrap_or("MCP server");
    let message = string_of(params, "message").unwrap_or("The MCP server asks for input");
    let title = format!("MCP: {server}");
    let decline = json!({"action": "decline"});
    let cancel = json!({"action": "cancel"});
    let request = |dialog: Dialog, ask: Option<Ask>, results: Vec<Value>| Approval {
        request_id: id.clone(),
        thread_id: thread_id.clone(),
        kind: ApprovalKind::Elicitation,
        dialog,
        approve: 0,
        deny: 1,
        cancel: 2,
        results,
        ask,
    };

    if params.get("mode").and_then(Value::as_str) == Some("url") {
        let mut detail = Vec::new();
        if let Some(url) = string_of(params, "url") {
            detail.push(url.to_string());
        }
        let labels = ["Continue", "Decline", "Cancel"];
        let dialog = Dialog {
            title: Some(title),
            question: message.to_string(),
            detail,
            options: labels
                .iter()
                .enumerate()
                .map(|(i, l)| DialogOption {
                    key: (i + 1).to_string(),
                    label: l.to_string(),
                    selected: i == 0,
                })
                .collect(),
            ..Default::default()
        };
        return Some(request(
            dialog,
            None,
            vec![json!({"action": "accept"}), decline, cancel],
        ));
    }

    let schema = params.get("requestedSchema");
    let required: Vec<&str> = schema
        .and_then(|s| s.get("required"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    let mapped: Option<Vec<(DialogQuestion, FormField)>> =
        (params.get("mode").and_then(Value::as_str) == Some("form"))
            .then(|| {
                schema?
                    .get("properties")?
                    .as_object()?
                    .iter()
                    .map(|(name, s)| elicit_field(name, s, required.contains(&name.as_str())))
                    .collect()
            })
            .flatten()
            .filter(|m: &Vec<_>| !m.is_empty());
    let (questions, shape) = match mapped {
        Some(m) => {
            let (qs, fields): (Vec<_>, Vec<_>) = m.into_iter().unzip();
            (qs, Shape::Form(fields))
        }
        None => (
            vec![DialogQuestion {
                header: Some("Response".into()),
                question: format!("{message} (answer with a JSON object)"),
                multi_select: false,
                options: Vec::new(),
            }],
            Shape::Raw,
        ),
    };
    Some(request(
        flat_dialog(&title, message, questions),
        Some(Ask {
            shape,
            decline,
            cancel,
        }),
        Vec::new(),
    ))
}

/// Parses `item/commandExecution/requestApproval`,
/// `item/fileChange/requestApproval` and `item/permissions/requestApproval`;
/// `None` for any other server request.
pub fn parse_approval(id: &Value, method: &str, params: &Value) -> Option<Approval> {
    let kind = match method {
        "item/commandExecution/requestApproval" => ApprovalKind::Command,
        "item/fileChange/requestApproval" => ApprovalKind::FileChange,
        "item/permissions/requestApproval" => ApprovalKind::Permissions,
        _ => return None,
    };
    let thread_id = params.get("threadId")?.as_str()?.to_string();
    let text = |k: &str| {
        params
            .get(k)
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
    };
    let mut detail: Vec<String> = Vec::new();
    let (title, question, choices) = match kind {
        ApprovalKind::Command => {
            let (title, question) = match text("kind") {
                Some("writeStdin") => ("Terminal input", "Send input to the running command?"),
                Some("humanCommand") => ("Approval required", "Do you want to proceed?"),
                _ if params
                    .get("networkApprovalContext")
                    .is_some_and(|n| !n.is_null()) =>
                {
                    ("Network access", "Do you want to allow network access?")
                }
                _ => ("Command", "Do you want to run this command?"),
            };
            if let Some(net) = params
                .get("networkApprovalContext")
                .filter(|n| !n.is_null())
            {
                let host = net.get("host").and_then(Value::as_str).unwrap_or("?");
                detail.push(host.to_string());
            }
            if let Some(cmd) = text("command") {
                detail.extend(cmd.lines().map(str::to_string));
            }
            if let Some(cwd) = text("cwd") {
                detail.push(format!("in {cwd}"));
            }
            if let Some(reason) = text("reason") {
                detail.push(format!("Reason: {reason}"));
            }
            let decisions = match params.get("availableDecisions").and_then(Value::as_array) {
                Some(list) if !list.is_empty() => list.clone(),
                _ => vec![json!("accept"), json!("acceptForSession"), json!("cancel")],
            };
            (title, question, decisions)
        }
        ApprovalKind::FileChange => {
            if let Some(reason) = text("reason") {
                detail.push(format!("Reason: {reason}"));
            }
            if let Some(root) = text("grantRoot") {
                detail.push(format!("Allow writes under {root}"));
            }
            (
                "File changes",
                "Do you want to apply these changes?",
                vec![
                    json!("accept"),
                    json!("acceptForSession"),
                    json!("decline"),
                    json!("cancel"),
                ],
            )
        }
        ApprovalKind::UserInput | ApprovalKind::Elicitation => return None,
        ApprovalKind::Permissions => {
            if let Some(cwd) = text("cwd") {
                detail.push(format!("in {cwd}"));
            }
            if let Some(reason) = text("reason") {
                detail.push(format!("Reason: {reason}"));
            }
            detail.extend(describe_permissions(params.get("permissions")));
            (
                "Permissions",
                "Do you want to grant these permissions?",
                Vec::new(),
            )
        }
    };

    let (labels, results): (Vec<String>, Vec<Value>) = if kind == ApprovalKind::Permissions {
        let requested = params.get("permissions").cloned().unwrap_or(json!({}));
        vec![
            (
                "Yes, for this turn".to_string(),
                json!({"permissions": requested, "scope": "turn"}),
            ),
            (
                "Yes, for the session".to_string(),
                json!({"permissions": requested, "scope": "session"}),
            ),
            (
                "No".to_string(),
                json!({"permissions": {}, "scope": "turn"}),
            ),
        ]
        .into_iter()
        .unzip()
    } else {
        choices
            .iter()
            .map(|d| (decision_label(d), json!({"decision": d})))
            .unzip()
    };
    // At most nine options: the keys are single digits
    let labels: Vec<String> = labels.into_iter().take(9).collect();
    let results: Vec<Value> = results.into_iter().take(9).collect();
    if labels.is_empty() {
        return None;
    }
    let (approve, deny) = if kind == ApprovalKind::Permissions {
        (0, 2)
    } else {
        let is = |i: usize, name: &str| choices[i].as_str() == Some(name);
        let pos = |name: &str| (0..labels.len()).find(|&i| is(i, name));
        (
            pos("accept").unwrap_or(0),
            pos("decline")
                .or_else(|| pos("cancel"))
                .unwrap_or(labels.len() - 1),
        )
    };
    // `escape`: cancel where the request offers it
    let cancel = if kind == ApprovalKind::Permissions {
        deny
    } else {
        (0..labels.len())
            .find(|&i| choices[i].as_str() == Some("cancel"))
            .unwrap_or(deny)
    };
    let options = labels
        .iter()
        .enumerate()
        .map(|(i, label)| DialogOption {
            key: (i + 1).to_string(),
            label: label.clone(),
            selected: i == 0,
        })
        .collect();
    Some(Approval {
        request_id: id.clone(),
        thread_id,
        kind,
        dialog: Dialog {
            title: Some(title.to_string()),
            question: question.to_string(),
            detail,
            options,
            ..Default::default()
        },
        results,
        approve,
        deny,
        cancel,
        ask: None,
    })
}

fn describe_permissions(permissions: Option<&Value>) -> Vec<String> {
    let mut out = Vec::new();
    let Some(p) = permissions else { return out };
    if p.pointer("/network/enabled").and_then(Value::as_bool) == Some(true) {
        out.push("Network access".to_string());
    }
    for (key, verb) in [("read", "Read"), ("write", "Write")] {
        for path in p
            .pointer(&format!("/fileSystem/{key}"))
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
        {
            out.push(format!("{verb} {path}"));
        }
    }
    out
}

fn decision_label(decision: &Value) -> String {
    match decision {
        Value::String(s) => match s.as_str() {
            "accept" => "Yes, proceed".into(),
            "acceptForSession" => "Yes, and don't ask again this session".into(),
            "decline" => "No, continue without it".into(),
            "cancel" => "No, and tell Codex what to do differently".into(),
            other => other.to_string(),
        },
        Value::Object(o) => {
            if let Some(a) = o.get("acceptWithExecpolicyAmendment") {
                let words: Vec<&str> = a
                    .get("execpolicy_amendment")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .collect();
                format!(
                    "Yes, and don't ask again for commands that start with `{}`",
                    words.join(" ")
                )
            } else if let Some(a) = o.get("applyNetworkPolicyAmendment") {
                let n = a.get("network_policy_amendment");
                let host = n
                    .and_then(|n| n.get("host"))
                    .and_then(Value::as_str)
                    .unwrap_or("this host");
                match n.and_then(|n| n.get("action")).and_then(Value::as_str) {
                    Some("deny") => format!("No, and always block {host}"),
                    _ => format!("Yes, and always allow {host}"),
                }
            } else {
                "Other".into()
            }
        }
        _ => "Other".into(),
    }
}

// ---------------------------------------------------------------------------
// The client

/// What the daemon must do after feeding the core.
#[derive(Clone, Debug, PartialEq)]
pub enum Effect {
    /// Write this frame to the socket.
    Send(Value),
    /// The answer to a request the caller made with [`Plan::Rpc`].
    Reply {
        id: u64,
        result: Result<Value, RpcError>,
    },
    /// The pane belongs to this thread (and its rollout file, once known).
    Bind {
        pane_id: String,
        thread_id: String,
        path: Option<String>,
    },
    Unbind {
        pane_id: String,
    },
    /// The status of the pane's thread, with open approvals folded in.
    Status {
        pane_id: String,
        status: ThreadStatus,
        /// The first status of a binding: what the pane shows may differ, a
        /// change is a transition.
        initial: bool,
    },
    /// A prompt the thread's turn started with.
    Prompt {
        pane_id: String,
        text: String,
    },
    /// The thread began or ended a compaction.
    Compaction {
        pane_id: String,
        on: bool,
    },
    /// The approval dialog of the pane, or none.
    Dialog {
        pane_id: String,
        dialog: Option<Dialog>,
    },
    /// What the thread's settings, queue, token counts and background
    /// terminals say about the pane's session, changed.
    Facts {
        pane_id: String,
        facts: Box<AgentFacts>,
    },
    /// The account's rate limits (the merged `codex` bucket, as the app-server
    /// spells it), changed. Not tied to a pane.
    RateLimits {
        snapshot: Value,
    },
    /// The account's saved resets (`rateLimitResetCredits`, null when the server does not
    /// tell), as just read.
    ResetCredits {
        credits: Value,
    },
}

/// What to do with a prompt or an interrupt.
#[derive(Clone, Debug, PartialEq)]
pub enum Plan {
    /// Not attached to a thread of this pane: use the keys.
    Fallback,
    /// Attached, but not now.
    Refuse(String),
    /// Send this frame and wait for the [`Effect::Reply`] with this id.
    Rpc(u64, Value),
}

#[derive(Debug)]
enum Pending {
    Initialize,
    Loaded,
    Read(String),
    Resume(String),
    Queue(String),
    Terminals(String),
    RateLimits,
}

#[derive(Debug)]
struct Thread {
    meta: Option<ThreadMeta>,
    /// Its name as last told, also while there is no `meta`.
    name: Option<String>,
    status: ThreadStatus,
    /// Unix seconds: when it stopped being active.
    rested_at: Option<u64>,
    seen_at: u64,
    subscribed: bool,
    resuming: bool,
    retry_resume_at: u64,
    reading: bool,
    retry_read_at: u64,
    active_turn: Option<String>,
    last_prompt: Option<String>,
    /// A `contextCompaction` item runs.
    compacting: bool,
    /// Model, effort, approval policy and sandbox, as the server last said.
    settings: CodexSettings,
    /// Prompts in the thread's queue; `None` until listed.
    queue: Option<u32>,
    queued: Vec<String>,
    /// The same with their ids and input, to send one right away.
    queue_items: Vec<(String, Value)>,
    queue_inflight: bool,
    /// A `thread/queue/changed` came while a list was in flight.
    queue_stale: bool,
    tokens: Option<TokenInfo>,
    /// The background terminals; `None` until listed.
    terminals: Option<Vec<Task>>,
    terminals_seen: HashMap<String, u64>,
    terminals_inflight: bool,
    /// Unix seconds: when the terminals are listed again (there is no
    /// notification when one ends, so a command's end and the end of a turn
    /// ask, and a thread that holds terminals asks every
    /// [`TERMINALS_REFRESH`] seconds).
    terminals_due: Option<u64>,
}

impl Thread {
    fn set_status(&mut self, status: ThreadStatus, now: u64) {
        if status.is_active() {
            self.rested_at = None;
        } else if self.status.is_active() {
            self.rested_at = Some(now);
        }
        self.status = status;
    }

    /// A sub-agent's thread as a task of its parent.
    fn subagent(&self, meta: &ThreadMeta) -> Task {
        let name = meta.preview.as_ref().or(meta.nickname.as_ref());
        let label = crate::state::summarize(name.map_or("Subagent", String::as_str), 120);
        let status = match self.status {
            ThreadStatus::Active { .. } => TaskStatus::Running,
            ThreadStatus::SystemError => TaskStatus::Failed,
            ThreadStatus::Idle | ThreadStatus::NotLoaded => TaskStatus::Completed,
        };
        let ended = self.rested_at.unwrap_or(meta.updated_at);
        let file = meta.path.as_ref().map(std::path::PathBuf::from);
        Task {
            detail: meta.role.clone().or_else(|| meta.nickname.clone()),
            status,
            ended_at: (status != TaskStatus::Running).then(|| ended.max(meta.created_at) * 1000),
            transcript: file.is_some().then(|| meta.id.clone()),
            ..Task::running(&meta.id, TaskKind::Agent, label, meta.created_at * 1000)
                .with_file(file)
        }
    }

    fn new(now: u64) -> Self {
        Self {
            meta: None,
            name: None,
            status: ThreadStatus::Idle,
            rested_at: None,
            seen_at: now,
            subscribed: false,
            resuming: false,
            retry_resume_at: 0,
            reading: false,
            retry_read_at: 0,
            active_turn: None,
            last_prompt: None,
            compacting: false,
            settings: CodexSettings::default(),
            queue: None,
            queued: Vec::new(),
            queue_items: Vec::new(),
            queue_inflight: false,
            queue_stale: false,
            tokens: None,
            terminals: None,
            terminals_seen: HashMap::new(),
            terminals_inflight: false,
            terminals_due: None,
        }
    }
}

/// What was last reported for a pane, so effects go out only on change.
#[derive(Debug, Default)]
struct Shown {
    bind: Option<(String, Option<String>)>,
    status: Option<ThreadStatus>,
    dialog: Option<Dialog>,
    prompt: Option<String>,
    compacting: bool,
    facts: AgentFacts,
}

/// Seconds between lists of the background terminals of a thread that holds
/// some, and the delay after a command ended or a turn completed.
const TERMINALS_REFRESH: u64 = 30;
const TERMINALS_SOON: u64 = 2;

/// The notifications of Codex 0.179.0 that say nothing the daemon shows. Anything else it does
/// not handle is reported as unknown: the protocol moved on.
const IGNORED_NOTIFICATIONS: &[&str] = &[
    "account/gatewayOAuth/changed",
    "account/login/completed",
    "account/updated",
    "app/list/updated",
    "autoApprovalReview/strictReviewRequired",
    "command/exec/outputDelta",
    "configWarning",
    "deprecationNotice",
    "error",
    "externalAgentConfig/import/completed",
    "externalAgentConfig/import/progress",
    "fs/changed",
    "fuzzyFileSearch/sessionCompleted",
    "fuzzyFileSearch/sessionUpdated",
    "guardianWarning",
    "hook/completed",
    "hook/started",
    "item/agentMessage/delta",
    "item/autoApprovalReview/completed",
    "item/autoApprovalReview/started",
    "item/commandExecution/outputDelta",
    "item/commandExecution/terminalInteraction",
    "item/completed",
    "item/fileChange/outputDelta",
    "item/fileChange/patchUpdated",
    "item/mcpToolCall/progress",
    "item/plan/delta",
    "item/reasoning/summaryPartAdded",
    "item/reasoning/summaryTextDelta",
    "item/reasoning/textDelta",
    "item/started",
    "mcpServer/event/stream/notification",
    "mcpServer/oauthLogin/completed",
    "mcpServer/startupStatus/updated",
    "model/rerouted",
    "model/safetyBuffering/updated",
    "model/verification",
    "modelProvider/authRecoveryCompleted",
    "modelProvider/authRecoveryStarted",
    "process/exited",
    "process/outputDelta",
    "project/changed",
    "remoteControl/status/changed",
    "skills/changed",
    "thread/archived",
    "thread/attachment/updated",
    "thread/deleted",
    "thread/environment/connected",
    "thread/environment/disconnected",
    "thread/goal/cleared",
    "thread/goal/updated",
    "thread/prediction/updated",
    "thread/project/updated",
    "thread/readState/changed",
    "thread/realtime/closed",
    "thread/realtime/error",
    "thread/realtime/item/completed",
    "thread/realtime/item/started",
    "thread/realtime/item/transcript/delta",
    "thread/realtime/itemAdded",
    "thread/realtime/outputAudio/delta",
    "thread/realtime/sdp",
    "thread/realtime/started",
    "thread/realtime/transcript/delta",
    "thread/realtime/transcript/done",
    "thread/reverted",
    "thread/sample/textDelta",
    "thread/search/partial",
    "thread/section/changed",
    "thread/unarchived",
    "turn/diff/updated",
    "turn/moderationMetadata",
    "turn/plan/updated",
    "warning",
    "windows/worldWritableWarning",
    "windowsSandbox/setupCompleted",
];

/// The requests of Codex 0.179.0; those without a dialog here are left to the TUI.
const KNOWN_REQUESTS: &[&str] = &[
    "account/chatgptAuthTokens/refresh",
    "applyPatchApproval",
    "attestation/generate",
    "execCommandApproval",
    "item/commandExecution/requestApproval",
    "item/fileChange/requestApproval",
    "item/permissions/requestApproval",
    "item/tool/call",
    "item/tool/requestUserInput",
    "mcpServer/elicitation/request",
];

/// How old, in seconds, what is known of the saved resets may be while the account is in use.
const RESETS_REFRESH: u64 = 900;

/// Seconds between attempts to resume a thread that has no rollout yet.
const RESUME_RETRY: u64 = 30;

/// The state of one connection to an app-server.
#[derive(Debug, Default)]
pub struct ClientCore {
    next_id: u64,
    pending: HashMap<u64, Pending>,
    threads: HashMap<String, Thread>,
    approvals: Vec<Approval>,
    panes: Vec<PaneCand>,
    bindings: HashMap<String, String>,
    shown: HashMap<String, Shown>,
    /// The model picked for a thread from the app: `turn/start` carries it
    /// (the protocol applies it to that turn and the ones after it).
    models: HashMap<String, String>,
    /// The last complete `codex` rate-limit snapshot, and what was reported.
    rate_limits: Value,
    rate_limits_shown: Value,
    initialized: bool,
    rate_limits_asked: bool,
    /// When they were last read as a whole, Unix seconds.
    rate_limits_read: u64,
    /// Methods of the server this client does not know: a newer protocol. Taken by the caller.
    pub unknown_methods: std::collections::BTreeSet<String>,
    /// Unix seconds; the caller sets it before every call.
    pub now: u64,
}

impl ClientCore {
    pub fn new() -> Self {
        Self::default()
    }

    fn rpc(&mut self, method: &str, params: Value, pending: Option<Pending>) -> (u64, Value) {
        self.next_id += 1;
        let id = self.next_id;
        if let Some(p) = pending {
            self.pending.insert(id, p);
        }
        (id, request(id, method, params))
    }

    /// The first frames of a connection.
    pub fn start(&mut self) -> Vec<Effect> {
        let (_, init) = self.rpc(
            "initialize",
            json!({
                "clientInfo": {"name": "tmux-harness", "title": "tmux-harness", "version": env!("CARGO_PKG_VERSION")},
                "capabilities": {"experimentalApi": true},
            }),
            Some(Pending::Initialize),
        );
        vec![Effect::Send(init)]
    }

    /// Asks for the account's rate limits; the answer and the notifications
    /// that follow become [`Effect::RateLimits`].
    fn read_rate_limits(&mut self, out: &mut Vec<Effect>) {
        let (_, frame) = self.rpc(
            "account/rateLimits/read",
            json!({}),
            Some(Pending::RateLimits),
        );
        self.rate_limits_read = self.now;
        out.push(Effect::Send(frame));
    }

    /// Plans to read the limits and the saved resets now, for a caller that waits. Its answer
    /// goes to [`Self::limits_read`].
    pub fn read_limits(&mut self) -> Plan {
        let (id, frame) = self.rpc("account/rateLimits/read", json!({}), None);
        Plan::Rpc(id, frame)
    }

    /// Takes the answer to [`Self::read_limits`].
    pub fn limits_read(&mut self, answer: &Value) -> Vec<Effect> {
        self.rate_limits_read = self.now;
        if let Some(snapshot) = answer.get("rateLimits") {
            self.take_rate_limits(snapshot);
        }
        let mut out = vec![Effect::ResetCredits {
            credits: answer["rateLimitResetCredits"].clone(),
        }];
        out.extend(self.finish());
        out
    }

    /// Plans to use a saved reset: `credit`, or the one the server picks. The server uses one
    /// for each `key`, however often it is asked.
    pub fn use_reset(&mut self, credit: Option<&str>, key: &str) -> Plan {
        let params = json!({"creditId": credit, "idempotencyKey": key});
        let (id, frame) = self.rpc("account/rateLimitResetCredit/consume", params, None);
        Plan::Rpc(id, frame)
    }

    /// The panes that run Codex against this server, changed.
    pub fn set_panes(&mut self, panes: Vec<PaneCand>) -> Vec<Effect> {
        self.panes = panes;
        self.finish()
    }

    /// The connection is gone: nothing is pending any more.
    /// The dialogs and facts go with it; the pane bindings stay with the daemon until
    /// the next connection says otherwise.
    pub fn disconnected(&mut self) -> Vec<Effect> {
        let mut out = Vec::new();
        for (pane, shown) in &mut self.shown {
            if std::mem::take(&mut shown.compacting) {
                out.push(Effect::Compaction {
                    pane_id: pane.clone(),
                    on: false,
                });
            }
            if shown.dialog.is_some() {
                out.push(Effect::Dialog {
                    pane_id: pane.clone(),
                    dialog: None,
                });
            }
            // What the server said is no longer current; the rollout's
            // settings and the screen take over
            if !shown.facts.is_empty() {
                shown.facts = AgentFacts::default();
                out.push(Effect::Facts {
                    pane_id: pane.clone(),
                    facts: Box::default(),
                });
            }
        }
        out
    }

    pub fn on_frame(&mut self, text: &str) -> Vec<Effect> {
        let Some(frame) = parse_frame(text) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        match frame {
            Incoming::Response { id, result } => self.on_response(&id, result, &mut out),
            Incoming::Request { id, method, params } => {
                if !KNOWN_REQUESTS.contains(&method.as_str()) {
                    self.unknown_methods.insert(method.clone());
                }
                if let Some(a) = parse_request(&id, &method, &params)
                    && !self.approvals.iter().any(|p| p.request_id == id)
                {
                    self.thread(&a.thread_id);
                    self.approvals.push(a);
                }
            }
            Incoming::Notification { method, params } => self.on_notification(&method, &params),
        }
        out.extend(self.finish());
        // Once per connection, after the thread reads that bind the panes
        let listing = self
            .pending
            .values()
            .any(|p| matches!(p, Pending::Initialize | Pending::Loaded));
        if self.initialized && !listing && !std::mem::replace(&mut self.rate_limits_asked, true) {
            self.read_rate_limits(&mut out);
        }
        out
    }

    fn thread(&mut self, id: &str) -> &mut Thread {
        let now = self.now;
        self.threads
            .entry(id.to_string())
            .or_insert_with(|| Thread::new(now))
    }

    fn on_response(&mut self, id: &Value, result: Result<Value, RpcError>, out: &mut Vec<Effect>) {
        let Some(n) = id.as_u64() else { return };
        let Some(pending) = self.pending.remove(&n) else {
            out.push(Effect::Reply { id: n, result });
            return;
        };
        match (pending, result) {
            (Pending::Initialize, Ok(_)) => {
                out.push(Effect::Send(json!({"method": "initialized"})));
                let (_, list) = self.rpc("thread/loaded/list", json!({}), Some(Pending::Loaded));
                out.push(Effect::Send(list));
                self.initialized = true;
            }
            (Pending::Loaded, Ok(v)) => {
                for id in v
                    .get("data")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                {
                    self.thread(id);
                }
                if let Some(cursor) = v.get("nextCursor").and_then(Value::as_str) {
                    let (_, next) = self.rpc(
                        "thread/loaded/list",
                        json!({"cursor": cursor}),
                        Some(Pending::Loaded),
                    );
                    out.push(Effect::Send(next));
                }
            }
            (Pending::Read(id), Ok(v)) => {
                if let Some(t) = self.threads.get_mut(&id) {
                    t.reading = false;
                }
                self.update_thread(v.get("thread"));
            }
            (Pending::Resume(id), Ok(v)) => {
                if let Some(t) = self.threads.get_mut(&id) {
                    t.resuming = false;
                    t.subscribed = true;
                    t.settings.merge(CodexSettings::from_value(&v));
                    // The queue and the terminals are listed once the
                    // thread is ours to follow
                    t.queue_stale = true;
                    t.terminals_due = Some(self.now);
                }
                self.update_thread(v.get("thread"));
            }
            (Pending::Queue(id), result) => {
                if let Some(t) = self.threads.get_mut(&id) {
                    t.queue_inflight = false;
                    if let Ok(v) = result {
                        t.queue = Some(codex_queue_len(&v));
                        t.queued = codex_queue_texts(&v);
                        t.queue_items = codex_queue_items(&v);
                    }
                }
            }
            (Pending::Terminals(id), result) => {
                let now_ms = self.now * 1000;
                if let Some(t) = self.threads.get_mut(&id) {
                    t.terminals_inflight = false;
                    if let Ok(v) = result {
                        let list = codex_terminals(&v, &mut t.terminals_seen, now_ms);
                        t.terminals_due = (!list.is_empty()).then(|| self.now + TERMINALS_REFRESH);
                        t.terminals = Some(list);
                    }
                }
            }
            (Pending::RateLimits, Ok(v)) => {
                if let Some(snapshot) = v.get("rateLimits") {
                    self.take_rate_limits(snapshot);
                }
                out.push(Effect::ResetCredits {
                    credits: v["rateLimitResetCredits"].clone(),
                });
            }
            (Pending::RateLimits, Err(_)) => {}
            (Pending::Read(id), Err(_)) => {
                if let Some(t) = self.threads.get_mut(&id) {
                    t.reading = false;
                    t.retry_read_at = self.now + RESUME_RETRY;
                }
            }
            (Pending::Resume(id), Err(_)) => {
                // -32600 "no rollout found" until the first prompt
                if let Some(t) = self.threads.get_mut(&id) {
                    t.resuming = false;
                    t.retry_resume_at = self.now + RESUME_RETRY;
                }
            }
            (Pending::Initialize | Pending::Loaded, Err(_)) => {}
        }
    }

    fn take_rate_limits(&mut self, snapshot: &Value) {
        merge_rate_limits(&mut self.rate_limits, snapshot);
    }

    /// Takes a `Thread` object from a response or notification.
    fn update_thread(&mut self, v: Option<&Value>) {
        let Some(v) = v else { return };
        let Some(meta) = ThreadMeta::parse(v) else {
            return;
        };
        let status = v.get("status").and_then(ThreadStatus::parse);
        let now = self.now;
        let t = self.thread(&meta.id.clone());
        if let Some(s) = status {
            t.set_status(s, now);
        }
        // Told before the thread itself was known, or left out of this message
        let name = t.name.clone();
        t.meta = Some(ThreadMeta {
            name: meta.name.clone().or(name),
            ..meta
        });
        t.name = t.meta.as_ref().and_then(|m| m.name.clone());
    }

    fn on_notification(&mut self, method: &str, p: &Value) {
        let thread_id = p.get("threadId").and_then(Value::as_str);
        match (method, thread_id) {
            ("thread/started", _) => self.update_thread(p.get("thread")),
            ("thread/status/changed", Some(id)) => {
                let now = self.now;
                if let Some(status) = p.get("status").and_then(ThreadStatus::parse) {
                    let t = self.thread(id);
                    let became_active = status.is_active() && !t.status.is_active();
                    t.set_status(status, now);
                    if became_active {
                        // The rollout exists once a turn runs
                        t.retry_resume_at = 0;
                        t.retry_read_at = 0;
                    }
                }
            }
            ("thread/closed", Some(id)) => {
                let now = self.now;
                match self.threads.get_mut(id) {
                    // A sub-agent that ended stays with its parent's tasks
                    Some(t) if t.meta.as_ref().is_some_and(|m| m.parent.is_some()) => {
                        t.set_status(ThreadStatus::NotLoaded, now);
                    }
                    _ => {
                        self.threads.remove(id);
                        self.threads.retain(|_, t| {
                            t.meta
                                .as_ref()
                                .is_none_or(|m| m.parent.as_deref() != Some(id))
                        });
                    }
                }
                self.approvals.retain(|a| a.thread_id != id);
            }
            ("thread/name/updated", Some(id)) => {
                let name = p.get("threadName").and_then(Value::as_str);
                let t = self.thread(id);
                t.name = name.map(str::to_string);
                if let Some(meta) = t.meta.as_mut() {
                    meta.name.clone_from(&t.name);
                }
            }
            ("turn/started", Some(id)) => {
                let turn = p.pointer("/turn/id").and_then(Value::as_str);
                self.thread(id).active_turn = turn.map(str::to_string);
            }
            ("turn/completed", Some(id)) => {
                let turn = p.pointer("/turn/id").and_then(Value::as_str);
                let soon = self.now + TERMINALS_SOON;
                let t = self.thread(id);
                if t.active_turn.as_deref() == turn {
                    t.active_turn = None;
                }
                t.compacting = false;
                t.terminals_due.get_or_insert(soon);
            }
            ("thread/settings/updated", Some(id)) => {
                if let Some(s) = p.get("threadSettings") {
                    let settings = CodexSettings::from_value(s);
                    if settings.model.is_some() {
                        // The thread has a model of its own again, maybe picked in the TUI
                        self.models.remove(id);
                    }
                    self.thread(id).settings.merge(settings);
                }
            }
            ("thread/queue/changed", Some(id)) => self.thread(id).queue_stale = true,
            ("thread/tokenUsage/updated", Some(id)) => {
                if let Some(tokens) = p.get("tokenUsage").and_then(codex_tokens) {
                    self.thread(id).tokens = Some(tokens);
                }
            }
            ("account/rateLimits/updated", _) => {
                if let Some(snapshot) = p.get("rateLimits") {
                    self.take_rate_limits(snapshot);
                }
                // The notification leaves the saved resets out; it comes only while the
                // account is in use, so nothing is read at rest
                if self.now.saturating_sub(self.rate_limits_read) >= RESETS_REFRESH {
                    self.rate_limits_asked = false;
                }
            }
            ("item/completed", Some(id))
                if p.pointer("/item/type") == Some(&json!("commandExecution")) =>
            {
                let soon = self.now + TERMINALS_SOON;
                self.thread(id).terminals_due.get_or_insert(soon);
            }
            ("item/started", Some(id))
                if p.pointer("/item/type") == Some(&json!("contextCompaction")) =>
            {
                self.thread(id).compacting = true;
            }
            ("item/completed", Some(id))
                if p.pointer("/item/type") == Some(&json!("contextCompaction")) =>
            {
                self.thread(id).compacting = false;
            }
            // Deprecated in favour of the item, still sent
            ("thread/compacted", Some(id)) => self.thread(id).compacting = false,
            ("serverRequest/resolved", _) => {
                if let Some(rid) = p.get("requestId") {
                    self.approvals.retain(|a| a.request_id != *rid);
                }
            }
            ("item/started", Some(id))
                if p.pointer("/item/type") == Some(&json!("userMessage")) =>
            {
                let text: String = p
                    .pointer("/item/content")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter(|c| c.get("type").and_then(Value::as_str) == Some("text"))
                    .filter_map(|c| c.get("text").and_then(Value::as_str))
                    .collect::<Vec<_>>()
                    .join("\n");
                if !text.is_empty() {
                    self.thread(id).last_prompt = Some(text);
                }
            }
            _ if IGNORED_NOTIFICATIONS.contains(&method) => {}
            _ => {
                self.unknown_methods.insert(method.to_string());
            }
        }
    }

    /// The sub-agents of a thread and its background terminals.
    fn tasks_of(&self, id: &str, thread: &Thread) -> Vec<Task> {
        let children = self.threads.values().filter_map(|t| {
            let meta = t.meta.as_ref()?;
            (meta.parent.as_deref() == Some(id)).then(|| t.subagent(meta))
        });
        let mut tasks: Vec<Task> = children.collect();
        tasks.extend(thread.terminals.iter().flatten().cloned());
        keep_latest(&mut tasks);
        tasks
    }

    /// The thread of a pane, if the pane has one that is loaded.
    fn thread_of(&self, pane: &str) -> Option<(&String, &Thread)> {
        let id = self.bindings.get(pane)?;
        self.threads.get_key_value(id)
    }

    /// Everything derived from the state: the pane assignment, the
    /// subscriptions and what changed for each pane.
    fn finish(&mut self) -> Vec<Effect> {
        let mut out = Vec::new();

        // Threads whose directory we do not know yet
        let unknown: Vec<String> = self
            .threads
            .iter()
            .filter(|(_, t)| t.meta.is_none() && !t.reading && self.now >= t.retry_read_at)
            .map(|(id, _)| id.clone())
            .collect();
        for id in unknown {
            self.read(&id, &mut out);
        }

        // Which pane owns which thread
        let refs: Vec<ThreadRef> = self
            .threads
            .iter()
            .filter_map(|(id, t)| {
                let m = t.meta.as_ref().filter(|m| m.eligible())?;
                (t.status != ThreadStatus::NotLoaded).then(|| ThreadRef {
                    id,
                    cwd: m.cwd.as_deref().unwrap_or_default(),
                    seen_at: t.seen_at,
                })
            })
            .collect();
        let assigned = assign_threads(&refs, &self.panes, &self.bindings, self.now);
        drop(refs);
        for pane in self.bindings.keys().cloned().collect::<Vec<_>>() {
            if !assigned.contains_key(&pane) {
                self.shown.remove(&pane);
                out.push(Effect::Unbind { pane_id: pane });
            }
        }
        self.bindings = assigned;

        // Subscribe to bound threads; refresh the rollout path
        let mut bound: Vec<(String, String)> = self
            .bindings
            .iter()
            .map(|(p, t)| (p.clone(), t.clone()))
            .collect();
        bound.sort();
        for (_, thread_id) in &bound {
            let t = self.threads.get_mut(thread_id).expect("bound threads live");
            if !t.subscribed && !t.resuming && self.now >= t.retry_resume_at {
                t.resuming = true;
                let (_, frame) = self.rpc(
                    "thread/resume",
                    json!({"threadId": thread_id, "excludeTurns": true}),
                    Some(Pending::Resume(thread_id.clone())),
                );
                out.push(Effect::Send(frame));
            } else if t.status.is_active()
                && t.meta.as_ref().is_some_and(|m| m.path.is_none())
                && !t.reading
                && self.now >= t.retry_read_at
            {
                self.read(thread_id, &mut out);
            }
        }

        // The queue and the background terminals of the bound threads
        for (_, thread_id) in &bound {
            let t = self.threads.get_mut(thread_id).expect("bound threads live");
            if !t.subscribed {
                continue;
            }
            let list_queue = t.queue_stale && !t.queue_inflight;
            if list_queue {
                t.queue_stale = false;
                t.queue_inflight = true;
            }
            let list_terminals =
                t.terminals_due.is_some_and(|d| d <= self.now) && !t.terminals_inflight;
            if list_terminals {
                t.terminals_due = None;
                t.terminals_inflight = true;
            }
            if list_queue {
                let (_, frame) = self.rpc(
                    "thread/queue/list",
                    json!({"threadId": thread_id}),
                    Some(Pending::Queue(thread_id.clone())),
                );
                out.push(Effect::Send(frame));
            }
            if list_terminals {
                let (_, frame) = self.rpc(
                    "thread/backgroundTerminals/list",
                    json!({"threadId": thread_id}),
                    Some(Pending::Terminals(thread_id.clone())),
                );
                out.push(Effect::Send(frame));
            }
        }

        // What each pane shows
        for (pane, thread_id) in bound {
            let approval = self.approvals.iter().find(|a| a.thread_id == thread_id);
            let t = &self.threads[&thread_id];
            let bind = (
                thread_id.clone(),
                t.meta.as_ref().and_then(|m| m.path.clone()),
            );
            let status = if let Some(a) = approval {
                ThreadStatus::Active {
                    waiting_approval: !a.asks(),
                    waiting_input: a.asks(),
                }
            } else {
                t.status.clone()
            };
            let dialog = approval.map(|a| a.dialog.clone());
            let prompt = t.last_prompt.clone();
            let compacting = t.compacting;
            let title = t
                .meta
                .as_ref()
                .and_then(|m| m.name.as_deref())
                .map(|s| s.split_whitespace().collect::<Vec<_>>().join(" "))
                .filter(|s| !s.is_empty());
            let facts = AgentFacts {
                queue: t.queue,
                queued: t.queued.clone(),
                queued_ids: t
                    .queue_items
                    .iter()
                    .take(PROMPTS)
                    .map(|(id, _)| Some(id.clone()))
                    .collect(),
                take_ids: t
                    .queue_items
                    .iter()
                    .take(PROMPTS)
                    .map(|(id, input)| codex_input_text(input).map(|_| id.clone()))
                    .collect(),
                permission_mode: t.settings.permission_mode(),
                model: t.settings.model.clone(),
                effort: t.settings.effort.clone(),
                tokens: t.tokens.clone(),
                tasks: self.tasks_of(&thread_id, t),
                title,
                ..AgentFacts::default()
            };
            let shown = self.shown.entry(pane.clone()).or_default();
            if shown.bind.as_ref() != Some(&bind) {
                out.push(Effect::Bind {
                    pane_id: pane.clone(),
                    thread_id: bind.0.clone(),
                    path: bind.1.clone(),
                });
                if shown.bind.as_ref().is_none_or(|(old, _)| *old != bind.0) {
                    // A prompt that was there before is not news
                    shown.prompt = prompt.clone();
                    shown.status = None;
                }
                shown.bind = Some(bind);
            }
            if status != ThreadStatus::NotLoaded && shown.status.as_ref() != Some(&status) {
                out.push(Effect::Status {
                    pane_id: pane.clone(),
                    status: status.clone(),
                    initial: shown.status.is_none(),
                });
                shown.status = Some(status);
            }
            if shown.prompt != prompt
                && let Some(text) = &prompt
            {
                out.push(Effect::Prompt {
                    pane_id: pane.clone(),
                    text: text.clone(),
                });
            }
            shown.prompt = prompt;
            if shown.compacting != compacting {
                out.push(Effect::Compaction {
                    pane_id: pane.clone(),
                    on: compacting,
                });
                shown.compacting = compacting;
            }
            if shown.dialog != dialog {
                out.push(Effect::Dialog {
                    pane_id: pane.clone(),
                    dialog: dialog.clone(),
                });
                shown.dialog = dialog;
            }
            if shown.facts != facts && !facts.is_empty() {
                out.push(Effect::Facts {
                    pane_id: pane.clone(),
                    facts: Box::new(facts.clone()),
                });
                shown.facts = facts;
            }
        }
        if self.rate_limits != self.rate_limits_shown && self.rate_limits.is_object() {
            self.rate_limits_shown = self.rate_limits.clone();
            out.push(Effect::RateLimits {
                snapshot: self.rate_limits.clone(),
            });
        }
        out
    }

    fn read(&mut self, id: &str, out: &mut Vec<Effect>) {
        if let Some(t) = self.threads.get_mut(id) {
            t.reading = true;
        }
        let (_, frame) = self.rpc(
            "thread/read",
            json!({"threadId": id, "includeTurns": false}),
            Some(Pending::Read(id.to_string())),
        );
        out.push(Effect::Send(frame));
    }

    /// The id of the open request's dialog of the pane's thread.
    pub fn dialog_id(&self, pane: &str) -> Option<&str> {
        let (thread_id, _) = self.thread_of(pane)?;
        self.approvals
            .iter()
            .find(|a| a.thread_id == *thread_id)?
            .dialog
            .id
            .as_deref()
    }

    /// Answers the open approval of the pane's thread. `Ok(None)` when the
    /// pane has none (use the keys), `Err` for an action that does not fit.
    pub fn respond(&mut self, pane: &str, action: &str) -> Result<Option<Vec<Effect>>, String> {
        let Some((thread_id, _)) = self.thread_of(pane) else {
            return Ok(None);
        };
        let thread_id = thread_id.clone();
        let Some(i) = self.approvals.iter().position(|a| a.thread_id == thread_id) else {
            return Ok(None);
        };
        let result = match self.approvals[i].answer(action) {
            Ok(r) => r,
            // `keys` and the like are for the TUI
            Err(e) if action.starts_with("option:") => return Err(e),
            Err(_) => return Ok(None),
        };
        Ok(Some(self.send_result(i, result)))
    }

    /// Answers all questions of the open request of the pane's thread.
    /// `Ok(None)` when the pane has no such request; `Err` (the request
    /// stays open) when the answers do not fit it.
    pub fn respond_answers(
        &mut self,
        pane: &str,
        given: &[QuestionAnswer],
    ) -> Result<Option<Vec<Effect>>, String> {
        let Some((thread_id, _)) = self.thread_of(pane) else {
            return Ok(None);
        };
        let thread_id = thread_id.clone();
        let Some(i) = self
            .approvals
            .iter()
            .position(|a| a.thread_id == thread_id && a.asks())
        else {
            return Ok(None);
        };
        let result = self.approvals[i].answer_questions(given)?;
        Ok(Some(self.send_result(i, result)))
    }

    fn send_result(&mut self, i: usize, result: Value) -> Vec<Effect> {
        let approval = self.approvals.remove(i);
        let mut out = vec![Effect::Send(
            json!({"id": approval.request_id, "result": result}),
        )];
        out.extend(self.finish());
        out
    }

    /// Plans a prompt: `turn/start` on an idle thread, `turn/steer` on a
    /// running turn.
    pub fn prompt(&mut self, pane: &str, text: &str) -> Plan {
        let Some((thread_id, t)) = self.thread_of(pane) else {
            return Plan::Fallback;
        };
        let (thread_id, status, turn) =
            (thread_id.clone(), t.status.clone(), t.active_turn.clone());
        if self.approvals.iter().any(|a| a.thread_id == thread_id) {
            return Plan::Refuse("an approval is open in the terminal".into());
        }
        // A slash command is the TUI's; this one has a call of its own
        if text.trim() == "/compact" && !status.is_active() {
            let (id, frame) =
                self.rpc("thread/compact/start", json!({"threadId": thread_id}), None);
            return Plan::Rpc(id, frame);
        }
        let input = json!([{"type": "text", "text": text, "text_elements": []}]);
        match (&status, turn) {
            (ThreadStatus::Idle | ThreadStatus::SystemError, _) => {
                let mut params = json!({"threadId": thread_id, "input": input});
                if let Some(model) = self.models.get(&thread_id) {
                    params["model"] = json!(model);
                }
                let (id, frame) = self.rpc("turn/start", params, None);
                Plan::Rpc(id, frame)
            }
            (ThreadStatus::Active { .. }, Some(turn)) => {
                let (id, frame) = self.rpc(
                    "turn/steer",
                    json!({"threadId": thread_id, "input": input, "expectedTurnId": turn}),
                    None,
                );
                Plan::Rpc(id, frame)
            }
            // A running turn we do not know the id of, or an unloaded thread
            _ => Plan::Fallback,
        }
    }

    /// The queued submissions of the pane's thread: `only` that one, else all, oldest first.
    /// Fails when a dialog is open or nothing (such) waits.
    pub fn queued_for_now(
        &self,
        pane: &str,
        only: Option<&str>,
    ) -> Option<Result<Vec<(String, Value)>, String>> {
        let (thread_id, t) = self.thread_of(pane)?;
        if self.approvals.iter().any(|a| a.thread_id == *thread_id) {
            return Some(Err("an approval is open in the terminal".into()));
        }
        let items = t.queue_items.iter();
        Some(Ok(items
            .filter(|(id, _)| only.is_none_or(|o| o == id))
            .cloned()
            .collect()))
    }

    /// Whether a turn of the pane's thread runs, which a prompt can be steered into.
    pub fn turn_runs(&self, pane: &str) -> bool {
        self.thread_of(pane)
            .is_some_and(|(_, t)| t.status.is_active())
    }

    /// Plans `thread/queue/start`: an idle thread takes a queued submission now.
    pub fn start_queued(&mut self, pane: &str, submission: &str) -> Plan {
        let Some((thread_id, _)) = self.thread_of(pane) else {
            return Plan::Fallback;
        };
        let params = json!({"threadId": thread_id, "queuedSubmissionId": submission});
        let (id, frame) = self.rpc("thread/queue/start", params, None);
        Plan::Rpc(id, frame)
    }

    /// Plans `thread/queue/delete`, before the submission is steered into the turn.
    pub fn delete_queued(&mut self, pane: &str, submission: &str) -> Plan {
        let Some((thread_id, _)) = self.thread_of(pane) else {
            return Plan::Fallback;
        };
        let params = json!({"threadId": thread_id, "queuedSubmissionId": submission});
        let (id, frame) = self.rpc("thread/queue/delete", params, None);
        Plan::Rpc(id, frame)
    }

    /// Plans `turn/steer` with what a queued submission held.
    pub fn steer_input(&mut self, pane: &str, input: &Value) -> Plan {
        let Some((thread_id, t)) = self.thread_of(pane) else {
            return Plan::Fallback;
        };
        let Some(turn) = t.active_turn.clone() else {
            return Plan::Refuse("which turn runs is not known".into());
        };
        let params = json!({"threadId": thread_id, "input": input, "expectedTurnId": turn});
        let (id, frame) = self.rpc("turn/steer", params, None);
        Plan::Rpc(id, frame)
    }

    /// Plans `thread/queue/add`: what could not be steered goes back into the queue.
    pub fn requeue(&mut self, pane: &str, client_id: &str, input: &Value) -> Plan {
        let Some((thread_id, _)) = self.thread_of(pane) else {
            return Plan::Fallback;
        };
        let params =
            json!({"threadId": thread_id, "clientUserMessageId": client_id, "input": input});
        let (id, frame) = self.rpc("thread/queue/add", params, None);
        Plan::Rpc(id, frame)
    }

    /// Plans `thread/settings/update` with another model for the pane's thread; the TUI follows.
    /// A server that does not know the call takes the model with the next turn started from here.
    pub fn set_model(&mut self, pane: &str, model: &str) -> Plan {
        let Some(thread_id) = self.bindings.get(pane).cloned() else {
            return Plan::Fallback;
        };
        self.models.insert(thread_id.clone(), model.to_string());
        let params = json!({"threadId": thread_id, "model": model});
        let (id, frame) = self.rpc("thread/settings/update", params, None);
        Plan::Rpc(id, frame)
    }

    /// Plans `thread/settings/update` with another reasoning effort for the pane's thread.
    pub fn set_effort(&mut self, pane: &str, effort: &str) -> Plan {
        let Some(thread_id) = self.bindings.get(pane) else {
            return Plan::Fallback;
        };
        let params = json!({"threadId": thread_id, "effort": effort});
        let (id, frame) = self.rpc("thread/settings/update", params, None);
        Plan::Rpc(id, frame)
    }

    /// The mode the pane's thread is in (see [`CodexSettings::permission_mode`]).
    pub fn mode(&self, pane: &str) -> Option<PermissionMode> {
        self.thread_of(pane)?.1.settings.permission_mode()
    }

    /// Plans `thread/settings/update` for `mode`, the inverse of
    /// [`CodexSettings::permission_mode`]. It applies from the next turn on.
    pub fn set_mode(&mut self, pane: &str, mode: PermissionMode) -> Plan {
        let Some((thread_id, t)) = self.thread_of(pane) else {
            return Plan::Fallback;
        };
        let (thread_id, now) = (thread_id.clone(), t.settings.clone());
        let mut params = json!({"threadId": thread_id});
        let planning = now.collaboration.as_deref() == Some("plan");
        if (mode == PermissionMode::Plan) != planning {
            let Some(model) = &now.model else {
                return Plan::Refuse("the thread's model is not known yet".into());
            };
            let name = if planning { "default" } else { "plan" };
            params["collaborationMode"] = json!({
                "mode": name,
                "settings": {"model": model, "reasoning_effort": now.effort,
                             "developer_instructions": null},
            });
        }
        let (approval, sandbox) = match mode {
            PermissionMode::Plan => (None, None),
            PermissionMode::BypassPermissions => (Some("never"), Some("dangerFullAccess")),
            PermissionMode::AcceptEdits => (Some("on-request"), Some("workspaceWrite")),
            PermissionMode::Default => (Some("untrusted"), Some("workspaceWrite")),
            PermissionMode::Auto => {
                return Plan::Refuse("Codex has no auto mode".into());
            }
        };
        if let Some(approval) = approval {
            params["approvalPolicy"] = json!(approval);
        }
        // The same kind of sandbox stays as it is: it may have writable roots of its own
        if let Some(kind) = sandbox
            && now.sandbox.as_deref() != Some(kind.to_lowercase().as_str())
        {
            params["sandboxPolicy"] = json!({"type": kind});
        }
        let (id, frame) = self.rpc("thread/settings/update", params, None);
        Plan::Rpc(id, frame)
    }

    /// Plans `turn/interrupt` for the running turn of the pane's thread.
    pub fn interrupt(&mut self, pane: &str) -> Plan {
        let Some((thread_id, t)) = self.thread_of(pane) else {
            return Plan::Fallback;
        };
        let (thread_id, turn) = (thread_id.clone(), t.active_turn.clone());
        match turn {
            Some(turn) => {
                let (id, frame) = self.rpc(
                    "turn/interrupt",
                    json!({"threadId": thread_id, "turnId": turn}),
                    None,
                );
                Plan::Rpc(id, frame)
            }
            None => Plan::Fallback,
        }
    }

    /// The thread a pane is bound to.
    pub fn bound_thread(&self, pane: &str) -> Option<&str> {
        self.bindings.get(pane).map(String::as_str)
    }
}

// ---------------------------------------------------------------------------
// Session state

/// The hook event that moves the registry's state machine the way `status`
/// does. Feeding the status through the hook path keeps one state machine
/// (tmux-agentbar's transitions, `done` versus `idle`) for both sources.
///
/// A change (`initial` false) always yields its event: the registry applies
/// it idempotently, and the pane's state in the registry may lag behind the
/// events just sent. The first status of a pane (`initial`) is compared with
/// the pane's `current` state, so that binding to an idle thread does not
/// turn a `done` session into `idle`; `None` when it would change nothing.
pub fn hook_for_status(
    status: &ThreadStatus,
    current: Option<&str>,
    initial: bool,
    thread_id: &str,
) -> Option<Value> {
    let differs = |state: &str| !initial || current != Some(state);
    let name = match status {
        ThreadStatus::NotLoaded => return None,
        s if s.is_waiting() => differs("waiting").then_some("PermissionRequest")?,
        ThreadStatus::Active { .. } => differs("working").then_some("PreToolUse")?,
        ThreadStatus::Idle if !initial => "Stop",
        ThreadStatus::Idle => match current {
            Some("working" | "waiting" | "error") => "Stop",
            None | Some("unknown") => "SessionStart",
            _ => return None,
        },
        ThreadStatus::SystemError => differs("error").then_some("StopFailure")?,
    };
    Some(json!({
        "hook_event_name": name,
        "session_id": thread_id,
        "origin": "codex-app-server",
    }))
}

/// The hook event for a prompt the thread started with.
pub fn hook_for_prompt(text: &str, thread_id: &str) -> Value {
    json!({
        "hook_event_name": "UserPromptSubmit",
        "session_id": thread_id,
        "prompt": text,
        "origin": "codex-app-server",
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(v: Value) -> String {
        v.to_string()
    }

    fn sent(effects: &[Effect]) -> Vec<&Value> {
        effects
            .iter()
            .filter_map(|e| match e {
                Effect::Send(v) => Some(v),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn parses_frames() {
        assert_eq!(
            parse_frame(r#"{"id":3,"result":{"a":1}}"#),
            Some(Incoming::Response {
                id: json!(3),
                result: Ok(json!({"a": 1}))
            })
        );
        assert_eq!(
            parse_frame(r#"{"id":3,"error":{"code":-32600,"message":"no rollout found"}}"#),
            Some(Incoming::Response {
                id: json!(3),
                result: Err(RpcError {
                    code: -32600,
                    message: "no rollout found".into()
                })
            })
        );
        assert!(matches!(
            parse_frame(r#"{"method":"item/fileChange/requestApproval","id":7,"params":{}}"#),
            Some(Incoming::Request { .. })
        ));
        assert!(matches!(
            parse_frame(r#"{"method":"thread/closed","params":{"threadId":"t"}}"#),
            Some(Incoming::Notification { .. })
        ));
        assert_eq!(parse_frame("nope"), None);
        assert_eq!(parse_frame("[]"), None);
    }

    #[test]
    fn codex_home_from_the_environment() {
        let env = b"PATH=/bin\0CODEX_HOME=/home/user/.config/codex\0HOME=/home/user\0";
        assert_eq!(
            home_from_environ(env),
            Some(PathBuf::from("/home/user/.config/codex"))
        );
        assert_eq!(
            home_from_environ(b"HOME=/home/user\0"),
            Some(PathBuf::from("/home/user/.codex"))
        );
        assert_eq!(home_from_environ(b"CODEX_HOME=\0"), None);
        assert_eq!(
            socket_path(Path::new("/h/.codex")),
            Path::new("/h/.codex/app-server-control/app-server-control.sock")
        );
    }

    #[test]
    fn status_parses_flags() {
        let s = |v: Value| ThreadStatus::parse(&v);
        assert_eq!(s(json!({"type": "idle"})), Some(ThreadStatus::Idle));
        assert_eq!(
            s(json!({"type": "active", "activeFlags": ["waitingOnApproval"]})),
            Some(ThreadStatus::Active {
                waiting_approval: true,
                waiting_input: false
            })
        );
        assert!(
            s(json!({"type": "active", "activeFlags": ["waitingOnUserInput"]}))
                .unwrap()
                .is_waiting()
        );
        assert!(
            !s(json!({"type": "active", "activeFlags": []}))
                .unwrap()
                .is_waiting()
        );
        assert_eq!(s(json!({"type": "future"})), None);
    }

    fn pane(id: &str, cwd: &str) -> PaneCand {
        PaneCand {
            pane_id: id.into(),
            cwd: cwd.into(),
            thread: None,
        }
    }

    fn running(id: &str, cwd: &str, thread: &str) -> PaneCand {
        PaneCand {
            thread: Some(thread.into()),
            ..pane(id, cwd)
        }
    }

    #[test]
    fn the_open_rollout_decides_over_the_directory() {
        // An old thread of the same directory is still loaded in the server
        let threads = [tref("old", "/p", 1), tref("new", "/p", 100)];
        let cur = HashMap::from([("%1".to_string(), "old".to_string())]);
        let panes = [running("%1", "/p", "new")];
        for now in [100, 101, 200, 300] {
            assert_eq!(assign_threads(&threads, &panes, &cur, now)["%1"], "new");
        }
        // A pane whose process is not seen yet is left to the directory
        let panes = [running("%1", "/p", "new"), pane("%2", "/p")];
        let a = assign_threads(&threads, &panes, &HashMap::new(), 200);
        assert_eq!((a["%1"].as_str(), a["%2"].as_str()), ("new", "old"));
        // A thread the server does not list yet binds nothing
        let a = assign_threads(&threads[..1], &[running("%1", "/p", "new")], &cur, 200);
        assert!(a.is_empty());
    }

    #[test]
    fn an_older_thread_never_takes_the_pane_back() {
        let threads = [tref("old", "/p", 1), tref("new", "/p", 100)];
        let panes = [pane("%1", "/p")];
        let mut cur = HashMap::from([("%1".to_string(), "old".to_string())]);
        for now in 104..120 {
            cur = assign_threads(&threads, &panes, &cur, now);
            assert_eq!(cur["%1"], "new", "at {now}");
        }
    }

    #[test]
    fn rollout_names_give_the_thread() {
        assert_eq!(
            thread_of_rollout_name(
                "rollout-2026-12-21T23-13-55-01a29aab-1df6-73e0-a743-0b9b22b106c8.jsonl"
            )
            .as_deref(),
            Some("01a29aab-1df6-73e0-a743-0b9b22b106c8")
        );
        assert_eq!(thread_of_rollout_name("rollout-x.jsonl"), None);
        assert_eq!(thread_of_rollout_name("history.jsonl"), None);
    }

    fn tref<'a>(id: &'a str, cwd: &'a str, seen_at: u64) -> ThreadRef<'a> {
        ThreadRef { id, cwd, seen_at }
    }

    #[test]
    fn assigns_threads_by_directory_only_when_unambiguous() {
        let none = HashMap::new();
        let a = assign_threads(
            &[tref("t1", "/p/a", 1)],
            &[pane("%1", "/p/a/"), pane("%2", "/p/b")],
            &none,
            10,
        );
        assert_eq!(a, HashMap::from([("%1".into(), "t1".into())]));

        // Two free panes in one directory: no guess
        let a = assign_threads(
            &[tref("t1", "/p/a", 1)],
            &[pane("%1", "/p/a"), pane("%2", "/p/a")],
            &none,
            10,
        );
        assert!(a.is_empty());

        // The second thread takes the pane that is still free
        let cur = HashMap::from([("%1".to_string(), "t1".to_string())]);
        let a = assign_threads(
            &[tref("t1", "/p/a", 1), tref("t2", "/p/a", 5)],
            &[pane("%1", "/p/a"), pane("%2", "/p/a")],
            &cur,
            6,
        );
        assert_eq!(a["%1"], "t1");
        assert_eq!(a["%2"], "t2");
    }

    #[test]
    fn a_new_thread_replaces_the_old_one_only_after_the_grace() {
        let cur = HashMap::from([("%1".to_string(), "old".to_string())]);
        let threads = [tref("old", "/p", 1), tref("new", "/p", 100)];
        let panes = [pane("%1", "/p")];
        // The pane of a second TUI may not be known yet
        assert_eq!(assign_threads(&threads, &panes, &cur, 101)["%1"], "old");
        assert_eq!(assign_threads(&threads, &panes, &cur, 104)["%1"], "new");
        // Once the second pane shows up the new thread goes there instead
        let panes = [pane("%1", "/p"), pane("%2", "/p")];
        let a = assign_threads(&threads, &panes, &cur, 101);
        assert_eq!((a["%1"].as_str(), a["%2"].as_str()), ("old", "new"));
    }

    #[test]
    fn a_closed_thread_or_gone_pane_drops_the_binding() {
        let cur = HashMap::from([("%1".to_string(), "t1".to_string())]);
        assert!(assign_threads(&[], &[pane("%1", "/p")], &cur, 1).is_empty());
        assert!(assign_threads(&[tref("t1", "/p", 0)], &[], &cur, 1).is_empty());
    }

    fn approval(method: &str, params: Value) -> Approval {
        parse_approval(&json!(0), method, &params).unwrap()
    }

    #[test]
    fn command_approval_becomes_a_dialog() {
        let a = approval(
            "item/commandExecution/requestApproval",
            json!({
                "kind": "command", "threadId": "t1", "turnId": "u1", "itemId": "i1",
                "reason": "needs to write", "command": "touch a.txt", "cwd": "/home/user/p",
                "proposedExecpolicyAmendment": ["touch", "a.txt"],
                "availableDecisions": [
                    "accept",
                    {"acceptWithExecpolicyAmendment": {"execpolicy_amendment": ["touch", "a.txt"]}},
                    "cancel"
                ],
            }),
        );
        assert_eq!(a.dialog.title.as_deref(), Some("Command"));
        assert_eq!(a.dialog.question, "Do you want to run this command?");
        assert_eq!(
            a.dialog.detail,
            ["touch a.txt", "in /home/user/p", "Reason: needs to write"]
        );
        let labels: Vec<&str> = a.dialog.options.iter().map(|o| o.label.as_str()).collect();
        assert_eq!(
            labels,
            [
                "Yes, proceed",
                "Yes, and don't ask again for commands that start with `touch a.txt`",
                "No, and tell Codex what to do differently"
            ]
        );
        let keys: Vec<&str> = a.dialog.options.iter().map(|o| o.key.as_str()).collect();
        assert_eq!(keys, ["1", "2", "3"]);
        assert!(a.dialog.options[0].selected && !a.dialog.options[1].selected);

        assert_eq!(a.answer("approve").unwrap(), json!({"decision": "accept"}));
        assert_eq!(
            a.answer("option:2").unwrap(),
            json!({"decision": {"acceptWithExecpolicyAmendment": {"execpolicy_amendment": ["touch", "a.txt"]}}})
        );
        // No decline offered: deny cancels
        assert_eq!(a.answer("deny").unwrap(), json!({"decision": "cancel"}));
        assert_eq!(a.answer("option:3").unwrap(), json!({"decision": "cancel"}));
        assert!(a.answer("option:4").is_err());
        assert!(a.answer("option:0").is_err());
        // escape cancels
        assert_eq!(a.answer("escape").unwrap(), json!({"decision": "cancel"}));
        assert!(a.answer("keys").is_err());
    }

    #[test]
    fn deny_prefers_decline() {
        let a = approval(
            "item/fileChange/requestApproval",
            json!({"threadId": "t1", "turnId": "u", "itemId": "i", "reason": "extra write access", "grantRoot": "/home/user/p"}),
        );
        assert_eq!(a.kind, ApprovalKind::FileChange);
        assert_eq!(a.dialog.title.as_deref(), Some("File changes"));
        assert_eq!(a.dialog.options.len(), 4);
        assert_eq!(a.answer("deny").unwrap(), json!({"decision": "decline"}));
        assert_eq!(a.answer("approve").unwrap(), json!({"decision": "accept"}));
        assert_eq!(
            a.answer("option:2").unwrap(),
            json!({"decision": "acceptForSession"})
        );
    }

    #[test]
    fn permissions_request_grants_what_was_asked() {
        let perms =
            json!({"network": {"enabled": true}, "fileSystem": {"write": ["/home/user/p"]}});
        let a = approval(
            "item/permissions/requestApproval",
            json!({"threadId": "t1", "turnId": "u", "itemId": "i", "cwd": "/home/user/p", "permissions": perms}),
        );
        assert_eq!(
            a.dialog.detail,
            ["in /home/user/p", "Network access", "Write /home/user/p"]
        );
        assert_eq!(
            a.answer("approve").unwrap(),
            json!({"permissions": perms, "scope": "turn"})
        );
        assert_eq!(
            a.answer("option:2").unwrap(),
            json!({"permissions": perms, "scope": "session"})
        );
        assert_eq!(
            a.answer("deny").unwrap(),
            json!({"permissions": {}, "scope": "turn"})
        );
    }

    #[test]
    fn other_server_requests_are_not_approvals() {
        assert!(
            parse_approval(
                &json!(1),
                "item/tool/requestUserInput",
                &json!({"threadId": "t"})
            )
            .is_none()
        );
        assert!(
            parse_approval(
                &json!(1),
                "item/commandExecution/requestApproval",
                &json!({})
            )
            .is_none()
        );
    }

    /// A connected core with one TUI thread `main` in `/home/user/src/project`.
    fn connected() -> ClientCore {
        let mut c = ClientCore::new();
        c.now = 100;
        c.set_panes(vec![pane("%3", "/home/user/src/project")]);
        let out = c.start();
        assert_eq!(sent(&out)[0]["method"], "initialize");
        assert_eq!(
            sent(&out)[0]["params"]["capabilities"]["experimentalApi"],
            true
        );
        let out = c.on_frame(&frame(
            json!({"id": 1, "result": {"codexHome": "/home/user/.config/codex"}}),
        ));
        let s = sent(&out);
        assert_eq!(s[0], &json!({"method": "initialized"}));
        assert_eq!(s[1]["method"], "thread/loaded/list");
        let out = c.on_frame(&frame(
            json!({"id": 2, "result": {"data": ["main"], "nextCursor": null}}),
        ));
        assert_eq!(sent(&out)[0]["method"], "thread/read");
        assert_eq!(sent(&out)[0]["params"]["threadId"], "main");
        assert_eq!(sent(&out)[1]["method"], "account/rateLimits/read");
        c
    }

    fn read_main(c: &mut ClientCore, id: u64, path: Value) -> Vec<Effect> {
        c.on_frame(&frame(json!({"id": id, "result": {"thread": {
            "id": "main", "cwd": "/home/user/src/project", "path": path, "ephemeral": false,
            "parentThreadId": null, "status": {"type": "idle"}, "name": null,
        }}})))
    }

    #[test]
    fn loaded_thread_is_read_bound_and_subscribed() {
        let mut c = connected();
        let out = read_main(&mut c, 3, json!(null));
        assert!(out.contains(&Effect::Bind {
            pane_id: "%3".into(),
            thread_id: "main".into(),
            path: None
        }));
        assert!(out.contains(&Effect::Status {
            pane_id: "%3".into(),
            status: ThreadStatus::Idle,
            initial: true
        }));
        let resume = sent(&out)[0].clone();
        assert_eq!(resume["method"], "thread/resume");
        assert_eq!(
            resume["params"],
            json!({"threadId": "main", "excludeTurns": true})
        );

        // No rollout before the first prompt: not subscribed, retried later
        let out = c.on_frame(&frame(json!({"id": resume["id"], "error": {"code": -32600, "message": "no rollout found for thread id main"}})));
        assert!(sent(&out).is_empty());
        c.now += 5;
        assert!(sent(&c.set_panes(vec![pane("%3", "/home/user/src/project")])).is_empty());

        // The first turn starts: try again at once, and learn the path
        let out = c.on_frame(&frame(json!({"method": "thread/status/changed", "params": {"threadId": "main", "status": {"type": "active", "activeFlags": []}}})));
        let resume = sent(&out)[0].clone();
        assert_eq!(resume["method"], "thread/resume");
        let out = c.on_frame(&frame(json!({"id": resume["id"], "result": {"thread": {
            "id": "main", "cwd": "/home/user/src/project", "path": "/home/user/.codex/sessions/rollout-main.jsonl",
            "status": {"type": "active", "activeFlags": []}}}})));
        assert!(out.contains(&Effect::Bind {
            pane_id: "%3".into(),
            thread_id: "main".into(),
            path: Some("/home/user/.codex/sessions/rollout-main.jsonl".into())
        }));
        // Subscribed: the queue and the background terminals are listed once
        let asked: Vec<&str> = sent(&out)
            .iter()
            .map(|f| f["method"].as_str().unwrap())
            .collect();
        assert_eq!(
            asked,
            ["thread/queue/list", "thread/backgroundTerminals/list"]
        );
    }

    fn facts_of(out: &[Effect]) -> Option<AgentFacts> {
        out.iter().rev().find_map(|e| match e {
            Effect::Facts { facts, .. } => Some((**facts).clone()),
            _ => None,
        })
    }

    fn method_ids(out: &[Effect], method: &str) -> Vec<Value> {
        sent(out)
            .iter()
            .filter(|f| f["method"] == method)
            .map(|f| f["id"].clone())
            .collect()
    }

    /// A subscribed main thread whose resume response carried settings.
    fn subscribed() -> (ClientCore, Vec<Effect>) {
        use crate::mode::PermissionMode;
        let mut c = connected();
        let out = read_main(&mut c, 3, json!("/r.jsonl"));
        let resume = sent(&out)[0].clone();
        let out = c.on_frame(&frame(json!({"id": resume["id"], "result": {
            "thread": {"id": "main", "cwd": "/home/user/src/project", "path": "/r.jsonl",
                       "status": {"type": "idle"}},
            "model": "gpt-test", "reasoningEffort": "high", "approvalPolicy": "on-request",
            "sandbox": {"type": "workspaceWrite", "networkAccess": false},
            "collaborationMode": {"mode": "default", "settings": {"model": "gpt-test"}}}})));
        let f = facts_of(&out).expect("settings are facts");
        assert_eq!(f.permission_mode, Some(PermissionMode::AcceptEdits));
        assert_eq!(f.model.as_deref(), Some("gpt-test"));
        assert_eq!(f.effort.as_deref(), Some("high"));
        assert_eq!(f.queue, None, "not listed yet");
        (c, out)
    }

    #[test]
    fn queue_and_terminals_are_listed_after_the_resume_and_follow_the_changes() {
        let (mut c, out) = subscribed();
        let q = method_ids(&out, "thread/queue/list")[0].clone();
        let t = method_ids(&out, "thread/backgroundTerminals/list")[0].clone();

        let out = c.on_frame(&frame(json!({"id": q, "result": {"data": [
            {"id": "s1", "clientUserMessageId": "c1", "input": [{"type": "text", "text": "and then?"}]},
            {"id": "s2", "clientUserMessageId": "c2", "input": []}], "nextCursor": null}})));
        let f = facts_of(&out).unwrap();
        assert_eq!(
            (f.queue, f.queued),
            (Some(2), vec!["and then?".to_string(), String::new()])
        );
        let out = c.on_frame(&frame(json!({"id": t, "result": {"data": [
            {"processId": "p1", "itemId": "i", "command": "sleep 600", "cwd": "/home/user"}]}})));
        let f = facts_of(&out).unwrap();
        assert_eq!(f.tasks.len(), 1);
        assert_eq!(f.tasks[0].label, "sleep 600");
        assert_eq!(f.tasks[0].started_at, 100_000);

        // The notification has no payload: the queue is listed again
        let out = c.on_frame(&frame(
            json!({"method": "thread/queue/changed", "params": {"threadId": "main"}}),
        ));
        let q = method_ids(&out, "thread/queue/list");
        assert_eq!(q.len(), 1);
        // Two changes while the list is in flight ask once more, not twice
        let out = c.on_frame(&frame(
            json!({"method": "thread/queue/changed", "params": {"threadId": "main"}}),
        ));
        assert!(method_ids(&out, "thread/queue/list").is_empty());
        let out = c.on_frame(&frame(json!({"id": q[0], "result": {"data": []}})));
        assert_eq!(facts_of(&out).unwrap().queue, Some(0));
        assert_eq!(method_ids(&out, "thread/queue/list").len(), 1);

        // A terminal that holds on is listed again after the refresh time only
        c.now += 10;
        let out = c.on_frame(&frame(json!({"method": "thread/name/updated", "params": {"threadId": "main", "threadName": "m"}})));
        assert!(method_ids(&out, "thread/backgroundTerminals/list").is_empty());
        c.now += 25;
        let out = c.on_frame(&frame(json!({"method": "thread/name/updated", "params": {"threadId": "main", "threadName": "m"}})));
        let t = method_ids(&out, "thread/backgroundTerminals/list");
        assert_eq!(t.len(), 1);
        let out = c.on_frame(&frame(json!({"id": t[0], "result": {"data": []}})));
        assert!(facts_of(&out).unwrap().tasks.is_empty());

        // A command that ended asks soon (once), and a finished turn too
        c.now += 1;
        let out = c.on_frame(&frame(json!({"method": "item/completed", "params": {
            "threadId": "main", "turnId": "u", "item": {"type": "commandExecution", "id": "i9"}}})));
        assert!(method_ids(&out, "thread/backgroundTerminals/list").is_empty());
        c.now += 2;
        let out = c.on_frame(&frame(json!({"method": "turn/completed", "params": {
            "threadId": "main", "turn": {"id": "u"}}})));
        assert_eq!(method_ids(&out, "thread/backgroundTerminals/list").len(), 1);
    }

    #[test]
    fn a_threads_name_is_not_lost() {
        let mut c = connected();
        let named = |name: &str| {
            frame(json!({"method": "thread/name/updated",
                "params": {"threadId": "main", "threadName": name}}))
        };
        // Before the thread itself is known, which then comes without a name
        c.on_frame(&named("Fix the\nparser"));
        let out = read_main(&mut c, 3, json!(null));
        assert_eq!(
            facts_of(&out).unwrap().title.as_deref(),
            Some("Fix the parser")
        );
        let out = c.on_frame(&named("Fix the lexer"));
        assert_eq!(
            facts_of(&out).unwrap().title.as_deref(),
            Some("Fix the lexer")
        );

        let (mut c, _) = subscribed();
        c.on_frame(&named("Fix the parser"));
        let out = c.on_frame(&named(""));
        assert_eq!(facts_of(&out).unwrap().title, None);
    }

    /// Built from the schema of codex 0.179 (`Thread.parentThreadId`, `agentRole`).
    #[test]
    fn child_threads_are_the_subagents_of_their_parent() {
        let (mut c, _) = subscribed();
        c.now = 1000;
        let out = c.on_frame(&frame(
            json!({"method": "thread/started", "params": {"thread": {
            "id": "kid", "parentThreadId": "main", "cwd": "/home/user/src/project",
            "path": "/home/user/.codex/sessions/rollout-kid.jsonl", "ephemeral": false,
            "agentRole": "explorer", "agentNickname": "Ada", "preview": "Find the\nparser",
            "createdAt": 990, "updatedAt": 995,
            "status": {"type": "active", "activeFlags": []}}}}),
        ));
        let tasks = facts_of(&out).unwrap().tasks;
        assert_eq!(tasks.len(), 1);
        assert_eq!(tasks[0].kind, TaskKind::Agent);
        assert_eq!(tasks[0].label, "Find the parser");
        assert_eq!(tasks[0].detail.as_deref(), Some("explorer"));
        assert_eq!(tasks[0].status, TaskStatus::Running);
        assert_eq!(tasks[0].started_at, 990_000);
        assert_eq!(tasks[0].transcript.as_deref(), Some("kid"));
        assert!(tasks[0].stream);
        // The pane still shows its own thread
        assert_eq!(c.bound_thread("%3"), Some("main"));

        c.now = 1010;
        let out = c.on_frame(&frame(json!({"method": "thread/status/changed",
            "params": {"threadId": "kid", "status": {"type": "idle"}}})));
        let tasks = facts_of(&out).unwrap().tasks;
        assert_eq!(tasks[0].status, TaskStatus::Completed);
        assert_eq!(tasks[0].ended_at, Some(1_010_000));
        // Closing it changes nothing: what it did can still be read
        c.now = 1020;
        c.on_frame(&frame(
            json!({"method": "thread/closed", "params": {"threadId": "kid"}}),
        ));
        assert_eq!(c.tasks_of("main", &c.threads["main"]), tasks);
        c.on_frame(&frame(
            json!({"method": "thread/closed", "params": {"threadId": "main"}}),
        ));
        assert!(c.threads.is_empty());
    }

    #[test]
    fn settings_and_token_updates_change_the_facts() {
        use crate::mode::PermissionMode;
        let (mut c, _) = subscribed();
        let out = c.on_frame(&frame(
            json!({"method": "thread/settings/updated", "params": {
            "threadId": "main", "threadSettings": {
                "model": "gpt-next", "modelProvider": "openai", "approvalPolicy": "never",
                "approvalsReviewer": "user", "cwd": "/home/user",
                "sandboxPolicy": {"type": "dangerFullAccess"}, "effort": "low",
                "collaborationMode": {"mode": "plan", "settings": {"model": "gpt-next"}}}}}),
        ));
        let f = facts_of(&out).unwrap();
        assert_eq!(f.permission_mode, Some(PermissionMode::Plan));
        assert_eq!(
            (f.model.as_deref(), f.effort.as_deref()),
            (Some("gpt-next"), Some("low"))
        );
        // The same again is no news
        let out = c.on_frame(&frame(
            json!({"method": "thread/settings/updated", "params": {
            "threadId": "main", "threadSettings": {"model": "gpt-next"}}}),
        ));
        assert!(facts_of(&out).is_none());

        let out = c.on_frame(&frame(
            json!({"method": "thread/tokenUsage/updated", "params": {
            "threadId": "main", "turnId": "u", "tokenUsage": {
                "total": {"inputTokens": 9, "cachedInputTokens": 0, "outputTokens": 1,
                          "reasoningOutputTokens": 0, "totalTokens": 10},
                "last": {"inputTokens": 9, "cachedInputTokens": 0, "outputTokens": 1,
                         "reasoningOutputTokens": 0, "totalTokens": 10},
                "modelContextWindow": 1000}}}),
        ));
        let tokens = facts_of(&out).unwrap().tokens.unwrap();
        assert_eq!(
            (tokens.total, tokens.context, tokens.window),
            (10, Some(10), Some(1000))
        );

        // Another thread's settings are not this pane's
        let out = c.on_frame(&frame(
            json!({"method": "thread/settings/updated", "params": {
            "threadId": "other", "threadSettings": {"model": "x"}}}),
        ));
        assert!(facts_of(&out).is_none());
    }

    #[test]
    fn saved_resets_are_read_with_the_limits_and_again_after_a_while() {
        let (mut c, _) = subscribed();
        let answer: Value = serde_json::from_str(include_str!(
            "../tests/fixtures/codex_appserver/reset-credits-0.180.json"
        ))
        .unwrap();
        let count = |out: &[Effect]| {
            out.iter().find_map(|e| match e {
                Effect::ResetCredits { credits } => credits["availableCount"].as_u64(),
                _ => None,
            })
        };
        let out = c.on_frame(&frame(json!({"id": 4, "result": answer})));
        assert_eq!(count(&out), Some(2));
        let update = frame(json!({"method": "account/rateLimits/updated", "params": {
            "rateLimits": {"limitId": "codex", "primary": {"usedPercent": 11}}}}));
        let reads = |out: &[Effect]| {
            let frames = sent(out);
            frames
                .iter()
                .filter(|f| f["method"] == "account/rateLimits/read")
                .count()
        };
        assert_eq!(reads(&c.on_frame(&update)), 0);
        c.now += RESETS_REFRESH;
        assert_eq!(reads(&c.on_frame(&update)), 1);
        assert_eq!(reads(&c.on_frame(&update)), 0);
        // One use, with the key that makes a repeat harmless
        let Plan::Rpc(_, used) = c.use_reset(Some("credit-soon"), "key") else {
            panic!("not planned");
        };
        assert_eq!(used["method"], "account/rateLimitResetCredit/consume");
        assert_eq!(
            used["params"],
            json!({"creditId": "credit-soon", "idempotencyKey": "key"})
        );
        assert_eq!(count(&c.limits_read(&answer)), Some(2));
    }

    #[test]
    fn rate_limits_are_read_once_and_merged_from_the_updates() {
        let (mut c, _) = subscribed();
        // Asked once, right after the thread list was read (ids: initialize 1,
        // thread list 2, thread read 3)
        let read_id = json!(4);
        let out = c.on_frame(&frame(json!({"id": read_id, "result": {"rateLimits": {
            "limitId": "codex",
            "primary": {"usedPercent": 10, "windowDurationMins": 300, "resetsAt": 1_797_773_194},
            "secondary": {"usedPercent": 20, "windowDurationMins": 10080, "resetsAt": 1_798_322_663}},
            "rateLimitsByLimitId": null}})));
        let snap = out.iter().find_map(|e| match e {
            Effect::RateLimits { snapshot } => Some(snapshot.clone()),
            _ => None,
        });
        assert_eq!(snap.unwrap()["secondary"]["usedPercent"], 20);
        // A sparse update keeps the other window; another bucket is ignored
        let out = c.on_frame(&frame(json!({"method": "account/rateLimits/updated", "params": {
            "rateLimits": {"limitId": "codex", "primary": {"usedPercent": 11, "windowDurationMins": 300, "resetsAt": 1_797_773_194}}}})));
        let snap = out.iter().find_map(|e| match e {
            Effect::RateLimits { snapshot } => Some(snapshot.clone()),
            _ => None,
        });
        let snap = snap.unwrap();
        assert_eq!(
            (
                snap["primary"]["usedPercent"].clone(),
                snap["secondary"]["usedPercent"].clone()
            ),
            (json!(11), json!(20))
        );
        let out = c.on_frame(&frame(
            json!({"method": "account/rateLimits/updated", "params": {
            "rateLimits": {"limitId": "codex_other", "primary": {"usedPercent": 99}}}}),
        ));
        assert!(!out.iter().any(|e| matches!(e, Effect::RateLimits { .. })));
    }

    #[test]
    fn a_lost_connection_clears_the_facts() {
        let (mut c, _) = subscribed();
        let out = c.disconnected();
        let f = facts_of(&out).expect("cleared");
        assert!(f.is_empty());
    }

    #[test]
    fn replays_recorded_frames() {
        let fixture =
            include_str!("../tests/fixtures/codex_appserver/codex-0.177.3-notifications.jsonl");
        let mut c = connected();
        // The helper (title) thread of the recording is ephemeral and never bound
        let mut effects = read_main(
            &mut c,
            3,
            json!("/home/user/.codex/sessions/rollout-main.jsonl"),
        );
        let resume_id = sent(&effects)[0]["id"].clone();
        effects.extend(c.on_frame(&frame(json!({"id": resume_id, "result": {"thread": {"id": "main", "cwd": "/home/user/src/project", "path": "/r.jsonl", "status": {"type": "idle"}}}}))));
        let mut timeline = Vec::new();
        for line in fixture.lines() {
            // The recording's TUI thread, under the id used here
            let line = line.replace("01a28952-fd85-7f31-beac-6e31cb7f25d9", "main");
            for e in c.on_frame(&line) {
                match e {
                    Effect::Status { status, .. } => timeline.push(format!("status {status:?}")),
                    Effect::Dialog {
                        dialog: Some(d), ..
                    } => timeline.push(format!("dialog {}", d.detail[0])),
                    Effect::Dialog { dialog: None, .. } => timeline.push("dialog closed".into()),
                    Effect::Prompt { text, .. } => timeline.push(format!("prompt {text}")),
                    Effect::Send(_)
                    | Effect::Bind { .. }
                    | Effect::Facts { .. }
                    | Effect::RateLimits { .. }
                    | Effect::ResetCredits { .. } => {}
                    other => panic!("unexpected {other:?}"),
                }
            }
        }
        let idle = "status Idle";
        let active = "status Active { waiting_approval: false, waiting_input: false }";
        let waiting = "status Active { waiting_approval: true, waiting_input: false }";
        let expected = [
            active,
            idle,
            active,
            "prompt RUN: touch approved.txt",
            waiting,
            "dialog /run/current-system/sw/bin/zsh -lc 'touch approved.txt'",
            "dialog closed",
            active,
            idle,
            active,
            "prompt RUN: touch tuifirst.txt",
            waiting,
            "dialog /run/current-system/sw/bin/zsh -lc 'touch tuifirst.txt'",
            "dialog closed",
            active,
            idle,
            active,
            "prompt ping from second client",
            idle,
        ];
        let got: Vec<&str> = timeline.iter().map(String::as_str).collect();
        assert_eq!(got, expected, "timeline: {timeline:#?}");
        // The recording's helper thread appeared and went away without a trace
        assert!(c.threads.len() == 1);
    }

    #[test]
    fn answering_an_approval_sends_the_decision_and_clears_the_dialog() {
        let mut c = connected();
        let out = read_main(&mut c, 3, json!("/r.jsonl"));
        let resume_id = sent(&out)[0]["id"].clone();
        c.on_frame(&frame(json!({"id": resume_id, "result": {"thread": {"id": "main", "cwd": "/home/user/src/project", "path": "/r.jsonl", "status": {"type": "idle"}}}})));
        let request = json!({"method": "item/commandExecution/requestApproval", "id": 7, "params": {
            "kind": "command", "threadId": "main", "turnId": "u1", "itemId": "i1", "command": "touch a", "cwd": "/home/user/src/project",
            "availableDecisions": ["accept", "cancel"]}});
        let out = c.on_frame(&frame(request.clone()));
        assert!(out.iter().any(|e| matches!(
            e,
            Effect::Dialog {
                dialog: Some(_),
                ..
            }
        )));
        assert!(out.contains(&Effect::Status {
            pane_id: "%3".into(),
            status: ThreadStatus::Active {
                waiting_approval: true,
                waiting_input: false
            },
            initial: false
        }));
        // The same request again changes nothing
        assert!(c.on_frame(&frame(request)).is_empty());

        // Not an answer for an approval: the keys
        assert_eq!(c.respond("%3", "keys"), Ok(None));
        assert!(c.respond("%3", "option:5").is_err());
        assert_eq!(c.respond("%9", "approve"), Ok(None));
        // A prompt waits for the approval
        assert!(matches!(c.prompt("%3", "hi"), Plan::Refuse(_)));

        let out = c.respond("%3", "deny").unwrap().unwrap();
        assert_eq!(
            sent(&out)[0],
            &json!({"id": 7, "result": {"decision": "cancel"}})
        );
        assert!(out.contains(&Effect::Dialog {
            pane_id: "%3".into(),
            dialog: None
        }));
        // Answered: nothing left to answer
        assert_eq!(c.respond("%3", "approve"), Ok(None));
    }

    #[test]
    fn the_tui_answering_first_withdraws_the_dialog() {
        let mut c = connected();
        let out = read_main(&mut c, 3, json!("/r.jsonl"));
        let resume_id = sent(&out)[0]["id"].clone();
        c.on_frame(&frame(json!({"id": resume_id, "result": {"thread": {"id": "main", "cwd": "/home/user/src/project", "path": "/r.jsonl", "status": {"type": "idle"}}}})));
        c.on_frame(&frame(json!({"method": "item/fileChange/requestApproval", "id": 4, "params": {"threadId": "main", "turnId": "u", "itemId": "i"}})));
        let out = c.on_frame(&frame(json!({"method": "serverRequest/resolved", "params": {"threadId": "main", "requestId": 4}})));
        assert!(out.contains(&Effect::Dialog {
            pane_id: "%3".into(),
            dialog: None
        }));
        assert_eq!(c.respond("%3", "approve"), Ok(None));
    }

    #[test]
    fn a_picked_model_rides_on_the_next_turns() {
        let mut c = connected();
        assert_eq!(c.set_model("%3", "gpt-x"), Plan::Fallback, "no thread yet");
        let out = read_main(&mut c, 3, json!("/r.jsonl"));
        let resume_id = sent(&out)[0]["id"].clone();
        c.on_frame(&frame(json!({"id": resume_id, "result": {"thread": {"id": "main", "cwd": "/home/user/src/project", "path": "/r.jsonl", "status": {"type": "idle"}}}})));
        let Plan::Rpc(_, f) = c.prompt("%3", "one") else {
            panic!("start")
        };
        assert!(f["params"].get("model").is_none(), "no override yet");
        let Plan::Rpc(_, update) = c.set_model("%3", "gpt-x") else {
            panic!("bound");
        };
        assert_eq!(update["method"], "thread/settings/update");
        assert_eq!(update["params"]["model"], "gpt-x");
        let Plan::Rpc(_, f) = c.prompt("%3", "two") else {
            panic!("start")
        };
        assert_eq!(f["params"]["model"], "gpt-x");
    }

    /// `%3` bound to the idle thread `main`, with these settings.
    fn bound(settings: Value) -> ClientCore {
        let mut c = connected();
        let out = read_main(&mut c, 3, json!("/r.jsonl"));
        let resume_id = sent(&out)[0]["id"].clone();
        c.on_frame(&frame(json!({"id": resume_id, "result": {"thread": {"id": "main", "cwd": "/home/user/src/project", "path": "/r.jsonl", "status": {"type": "idle"}}}})));
        c.on_frame(&frame(json!({"method": "thread/settings/updated",
            "params": {"threadId": "main", "threadSettings": settings}})));
        c
    }

    #[test]
    fn a_mode_is_set_through_the_threads_settings() {
        let start = json!({"model": "gpt-x", "effort": "low", "approvalPolicy": "on-request",
            "sandboxPolicy": {"type": "workspaceWrite", "writableRoots": ["/w"]}});
        for mode in [
            PermissionMode::Plan,
            PermissionMode::BypassPermissions,
            PermissionMode::Default,
            PermissionMode::AcceptEdits,
        ] {
            let mut c = bound(start.clone());
            assert_eq!(c.mode("%3"), Some(PermissionMode::AcceptEdits));
            let Plan::Rpc(_, f) = c.set_mode("%3", mode) else {
                panic!("{mode:?}")
            };
            assert_eq!(f["method"], "thread/settings/update");
            let p = &f["params"];
            // The user's own roots are not replaced by the same sandbox without them
            assert_eq!(
                p.get("sandboxPolicy").is_some(),
                mode == PermissionMode::BypassPermissions
            );
            // What the server then reports reads as that mode, and leaving it works too
            let mut now = start.clone();
            for key in ["approvalPolicy", "sandboxPolicy", "collaborationMode"] {
                if let Some(v) = p.get(key) {
                    now[key] = v.clone();
                }
            }
            c.on_frame(&frame(json!({"method": "thread/settings/updated",
                "params": {"threadId": "main", "threadSettings": now}})));
            assert_eq!(c.mode("%3"), Some(mode));
            if mode == PermissionMode::Plan {
                let Plan::Rpc(_, f) = c.set_mode("%3", PermissionMode::AcceptEdits) else {
                    panic!("leave plan")
                };
                assert_eq!(f["params"]["collaborationMode"]["mode"], "default");
                assert_eq!(
                    f["params"]["collaborationMode"]["settings"]["model"],
                    "gpt-x"
                );
            }
        }
        let mut c = bound(start);
        assert!(matches!(
            c.set_mode("%3", PermissionMode::Auto),
            Plan::Refuse(_)
        ));
        assert_eq!(c.set_mode("%9", PermissionMode::Plan), Plan::Fallback);
    }

    #[test]
    fn a_model_picked_in_the_tui_replaces_the_one_from_here() {
        let mut c = bound(json!({"model": "gpt-x"}));
        c.set_model("%3", "gpt-y");
        c.on_frame(&frame(json!({"method": "thread/settings/updated",
            "params": {"threadId": "main", "threadSettings": {"model": "gpt-z"}}})));
        let Plan::Rpc(_, f) = c.prompt("%3", "hi") else {
            panic!("start")
        };
        assert!(f["params"].get("model").is_none());
    }

    #[test]
    fn compaction_is_told_and_started() {
        let mut c = bound(json!({}));
        let Plan::Rpc(_, f) = c.prompt("%3", "/compact") else {
            panic!("start")
        };
        assert_eq!(f["method"], "thread/compact/start");
        let told = |out: Vec<Effect>| {
            out.into_iter().find_map(|e| match e {
                Effect::Compaction { on, .. } => Some(on),
                _ => None,
            })
        };
        let item = |method: &str| {
            frame(
                json!({"method": method, "params": {"threadId": "main", "turnId": "u1",
                "item": {"id": "i1", "type": "contextCompaction"}}}),
            )
        };
        assert_eq!(told(c.on_frame(&item("item/started"))), Some(true));
        assert_eq!(told(c.on_frame(&item("item/completed"))), Some(false));
        // One that never completes ends with its turn
        c.on_frame(&item("item/started"));
        let end = frame(json!({"method": "turn/completed",
            "params": {"threadId": "main", "turn": {"id": "u1"}}}));
        assert_eq!(told(c.on_frame(&end)), Some(false));
    }

    #[test]
    fn methods_of_a_newer_server_are_noted() {
        let mut c = bound(json!({}));
        assert_eq!(c.unknown_methods.len(), 0);
        for m in ["item/agentMessage/delta", "thread/teleported"] {
            c.on_frame(&frame(json!({"method": m, "params": {"threadId": "main"}})));
        }
        c.on_frame(&frame(
            json!({"id": 9, "method": "item/newKind/requestApproval",
            "params": {"threadId": "main"}}),
        ));
        let unknown: Vec<_> = c.unknown_methods.iter().map(String::as_str).collect();
        assert_eq!(
            unknown,
            ["item/newKind/requestApproval", "thread/teleported"]
        );
    }

    #[test]
    fn a_queued_prompt_is_steered_into_the_turn() {
        let (mut c, out) = subscribed();
        let q = method_ids(&out, "thread/queue/list")[0].clone();
        let out = c.on_frame(&frame(json!({"id": q, "result": {"data": [
            {"id": "s1", "clientUserMessageId": "c1", "input": [{"type": "text", "text": "one"}]},
            {"id": "s2", "clientUserMessageId": "c2", "input": [{"type": "text", "text": "two"}]}],
            "nextCursor": null}})));
        let f = facts_of(&out).unwrap();
        assert_eq!(f.queued_ids, [Some("s1".into()), Some("s2".into())]);
        assert_eq!(f.take_ids, f.queued_ids);
        let all = c.queued_for_now("%3", None).unwrap().unwrap();
        assert_eq!(all.len(), 2);
        let one = c.queued_for_now("%3", Some("s2")).unwrap().unwrap();
        assert_eq!(one[0].1, json!([{"type": "text", "text": "two"}]));
        assert!(c.queued_for_now("%9", None).is_none());

        assert!(!c.turn_runs("%3"));
        let Plan::Rpc(_, f) = c.start_queued("%3", "s2") else {
            panic!("start")
        };
        assert_eq!(f["method"], "thread/queue/start");
        assert_eq!(f["params"]["queuedSubmissionId"], "s2");

        c.on_frame(&frame(json!({"method": "thread/status/changed", "params": {"threadId": "main", "status": {"type": "active", "activeFlags": []}}})));
        c.on_frame(&frame(
            json!({"method": "turn/started", "params": {"threadId": "main", "turn": {"id": "u9"}}}),
        ));
        assert!(c.turn_runs("%3"));
        let Plan::Rpc(_, f) = c.delete_queued("%3", "s2") else {
            panic!("delete")
        };
        assert_eq!(f["method"], "thread/queue/delete");
        let Plan::Rpc(_, f) = c.steer_input("%3", &one[0].1) else {
            panic!("steer")
        };
        assert_eq!(f["method"], "turn/steer");
        assert_eq!(f["params"]["expectedTurnId"], "u9");
        assert_eq!(f["params"]["input"], one[0].1);
        let Plan::Rpc(_, f) = c.requeue("%3", "c2", &one[0].1) else {
            panic!("add")
        };
        assert_eq!(f["method"], "thread/queue/add");
    }

    #[test]
    fn prompts_start_or_steer_turns() {
        let mut c = connected();
        assert_eq!(c.prompt("%3", "x"), Plan::Fallback, "thread not known yet");
        let out = read_main(&mut c, 3, json!("/r.jsonl"));
        let resume_id = sent(&out)[0]["id"].clone();
        c.on_frame(&frame(json!({"id": resume_id, "result": {"thread": {"id": "main", "cwd": "/home/user/src/project", "path": "/r.jsonl", "status": {"type": "idle"}}}})));

        let Plan::Rpc(id, f) = c.prompt("%3", "ping") else {
            panic!("start")
        };
        assert_eq!(f["method"], "turn/start");
        assert_eq!(f["params"]["threadId"], "main");
        assert_eq!(
            f["params"]["input"],
            json!([{"type": "text", "text": "ping", "text_elements": []}])
        );
        assert_eq!(c.interrupt("%3"), Plan::Fallback, "no turn running");
        // The reply is for the caller
        let out = c.on_frame(&frame(json!({"id": id, "result": {"turn": {"id": "u9"}}})));
        assert_eq!(
            out,
            vec![Effect::Reply {
                id,
                result: Ok(json!({"turn": {"id": "u9"}}))
            }]
        );

        c.on_frame(&frame(json!({"method": "thread/status/changed", "params": {"threadId": "main", "status": {"type": "active", "activeFlags": []}}})));
        // Running, turn unknown (the TUI started it before we subscribed)
        assert_eq!(c.prompt("%3", "more"), Plan::Fallback);
        c.on_frame(&frame(
            json!({"method": "turn/started", "params": {"threadId": "main", "turn": {"id": "u9"}}}),
        ));
        let Plan::Rpc(_, f) = c.prompt("%3", "more") else {
            panic!("steer")
        };
        assert_eq!(f["method"], "turn/steer");
        assert_eq!(f["params"]["expectedTurnId"], "u9");
        let Plan::Rpc(_, f) = c.interrupt("%3") else {
            panic!("interrupt")
        };
        assert_eq!(f["method"], "turn/interrupt");
        assert_eq!(f["params"], json!({"threadId": "main", "turnId": "u9"}));
        c.on_frame(&frame(json!({"method": "turn/completed", "params": {"threadId": "main", "turn": {"id": "u9"}}})));
        assert_eq!(c.interrupt("%3"), Plan::Fallback);
        assert_eq!(c.prompt("%9", "x"), Plan::Fallback, "pane without a thread");
    }

    #[test]
    fn a_closed_thread_unbinds_its_pane() {
        let mut c = connected();
        read_main(&mut c, 3, json!("/r.jsonl"));
        assert_eq!(c.bound_thread("%3"), Some("main"));
        let out = c.on_frame(&frame(
            json!({"method": "thread/closed", "params": {"threadId": "main"}}),
        ));
        assert!(out.contains(&Effect::Unbind {
            pane_id: "%3".into()
        }));
        assert_eq!(c.bound_thread("%3"), None);
    }

    #[test]
    fn statuses_map_to_hook_events() {
        let name = |s: &ThreadStatus, cur: Option<&str>| {
            hook_for_status(s, cur, true, "t")
                .map(|v| v["hook_event_name"].as_str().unwrap().to_string())
        };
        let active = ThreadStatus::Active {
            waiting_approval: false,
            waiting_input: false,
        };
        let waiting = ThreadStatus::Active {
            waiting_approval: true,
            waiting_input: false,
        };
        assert_eq!(name(&active, Some("idle")).as_deref(), Some("PreToolUse"));
        assert_eq!(
            name(&active, Some("waiting")).as_deref(),
            Some("PreToolUse")
        );
        assert_eq!(name(&active, Some("working")), None);
        assert_eq!(
            name(&waiting, Some("working")).as_deref(),
            Some("PermissionRequest")
        );
        assert_eq!(name(&waiting, Some("waiting")), None);
        assert_eq!(
            name(&ThreadStatus::Idle, Some("working")).as_deref(),
            Some("Stop")
        );
        assert_eq!(
            name(&ThreadStatus::Idle, None).as_deref(),
            Some("SessionStart")
        );
        assert_eq!(name(&ThreadStatus::Idle, Some("done")), None);
        assert_eq!(name(&ThreadStatus::Idle, Some("idle")), None);
        assert_eq!(
            name(&ThreadStatus::SystemError, Some("working")).as_deref(),
            Some("StopFailure")
        );
        assert_eq!(name(&ThreadStatus::SystemError, Some("error")), None);
        assert_eq!(name(&ThreadStatus::NotLoaded, Some("working")), None);
        // A change is never compared with the state the registry may not have caught up with
        let change = |s: &ThreadStatus| {
            hook_for_status(s, Some("idle"), false, "t")
                .map(|v| v["hook_event_name"].as_str().unwrap().to_string())
        };
        assert_eq!(change(&ThreadStatus::Idle).as_deref(), Some("Stop"));
        assert_eq!(change(&active).as_deref(), Some("PreToolUse"));
        assert_eq!(change(&waiting).as_deref(), Some("PermissionRequest"));
        let v = hook_for_prompt("hi", "t");
        assert_eq!(
            (v["hook_event_name"].as_str(), v["prompt"].as_str()),
            (Some("UserPromptSubmit"), Some("hi"))
        );
    }

    fn request(method: &str, params: Value) -> Approval {
        parse_request(&json!(9), method, &params).unwrap()
    }

    fn pick(question: usize, keys: &[&str], text: Option<&str>) -> QuestionAnswer {
        QuestionAnswer {
            question,
            options: keys.iter().map(|k| k.to_string()).collect(),
            text: text.map(str::to_string),
        }
    }

    fn user_input() -> Approval {
        request(
            "item/tool/requestUserInput",
            json!({"threadId": "t1", "turnId": "u", "itemId": "i", "isBlocking": true, "questions": [
                {"id": "color", "header": "Color", "question": "Which color?", "isOther": true,
                 "options": [{"label": "Red", "description": "warm"}, {"label": "Blue", "description": "cold"}]},
                {"id": "strict", "header": "Strict", "question": "Strict mode?",
                 "options": [{"label": "Yes", "description": ""}, {"label": "No", "description": ""}]},
                {"id": "note", "header": "Note", "question": "Anything else?", "options": null}]}),
        )
    }

    #[test]
    fn user_input_becomes_questions() {
        let a = user_input();
        assert_eq!(a.kind, ApprovalKind::UserInput);
        let d = &a.dialog;
        assert_eq!(d.questions.len(), 3);
        assert_eq!(d.question, "Which color?");
        assert_eq!(d.questions[0].header.as_deref(), Some("Color"));
        assert!(!d.questions[0].multi_select);
        assert_eq!(d.questions[0].options[1].label, "Blue");
        assert_eq!(d.questions[0].options[1].description, "cold");
        assert_eq!(d.questions[0].options[1].key, "2");
        assert!(d.questions[2].options.is_empty());
        // The flat fields describe the first question
        assert_eq!(d.options.len(), 2);
        assert!(a.asks());
    }

    #[test]
    fn user_input_answers_map_ids_to_labels_and_notes() {
        let a = user_input();
        let given = [
            pick(0, &["2"], None),
            pick(1, &["1"], None),
            pick(2, &[], Some("ship it")),
        ];
        assert_eq!(
            a.answer_questions(&given).unwrap(),
            json!({"answers": {
                "color": {"answers": ["Blue"]},
                "strict": {"answers": ["Yes"]},
                "note": {"answers": ["user_note: ship it"]}}})
        );
        // Other is allowed on the first question only
        let other = [
            pick(0, &[], Some("green")),
            pick(1, &["2"], None),
            pick(2, &[], Some("x")),
        ];
        assert_eq!(
            a.answer_questions(&other).unwrap()["answers"]["color"],
            json!({"answers": ["user_note: green"]})
        );
        let bad = [
            pick(0, &["1"], None),
            pick(1, &[], Some("maybe")),
            pick(2, &[], Some("x")),
        ];
        assert!(a.answer_questions(&bad).is_err());
        assert!(a.answer_questions(&given[..2]).is_err());
        // Cancel and decline: no answers
        assert_eq!(a.answer("escape").unwrap(), json!({"answers": {}}));
        assert_eq!(a.answer("deny").unwrap(), json!({"answers": {}}));
        assert!(a.answer("option:1").is_err());
        assert!(a.answer("approve").is_err());
    }

    #[test]
    fn a_secret_question_stays_with_the_tui() {
        assert!(
            parse_request(
                &json!(1),
                "item/tool/requestUserInput",
                &json!({"threadId": "t1", "turnId": "u", "itemId": "i", "isBlocking": true,
                    "questions": [{"id": "k", "header": "Key", "question": "API key?", "isSecret": true}]})
            )
            .is_none()
        );
    }

    #[test]
    fn a_single_question_takes_option_n() {
        let a = request(
            "item/tool/requestUserInput",
            json!({"threadId": "t1", "turnId": "u", "itemId": "i", "isBlocking": true, "questions": [
                {"id": "q", "header": "H", "question": "Go?", "options": [{"label": "A", "description": ""}, {"label": "B", "description": ""}]}]}),
        );
        assert_eq!(
            a.answer("option:2").unwrap(),
            json!({"answers": {"q": {"answers": ["B"]}}})
        );
        assert!(a.answer("option:3").is_err());
    }

    fn form() -> Approval {
        request(
            "mcpServer/elicitation/request",
            json!({"serverName": "deploy", "threadId": "t1", "turnId": null, "mode": "form",
                "message": "Configure the deploy",
                "requestedSchema": {"type": "object", "required": ["env", "retries"], "properties": {
                    "env": {"type": "string", "title": "Environment", "enum": ["dev", "prod"], "enumNames": ["Development", "Production"]},
                    "dry": {"type": "boolean", "title": "Dry run"},
                    "regions": {"type": "array", "title": "Regions", "items": {"anyOf": [
                        {"const": "eu", "title": "Europe"}, {"const": "us", "title": "US"}]}},
                    "retries": {"type": "integer", "description": "How often"},
                    "tag": {"type": "string"}}}}),
        )
    }

    #[test]
    fn a_simple_elicitation_form_becomes_questions() {
        let a = form();
        assert_eq!(a.kind, ApprovalKind::Elicitation);
        assert_eq!(a.dialog.title.as_deref(), Some("MCP: deploy"));
        assert_eq!(a.dialog.question, "Configure the deploy");
        // Properties come in the order of the JSON object (sorted)
        let names: Vec<_> = a
            .dialog
            .questions
            .iter()
            .map(|q| q.header.clone().unwrap())
            .collect();
        assert_eq!(
            names,
            ["Dry run", "Environment", "Regions", "retries", "tag"]
        );
        let by = |h: &str| {
            a.dialog
                .questions
                .iter()
                .find(|q| q.header.as_deref() == Some(h))
                .unwrap()
        };
        assert_eq!(by("Environment").options[1].label, "Production");
        assert!(by("Regions").multi_select);
        assert_eq!(by("Regions").options[0].label, "Europe");
        assert_eq!(by("Dry run").options[0].label, "Yes");
        assert!(by("tag").options.is_empty());
        assert_eq!(by("retries").question, "How often");
    }

    #[test]
    fn elicitation_answers_become_typed_content() {
        let a = form();
        // Questions in order: dry, env, regions, retries, tag
        let given = [
            pick(0, &["2"], None),
            pick(1, &["2"], None),
            pick(2, &["1", "2"], None),
            pick(3, &[], Some("3")),
        ];
        assert_eq!(
            a.answer_questions(&given).unwrap(),
            json!({"action": "accept", "content": {
                "dry": false, "env": "prod", "regions": ["eu", "us"], "retries": 3}})
        );
        // The optional text may be given; required ones may not be left out
        let mut with_tag = given.to_vec();
        with_tag.push(pick(4, &[], Some("v1")));
        assert_eq!(
            a.answer_questions(&with_tag).unwrap()["content"]["tag"],
            json!("v1")
        );
        assert!(a.answer_questions(&given[..1]).is_err());
        assert!(
            a.answer_questions(&[
                pick(0, &["1"], None),
                pick(1, &["1"], None),
                pick(2, &["1"], None),
                pick(3, &[], Some("many")),
            ])
            .is_err()
        );
        // An enum takes no free text
        assert!(
            a.answer_questions(&[
                pick(0, &["1"], None),
                pick(1, &[], Some("staging")),
                pick(2, &["1"], None),
                pick(3, &[], Some("1")),
            ])
            .is_err()
        );
        assert_eq!(a.answer("deny").unwrap(), json!({"action": "decline"}));
        assert_eq!(a.answer("escape").unwrap(), json!({"action": "cancel"}));
    }

    #[test]
    fn other_elicitation_forms_are_one_free_text_question() {
        for params in [
            json!({"serverName": "s", "threadId": "t1", "mode": "openai/form", "message": "Fill in",
                "requestedSchema": {"anything": true}}),
            json!({"serverName": "s", "threadId": "t1", "mode": "form", "message": "Fill in",
                "requestedSchema": {"type": "object", "properties": {"x": {"type": "object"}}}}),
        ] {
            let a = request("mcpServer/elicitation/request", params);
            assert_eq!(a.dialog.questions.len(), 1);
            assert!(a.dialog.questions[0].options.is_empty());
            assert_eq!(
                a.answer_questions(&[pick(0, &[], Some(r#"{"x": 1}"#))])
                    .unwrap(),
                json!({"action": "accept", "content": {"x": 1}})
            );
            assert!(a.answer_questions(&[pick(0, &[], Some("plain"))]).is_err());
            assert_eq!(a.answer("escape").unwrap(), json!({"action": "cancel"}));
        }
    }

    #[test]
    fn a_url_elicitation_asks_to_continue() {
        let a = request(
            "mcpServer/elicitation/request",
            json!({"serverName": "s", "threadId": "t1", "mode": "url", "message": "Sign in",
                "elicitationId": "e1", "url": "https://example.com/auth"}),
        );
        assert!(!a.asks());
        assert_eq!(a.dialog.detail, ["https://example.com/auth"]);
        assert_eq!(a.answer("approve").unwrap(), json!({"action": "accept"}));
        assert_eq!(a.answer("deny").unwrap(), json!({"action": "decline"}));
        assert_eq!(a.answer("escape").unwrap(), json!({"action": "cancel"}));
        assert_eq!(a.answer("option:3").unwrap(), json!({"action": "cancel"}));
    }

    #[test]
    fn answering_questions_through_the_core() {
        let mut c = connected();
        let out = read_main(&mut c, 3, json!("/r.jsonl"));
        let resume_id = sent(&out)[0]["id"].clone();
        c.on_frame(&frame(json!({"id": resume_id, "result": {"thread": {"id": "main", "cwd": "/home/user/src/project", "path": "/r.jsonl", "status": {"type": "idle"}}}})));
        let out = c.on_frame(&frame(json!({"method": "item/tool/requestUserInput", "id": 11, "params": {
            "threadId": "main", "turnId": "u", "itemId": "i", "isBlocking": true,
            "questions": [{"id": "q", "header": "H", "question": "Go?",
                "options": [{"label": "A", "description": ""}, {"label": "B", "description": ""}]}]}})));
        let dialog = out
            .iter()
            .find_map(|e| match e {
                Effect::Dialog {
                    dialog: Some(d), ..
                } => Some(d.clone()),
                _ => None,
            })
            .unwrap();
        assert_eq!(dialog.questions.len(), 1);
        // The thread waits for input, not for an approval
        assert!(out.contains(&Effect::Status {
            pane_id: "%3".into(),
            status: ThreadStatus::Active {
                waiting_approval: false,
                waiting_input: true
            },
            initial: false
        }));
        // A refused answer keeps the request
        assert!(c.respond_answers("%3", &[pick(0, &["7"], None)]).is_err());
        assert_eq!(c.respond_answers("%9", &[pick(0, &["1"], None)]), Ok(None));
        let out = c
            .respond_answers("%3", &[pick(0, &["2"], None)])
            .unwrap()
            .unwrap();
        assert_eq!(
            sent(&out)[0],
            &json!({"id": 11, "result": {"answers": {"q": {"answers": ["B"]}}}})
        );
        assert!(out.contains(&Effect::Dialog {
            pane_id: "%3".into(),
            dialog: None
        }));
        assert_eq!(c.respond_answers("%3", &[pick(0, &["1"], None)]), Ok(None));
    }

    #[test]
    fn escape_cancels_an_open_request() {
        let mut c = connected();
        let out = read_main(&mut c, 3, json!("/r.jsonl"));
        let resume_id = sent(&out)[0]["id"].clone();
        c.on_frame(&frame(json!({"id": resume_id, "result": {"thread": {"id": "main", "cwd": "/home/user/src/project", "path": "/r.jsonl", "status": {"type": "idle"}}}})));
        c.on_frame(&frame(
            json!({"method": "mcpServer/elicitation/request", "id": 12, "params": {
            "serverName": "s", "threadId": "main", "mode": "url", "message": "Sign in",
            "elicitationId": "e", "url": "https://example.com"}}),
        ));
        let out = c.respond("%3", "escape").unwrap().unwrap();
        assert_eq!(
            sent(&out)[0],
            &json!({"id": 12, "result": {"action": "cancel"}})
        );
    }
}
