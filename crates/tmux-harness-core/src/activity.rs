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
//! Codex names its model in the `turn_context` records and OpenCode in the
//! message data; neither has tasks here.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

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
}

/// The model and the tasks of a session.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Activity {
    pub model: Option<String>,
    pub tasks: Vec<Task>,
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
}

impl ActivityFold {
    pub fn snapshot(&self) -> Activity {
        self.activity.clone()
    }

    pub fn activity(&self) -> &Activity {
        &self.activity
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
            Some("assistant") => self.claude_assistant(v, ts),
            Some("user") => self.claude_user(v, ts),
            // A notification that arrives while a turn runs is absorbed into it and kept
            // as an attachment (`queued_command`), not as a `user` record.
            Some("attachment") => {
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
        if v.get("type").and_then(Value::as_str) == Some("turn_context")
            && let Some(model) = v
                .pointer("/payload/model")
                .and_then(Value::as_str)
                .filter(|m| !m.is_empty())
        {
            self.set_model(model);
        }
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
            _ => {}
        }
    }

    fn start(&mut self, id: &str, kind: TaskKind, label: String, detail: Option<String>, ts: u64) {
        if self.activity.tasks.iter().any(|t| t.id == id) {
            return;
        }
        self.activity.tasks.push(Task {
            id: id.to_string(),
            kind,
            label,
            detail,
            status: TaskStatus::Running,
            started_at: ts,
            ended_at: None,
            transcript: None,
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
                // A monitor's event: the task goes on.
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
    }
}
