//! What a session is doing besides its chat: the model it answers with and
//! the background commands, monitors and subagents it has started.
//!
//! [`ActivityFold`] reads the raw records of a transcript, one at a time, and
//! is fed by the [`TranscriptParser`](crate::transcript::TranscriptParser)
//! that already walks every record, so nothing is parsed twice and a snapshot
//! never needs a re-read.
//!
//! Claude Code writes, in the main transcript of a session:
//!
//! - `assistant` records with `message.model` (the model of the last one is
//!   the session's model);
//! - `tool_use` blocks of `Bash` with `input.run_in_background`, of `Agent`
//!   (or `Task`) and of `Monitor`; their `tool_result` records carry the id
//!   the task is known by (`toolUseResult.backgroundTaskId`, `agentId` or
//!   `taskId`) and, for an `Agent`, whether it was launched asynchronously
//!   (`status: "async_launched"`) or finished (a synchronous call);
//! - `user` records of origin `task-notification` with a
//!   `<task-notification>` block (`task-id`, `tool-use-id`, `status`,
//!   `summary`) when a background task or an async agent ends. A monitor's
//!   events are notifications without a `status`; they do not end it;
//! - `TaskStop` tool calls, whose successful result kills a task.
//!
//! Claude artifacts (the `claude-artifacts` MCP tools) are folded the same
//! way: a `tool_use` of a tool whose name ends in `create_from_type`,
//! `publish_version`, `publish_files`, `edit_version`, `copy_file` or
//! `delete_artifact` is remembered until its `tool_result`, whose text is JSON
//! with `slug`, `url`, `title`, `version`, `updated_at`. The list is deduped by
//! slug, keeps the latest title and timestamp, and drops deleted artifacts.
//!
//! Codex names its model in the `turn_context` records, OpenCode in the
//! message data and agy in each `PLANNER_RESPONSE` step (`model`, the id
//! `agy models` lists, e.g. `gemini-4-neon-high`). The tasks of Codex and
//! OpenCode come with the facts of their servers.
//!
//! agy writes, in the transcript of a conversation:
//!
//! - `PLANNER_RESPONSE` steps with `tool_calls`; the result of call `n` of step
//!   `i` is step `i + 1 + n`. The arguments are JSON in strings;
//! - a `GENERIC` step with the status `RUNNING` for a `run_command` that goes on
//!   in the background or a timer (`schedule`), naming its task id and log;
//! - the result of `invoke_subagent`, which names the subagent's conversation and
//!   its transcript;
//! - `SYSTEM_MESSAGE` steps with a `[Message]` whose `sender` is the task or the
//!   subagent: that it finished (with the exit code) or was canceled, or what
//!   the subagent reports when it is done. `send_message` puts one back to work.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::facts::{CodexSettings, codex_tokens};

const DETAIL_SEP: &str = " · ";

/// How many finished tasks a session keeps; running ones are all kept.
pub const KEEP_FINISHED: usize = 20;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TaskKind {
    /// A command started in the background.
    Shell,
    /// A monitor (a watched command whose output lines are events).
    Monitor,
    /// A subagent.
    Agent,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TaskStatus {
    Running,
    Completed,
    Failed,
    Killed,
}

/// One background task of a session, as the wire shows it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Task {
    /// The id of the tool call that started it.
    pub id: String,
    pub kind: TaskKind,
    /// The command or the description, shortened.
    pub label: String,
    /// A subagent's type and model.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    pub status: TaskStatus,
    /// Unix milliseconds.
    pub started_at: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended_at: Option<u64>,
    /// For a subagent: the id its transcript is read by
    /// (`GET /v1/sessions/{id}/tasks/{transcript}/items`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transcript: Option<String>,
    /// What it does can be watched (`GET /v1/sessions/{id}/tasks/{task}/stream`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub stream: bool,
    /// Where a command's output or a Codex subagent's rollout is. Only the
    /// daemon reads it, so it never goes on the wire.
    #[serde(skip)]
    pub file: Option<PathBuf>,
}

impl Task {
    /// A task that runs, of which nothing more is known.
    pub fn running(id: &str, kind: TaskKind, label: String, started_at: u64) -> Self {
        Self {
            id: id.to_string(),
            kind,
            label,
            detail: None,
            status: TaskStatus::Running,
            started_at,
            ended_at: None,
            transcript: None,
            stream: false,
            file: None,
        }
    }

    /// The same with a file to follow.
    pub fn with_file(mut self, file: Option<PathBuf>) -> Self {
        self.stream = file.is_some();
        self.file = file;
        self
    }
}

/// Orders by start and keeps what runs and the latest [`KEEP_FINISHED`] others.
pub fn keep_latest(tasks: &mut Vec<Task>) {
    tasks.sort_by(|a, b| (a.started_at, &a.id).cmp(&(b.started_at, &b.id)));
    let ended = |t: &Task| t.status != TaskStatus::Running;
    let mut drop = tasks
        .iter()
        .filter(|t| ended(t))
        .count()
        .saturating_sub(KEEP_FINISHED);
    tasks.retain(|t| {
        let gone = drop > 0 && ended(t);
        drop -= usize::from(gone);
        !gone
    });
}

/// Ends the tasks that were left running by an earlier process of the agent.
pub fn end_before(tasks: &mut [Task], started: u64) {
    for task in tasks {
        if task.status == TaskStatus::Running && task.started_at < started {
            task.status = TaskStatus::Killed;
            task.ended_at = Some(started);
        }
    }
}

/// The output file Claude names in the result of a background command:
/// `<somewhere>/tasks/<task id>.output`. Anything else is not taken for one.
fn output_file(result: &Value, task_id: &str) -> Option<PathBuf> {
    let path = ["backgroundOutputPath", "outputFile"]
        .iter()
        .find_map(|k| result.get(*k).and_then(Value::as_str))
        .map(Path::new)?;
    let named = path.file_name()?.to_str()? == format!("{task_id}.output");
    let tasks = path.parent()?.file_name()?.to_str()? == "tasks";
    let plain = path
        .components()
        .all(|c| !matches!(c, std::path::Component::ParentDir));
    (path.is_absolute() && plain && named && tasks).then(|| path.to_path_buf())
}

/// How many artifacts a session keeps (the most recently updated).
pub const KEEP_ARTIFACTS: usize = 50;

/// A Claude artifact the conversation created or updated, as the wire shows it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Artifact {
    /// `https://claude.ai/artifact/<id>`.
    pub url: String,
    pub title: String,
    pub slug: String,
    /// The artifact type's title (`Design`), when the create call told.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    /// Unix milliseconds of the latest create or update.
    pub updated_at: u64,
    /// Whether the conversation created it (else it only updated it).
    pub created: bool,
}

/// The model, the tasks, the artifacts and the conversation title of a session.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Activity {
    pub model: Option<String>,
    /// Agent-generated or user-set conversation title (Claude `custom-title` /
    /// `ai-title` / `summary`, Codex `thread_name`, OpenCode `session.title`,
    /// agy `conversation_summaries.title`). Outranks the first user prompt.
    pub title: Option<String>,
    /// Claude: the title of the last `custom-title`: the user's (`/rename`), or one a hook set
    /// (`sessionTitle`). The transcript does not tell which.
    pub custom_title: Option<String>,
    /// Claude: the title it made up itself (`ai-title`, else `summary`), also when a
    /// `custom-title` outranks it.
    pub ai_title: Option<String>,
    /// Codex: the permission mode its approval policy and sandbox amount to,
    /// the effort and the token counts, from the rollout's `turn_context`,
    /// `thread_settings_applied` and `token_count` records. The app-server's
    /// facts replace them while it is attached.
    pub permission_mode: Option<crate::mode::PermissionMode>,
    pub effort: Option<String>,
    pub tokens: Option<crate::facts::TokenInfo>,
    pub tasks: Vec<Task>,
    pub artifacts: Vec<Artifact>,
    /// Codex: the last turn ended with this error (the rollout's `task_complete`), and no turn
    /// started since. No hook tells: `Stop` only fires for a turn that ended well.
    pub failed_turn: Option<FailedTurn>,
}

/// A turn that ended with an error.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FailedTurn {
    /// Unix seconds.
    pub at: u64,
    /// The agent's words.
    pub text: String,
    /// The account's usage limit was the reason.
    pub usage_limit: bool,
}

impl FailedTurn {
    fn from_codex(record: &Value) -> Option<Self> {
        let error = record.pointer("/payload/error").filter(|e| e.is_object())?;
        Some(Self {
            at: parse_rfc3339_ms(record.get("timestamp")?.as_str()?)? / 1000,
            text: error
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("Error")
                .trim()
                .to_string(),
            usage_limit: error.get("codex_error_info").and_then(Value::as_str)
                == Some("usage_limit_exceeded"),
        })
    }

