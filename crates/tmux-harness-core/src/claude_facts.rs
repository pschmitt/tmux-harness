//! What Claude Code tells without the screen: facts folded from its transcript, its hook
//! payloads and its status-line input.
//!
//! - [`TranscriptTail`] reads the appended part of a transcript and folds the `queue-operation`
//!   records (the queued prompts) and the `permission-mode` records.
//! - [`HookFacts`] folds hook payloads: the permission mode, the foreground `Bash` calls in
//!   flight, a hit usage limit and a model switch.
//! - [`StatusLine`] parses the JSON Claude pipes into its status-line command.
//!
//! All of it is pure (files aside) and tested with small made-up fixtures.

use std::collections::{HashMap, VecDeque};
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};

use serde_json::Value;

use crate::mode::PermissionMode;
use crate::transcript::unwrap_pasted_content;

/// The most a first look at a transcript reads (its tail); later polls read all that was appended.
const MAX_READ: u64 = 256 * 1024;

// ---------------------------------------------------------------------------
// Transcript

/// How many prompts taken back are remembered.
const POPPED: usize = 256;

/// What the transcript records say so far.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TranscriptFacts {
    /// Prompts of the user's that wait in Claude's queue (the length of `queue`).
    pub queued: u32,
    /// What waits in the queue, oldest first, as the `queue-operation` records leave it: the
    /// user's prompts and what other senders put there (only the prompts are counted).
    queue: Vec<String>,
    /// What was taken back out of the queue to edit it (`popAll`), the last [`POPPED`].
    popped: VecDeque<String>,
    /// Counts what went through `popped`.
    pub pops: u64,
    /// The mode of the last `permission-mode` record.
    pub permission_mode: Option<PermissionMode>,
    /// Counts the `permission-mode` records seen (lets a reader notice a record that repeats
    /// the same mode).
    pub mode_records: u64,
}

/// Queued by something else than the user: Claude queues the notices of background tasks and the
/// messages of its subagents and of other sessions like prompts. The record names no origin.
fn is_injected(content: &str) -> bool {
    let content = content.trim_start();
    [
        "<task-notification>",
        "<agent-message ",
        "<cross-session-message ",
    ]
    .iter()
    .any(|tag| content.starts_with(tag))
}

impl TranscriptFacts {
    /// The user's prompts in the queue, oldest first.
    pub fn prompts(&self) -> Vec<String> {
        let prompts = self.queue.iter().filter(|q| !is_injected(q));
        crate::facts::queue_texts(prompts.map(|q| unwrap_pasted_content(q)))
    }

    /// How many entries of the queue `is` holds for, whole as they are.
    pub fn count_queued(&self, is: impl Fn(&str) -> bool) -> usize {
        let prompts = self.queue.iter().filter(|q| !is_injected(q));
        prompts.filter(|q| is(&unwrap_pasted_content(q))).count()
    }

    /// The prompts taken back since `pops` was `mark`, whole and in the order of the queue.
    pub fn popped_since(&self, mark: u64) -> Vec<String> {
        let new = usize::try_from(self.pops.saturating_sub(mark)).unwrap_or(usize::MAX);
        let skip = self.popped.len().saturating_sub(new);
        let popped = self.popped.iter().skip(skip);
        popped
            .filter(|q| !is_injected(q))
            .map(|q| unwrap_pasted_content(q))
            .collect()
    }

    fn pop(&mut self, content: String) {
        self.pops += 1;
        self.popped.push_back(content);
        if self.popped.len() > POPPED {
            self.popped.pop_front();
        }
    }

    /// Folds one transcript line (JSON, without the newline).
    pub fn fold_line(&mut self, line: &[u8]) {
        // Cheap filter before the parse: Claude writes compact JSON, the records of interest
        // are rare among the transcript's lines.
        let has = |needle: &[u8]| line.windows(needle.len()).any(|w| w == needle);
        let queue = has(b"\"queue-operation\"");
        let mode = has(b"\"permission-mode\"");
        if !(queue || mode) {
            return;
        }
        let Ok(v) = serde_json::from_slice::<Value>(line) else {
            return;
        };
        match v.get("type").and_then(Value::as_str) {
            // The queue is kept by content: Claude also queues what is not the
            // user's (`is_injected`), `remove` takes out one entry by its content, `dequeue`
            // the oldest and `popAll` takes everything back into the composer: one record for
            // each prompt (2.1.358), or one for all without a content.
            Some("queue-operation") => {
                let content = v.get("content").and_then(Value::as_str).unwrap_or("");
                match v.get("operation").and_then(Value::as_str) {
                    Some("enqueue") => self.queue.push(content.to_string()),
                    Some("dequeue") => {
                        if !self.queue.is_empty() {
                            self.queue.remove(0);
                        }
                    }
                    Some("remove") => {
                        if let Some(i) = self.queue.iter().position(|q| q == content) {
                            self.queue.remove(i);
                        }
                    }
                    Some("popAll") => {
                        let all = std::mem::take(&mut self.queue);
                        if content.is_empty() {
                            all.into_iter().for_each(|q| self.pop(q));
                        } else {
                            self.pop(content.to_string());
                        }
                    }
                    _ => {}
                }
                let prompts = self.queue.iter().filter(|q| !is_injected(q)).count();
                self.queued = u32::try_from(prompts).unwrap_or(u32::MAX);
            }
            Some("permission-mode") => {
                if let Some(mode) = v
                    .get("permissionMode")
                    .and_then(Value::as_str)
                    .and_then(PermissionMode::parse)
                {
                    self.permission_mode = Some(mode);
                    self.mode_records += 1;
                }
            }
            _ => {}
        }
    }
}

/// Follows one transcript file and keeps its [`TranscriptFacts`]. A poll costs one `stat` when
/// nothing was appended; otherwise it reads only the new whole lines. The first look reads the
/// file's tail (at most 256 KiB).
#[derive(Default)]
pub struct TranscriptTail {
    path: String,
    offset: Option<u64>,
    facts: TranscriptFacts,
}

impl TranscriptTail {
    pub fn facts(&self) -> &TranscriptFacts {
        &self.facts
    }

    /// Reads what was appended to `path`; true when the facts changed.
    pub fn poll(&mut self, path: &str) -> bool {
        let seen = |f: &TranscriptFacts| (f.queue.clone(), f.permission_mode, f.mode_records);
        let before = seen(&self.facts);
        if self.path != path {
            self.path = path.to_string();
            self.offset = None;
            self.facts = TranscriptFacts::default();
        }
        self.read();
        seen(&self.facts) != before
    }

    fn read(&mut self) {
        let path = self.path.as_str();
        if path.is_empty() {
            return;
        }
        let Ok(len) = std::fs::metadata(path).map(|m| m.len()) else {
            self.offset = None;
            return;
        };
        let mut start = match self.offset {
            Some(o) if len == o => return,
            Some(o) if len > o => o,
            old => {
                if old.is_some() {
                    // Rewritten: start over
                    self.facts = TranscriptFacts::default();
                }
                len.saturating_sub(MAX_READ)
            }
        };
        // Only the first look may begin in the middle of a line, which is dropped
        let mut cut = start > 0 && self.offset.is_none_or(|o| len < o);
        let Ok(mut file) = std::fs::File::open(path) else {
            self.offset = None;
            return;
        };
        if file.seek(SeekFrom::Start(start)).is_err() {
            return;
        }
        // Everything appended is read, line by line, however much it is: one image is a line of
        // megabytes, and a skipped `queue-operation` record would leave the count wrong for good.
        let mut reader = BufReader::new(file.take(len - start));
        let mut line = Vec::new();
        loop {
            line.clear();
            match reader.read_until(b'\n', &mut line) {
                // Only whole lines: the writer may be in the middle of one
                Ok(n) if n > 0 && line.ends_with(b"\n") => {
                    start += n as u64;
                    if !std::mem::take(&mut cut) {
                        self.facts.fold_line(&line);
                    }
                    self.offset = Some(start);
                }
                _ => return,
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Hooks

/// A usage limit Claude reported.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LimitHit {
    /// Unix seconds the hook arrived.
    pub since: u64,
    /// Claude's text about it (`StopFailure.error_details`), when it sent one.
    pub detail: Option<String>,
    /// What the `quota_auto_resume_*` notification said: `stale` or `disabled` (Claude will not
    /// resume by itself); `None` while no such notification came.
    pub auto_resume: Option<String>,
}

/// What a pane's hook payloads add up to.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HookFacts {
    /// The `permission_mode` of the latest payload that had one.
    pub permission_mode: Option<PermissionMode>,
    /// The model a `PostModelSwitch` switched to, or a payload named.
    pub model: Option<String>,
    /// `effort.level` of the latest payload that had one.
    pub effort: Option<String>,
    /// The size of the context window, in tokens.
    pub context_size: Option<u64>,
    pub limit: Option<LimitHit>,
    /// The commands and subagents that run in the foreground, by `tool_use_id`, and since when:
    /// `PreToolUse` seen, no `PostToolUse` or `PostToolUseFailure` yet.
    foreground: HashMap<String, u64>,
    /// A `PreToolUse` of the main agent arrived: the session's tool hooks work, so an empty
    /// `foreground` means no command runs.
    tool_hooks: bool,
}

fn field<'a>(event: &'a Value, key: &str) -> &'a str {
    event.get(key).and_then(Value::as_str).unwrap_or_default()
}