    /// When the limit ends (Unix seconds), from Codex's words: `try again at 3:42 AM.` or, on
    /// another day, `try again at Dec 23rd, 2026 3:42 AM.`, in local time (`utc_offset`, seconds).
    pub fn resets_at(&self, utc_offset: i64) -> Option<u64> {
        let (_, when) = self.text.rsplit_once("try again at ")?;
        let when = when.trim().trim_end_matches('.');
        let (rest, half) = when.rsplit_once(' ')?;
        let (date, clock) = match rest.rsplit_once(' ') {
            Some((date, clock)) => (Some(date), clock),
            None => (None, rest),
        };
        let (hour, minute) = clock.split_once(':')?;
        let (hour, minute): (i64, i64) = (hour.parse().ok()?, minute.parse().ok()?);
        if !(1..=12).contains(&hour) || !(0..60).contains(&minute) {
            return None;
        }
        let hour = hour % 12
            + match half {
                "AM" => 0,
                "PM" => 12,
                _ => return None,
            };
        let clock = hour * 3600 + minute * 60;
        let local = i64::try_from(self.at).ok()? + utc_offset;
        let end = match date {
            Some(date) => midnight(date)? + clock,
            None => {
                let today = local - local.rem_euclid(86_400) + clock;
                if today >= local {
                    today
                } else {
                    today + 86_400
                }
            }
        };
        u64::try_from(end - utc_offset).ok()
    }
}

/// `Dec 23rd, 2026` as Unix seconds, taken as UTC.
fn midnight(date: &str) -> Option<i64> {
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let mut words = date.split_whitespace();
    let name = words.next()?;
    let month = MONTHS.iter().position(|m| name.starts_with(m))? + 1;
    let day: u32 = words
        .next()?
        .trim_end_matches(|c: char| !c.is_ascii_digit())
        .parse()
        .ok()?;
    let year: u32 = words.next()?.parse().ok()?;
    let ms = parse_rfc3339_ms(&format!("{year:04}-{month:02}-{day:02}T00:00:00Z"))?;
    i64::try_from(ms / 1000).ok()
}

const ARTIFACT_OPS: [&str; 6] = [
    "create_from_type",
    "publish_version",
    "publish_files",
    "edit_version",
    "copy_file",
    "delete_artifact",
];

/// An artifact tool call whose result has not arrived yet.
#[derive(Clone)]
struct ArtifactCall {
    op: &'static str,
    title: Option<String>,
    slug: Option<String>,
}

/// A tool call whose result has not arrived yet.
#[derive(Clone)]
struct Pending {
    name: String,
    label: String,
    detail: Option<String>,
    started_at: u64,
}

/// Folds transcript records into an [`Activity`].
#[derive(Clone, Default)]
pub struct ActivityFold {
    activity: Activity,
    pending: HashMap<String, Pending>,
    /// The ids the harness names a task by (agent id, background task id)
    /// to the id of its tool call.
    aliases: HashMap<String, String>,
    /// `TaskStop` calls in flight, to the id of the task they stop.
    stops: HashMap<String, String>,
    /// Artifact tool calls in flight.
    artifact_calls: HashMap<String, ArtifactCall>,
    /// Codex: the settings the rollout last stated, merged.
    codex_settings: CodexSettings,
    /// agy: the tool calls of the last step that had any, by the step of their result.
    agy_calls: HashMap<u64, (String, Value)>,
    /// agy: the task that the last record ended.
    agy_ended: Option<(Task, Option<i32>)>,
    /// True once an `ai-title` has been seen (outranks `summary`).
    title_ai: bool,
}

fn clean_title(raw: &str) -> Option<String> {
    let cleaned = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    (!cleaned.is_empty()).then_some(cleaned)
}

impl ActivityFold {
    pub fn snapshot(&self) -> Activity {
        self.activity.clone()
    }

    pub fn activity(&self) -> &Activity {
        &self.activity
    }

    /// Sets the conversation title from an external agent store (e.g. Codex
    /// `session_index.jsonl`, OpenCode `opencode.db`, agy `conversation_summaries.db`).
    pub fn set_title(&mut self, raw: &str) {
        if let Some(title) = clean_title(raw) {
            self.activity.title = Some(title);
        }
    }

    fn set_ai_title(&mut self, title: String) {
        if self.activity.custom_title.is_none() {
            self.activity.title = Some(title.clone());
        }
        self.activity.ai_title = Some(title);
    }