impl HookFacts {
    /// The foreground calls in flight, by `tool_use_id`, and since when; `None` when this
    /// session's tool hooks were never seen (an unhooked session: the screen decides).
    pub fn foreground(&self) -> Option<&HashMap<String, u64>> {
        self.tool_hooks.then_some(&self.foreground)
    }

    /// Folds one hook payload; true when a fact changed.
    pub fn apply(&mut self, event: &Value, now: u64) -> bool {
        let before = self.clone();
        let name = field(event, "hook_event_name");
        if let Some(mode) = event
            .get("permission_mode")
            .and_then(Value::as_str)
            .and_then(PermissionMode::parse)
        {
            self.permission_mode = Some(mode);
        }
        // Subagents run in the same session and tag their events with `agent_id`
        let main_agent = field(event, "agent_id").is_empty();
        if main_agent {
            // (A subagent runs its own model at its own effort)
            let named = |p: &str| {
                let v = event.pointer(p).and_then(Value::as_str)?;
                (!v.is_empty()).then(|| v.to_string())
            };
            if let Some(model) = named("/model") {
                self.model = Some(model);
            }
            if let Some(effort) = named("/effort/level") {
                self.effort = Some(effort);
            }
            if let Some(size) = event
                .pointer("/context_window/context_window_size")
                .and_then(Value::as_u64)
            {
                self.context_size = Some(size);
            }
        }
        let id = field(event, "tool_use_id");
        match name {
            "PreToolUse" if main_agent => {
                self.tool_hooks = true;
                let background = event
                    .pointer("/tool_input/run_in_background")
                    .and_then(Value::as_bool)
                    == Some(true);
                let moves = matches!(field(event, "tool_name"), "Bash" | "Agent" | "Task");
                if moves && !background && !id.is_empty() {
                    self.foreground.insert(id.to_string(), now);
                }
            }
            "PostToolUse" | "PostToolUseFailure" | "PermissionDenied" if main_agent => {
                self.foreground.remove(id);
            }
            // The turn ended or the session began again: nothing runs
            "Stop" | "StopFailure" | "Interrupt" | "UserPromptSubmit" | "SessionStart"
            | "SessionEnd"
                if main_agent =>
            {
                self.foreground.clear();
            }
            "PostModelSwitch" => {
                let to = field(event, "to_model");
                if !to.is_empty() {
                    self.model = Some(to.to_string());
                }
            }
            _ => {}
        }
        match name {
            "StopFailure" if field(event, "error") == "rate_limit" => {
                let detail = Some(field(event, "error_details"))
                    .filter(|d| !d.is_empty())
                    .map(str::to_string);
                let auto_resume = self.limit.as_ref().and_then(|l| l.auto_resume.clone());
                self.limit = Some(LimitHit {
                    since: now,
                    detail,
                    auto_resume,
                });
            }
            "Notification" => match field(event, "notification_type") {
                // Claude resumed by itself
                "quota_auto_resume_fired" => self.limit = None,
                kind @ ("quota_auto_resume_stale" | "quota_auto_resume_disabled") => {
                    let kind = kind.trim_start_matches("quota_auto_resume_");
                    let limit = self.limit.get_or_insert(LimitHit {
                        since: now,
                        detail: None,
                        auto_resume: None,
                    });
                    limit.auto_resume = Some(kind.to_string());
                }
                _ => {}
            },
            // A new turn or a finished one: the limit is over
            "UserPromptSubmit" | "Stop" | "SessionEnd" => self.limit = None,
            _ => {}
        }
        *self != before
    }
}

// ---------------------------------------------------------------------------
// Status line

/// A window of Claude's rate limit.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LimitWindow {
    pub used_percentage: f64,
    /// Unix seconds.
    pub resets_at: Option<i64>,
}

/// The parts of Claude's status-line JSON the daemon uses.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct StatusLine {
    pub session_id: Option<String>,
    pub model_id: Option<String>,
    pub context_percent: Option<f64>,
    pub context_size: Option<u64>,
    pub cost_usd: Option<f64>,
    pub effort: Option<String>,
    pub five_hour: Option<LimitWindow>,
    pub seven_day: Option<LimitWindow>,
}

impl StatusLine {
    pub fn parse(v: &Value) -> Self {
        let text = |p: &str| v.pointer(p).and_then(Value::as_str).map(str::to_string);
        let num = |p: &str| v.pointer(p).and_then(Value::as_f64);
        let window = |p: &str| {
            let used = num(&format!("{p}/used_percentage"))?;
            Some(LimitWindow {
                used_percentage: used,
                resets_at: v
                    .pointer(&format!("{p}/resets_at"))
                    .and_then(Value::as_f64)
                    .map(|r| r as i64),
            })
        };
        Self {
            session_id: text("/session_id"),
            model_id: text("/model/id"),
            context_percent: num("/context_window/used_percentage"),
            context_size: v
                .pointer("/context_window/context_window_size")
                .and_then(Value::as_u64),
            cost_usd: num("/cost/total_cost_usd"),
            effort: text("/effort/level"),
            five_hour: window("/rate_limits/five_hour"),
            seven_day: window("/rate_limits/seven_day"),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use serde_json::json;

    use super::*;

    fn op(name: &str) -> String {
        op_with(name, "")
    }

    fn op_with(name: &str, content: &str) -> String {
        format!(
            "{}\n",
            json!({"type": "queue-operation", "operation": name, "content": content, "sessionId": "s"})
        )
    }

    fn mode(name: &str) -> String {
        format!(
            "{}\n",
            json!({"type": "permission-mode", "permissionMode": name})
        )
    }

    #[test]
    fn queue_operations_make_the_queue_size() {
        let mut f = TranscriptFacts::default();
        for line in [
            op("enqueue"),
            op("enqueue"),
            op("enqueue"),
            op("dequeue"),
            op("remove"),
        ] {
            f.fold_line(line.trim().as_bytes());
        }
        assert_eq!(f.queued, 1);
        // A dequeue with nothing queued (the tail started in the middle) stays at 0
        f.fold_line(op("dequeue").trim().as_bytes());
        f.fold_line(op("dequeue").trim().as_bytes());
        assert_eq!(f.queued, 0);
        // Other records and broken lines are skipped
        f.fold_line(b"{\"type\":\"assistant\"}");
        f.fold_line(b"not json \"queue-operation\"");
        assert_eq!(f.queued, 0);
    }

    #[test]
    fn the_queue_is_kept_by_content() {
        let mut f = TranscriptFacts::default();
        for line in [
            op_with("enqueue", "first"),
            op_with("enqueue", "<task-notification>\n<task-id>x</task-id>"),
            op_with(
                "enqueue",
                "<agent-message from=\"a1\">\nThe report\n</agent-message>",
            ),
            op_with(
                "enqueue",
                "<cross-session-message from=\"b2\">\nHello\n</cross-session-message>",
            ),
            op_with("enqueue", "second"),
            // A task notice taken out does not touch the prompts
            op_with("remove", "<task-notification>\n<task-id>x</task-id>"),
            // A notice sent on its own: its dequeue carries no content and takes the oldest
            op_with("enqueue", "<task-notification>\n<task-id>y</task-id>"),
        ] {
            f.fold_line(line.trim().as_bytes());
        }
        assert_eq!(f.prompts(), ["first", "second"]);
        assert_eq!(f.queued, 2);
        f.fold_line(op_with("remove", "second").trim().as_bytes());
        assert_eq!(f.queued, 1);
        // A remove of something never seen (the tail started later) changes nothing
        f.fold_line(op_with("remove", "older").trim().as_bytes());
        assert_eq!(f.queued, 1);
        f.fold_line(op_with("enqueue", "third").trim().as_bytes());
        // popAll takes everything back
        f.fold_line(op("popAll").trim().as_bytes());
        assert_eq!(f.queued, 0);
        assert_eq!(f.popped_since(0), ["first", "third"]);
    }

    #[test]
    fn what_was_taken_back_to_edit_it() {
        // Claude 2.1.358: Up with four prompts in the queue
        let log =
            include_str!("../tests/fixtures/transcripts/claude_queue_taken_back_2_1_358.jsonl");
        let mut f = TranscriptFacts::default();
        let (before, after): (Vec<_>, Vec<_>) = log.lines().partition(|l| !l.contains("popAll"));
        for line in before {
            f.fold_line(line.as_bytes());
        }
        let queue = [
            "first queued",
            "second queued\nwith a second line",
            "long line 1\nlong line 2\nlong line 3\nlong line 4\nlong line 5\nlong line 6",
            "[Image #5] what colour is this",
        ];
        assert_eq!(f.prompts(), queue);
        let mark = f.pops;
        assert!(f.popped_since(mark).is_empty());
        for line in after {
            f.fold_line(line.as_bytes());
        }
        assert_eq!(f.queued, 0);
        assert_eq!(f.popped_since(mark), queue);
        assert_eq!(f.popped_since(mark + 3), queue[3..]);
        assert!(f.popped_since(f.pops).is_empty());
    }

    #[test]
    fn permission_mode_records_set_the_mode() {
        let mut f = TranscriptFacts::default();
        f.fold_line(mode("plan").trim().as_bytes());
        assert_eq!(f.permission_mode, Some(PermissionMode::Plan));
        f.fold_line(mode("bypassPermissions").trim().as_bytes());
        assert_eq!(f.permission_mode, Some(PermissionMode::BypassPermissions));
        // A mode this crate does not know leaves the last one
        f.fold_line(mode("dontAsk").trim().as_bytes());
        assert_eq!(f.permission_mode, Some(PermissionMode::BypassPermissions));
        assert_eq!(f.mode_records, 2);
    }

    #[test]
    fn the_tail_reads_only_what_is_appended() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.jsonl");
        let p = path.to_str().unwrap();
        let append = |s: &str| {
            let mut f = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&path)
                .unwrap();
            f.write_all(s.as_bytes()).unwrap();
        };
        append(&format!(
            "{}{}{}",
            mode("default"),
            op("enqueue"),
            op("enqueue")
        ));
        let mut tail = TranscriptTail::default();
        // The first look folds the file's history
        assert!(tail.poll(p));
        assert_eq!(tail.facts().queued, 2);
        assert_eq!(tail.facts().permission_mode, Some(PermissionMode::Default));
        assert!(!tail.poll(p));
        append(&op("dequeue"));
        assert!(tail.poll(p));
        assert_eq!(tail.facts().queued, 1);
        // Records before and after a line longer than the first look's limit (an image) count
        let image = "x".repeat(2 * MAX_READ as usize);
        append(&format!("{}{image}\n{}", op("dequeue"), op("enqueue")));
        assert!(!tail.poll(p));
        append(&format!("{}{image}\n", op("dequeue")));
        assert!(tail.poll(p));
        assert_eq!(tail.facts().queued, 0);
        // A half-written line waits for its end
        let line = mode("plan");
        append(&line[..12]);
        assert!(!tail.poll(p));
        append(&line[12..]);
        assert!(tail.poll(p));
        assert_eq!(tail.facts().permission_mode, Some(PermissionMode::Plan));
        // Another file starts over; a vanished one costs nothing
        assert!(tail.poll(dir.path().join("none").to_str().unwrap()));
        assert_eq!(tail.facts(), &TranscriptFacts::default());
    }