    /// Reads one record of a Claude Code transcript.
    pub fn observe_claude(&mut self, v: &Value) {
        if v.get("isSidechain").and_then(Value::as_bool) == Some(true) {
            return;
        }
        let ts = v
            .get("timestamp")
            .and_then(Value::as_str)
            .and_then(parse_rfc3339_ms)
            .unwrap_or(0);
        match v.get("type").and_then(Value::as_str) {
            Some("custom-title") => {
                if let Some(t) = v
                    .get("customTitle")
                    .and_then(Value::as_str)
                    .and_then(clean_title)
                {
                    self.activity.title = Some(t.clone());
                    self.activity.custom_title = Some(t);
                }
            }
            Some("ai-title") => {
                if let Some(t) = v
                    .get("aiTitle")
                    .and_then(Value::as_str)
                    .and_then(clean_title)
                {
                    self.title_ai = true;
                    self.set_ai_title(t);
                }
            }
            Some("summary") if !self.title_ai => {
                if let Some(t) = v
                    .get("summary")
                    .and_then(Value::as_str)
                    .and_then(clean_title)
                {
                    self.set_ai_title(t);
                }
            }
            Some("assistant") => self.claude_assistant(v, ts),
            Some("user") => self.claude_user(v, ts),
            // A notification that arrives while a turn runs is absorbed into it and kept
            // as an attachment (`queued_command`), not as a `user` record.
            Some("attachment") => {
                if v.pointer("/attachment/type").and_then(Value::as_str) == Some("task_status") {
                    self.task_status(&v["attachment"], ts);
                }
                if let Some(prompt) = v.pointer("/attachment/prompt") {
                    if let Some(text) = prompt.as_str() {
                        self.notification(text, ts);
                    } else if let Some(blocks) = prompt.as_array() {
                        for b in blocks {
                            if let Some(t) = b.get("text").and_then(Value::as_str) {
                                self.notification(t, ts);
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    }

    /// Reads one record of a Codex rollout.
    pub fn observe_codex(&mut self, v: &Value) {
        let payload = v.get("payload").unwrap_or(&Value::Null);
        let settings = match v.get("type").and_then(Value::as_str) {
            Some("turn_context") => Some(payload),
            Some("event_msg") => match payload.get("type").and_then(Value::as_str) {
                Some("thread_settings_applied") => payload.get("thread_settings"),
                Some("token_count") => {
                    if let Some(tokens) = payload.get("info").and_then(codex_tokens) {
                        self.activity.tokens = Some(tokens);
                    }
                    None
                }
                Some("task_started" | "turn_started") => {
                    self.activity.failed_turn = None;
                    None
                }
                Some("task_complete" | "turn_complete") => {
                    self.activity.failed_turn = FailedTurn::from_codex(v);
                    None
                }
                _ => None,
            },
            _ => None,
        };
        let Some(settings) = settings else { return };
        let parsed = CodexSettings::from_value(settings);
        if let Some(model) = parsed.model.as_deref().filter(|m| !m.is_empty()) {
            self.set_model(model);
        }
        self.codex_settings.merge(parsed);
        self.activity.permission_mode = self.codex_settings.permission_mode();
        self.activity.effort = self.codex_settings.effort.clone();
    }

    /// Reads one message row of an OpenCode database.
    pub fn observe_opencode(&mut self, msg: &Value) {
        let model = msg
            .get("modelID")
            .or_else(|| msg.pointer("/model/modelID"))
            .and_then(Value::as_str)
            .filter(|m| !m.is_empty());
        if let Some(model) = model {
            self.set_model(model);
        }
    }

    /// Reads one step of an agy transcript: a `PLANNER_RESPONSE` names the model that answered
    /// (the id `agy models` lists; its last word is the effort, `gemini-4-neon-high`) and counts
    /// the tokens of that call. What the call put into the context is its fresh input plus the
    /// cached prefix it read; agy states no window size, so there is no percentage, and no cost.
    pub fn observe_agy(&mut self, v: &Value) {
        self.agy_ended = None;
        match v.get("type").and_then(Value::as_str) {
            Some("PLANNER_RESPONSE") => self.agy_calls(v),
            Some("GENERIC") => return self.agy_result(v),
            Some("SYSTEM_MESSAGE") => return self.agy_message(v),
            _ => return,
        }
        if let Some(model) = v
            .get("model")
            .and_then(Value::as_str)
            .filter(|m| !m.is_empty())
        {
            self.set_model(model);
            self.activity.effort = agy_effort(model).map(str::to_string);
        }
        if v.get("status").and_then(Value::as_str) == Some("DONE") {
            let count = |k: &str| v.get(k).and_then(Value::as_u64).unwrap_or(0);
            let context = count("input_tokens") + count("cache_read_tokens");
            if context > 0 {
                let mut tokens = self.activity.tokens.take().unwrap_or_default();
                tokens.context = Some(context);
                self.activity.tokens = Some(tokens);
            }
        }
    }

    /// The task that the last observed record of agy ended, with a command's exit code.
    pub fn agy_ended(&self) -> Option<&(Task, Option<i32>)> {
        self.agy_ended.as_ref()
    }

    fn agy_calls(&mut self, v: &Value) {
        let calls = v.get("tool_calls").and_then(Value::as_array);
        let (Some(calls), Some(step)) = (calls, v.get("step_index").and_then(Value::as_u64)) else {
            return;
        };
        self.agy_calls = (step + 1..)
            .zip(calls)
            .filter_map(|(at, call)| {
                let name = call.get("name")?.as_str()?.to_string();
                Some((at, (name, call.get("args").cloned().unwrap_or_default())))
            })
            .collect();
        for (name, args) in self.agy_calls.values() {
            // Another message puts a subagent that has reported back to work
            if name == "send_message"
                && let Some(to) = agy_arg(args, "Recipient")
                && let Some(task) = self.activity.tasks.iter_mut().find(|t| t.id == to)
                && task.kind == TaskKind::Agent
            {
                // It runs anew, also for a later process than the one that started it
                task.status = TaskStatus::Running;
                task.started_at = agy_time(v);
                task.ended_at = None;
            }
        }
    }

    fn agy_result(&mut self, v: &Value) {
        let step = v.get("step_index").and_then(Value::as_u64);
        let call = step.and_then(|s| self.agy_calls.remove(&s));
        let (name, args) = call.unwrap_or_default();
        let text = v.get("content").and_then(Value::as_str).unwrap_or_default();
        let ts = agy_time(v);
        if v.get("status").and_then(Value::as_str) == Some("RUNNING") {
            let after = |mark: &str| {
                let at = text.find(mark)? + mark.len();
                text[at..].lines().next().map(str::trim)
            };
            let Some(id) = after("running as a background task with task id: ") else {
                return;
            };
            let Some((conversation, number)) = agy_task_id(id) else {
                return;
            };
            let said = |k: &str| agy_arg(&args, k);
            let (kind, label) = if name == "schedule" {
                (TaskKind::Monitor, said("Prompt"))
            } else {
                let command = || after("Task Description: ").map(str::to_string);
                (TaskKind::Shell, said("toolSummary").or_else(command))
            };
            let label = shorten(label.as_deref().unwrap_or("Background task"));
            let own = format!("{conversation}/.system_generated/tasks/{number}.log");
            let log = after("Task logs are available at: ")
                .and_then(agy_file)
                .filter(|p| p.ends_with(&own));
            self.start(id, kind, label, None, ts);
            if let Some(task) = self.activity.tasks.iter_mut().find(|t| t.id == id)
                && kind == TaskKind::Shell
            {
                *task = task.clone().with_file(log);
            }
        } else if name == "invoke_subagent" {
            let quoted = |mark: &str| {
                let rest = &text[text.find(mark)? + mark.len()..];
                rest.split('"').nth(1).map(str::to_string)
            };
            let Some(id) = quoted("\"conversationId\":").filter(|id| plain_id(id)) else {
                return;
            };
            let label = agy_arg(&args, "Role").or_else(|| agy_arg(&args, "Prompt"));
            let label = shorten(label.as_deref().unwrap_or("Subagent"));
            self.start(&id, TaskKind::Agent, label, agy_arg(&args, "TypeName"), ts);
            let own = format!("{id}/.system_generated/logs/transcript.jsonl");
            let file = quoted("\"logAbsoluteUri\":")
                .and_then(|uri| agy_file(&uri))
                .filter(|p| p.ends_with(&own));
            if let Some(task) = self.activity.tasks.iter_mut().find(|t| t.id == id) {
                *task = task.clone().with_file(file);
                task.transcript = task.stream.then_some(id);
            }
        } else if name == "manage_task"
            && agy_arg(&args, "Action").as_deref() == Some("kill")
            && text.contains(" cancelled")
            && let Some(id) = agy_arg(&args, "TaskId")
        {
            self.end(&id, TaskStatus::Killed, ts);
        }
    }

    fn agy_message(&mut self, v: &Value) {
        let Some((sender, body)) = agy_message(v) else {
            return;
        };
        let tasks = &self.activity.tasks;
        let Some(task) = tasks.iter().find(|t| t.id == sender) else {
            return;
        };
        let mut code = None;
        let first = body.lines().next().unwrap_or_default();
        let canceled = first.ends_with("was canceled with result:");
        let status = if task.kind == TaskKind::Agent {
            TaskStatus::Completed
        } else if canceled {
            TaskStatus::Killed
        } else if task.kind == TaskKind::Monitor {
            TaskStatus::Completed
        } else if first.ends_with("finished with result:") {
            code = body
                .lines()
                .take_while(|l| *l != "Command output:")
                .find_map(|l| l.split_once("ommand exited with code "))
                .and_then(|(_, n)| n.trim_end_matches('.').parse().ok());
            match code {
                None | Some(0) => TaskStatus::Completed,
                Some(_) => TaskStatus::Failed,
            }
        } else {
            // What it printed so far
            return;
        };
        // What `manage_task` killed gets its line with this message, which comes after the call
        let killed = task.status == TaskStatus::Killed && status == TaskStatus::Killed;
        if task.status != TaskStatus::Running && !killed {
            return;
        }
        let mut ended = task.clone();
        ended.status = status;
        self.end(&ended.id, status, agy_time(v));
        self.agy_ended = Some((ended, code));
    }

    fn set_model(&mut self, model: &str) {
        if self.activity.model.as_deref() != Some(model) {
            self.activity.model = Some(model.to_string());
        }
    }

    fn claude_assistant(&mut self, v: &Value, ts: u64) {
        let Some(msg) = v.get("message") else {
            return;
        };
        if let Some(model) = msg
            .get("model")
            .and_then(Value::as_str)
            .filter(|m| !m.is_empty() && !m.starts_with('<'))
        {
            self.set_model(model);
        }
        let Some(blocks) = msg.get("content").and_then(Value::as_array) else {
            return;
        };
        for block in blocks {
            if block.get("type").and_then(Value::as_str) != Some("tool_use") {
                continue;
            }
            let (Some(id), Some(name)) = (
                block.get("id").and_then(Value::as_str),
                block.get("name").and_then(Value::as_str),
            ) else {
                continue;
            };
            let input = block.get("input").unwrap_or(&Value::Null);
            self.tool_use(id, name, input, ts);
        }
    }

    fn tool_use(&mut self, id: &str, name: &str, input: &Value, ts: u64) {
        let text = |k: &str| {
            input
                .get(k)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
        };
        match name {
            "Bash" => {
                let label = shorten(text("description").or(text("command")).unwrap_or("Bash"));
                let background =
                    input.get("run_in_background").and_then(Value::as_bool) == Some(true);
                if background {
                    self.start(id, TaskKind::Shell, label, None, ts);
                } else {
                    // Might still be moved to the background by the harness:
                    // its result says so.
                    self.pending.insert(
                        id.to_string(),
                        Pending {
                            name: name.to_string(),
                            label,
                            detail: None,
                            started_at: ts,
                        },
                    );
                }
            }
            "Monitor" => {
                let label = shorten(text("description").or(text("command")).unwrap_or("Monitor"));
                self.start(id, TaskKind::Monitor, label, None, ts);
            }
            "Agent" | "Task" => {
                let label = shorten(text("description").or(text("prompt")).unwrap_or("Subagent"));
                let detail = join_detail(text("subagent_type"), text("model"));
                self.start(id, TaskKind::Agent, label, detail, ts);
            }
            "TaskStop" => {
                if let Some(target) = text("task_id").or(text("shell_id")) {
                    self.stops.insert(id.to_string(), target.to_string());
                }
            }
            _ => {
                if let Some(op) = ARTIFACT_OPS.iter().find(|op| name.ends_with(**op)) {
                    self.artifact_calls.insert(
                        id.to_string(),
                        ArtifactCall {
                            op,
                            title: text("title").map(str::to_string),
                            slug: text("slug").map(str::to_string),
                        },
                    );
                }
            }
        }
    }

    /// A `task_status` attachment: Claude's own report of a background task (`taskId`,
    /// `taskType` `local_bash`, `status`). It ends the task it names; a running one that the
    /// activity did not see start (the call is outside what was read) is added. Status words
    /// other than `running` are matched loosely, an unknown one changes nothing.
    fn task_status(&mut self, a: &Value, ts: u64) {
        let text = |k: &str| a.get(k).and_then(Value::as_str).filter(|s| !s.is_empty());
        let (Some(task), Some(status)) = (text("taskId"), text("status")) else {
            return;
        };
        let id = self.resolve(task);
        match status {
            "running" => {
                let kind = match text("taskType") {
                    Some("local_bash") => TaskKind::Shell,
                    Some("local_agent") => TaskKind::Agent,
                    Some("monitor" | "local_monitor") => TaskKind::Monitor,
                    _ => return,
                };
                let label = shorten(text("description").unwrap_or("Background task"));
                self.start(&id, kind, label, None, ts);
            }
            "completed" | "done" => self.end(&id, TaskStatus::Completed, ts),
            "failed" | "error" => self.end(&id, TaskStatus::Failed, ts),
            "killed" | "stopped" | "cancelled" | "canceled" => {
                self.end(&id, TaskStatus::Killed, ts)
            }
            _ => {}
        }
    }

    fn start(&mut self, id: &str, kind: TaskKind, label: String, detail: Option<String>, ts: u64) {
        if self.activity.tasks.iter().any(|t| t.id == id) {
            return;
        }
        self.activity.tasks.push(Task {
            detail,
            // A subagent's transcript is found by the id of its tool call,
            // also before the result names it
            stream: kind == TaskKind::Agent,
            ..Task::running(id, kind, label, ts)
        });
    }

    fn claude_user(&mut self, v: &Value, ts: u64) {
        let Some(content) = v.pointer("/message/content") else {
            return;
        };
        if let Some(blocks) = content.as_array() {
            let tur = v.get("toolUseResult").unwrap_or(&Value::Null);
            for block in blocks {
                match block.get("type").and_then(Value::as_str) {
                    Some("tool_result") => self.tool_result(block, tur, ts),
                    Some("text") => {
                        if let Some(t) = block.get("text").and_then(Value::as_str) {
                            self.notification(t, ts);
                        }
                    }
                    _ => {}
                }
            }
        } else if let Some(text) = content.as_str() {
            self.notification(text, ts);
        }
    }

    fn tool_result(&mut self, block: &Value, tur: &Value, ts: u64) {
        let Some(tool_id) = block.get("tool_use_id").and_then(Value::as_str) else {
            return;
        };
        let is_error = block.get("is_error").and_then(Value::as_bool) == Some(true);
        if let Some(call) = self.artifact_calls.remove(tool_id) {
            if !is_error {
                self.artifact_result(&call, block, ts);
            }
            return;
        }
        let tur_str = |k: &str| tur.get(k).and_then(Value::as_str).filter(|s| !s.is_empty());
        let task_id = tur_str("backgroundTaskId")
            .or_else(|| tur_str("taskId"))
            .or_else(|| tur_str("agentId"));

        // A foreground command the harness moved to the background.
        if let Some(p) = self.pending.remove(tool_id)
            && p.name == "Bash"
            && let Some(bg) = tur_str("backgroundTaskId")
        {
            self.start(tool_id, TaskKind::Shell, p.label, p.detail, p.started_at);
            self.aliases.insert(bg.to_string(), tool_id.to_string());
        }

        if let Some(target) = self.stops.remove(tool_id)
            && !is_error
        {
            let id = self.resolve(&target);
            self.end(&id, TaskStatus::Killed, ts);
        }

        let Some(idx) = self.activity.tasks.iter().position(|t| t.id == tool_id) else {
            return;
        };
        if let Some(task_id) = task_id {
            self.aliases
                .insert(task_id.to_string(), tool_id.to_string());
        }
        let task = &mut self.activity.tasks[idx];
        if task.kind != TaskKind::Agent
            && let Some(file) = task_id.and_then(|id| output_file(tur, id))
        {
            task.stream = true;
            task.file = Some(file);
        }
        if task.kind == TaskKind::Agent {
            if let Some(agent_id) = tur_str("agentId") {
                task.transcript = Some(agent_id.to_string());
            }
            if task
                .detail
                .as_deref()
                .is_none_or(|d| !d.contains(DETAIL_SEP))
            {
                // The model the harness resolved, when the call named none.
                if let Some(model) = tur_str("resolvedModel")
                    && !task.detail.as_deref().is_some_and(|d| d.contains(model))
                {
                    task.detail = join_detail(task.detail.as_deref(), Some(model));
                }
            }
            if tur_str("status") == Some("async_launched") {
                return;
            }
        }
        if task.kind == TaskKind::Shell && task_id.is_some() && !is_error {
            // Started in the background: runs until its notification.
            return;
        }
        if task.kind == TaskKind::Monitor && !is_error {
            return;
        }
        let status = if is_error {
            TaskStatus::Failed
        } else {
            TaskStatus::Completed
        };
        let id = tool_id.to_string();
        self.end(&id, status, ts);
    }

    /// The result of an artifact tool call: the JSON the tool answered with.
    fn artifact_result(&mut self, call: &ArtifactCall, block: &Value, ts: u64) {
        let Some(v) = result_json(block) else {
            return;
        };
        let get = |k: &str| {
            v.get(k)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
        };
        if call.op == "delete_artifact" {
            let slug = get("slug").or(call.slug.as_deref());
            if let Some(slug) = slug {
                self.activity.artifacts.retain(|a| a.slug != slug);
            }
            return;
        }
        let Some(url) = get("url").filter(|u| u.starts_with("http")) else {
            return;
        };
        let slug = get("slug")
            .or(call.slug.as_deref())
            .or_else(|| url.rsplit('/').next())
            .unwrap_or(url)
            .to_string();
        let title = get("title").or(call.title.as_deref());
        let kind = if call.op == "create_from_type" {
            let t = v.get("type").or_else(|| v.get("type_title"));
            t.and_then(|t| {
                t.as_str().or_else(|| {
                    t.get("title")
                        .or_else(|| t.get("name"))
                        .and_then(Value::as_str)
                })
            })
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            // The server names no type title; a design canvas keeps its index in
            // `project/canvas.json`.
            .or_else(|| {
                (v.pointer("/content/index").and_then(Value::as_str) == Some("project/canvas.json"))
                    .then(|| "Design".to_string())
            })
        } else {
            None
        };
        let created = matches!(call.op, "create_from_type" | "copy_file")
            || (matches!(call.op, "publish_version" | "publish_files") && call.slug.is_none());
        match self.activity.artifacts.iter_mut().find(|a| a.slug == slug) {
            Some(a) => {
                a.url = url.to_string();
                if let Some(t) = title {
                    a.title = t.to_string();
                }
                if kind.is_some() {
                    a.kind = kind;
                }
                a.updated_at = ts.max(a.updated_at);
                a.created |= created;
            }
            None => {
                self.activity.artifacts.push(Artifact {
                    url: url.to_string(),
                    title: title.unwrap_or("Artifact").to_string(),
                    slug,
                    kind,
                    updated_at: ts,
                    created,
                });
                if self.activity.artifacts.len() > KEEP_ARTIFACTS
                    && let Some(oldest) = self
                        .activity
                        .artifacts
                        .iter()
                        .enumerate()
                        .min_by_key(|(_, a)| a.updated_at)
                        .map(|(i, _)| i)
                {
                    self.activity.artifacts.remove(oldest);
                }
            }
        }
    }

    fn resolve(&self, id: &str) -> String {
        self.aliases
            .get(id)
            .cloned()
            .unwrap_or_else(|| id.to_string())
    }

    /// Ends a running task; a task that has ended stays as it ended.
    fn end(&mut self, id: &str, status: TaskStatus, ts: u64) {
        let Some(task) = self.activity.tasks.iter_mut().find(|t| t.id == id) else {
            return;
        };
        if task.status != TaskStatus::Running {
            return;
        }
        task.status = status;
        task.ended_at = Some(ts.max(task.started_at));
        self.prune();
    }

    /// Keeps all running tasks and the latest finished ones.
    fn prune(&mut self) {
        let finished = self
            .activity
            .tasks
            .iter()
            .filter(|t| t.status != TaskStatus::Running)
            .count();
        let mut drop = finished.saturating_sub(KEEP_FINISHED);
        if drop == 0 {
            return;
        }
        let mut dropped = Vec::new();
        self.activity.tasks.retain(|t| {
            if drop > 0 && t.status != TaskStatus::Running {
                drop -= 1;
                dropped.push(t.id.clone());
                false
            } else {
                true
            }
        });
        self.aliases.retain(|_, id| !dropped.contains(id));
    }

    /// A `<task-notification>` block: ends the task it names.
    fn notification(&mut self, text: &str, ts: u64) {
        let Some(start) = text.find("<task-notification>") else {
            return;
        };
        for block in text[start..].split("<task-notification>").skip(1) {
            let block = block.split("</task-notification>").next().unwrap_or(block);
            // Only the part before the result: an agent's result is free text.
            let head = block.split("<result>").next().unwrap_or(block);
            let Some(status) = tag(head, "status") else {
                // A monitor's event: the task goes on. An agent that had ended may do so too
                if tag(head, "summary").is_some_and(|s| s.contains(" is working again"))
                    && let Some(id) = tag(head, "task-id").map(|t| self.resolve(t))
                    && let Some(task) = self.activity.tasks.iter_mut().find(|t| t.id == id)
                {
                    task.status = TaskStatus::Running;
                    task.ended_at = None;
                }
                continue;
            };
            let by_tool = tag(head, "tool-use-id");
            let by_task = tag(head, "task-id");
            let id = by_task
                .map(|t| self.resolve(t))
                .filter(|id| self.activity.tasks.iter().any(|t| &t.id == id))
                .or_else(|| by_tool.map(str::to_string));
            let Some(id) = id else {
                continue;
            };
            let status = match status {
                "failed" | "error" => TaskStatus::Failed,
                "killed" | "stopped" | "cancelled" | "canceled" => TaskStatus::Killed,
                _ => TaskStatus::Completed,
            };
            self.end(&id, status, ts);
        }
    }
}

/// The JSON object in the text of a `tool_result` (a string, or text blocks).
fn result_json(block: &Value) -> Option<Value> {
    let content = block.get("content")?;
    let text = match content {
        Value::String(s) => s.clone(),
        Value::Array(parts) => parts
            .iter()
            .filter_map(|p| p.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join(""),
        _ => return None,
    };
    // The JSON comes first; servers may append a note for the model after it.
    let v: Value = serde_json::Deserializer::from_str(text.trim_start())
        .into_iter::<Value>()
        .next()?
        .ok()?;
    v.is_object().then_some(v)
}

fn tag<'a>(text: &'a str, name: &str) -> Option<&'a str> {
    let open = format!("<{name}>");
    let start = text.find(&open)? + open.len();
    let end = text[start..].find(&format!("</{name}>"))? + start;
    Some(text[start..end].trim())
}

fn join_detail(a: Option<&str>, b: Option<&str>) -> Option<String> {
    match (a, b) {
        (Some(a), Some(b)) => Some(format!("{a}{DETAIL_SEP}{b}")),
        (Some(x), None) | (None, Some(x)) => Some(x.to_string()),
        (None, None) => None,
    }
}

/// The first line of `text`, at most 100 characters.
fn shorten(text: &str) -> String {
    let line = text.lines().next().unwrap_or("").trim();
    if line.chars().count() <= 100 {
        return line.to_string();
    }
    let mut out: String = line.chars().take(100).collect();
    out.push('…');
    out
}

/// `2026-12-18T22:01:02.345Z` (or with an offset) to Unix milliseconds.
pub fn parse_rfc3339_ms(s: &str) -> Option<u64> {
    let (date, rest) = s.split_once('T')?;
    let mut d = date.split('-');
    let year: i64 = d.next()?.parse().ok()?;
    let month: i64 = d.next()?.parse().ok()?;
    let day: i64 = d.next()?.parse().ok()?;
    let time_end = rest.find(['Z', '+', '-']).unwrap_or(rest.len());
    let (time, zone) = rest.split_at(time_end);
    let mut t = time.split(':');
    let hour: i64 = t.next()?.parse().ok()?;
    let minute: i64 = t.next()?.parse().ok()?;
    let sec_text = t.next().unwrap_or("0");
    let (sec, frac) = sec_text.split_once('.').unwrap_or((sec_text, ""));
    let sec: i64 = sec.parse().ok()?;
    let millis: i64 = format!("{frac:0<3}")[..3].parse().ok()?;
    let offset: i64 = match zone.chars().next() {
        Some(sign @ ('+' | '-')) => {
            let (h, m) = zone[1..].split_once(':').unwrap_or((&zone[1..], "0"));
            let secs = h.parse::<i64>().ok()? * 3600 + m.parse::<i64>().ok()? * 60;
            if sign == '+' { secs } else { -secs }
        }
        _ => 0,
    };
    // Days since 1970-01-01 (civil calendar).
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    let secs = days * 86_400 + hour * 3600 + minute * 60 + sec - offset;
    u64::try_from(secs * 1000 + millis).ok()
}

fn agy_time(v: &Value) -> u64 {
    v.get("created_at")
        .and_then(Value::as_str)
        .and_then(parse_rfc3339_ms)
        .unwrap_or(0)
}

/// The sender and the text of a message that agy put into a conversation. Those of
/// `SYSTEM_SDK` come from hooks.
pub(crate) fn agy_message(v: &Value) -> Option<(&str, &str)> {
    if v.get("source").and_then(Value::as_str) != Some("SYSTEM") {
        return None;
    }
    let text = v.get("content").and_then(Value::as_str)?;
    let (head, body) = text.split_once("[Message] ")?.1.split_once("content=")?;
    let sender = head.split(' ').find_map(|w| w.strip_prefix("sender="))?;
    let body = body.rsplit_once("</SYSTEM_MESSAGE>").map_or(body, |b| b.0);
    Some((sender, body.trim_end()))
}

/// Whether `sender` is a conversation (not a task of one, and not agy itself).
pub(crate) fn agy_conversation(sender: &str) -> bool {
    sender.len() == 36 && plain_id(sender)
}

/// A task id, `<conversation>/task-<step>`.
fn agy_task_id(id: &str) -> Option<(&str, &str)> {
    id.split_once('/')
        .filter(|(conversation, number)| plain_id(conversation) && plain_id(number))
}

/// An argument of an agy tool call, which is JSON in a string (`"\"kill\""`).
fn agy_arg(args: &Value, key: &str) -> Option<String> {
    let raw = args.get(key)?.as_str()?;
    let text = serde_json::from_str::<String>(raw)
        // A long one is cut, and is no JSON any more
        .unwrap_or_else(|_| raw.trim_matches('"').to_string());
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_string())
}

fn plain_id(id: &str) -> bool {
    !id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
}

/// A file that agy names as its own: below the `.system_generated` of a conversation. Who
/// reads it also checks that it lies in agy's own folder.
fn agy_file(uri: &str) -> Option<PathBuf> {
    let path = PathBuf::from(uri.trim().strip_prefix("file://")?);
    let plain = path
        .components()
        .all(|c| !matches!(c, std::path::Component::ParentDir));
    let own = path
        .components()
        .any(|c| c.as_os_str() == ".system_generated");
    (path.is_absolute() && plain && own).then_some(path)
}

/// The effort of an agy model id: its last `-` word when it is one of agy's levels
/// (`gemini-4-neon-high`, `claude-opus-5-5-medium`); `None` for an id without one
/// (`gemini-pro-orchestrator`).
pub fn agy_effort(model: &str) -> Option<&str> {
    let (_, last) = model.rsplit_once('-')?;
    ["minimal", "low", "medium", "high", "xhigh", "max"]
        .contains(&last)
        .then_some(last)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_timestamps() {
        assert_eq!(parse_rfc3339_ms("1970-01-01T00:00:01.5Z"), Some(1500));
        assert_eq!(
            parse_rfc3339_ms("2026-12-18T22:01:02.345Z"),
            Some(1_797_631_262_345)
        );
        assert_eq!(
            parse_rfc3339_ms("2026-12-18T23:01:02+01:00"),
            Some(1_797_631_262_000)
        );
    }

    fn assistant(model: &str, blocks: Value, ts: &str) -> Value {
        json!({"type": "assistant", "timestamp": ts,
            "message": {"role": "assistant", "model": model, "content": blocks}})
    }

    fn result(tool_id: &str, tur: Value, ts: &str) -> Value {
        json!({"type": "user", "timestamp": ts, "toolUseResult": tur,
            "message": {"role": "user", "content": [
                {"type": "tool_result", "tool_use_id": tool_id, "content": "x"}]}})
    }

    fn notification(task: &str, tool: &str, status: &str, ts: &str) -> Value {
        json!({"type": "user", "timestamp": ts, "origin": {"kind": "task-notification"},
            "message": {"role": "user", "content": format!(
                "<task-notification>\n<task-id>{task}</task-id>\n<tool-use-id>{tool}</tool-use-id>\n<status>{status}</status>\n<summary>done</summary>\n</task-notification>")}})
    }

    #[test]
    fn a_background_command_names_its_output() {
        let started = |id: &str, path: &str| {
            let mut f = ActivityFold::default();
            f.observe_claude(
                &json!({"type": "assistant", "timestamp": "2026-01-01T00:00:00Z",
                "message": {"role": "assistant", "content": [{"type": "tool_use", "id": "tu",
                    "name": "Bash", "input": {"command": "make", "run_in_background": true}}]}}),
            );
            f.observe_claude(&result(
                "tu",
                json!({"backgroundTaskId": id, "backgroundOutputPath": path}),
                "2026-01-01T00:00:01Z",
            ));
            f.activity().tasks[0].clone()
        };
        let path = "/tmp/agent/p/s/tasks/b1.output";
        let task = started("b1", path);
        assert!(task.stream);
        assert_eq!(task.file.as_deref(), Some(Path::new(path)));
        // The path stays here
        let wire = serde_json::to_value(&task).unwrap();
        assert_eq!(wire["stream"], true);
        assert!(wire.get("file").is_none());
        for path in [
            "/etc/passwd",
            "/tmp/tasks/b2.output",
            "tasks/b1.output",
            "/tmp/../etc/tasks/b1.output",
        ] {
            assert!(!started("b1", path).stream, "{path}");
        }
    }

    #[test]
    fn model_follows_the_latest_assistant_record() {
        let mut f = ActivityFold::default();
        f.observe_claude(&assistant("model-a", json!([]), "2026-01-01T00:00:00Z"));
        f.observe_claude(&assistant("<synthetic>", json!([]), "2026-01-01T00:00:01Z"));
        assert_eq!(f.activity().model.as_deref(), Some("model-a"));
        f.observe_claude(&assistant("model-b", json!([]), "2026-01-01T00:00:02Z"));
        assert_eq!(f.activity().model.as_deref(), Some("model-b"));
    }

    #[test]
    fn background_command_ends_with_its_notification() {
        let mut f = ActivityFold::default();
        let call = json!([
            {"type": "tool_use", "id": "t1", "name": "Bash",
             "input": {"command": "sleep 60", "description": "Wait a minute", "run_in_background": true}},
            {"type": "tool_use", "id": "t2", "name": "Bash", "input": {"command": "ls"}},
        ]);
        f.observe_claude(&assistant("m", call, "2026-01-01T00:00:00Z"));
        f.observe_claude(&result(
            "t1",
            json!({"backgroundTaskId": "bg1"}),
            "2026-01-01T00:00:01Z",
        ));
        f.observe_claude(&result(
            "t2",
            json!({"stdout": "x"}),
            "2026-01-01T00:00:01Z",
        ));
        let tasks = &f.activity().tasks;
        assert_eq!(tasks.len(), 1);
        assert_eq!(tasks[0].label, "Wait a minute");
        assert_eq!(tasks[0].kind, TaskKind::Shell);
        assert_eq!(tasks[0].status, TaskStatus::Running);
        f.observe_claude(&notification(
            "bg1",
            "t1",
            "completed",
            "2026-01-01T00:01:00Z",
        ));
        let t = &f.activity().tasks[0];
        assert_eq!(t.status, TaskStatus::Completed);
        assert_eq!(t.ended_at.unwrap() - t.started_at, 60_000);
    }

    #[test]
    fn failed_notification_and_auto_backgrounded_command() {
        let mut f = ActivityFold::default();
        let call = json!([{"type": "tool_use", "id": "t1", "name": "Bash",
            "input": {"command": "make all\nmore"}}]);
        f.observe_claude(&assistant("m", call, "2026-01-01T00:00:00Z"));
        // The harness moved it to the background.
        f.observe_claude(&result(
            "t1",
            json!({"backgroundTaskId": "bg9"}),
            "2026-01-01T00:00:10Z",
        ));
        assert_eq!(f.activity().tasks[0].label, "make all");
        f.observe_claude(&notification("bg9", "t1", "failed", "2026-01-01T00:00:20Z"));
        assert_eq!(f.activity().tasks[0].status, TaskStatus::Failed);
        // A later notification does not change an ended task.
        f.observe_claude(&notification(
            "bg9",
            "t1",
            "completed",
            "2026-01-01T00:00:30Z",
        ));
        assert_eq!(f.activity().tasks[0].status, TaskStatus::Failed);
    }

    #[test]
    fn synchronous_agent_ends_with_its_result() {
        let mut f = ActivityFold::default();
        let call = json!([{"type": "tool_use", "id": "a1", "name": "Agent",
            "input": {"description": "Survey", "subagent_type": "Explore", "model": "haiku"}}]);
        f.observe_claude(&assistant("m", call, "2026-01-01T00:00:00Z"));
        assert_eq!(
            f.activity().tasks[0].detail.as_deref(),
            Some("Explore · haiku")
        );
        assert_eq!(f.activity().tasks[0].status, TaskStatus::Running);
        f.observe_claude(&result(
            "a1",
            json!({"status": "completed", "agentId": "abc123"}),
            "2026-01-01T00:00:05Z",
        ));
        let t = &f.activity().tasks[0];
        assert_eq!(t.status, TaskStatus::Completed);
        assert_eq!(t.transcript.as_deref(), Some("abc123"));
    }

    #[test]
    fn async_agent_runs_until_notified() {
        let mut f = ActivityFold::default();
        let call = json!([{"type": "tool_use", "id": "a1", "name": "Agent",
            "input": {"description": "Research", "subagent_type": "general-purpose"}}]);
        f.observe_claude(&assistant("m", call, "2026-01-01T00:00:00Z"));
        f.observe_claude(&result(
            "a1",
            json!({"status": "async_launched", "agentId": "ag1", "resolvedModel": "model-x"}),
            "2026-01-01T00:00:01Z",
        ));
        let t = &f.activity().tasks[0];
        assert_eq!(t.status, TaskStatus::Running);
        assert_eq!(t.transcript.as_deref(), Some("ag1"));
        assert_eq!(t.detail.as_deref(), Some("general-purpose · model-x"));
        f.observe_claude(&notification(
            "ag1",
            "a1",
            "completed",
            "2026-01-01T00:02:00Z",
        ));
        assert_eq!(f.activity().tasks[0].status, TaskStatus::Completed);
    }

    #[test]
    fn an_agent_that_goes_on_runs_again() {
        let mut f = ActivityFold::default();
        let call = json!([{"type": "tool_use", "id": "tu_a", "name": "Agent",
            "input": {"description": "Survey", "run_in_background": true}}]);
        f.observe_claude(&assistant("m", call, "2026-01-01T00:00:00Z"));
        let launched = json!({"status": "async_launched", "agentId": "a1"});
        f.observe_claude(&result("tu_a", launched, "2026-01-01T00:00:01Z"));
        f.observe_claude(&notification(
            "a1",
            "tu_a",
            "completed",
            "2026-01-01T00:01:00Z",
        ));
        assert_eq!(f.activity().tasks[0].status, TaskStatus::Completed);
        f.observe_claude(&json!({"type": "user", "timestamp": "2026-01-01T00:02:00Z",
            "origin": {"kind": "task-notification"}, "message": {"role": "user", "content":
                "<task-notification>\n<task-id>a1</task-id>\n<summary>Agent \"Survey\" is working again: another agent sent it a message</summary>\n</task-notification>"}}));
        let t = &f.activity().tasks[0];
        assert_eq!((t.status, t.ended_at), (TaskStatus::Running, None));
    }

    #[test]
    fn a_notification_absorbed_mid_turn_ends_the_task() {
        let mut f = ActivityFold::default();
        f.observe_claude(&json!({"type": "assistant", "timestamp": "2026-12-19T18:00:00Z",
            "message": {"content": [{"type": "tool_use", "id": "tu_bg", "name": "Bash",
                "input": {"command": "sleep 60", "run_in_background": true, "description": "Wait"}}]}}));
        f.observe_claude(&json!({"type": "user", "timestamp": "2026-12-19T18:00:01Z",
            "toolUseResult": {"backgroundTaskId": "bg1"},
            "message": {"content": [{"type": "tool_result", "tool_use_id": "tu_bg",
                "content": "Command running in background with ID: bg1."}]}}));
        assert_eq!(f.activity().tasks[0].status, TaskStatus::Running);
        f.observe_claude(&json!({"type": "attachment", "timestamp": "2026-12-19T18:01:00Z",
            "attachment": {"type": "queued_command", "prompt":
                "<task-notification>\n<task-id>bg1</task-id>\n<tool-use-id>tu_bg</tool-use-id>\n<status>completed</status>\n<summary>done</summary>\n</task-notification>"}}));
        assert_eq!(f.activity().tasks[0].status, TaskStatus::Completed);
    }

    #[test]
    fn task_status_attachments_start_and_end_background_tasks() {
        let status = |task: &str, status: &str, ts: &str| {
            json!({"type": "attachment", "timestamp": ts, "attachment": {
                "type": "task_status", "taskId": task, "taskType": "local_bash",
                "description": "Wait for CI", "status": status}})
        };
        let mut f = ActivityFold::default();
        // A task whose start is outside what was read shows up while it runs
        f.observe_claude(&status("bx1", "running", "2026-01-01T00:00:00Z"));
        assert_eq!(f.activity().tasks.len(), 1);
        assert_eq!(f.activity().tasks[0].label, "Wait for CI");
        assert_eq!(f.activity().tasks[0].status, TaskStatus::Running);
        // It does not start twice, and its end is the status
        f.observe_claude(&status("bx1", "running", "2026-01-01T00:00:10Z"));
        assert_eq!(f.activity().tasks.len(), 1);
        f.observe_claude(&status("bx1", "completed", "2026-01-01T00:01:00Z"));
        assert_eq!(f.activity().tasks[0].status, TaskStatus::Completed);
        // A status that is not known changes nothing
        f.observe_claude(&status("bx2", "running", "2026-01-01T00:02:00Z"));
        f.observe_claude(&status("bx2", "paused", "2026-01-01T00:03:00Z"));
        assert_eq!(f.activity().tasks[1].status, TaskStatus::Running);
    }

    #[test]
    fn monitor_events_do_not_end_it_and_task_stop_kills() {
        let mut f = ActivityFold::default();
        let call = json!([
            {"type": "tool_use", "id": "m1", "name": "Monitor",
             "input": {"description": "Watch CI", "command": "gh run watch"}},
            {"type": "tool_use", "id": "m2", "name": "Monitor",
             "input": {"description": "Watch logs", "command": "tail -f x"}},
        ]);
        f.observe_claude(&assistant("m", call, "2026-01-01T00:00:00Z"));
        f.observe_claude(&result(
            "m1",
            json!({"taskId": "mon1"}),
            "2026-01-01T00:00:01Z",
        ));
        f.observe_claude(&result(
            "m2",
            json!({"taskId": "mon2"}),
            "2026-01-01T00:00:01Z",
        ));
        let event = json!({"type": "user", "timestamp": "2026-01-01T00:00:05Z",
            "message": {"role": "user", "content":
                "<task-notification>\n<task-id>mon1</task-id>\n<summary>Monitor event</summary>\n<event>x</event>\n</task-notification>"}});
        f.observe_claude(&event);
        assert!(
            f.activity()
                .tasks
                .iter()
                .all(|t| t.status == TaskStatus::Running)
        );
        let stop = json!([{"type": "tool_use", "id": "s1", "name": "TaskStop", "input": {"task_id": "mon2"}}]);
        f.observe_claude(&assistant("m", stop, "2026-01-01T00:00:06Z"));
        f.observe_claude(&result(
            "s1",
            json!({"task_id": "mon2", "message": "Successfully stopped task"}),
            "2026-01-01T00:00:07Z",
        ));
        assert_eq!(f.activity().tasks[0].status, TaskStatus::Running);
        assert_eq!(f.activity().tasks[1].status, TaskStatus::Killed);
        f.observe_claude(&notification(
            "mon1",
            "m1",
            "completed",
            "2026-01-01T00:00:09Z",
        ));
        assert_eq!(f.activity().tasks[0].status, TaskStatus::Completed);
    }

    #[test]
    fn keeps_only_recent_finished_tasks() {
        let mut f = ActivityFold::default();
        for i in 0..(KEEP_FINISHED + 5) {
            let call = json!([{"type": "tool_use", "id": format!("t{i}"), "name": "Bash",
                "input": {"command": "x", "run_in_background": true}}]);
            f.observe_claude(&assistant("m", call, "2026-01-01T00:00:00Z"));
            f.observe_claude(&result(
                &format!("t{i}"),
                json!({"backgroundTaskId": format!("b{i}")}),
                "2026-01-01T00:00:01Z",
            ));
            if i > 0 {
                f.observe_claude(&notification(
                    &format!("b{i}"),
                    &format!("t{i}"),
                    "completed",
                    "2026-01-01T00:00:02Z",
                ));
            }
        }
        let tasks = &f.activity().tasks;
        // t0 still runs; 24 finished, the 20 latest kept.
        assert_eq!(tasks.len(), KEEP_FINISHED + 1);
        assert_eq!(tasks[0].id, "t0");
        assert_eq!(tasks[1].id, "t5");
    }

    #[test]
    fn sidechain_records_are_ignored() {
        let mut f = ActivityFold::default();
        let mut rec = assistant("sub-model", json!([]), "2026-01-01T00:00:00Z");
        rec["isSidechain"] = json!(true);
        f.observe_claude(&rec);
        assert_eq!(f.activity().model, None);
    }

    #[test]
    fn codex_rollout_settings_and_tokens() {
        use crate::mode::PermissionMode;
        let mut f = ActivityFold::default();
        f.observe_codex(&json!({"type": "turn_context", "payload": {
            "model": "gpt-a", "approval_policy": "on-request", "effort": "high",
            "sandbox_policy": {"type": "workspace-write", "writable_roots": []}}}));
        let a = f.activity();
        assert_eq!(a.permission_mode, Some(PermissionMode::AcceptEdits));
        assert_eq!(a.effort.as_deref(), Some("high"));
        assert_eq!(a.model.as_deref(), Some("gpt-a"));

        // The settings event states the profile, not the sandbox; what
        // was said before stands, the plan mode takes over
        f.observe_codex(&json!({"type": "event_msg", "payload": {
            "type": "thread_settings_applied", "thread_id": "t", "thread_settings": {
                "model": "gpt-a", "approval_policy": "on-request", "reasoning_effort": "low",
                "collaboration_mode": {"mode": "plan", "settings": {"model": "gpt-a"}}}}}));
        assert_eq!(f.activity().permission_mode, Some(PermissionMode::Plan));
        assert_eq!(f.activity().effort.as_deref(), Some("low"));

        f.observe_codex(&json!({"type": "event_msg", "payload": {"type": "token_count",
            "info": {"total_token_usage": {"total_tokens": 300}, "last_token_usage": {"total_tokens": 120},
                     "model_context_window": 258400}, "rate_limits": {}}}));
        let tokens = f.activity().tokens.clone().unwrap();
        assert_eq!(
            (tokens.total, tokens.context, tokens.window),
            (300, Some(120), Some(258400))
        );
        // A token_count without info (before the first call) changes nothing
        f.observe_codex(
            &json!({"type": "event_msg", "payload": {"type": "token_count", "info": null}}),
        );
        assert_eq!(f.activity().tokens.as_ref().unwrap().total, 300);
        // Other records change nothing
        f.observe_codex(&json!({"type": "response_item", "payload": {"model": "ignored"}}));
        assert_eq!(f.activity().model.as_deref(), Some("gpt-a"));
    }

    #[test]
    fn a_codex_turn_that_failed() {
        let mut f = ActivityFold::default();
        let end = |error: Value| {
            json!({"timestamp": "2026-12-22T22:55:47.443Z", "type": "event_msg",
                "payload": {"type": "task_complete", "error": error}})
        };
        let words = "You\u{2019}ve hit your usage limit. Visit https://example.com or try again at";
        f.observe_codex(&end(
            json!({"message": format!("{words} Dec 23rd, 2026 3:42 AM."),
            "codex_error_info": "usage_limit_exceeded"}),
        ));
        let failed = f.activity().failed_turn.clone().unwrap();
        assert_eq!(failed.at, 1_797_980_147);
        assert!(failed.usage_limit);
        // 03:42 at UTC+1
        assert_eq!(failed.resets_at(3600), Some(1_797_993_720));

        let at = |when: &str| {
            FailedTurn {
                text: format!("{words} {when}"),
                ..failed.clone()
            }
            .resets_at(3600)
        };
        // Without a date: the next time the clock shows it (it is 23:55 there)
        assert_eq!(at("3:42 AM."), Some(1_797_993_720));
        assert_eq!(at("11:59 PM."), Some(1_797_980_340));
        assert_eq!(at("12:05 AM."), Some(1_797_980_700));
        for odd in ["later.", "13:00 PM", "3:42", "Foo 1st, 2026 3:42 AM", ""] {
            assert_eq!(at(odd), None, "{odd}");
        }

        // The next turn starts, and ends well
        f.observe_codex(&json!({"type": "event_msg", "payload": {"type": "task_started"}}));
        assert_eq!(f.activity().failed_turn, None);
        f.observe_codex(&end(
            json!({"message": "boom", "codex_error_info": "other"}),
        ));
        assert!(!f.activity().failed_turn.as_ref().unwrap().usage_limit);
        f.observe_codex(&end(Value::Null));
        assert_eq!(f.activity().failed_turn, None);
    }

    #[test]
    fn codex_and_opencode_models() {
        let mut f = ActivityFold::default();
        f.observe_codex(&json!({"type": "turn_context", "payload": {"model": "gpt-a"}}));
        f.observe_codex(&json!({"type": "response_item", "payload": {"model": "ignored"}}));
        assert_eq!(f.activity().model.as_deref(), Some("gpt-a"));
        f.observe_codex(&json!({"type": "turn_context", "payload": {"model": "gpt-b"}}));
        assert_eq!(f.activity().model.as_deref(), Some("gpt-b"));
        let mut g = ActivityFold::default();
        g.observe_opencode(&json!({"role": "assistant", "modelID": "m1", "providerID": "p"}));
        assert_eq!(g.activity().model.as_deref(), Some("m1"));
        let mut h = ActivityFold::default();
        h.observe_agy(&json!({"type": "USER_INPUT", "model": "ignored"}));
        assert_eq!(h.activity().model, None);
        h.observe_agy(
            &json!({"type": "PLANNER_RESPONSE", "status": "DONE", "model": "gemini-4-neon-high"}),
        );
        assert_eq!(h.activity().model.as_deref(), Some("gemini-4-neon-high"));
        h.observe_agy(&json!({"type": "PLANNER_RESPONSE", "model": "claude-opus-5-5-medium"}));
        assert_eq!(
            h.activity().model.as_deref(),
            Some("claude-opus-5-5-medium")
        );
    }

    #[test]
    fn agy_effort_and_context_come_from_the_planner_step() {
        assert_eq!(agy_effort("gemini-4-neon-xhigh"), Some("xhigh"));
        assert_eq!(agy_effort("claude-opus-5-5-medium"), Some("medium"));
        assert_eq!(agy_effort("gemini-pro-orchestrator"), None);
        assert_eq!(agy_effort("plain"), None);
        let mut f = ActivityFold::default();
        f.observe_agy(&json!({
            "type": "PLANNER_RESPONSE", "status": "DONE", "model": "gemini-4-neon-high",
            "input_tokens": 2000, "cache_read_tokens": 100000, "output_tokens": 50
        }));
        let a = f.activity();
        assert_eq!(a.effort.as_deref(), Some("high"));
        let t = a.tokens.as_ref().unwrap();
        // fresh input plus the cached prefix; no window, no percentage, no cost
        assert_eq!(t.context, Some(102000));
        assert_eq!(
            (t.window, t.percent(), t.cost, t.total),
            (None, None, None, 0)
        );
        // A failed call counts nothing; a model without a level clears the effort
        f.observe_agy(&json!({
            "type": "PLANNER_RESPONSE", "status": "ERROR", "model": "gemini-pro-orchestrator",
            "input_tokens": 5, "cache_read_tokens": 5
        }));
        assert_eq!(f.activity().effort, None);
        assert_eq!(f.activity().tokens.as_ref().unwrap().context, Some(102000));
    }

    fn art_call(id: &str, name: &str, input: Value, ts: &str) -> Value {
        assistant(
            "m",
            json!([{"type": "tool_use", "id": id, "name": name, "input": input}]),
            ts,
        )
    }

    fn art_result(id: &str, body: Value, ts: &str) -> Value {
        json!({"type": "user", "timestamp": ts,
            "message": {"role": "user", "content": [
                {"type": "tool_result", "tool_use_id": id,
                 "content": [{"type": "text", "text": body.to_string()}]}]}})
    }

    #[test]
    fn artifacts_are_deduped_titled_and_dropped_when_deleted() {
        let mut f = ActivityFold::default();
        let p = "mcp__claude-artifacts__";
        f.observe_claude(&art_call(
            "a1",
            &format!("{p}create_from_type"),
            json!({"type": "design", "title": "Directions"}),
            "2026-01-01T00:00:00Z",
        ));
        f.observe_claude(&art_result(
            "a1",
            json!({"slug": "s-1", "url": "https://claude.ai/artifact/s-1",
                "title": "Directions", "type": "Design", "version": "v1"}),
            "2026-01-01T00:00:01Z",
        ));
        f.observe_claude(&art_call(
            "a2",
            &format!("{p}publish_version"),
            json!({"slug": "s-1", "base_version": "v1", "content": "<html>"}),
            "2026-01-01T00:01:00Z",
        ));
        f.observe_claude(&art_result(
            "a2",
            json!({"slug": "s-1", "url": "https://claude.ai/artifact/s-1", "version": "v2"}),
            "2026-01-01T00:01:01Z",
        ));
        f.observe_claude(&art_call(
            "a3",
            &format!("{p}edit_version"),
            json!({"slug": "s-1", "base_version": "v2", "title": "Directions 2"}),
            "2026-01-01T00:02:00Z",
        ));
        f.observe_claude(&art_result(
            "a3",
            json!({"slug": "s-1", "url": "https://claude.ai/artifact/s-1"}),
            "2026-01-01T00:02:01Z",
        ));
        // Another artifact, published (not created from a type), then deleted.
        f.observe_claude(&art_call(
            "b1",
            &format!("{p}publish_version"),
            json!({"title": "Scratch", "content": "<html>"}),
            "2026-01-01T00:03:00Z",
        ));
        f.observe_claude(&art_result(
            "b1",
            json!({"slug": "s-2", "url": "https://claude.ai/artifact/s-2", "title": "Scratch"}),
            "2026-01-01T00:03:01Z",
        ));
        assert_eq!(f.activity().artifacts.len(), 2);
        f.observe_claude(&art_call(
            "b2",
            &format!("{p}delete_artifact"),
            json!({"slug": "s-2"}),
            "2026-01-01T00:04:00Z",
        ));
        f.observe_claude(&art_result(
            "b2",
            json!({"deleted": true}),
            "2026-01-01T00:04:01Z",
        ));
        let arts = &f.activity().artifacts;
        assert_eq!(arts.len(), 1);
        let a = &arts[0];
        assert_eq!(a.slug, "s-1");
        assert_eq!(a.title, "Directions 2");
        assert_eq!(a.kind.as_deref(), Some("Design"));
        assert!(a.created);
        assert_eq!(
            a.updated_at,
            parse_rfc3339_ms("2026-01-01T00:02:01Z").unwrap()
        );
        let wire = serde_json::to_value(a).unwrap();
        assert_eq!(wire["updatedAt"], a.updated_at);
        assert_eq!(wire["url"], "https://claude.ai/artifact/s-1");
    }

    #[test]
    fn artifact_results_with_a_trailing_note_and_a_canvas_index() {
        let mut f = ActivityFold::default();
        let call = json!({"type": "assistant", "timestamp": "2026-12-19T22:00:00Z", "message": {"content": [
            {"type": "tool_use", "id": "c1", "name": "mcp__claude-artifacts__create_from_type",
             "input": {"slug": "type-slug", "title": "Dialog directions"}}]}});
        let result = json!({"type": "user", "timestamp": "2026-12-19T22:00:01Z", "message": {"content": [
            {"type": "tool_result", "tool_use_id": "c1", "content": [{"type": "text", "text":
             "{\"slug\":\"s1\",\"url\":\"https://claude.ai/artifact/abc\",\"title\":\"Dialog directions\",\"type\":{\"slug\":\"t\"},\"content\":{\"index\":\"project/canvas.json\"}}When you tell the user, say you created it."}]}]}});
        f.observe_claude(&call);
        f.observe_claude(&result);
        let a = f.activity().artifacts.clone();
        assert_eq!(a.len(), 1);
        assert_eq!(a[0].title, "Dialog directions");
        assert_eq!(a[0].kind.as_deref(), Some("Design"));
    }

    #[test]
    fn artifact_errors_and_foreign_tools_are_ignored() {
        let mut f = ActivityFold::default();
        f.observe_claude(&art_call(
            "e1",
            "mcp__x__publish_version",
            json!({"title": "T"}),
            "2026-01-01T00:00:00Z",
        ));
        f.observe_claude(&json!({"type": "user", "timestamp": "2026-01-01T00:00:01Z",
            "message": {"role": "user", "content": [
                {"type": "tool_result", "tool_use_id": "e1", "is_error": true,
                 "content": "{\"slug\":\"x\",\"url\":\"https://claude.ai/artifact/x\"}"}]}}));
        assert!(f.activity().artifacts.is_empty());
    }
}