    fn pre(id: &str, background: bool) -> Value {
        json!({"hook_event_name": "PreToolUse", "tool_name": "Bash", "tool_use_id": id,
            "permission_mode": "acceptEdits",
            "tool_input": {"command": "sleep 5", "run_in_background": background}})
    }

    fn post(name: &str, id: &str) -> Value {
        json!({"hook_event_name": name, "tool_name": "Bash", "tool_use_id": id})
    }

    #[test]
    fn a_foreground_bash_is_in_flight_between_pre_and_post() {
        let flying = |h: &HookFacts| h.foreground().map(|f| !f.is_empty());
        let mut h = HookFacts::default();
        // No tool hook yet: unknown, the screen decides
        assert_eq!(flying(&h), None);
        h.apply(&pre("t1", false), 1);
        assert_eq!(flying(&h), Some(true));
        h.apply(&post("PostToolUse", "other"), 2);
        assert_eq!(flying(&h), Some(true));
        h.apply(&post("PostToolUse", "t1"), 3);
        assert_eq!(flying(&h), Some(false));
        // Background calls and subagents' calls do not count
        h.apply(&pre("t2", true), 4);
        let mut sub = pre("t3", false);
        sub["agent_id"] = json!("a1");
        h.apply(&sub, 5);
        assert_eq!(flying(&h), Some(false));
        // A failure and the end of the turn end a call too
        h.apply(&pre("t4", false), 6);
        h.apply(&post("PostToolUseFailure", "t4"), 7);
        assert_eq!(flying(&h), Some(false));
        h.apply(&pre("t5", false), 8);
        h.apply(
            &json!({"hook_event_name": "Interrupt", "source": "user"}),
            9,
        );
        assert_eq!(flying(&h), Some(false));
    }

    #[test]
    fn the_hook_payload_carries_the_permission_mode() {
        let mut h = HookFacts::default();
        assert!(h.apply(&pre("t1", false), 1));
        assert_eq!(h.permission_mode, Some(PermissionMode::AcceptEdits));
        // A mode we do not model changes nothing
        h.apply(
            &json!({"hook_event_name": "Stop", "permission_mode": "dontAsk"}),
            2,
        );
        assert_eq!(h.permission_mode, Some(PermissionMode::AcceptEdits));
        h.apply(
            &json!({"hook_event_name": "Stop", "permission_mode": "plan"}),
            3,
        );
        assert_eq!(h.permission_mode, Some(PermissionMode::Plan));
    }

    #[test]
    fn a_rate_limit_stop_failure_sets_the_limit_until_the_next_turn() {
        let mut h = HookFacts::default();
        h.apply(
            &json!({"hook_event_name": "StopFailure", "error": "server_error"}),
            1,
        );
        assert_eq!(h.limit, None);
        h.apply(
            &json!({"hook_event_name": "StopFailure", "error": "rate_limit",
                "error_details": "429 Too Many Requests"}),
            5,
        );
        let limit = h.limit.clone().unwrap();
        assert_eq!(
            (limit.since, limit.detail.as_deref()),
            (5, Some("429 Too Many Requests"))
        );
        h.apply(
            &json!({"hook_event_name": "Notification",
                "notification_type": "quota_auto_resume_disabled"}),
            6,
        );
        assert_eq!(
            h.limit.as_ref().unwrap().auto_resume.as_deref(),
            Some("disabled")
        );
        h.apply(&json!({"hook_event_name": "UserPromptSubmit"}), 7);
        assert_eq!(h.limit, None);
        // Claude resumed by itself
        h.apply(
            &json!({"hook_event_name": "StopFailure", "error": "rate_limit"}),
            8,
        );
        h.apply(
            &json!({"hook_event_name": "Notification",
                "notification_type": "quota_auto_resume_fired"}),
            9,
        );
        assert_eq!(h.limit, None);
    }

    #[test]
    fn a_model_switch_names_the_model() {
        let mut h = HookFacts::default();
        assert!(h.apply(
            &json!({"hook_event_name": "PostModelSwitch", "from_model": "a", "to_model": "b",
                "source": "user"}),
            1
        ));
        assert_eq!(h.model.as_deref(), Some("b"));
    }

    #[test]
    fn the_status_line_json_is_read() {
        let v = json!({
            "session_id": "abc", "model": {"id": "claude-x-1", "display_name": "X"},
            "cost": {"total_cost_usd": 0.5},
            "context_window": {"context_window_size": 200000, "used_percentage": 8},
            "effort": {"level": "high"},
            "rate_limits": {
                "five_hour": {"used_percentage": 23.5, "resets_at": 1738425600},
                "seven_day": {"used_percentage": 41.2}}});
        let s = StatusLine::parse(&v);
        assert_eq!(s.model_id.as_deref(), Some("claude-x-1"));
        assert_eq!(s.context_percent, Some(8.0));
        assert_eq!(s.context_size, Some(200000));
        assert_eq!(s.cost_usd, Some(0.5));
        assert_eq!(s.effort.as_deref(), Some("high"));
        assert_eq!(
            s.five_hour,
            Some(LimitWindow {
                used_percentage: 23.5,
                resets_at: Some(1738425600)
            })
        );
        assert_eq!(s.seven_day.unwrap().resets_at, None);
        // Early in a session most of it is missing
        assert_eq!(StatusLine::parse(&json!({})), StatusLine::default());
    }
}
