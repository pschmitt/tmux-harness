use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{BufRead, BufReader, Seek, SeekFrom};
use std::path::Path;
use std::time::Duration;

use serde_json::Value;

use crate::activity::{
    Activity, ActivityFold, Task, TaskKind, TaskStatus, agy_conversation, agy_message,
};
use crate::images::ImageStore;
use crate::model::{
    AgentKind, ChatItem, Dialog, ImageRef, QuickOption, SessionInfo, Step, ToolStatus,
};
use crate::run::Tool;
use crate::send::message_chips;

/// Incremental parser state for a single agent JSONL transcript.
pub struct TranscriptParser {
    kind: AgentKind,
    images: ImageStore,
    session_id: Option<String>,
    pub items: Vec<ChatItem>,
    tool_index: HashMap<String, usize>,
    /// The `!` command whose output has not arrived yet.
    pending_shell: Option<usize>,
    next_seq: usize,
    /// The model and the tasks the raw records tell of.
    pub activity: ActivityFold,
    /// Read records of sub-agent conversations (`isSidechain`), as the
    /// transcript of a subagent consists of them.
    sidechain: bool,
    pub byte_offset: u64,
    last_db_sig: Option<(u64, u64, u64, u64)>,
    /// Signature `(len, mtime, wal_len, wal_mtime)` of the external title store
    /// (`session_index.jsonl` for Codex, `conversation_summaries.db` for agy),
    /// so it is never opened unless it changed.
    last_title_sig: Option<(u64, u64, u64, u64)>,
    /// Background task notices already shown, by task id and status: Claude can record one both
    /// as a queued attachment and as a user record.
    task_notices: std::collections::HashSet<(String, String)>,
    /// Claude's `compact_boundary` record was shown: the summary message after it is not a second
    /// notice.
    compact_boundary_shown: bool,
    /// The kind of the last Codex compaction record shown (`compacted` or `context_compacted`):
    /// Codex writes both for one compaction.
    codex_compaction: Option<&'static str>,
    /// agy: the user typed something here, which is never so in a subagent's conversation.
    agy_typed: bool,
}

impl TranscriptParser {
    pub fn new(kind: AgentKind, images: ImageStore) -> Self {
        Self {
            kind,
            images,
            session_id: None,
            items: Vec::new(),
            tool_index: HashMap::new(),
            pending_shell: None,
            next_seq: 0,
            activity: ActivityFold::default(),
            sidechain: false,
            byte_offset: 0,
            last_db_sig: None,
            last_title_sig: None,
            task_notices: std::collections::HashSet::new(),
            compact_boundary_shown: false,
            codex_compaction: None,
            agy_typed: false,
        }
    }

    /// Parses a subagent's transcript, whose records are all sidechain ones.
    pub fn with_sidechain(mut self, sidechain: bool) -> Self {
        self.sidechain = sidechain;
        self
    }

    pub fn with_session_id(mut self, session_id: impl Into<String>) -> Self {
        self.set_session_id(&session_id.into());
        self
    }

    pub fn set_session_id(&mut self, session_id: &str) {
        let raw = session_id
            .split_once(':')
            .map_or(session_id, |(_, r)| r)
            .to_string();
        if !raw.is_empty() && !raw.starts_with("pane-") {
            self.session_id = Some(raw);
        }
    }

    pub fn has_session_id(&self) -> bool {
        self.session_id.is_some()
    }

    /// Read any newly appended lines from `path` starting at `self.byte_offset`.
    /// Returns the items that were added or updated.
    pub fn read_new(&mut self, path: &Path) -> std::io::Result<Vec<ChatItem>> {
        self.read_new_after(path, self.byte_offset)
    }

    /// Read from `self.byte_offset` to EOF and return every item produced by JSONL lines
    /// whose end offset is strictly greater than `emit_after_offset`.
    /// This lets a reconnecting WebSocket prime `tool_index` / `next_seq` from byte 0
    /// while replaying only items appended after the client's last seen byte offset.
    pub fn read_new_after(
        &mut self,
        path: &Path,
        emit_after_offset: u64,
    ) -> std::io::Result<Vec<ChatItem>> {
        let mut emit_after_offset = emit_after_offset;
        if self.kind == AgentKind::Opencode {
            return self.read_opencode_sqlite(path, emit_after_offset);
        }
        self.refresh_external_title(path);
        // Check metadata via stat() BEFORE opening the file so idle ticks never trigger IN_OPEN/IN_CLOSE!
        let len = std::fs::metadata(path)?.len();
        if len == self.byte_offset {
            return Ok(Vec::new());
        }
        let mut file = File::open(path)?;
        if len < self.byte_offset {
            // File was truncated/rotated; reset.
            self.items.clear();
            self.tool_index.clear();
            self.pending_shell = None;
            self.next_seq = 0;
            self.activity = ActivityFold::default();
            self.byte_offset = 0;
            // Everything in the new file is new to the caller
            emit_after_offset = 0;
        }
        file.seek(SeekFrom::Start(self.byte_offset))?;
        let mut reader = BufReader::new(file);
        let mut line = String::new();
        let mut emitted = Vec::new();
        let mut scratch = Vec::new();
        loop {
            line.clear();
            let n = reader.read_line(&mut line)?;
            if n == 0 {
                break;
            }
            // Wait for complete newline-terminated lines so partial writes aren't dropped.
            if !line.ends_with('\n') {
                break;
            }
            self.byte_offset += n as u64;
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            if let Ok(value) = serde_json::from_str::<Value>(trimmed) {
                scratch.clear();
                self.ingest_value(&value, &mut scratch);
                if self.byte_offset > emit_after_offset {
                    emitted.append(&mut scratch);
                }
            }
        }
        Ok(emitted)
    }

    /// Parse a single JSON value (also used by unit tests).
    pub fn ingest_value(&mut self, value: &Value, changed: &mut Vec<ChatItem>) {
        match self.kind {
            AgentKind::Claude => self.activity.observe_claude(value),
            AgentKind::Codex => self.activity.observe_codex(value),
            AgentKind::Agy => self.activity.observe_agy(value),
            AgentKind::Opencode => {}
        }
        match self.kind {
            AgentKind::Claude => self.ingest_claude(value, changed),
            AgentKind::Codex => self.ingest_codex(value, changed),
            AgentKind::Agy => self.ingest_agy(value, changed),
            AgentKind::Opencode => self.ingest_opencode_row(value, changed),
        }
    }

    /// Refreshes the conversation title from an external agent store (Codex
    /// `session_index.jsonl`, agy `conversation_summaries.db`), gated by
    /// `(len, mtime)` so unchanged files are never opened.
    fn refresh_external_title(&mut self, transcript_path: &Path) {
        let sig_for = |p: &Path| -> (u64, u64) {
            std::fs::metadata(p)
                .map(|m| {
                    let mt = m
                        .modified()
                        .ok()
                        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                        .map(|d| d.as_nanos() as u64)
                        .unwrap_or(0);
                    (m.len(), mt)
                })
                .unwrap_or((0, 0))
        };
        match self.kind {
            AgentKind::Codex => {
                let Some(sid) = self.session_id.as_deref() else {
                    return;
                };
                let Some(index_path) = transcript_path
                    .ancestors()
                    .skip(1)
                    .take(5)
                    .map(|dir| dir.join("session_index.jsonl"))
                    .find(|p| p.is_file())
                else {
                    return;
                };
                let (len, mt) = sig_for(&index_path);
                let sig = (len, mt, 0, 0);
                if self.last_title_sig == Some(sig) {
                    return;
                }
                self.last_title_sig = Some(sig);
                let Ok(file) = File::open(&index_path) else {
                    return;
                };
                let mut found: Option<String> = None;
                for line in BufReader::new(file).lines().map_while(Result::ok) {
                    if !line.contains(sid) {
                        continue;
                    }
                    if let Ok(v) = serde_json::from_str::<Value>(&line)
                        && v.get("id").and_then(Value::as_str) == Some(sid)
                        && let Some(name) = v
                            .get("thread_name")
                            .and_then(Value::as_str)
                            .filter(|s| !s.trim().is_empty())
                    {
                        found = Some(name.to_string());
                    }
                }
                if let Some(title) = found {
                    self.activity.set_title(&title);
                }
            }
            AgentKind::Agy => {
                let conv_id = self.session_id.clone().or_else(|| {
                    let parts: Vec<&str> = transcript_path
                        .components()
                        .filter_map(|c| c.as_os_str().to_str())
                        .collect();
                    parts
                        .iter()
                        .position(|&p| p == "brain")
                        .and_then(|i| parts.get(i + 1))
                        .map(|s| (*s).to_string())
                });
                let Some(conv_id) = conv_id.filter(|s| !s.is_empty()) else {
                    return;
                };
                let Some(db_path) = transcript_path
                    .ancestors()
                    .skip(1)
                    .take(6)
                    .map(|dir| dir.join("conversation_summaries.db"))
                    .find(|p| p.is_file())
                else {
                    return;
                };
                let wal_path = std::path::PathBuf::from(format!("{}-wal", db_path.display()));
                let (db_len, db_mt) = sig_for(&db_path);
                let (wal_len, wal_mt) = sig_for(&wal_path);
                let sig = (db_len, db_mt, wal_len, wal_mt);
                if self.last_title_sig == Some(sig) {
                    return;
                }
                self.last_title_sig = Some(sig);
                let escaped = conv_id.replace('\'', "''");
                let sql = format!(
                    "SELECT COALESCE(title, '') FROM conversation_summaries \
                     WHERE conversation_id = '{escaped}' LIMIT 1;"
                );
                if let Ok(answer) = Tool::new("sqlite3", Duration::from_secs(5))
                    .args(["-readonly", "-noheader", &db_path.to_string_lossy(), &sql])
                    .run()
                    && let Some(output) = answer.complete()
                {
                    let title = String::from_utf8_lossy(&output);
                    if !title.trim().is_empty() {
                        self.activity.set_title(title.trim());
                    }
                }
            }
            _ => {}
        }
    }

    fn read_opencode_sqlite(
        &mut self,
        db_path: &Path,
        emit_after_offset: u64,
    ) -> std::io::Result<Vec<ChatItem>> {
        let Some(sid) = self.session_id.clone() else {
            return Ok(Vec::new());
        };
        if !db_path.is_file() {
            return Ok(Vec::new());
        }
        // Avoid forking sqlite3 when neither opencode.db nor opencode.db-wal changed.
        let sig_for = |p: &Path| -> (u64, u64) {
            std::fs::metadata(p)
                .map(|m| {
                    let mt = m
                        .modified()
                        .ok()
                        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                        .map(|d| d.as_nanos() as u64)
                        .unwrap_or(0);
                    (m.len(), mt)
                })
                .unwrap_or((0, 0))
        };
        let wal_path = std::path::PathBuf::from(format!("{}-wal", db_path.display()));
        let (db_len, db_mt) = sig_for(db_path);
        let (wal_len, wal_mt) = sig_for(&wal_path);
        let sig = (db_len, db_mt, wal_len, wal_mt);
        if self.last_db_sig == Some(sig) && emit_after_offset >= self.items.len() as u64 {
            return Ok(Vec::new());
        }
        self.last_db_sig = Some(sig);
        let escaped = sid.replace('\'', "''");
        let sql_v2 = format!(
            "SELECT COALESCE(p.message_id || ':' || p.ordinal, m.id) AS part_id, \
                    m.id AS message_id, m.type AS msg_type, \
                    COALESCE(p.time_created, m.time_created) AS time_created, \
                    m.data AS msg_data, p.data AS part_data, \
                    COALESCE(s.title, '') AS session_title \
             FROM session_message m \
             LEFT JOIN session_part p ON p.message_id = m.id \
             LEFT JOIN session_v2 s ON s.id = m.session_id \
             WHERE m.session_id = '{escaped}' \
             ORDER BY m.seq ASC, COALESCE(p.ordinal, 0) ASC;"
        );
        let sql_v1 = format!(
            "SELECT COALESCE(p.id, m.id) AS part_id, m.id AS message_id, \
                    COALESCE(p.time_created, m.time_created) AS time_created, \
                    m.data AS msg_data, p.data AS part_data, \
                    COALESCE(s.title, '') AS session_title \
             FROM message m \
             LEFT JOIN part p ON p.message_id = m.id \
             LEFT JOIN session s ON s.id = m.session_id \
             WHERE m.session_id = '{escaped}' \
             ORDER BY m.time_created ASC, p.time_created ASC, p.id ASC;"
        );
        let mut rows: Vec<Value> = Vec::new();
        for sql in [sql_v2, sql_v1] {
            let answer = Tool::new("sqlite3", Duration::from_secs(20))
                .args(["-readonly", "-json", &db_path.to_string_lossy(), &sql])
                .max_output(256 << 20)
                .run();
            let answer = match answer {
                Ok(answer) => answer,
                // No answer is no empty conversation: keep what is known and ask again
                Err(error) if error.kind() == std::io::ErrorKind::TimedOut => {
                    self.last_db_sig = None;
                    return Err(error);
                }
                Err(_) => break,
            };
            if let Some(output) = answer.complete() {
                let parsed: Vec<Value> = serde_json::from_slice(&output).unwrap_or_default();
                if !parsed.is_empty() {
                    rows = parsed;
                    break;
                }
            }
        }
        let prev_items = std::mem::take(&mut self.items);
        self.tool_index.clear();
        self.next_seq = 0;
        let mut scratch = Vec::new();
        self.ingest_opencode_rows(&rows, &mut scratch);
        let mut emitted = Vec::new();
        let floor = emit_after_offset as usize;
        for (idx, item) in self.items.iter().enumerate() {
            let changed_existing = prev_items.get(idx).is_some_and(|old| old != item);
            let is_new = idx >= prev_items.len() && idx >= floor;
            if is_new || changed_existing {
                emitted.push(item.clone());
            }
        }
        self.byte_offset = self.items.len() as u64;
        Ok(emitted)
    }

    /// Ingests the joined rows of an OpenCode session in order. A failed assistant message
    /// carries its error in the message data, repeated on every row of its parts: it becomes
    /// one error item, after the last part of the message (a failed message often has none).
    pub fn ingest_opencode_rows(&mut self, rows: &[Value], changed: &mut Vec<ChatItem>) {
        if let Some(title) = rows
            .iter()
            .find_map(|r| r.get("session_title").and_then(Value::as_str))
            .filter(|t| !t.trim().is_empty())
        {
            self.activity.set_title(title);
        }
        for (i, row) in rows.iter().enumerate() {
            self.ingest_opencode_row(row, changed);
            let message_id = |r: &Value| {
                r.get("message_id")
                    .and_then(Value::as_str)
                    .map(str::to_string)
            };
            let last_of_message = rows
                .get(i + 1)
                .is_none_or(|next| message_id(next) != message_id(row));
            if last_of_message {
                self.ingest_opencode_error(row, changed);
            }
        }
    }

    /// The error of an OpenCode assistant message, as an error item. v2 databases record
    /// `error: {type, message, status, retryAfterMs}`, v1 ones `error: {name, data: {message,
    /// statusCode}}`. A turn the user interrupted (`aborted`) is no error.
    fn ingest_opencode_error(&mut self, row: &Value, changed: &mut Vec<ChatItem>) {
        let msg_str = row.get("msg_data").and_then(Value::as_str).unwrap_or("");
        let Ok(msg) = serde_json::from_str::<Value>(msg_str) else {
            return;
        };
        let role = row
            .get("msg_type")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .or_else(|| msg.get("role").and_then(Value::as_str))
            .unwrap_or("");
        let Some(err) = msg.get("error").filter(|e| e.is_object()) else {
            return;
        };
        if role != "assistant" {
            return;
        }
        let code = err
            .get("type")
            .and_then(Value::as_str)
            .map(str::to_string)
            .or_else(|| err.get("name").and_then(Value::as_str).map(snake_case));
        if matches!(
            code.as_deref(),
            Some("aborted" | "message_aborted_error" | "MessageAbortedError")
        ) {
            return;
        }
        let text = err
            .get("message")
            .or_else(|| err.pointer("/data/message"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .map(str::to_string)
            .or_else(|| code.clone())
            .unwrap_or_else(|| "Error".into());
        let http_status = err
            .get("status")
            .or_else(|| err.pointer("/data/statusCode"))
            .and_then(Value::as_u64)
            .and_then(|n| u16::try_from(n).ok());
        let id = format!(
            "err-{}",
            row.get("message_id")
                .and_then(Value::as_str)
                .unwrap_or_default()
        );
        let ts = row
            .get("time_created")
            .and_then(Value::as_i64)
            .map(|n| n.to_string());
        self.push_error(id, ts, text, "error", code, http_status, changed);
    }

    /// An error or retry notice of the agent. A retry notice directly before it is replaced in
    /// place (same id), so a run of retries is one item that ends as the final error.
    #[allow(clippy::too_many_arguments)]
    fn push_error(
        &mut self,
        id: String,
        timestamp: Option<String>,
        text: String,
        status: &str,
        code: Option<String>,
        http_status: Option<u16>,
        changed: &mut Vec<ChatItem>,
    ) {
        let id = match self.items.last() {
            Some(ChatItem::System {
                id: last,
                status: Some(s),
                ..
            }) if s == "retrying" => last.clone(),
            _ => id,
        };
        let item = ChatItem::System {
            id: id.clone(),
            timestamp,
            text: truncate(&text, 4000),
            status: Some(status.into()),
            code,
            http_status,
        };
        if let Some(idx) = self.items.iter().rposition(|i| i.id() == id) {
            if self.items[idx] != item {
                self.items[idx] = item.clone();
                changed.push(item);
            }
        } else {
            self.push_item(item, changed);
        }
    }

    fn ingest_opencode_row(&mut self, row: &Value, changed: &mut Vec<ChatItem>) {
        let msg_str = row.get("msg_data").and_then(Value::as_str).unwrap_or("");
        let part_str = row.get("part_data").and_then(Value::as_str).unwrap_or("");
        let Ok(msg) = serde_json::from_str::<Value>(msg_str) else {
            return;
        };
        if msg.get("summary").and_then(Value::as_bool).unwrap_or(false) {
            return;
        }
        self.activity.observe_opencode(&msg);
        let role = row
            .get("msg_type")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .or_else(|| msg.get("role").and_then(Value::as_str))
            .unwrap_or("");
        let part_id = row
            .get("part_id")
            .and_then(Value::as_str)
            .map(str::to_string);
        let ts = row
            .get("time_created")
            .and_then(Value::as_i64)
            .map(|n| n.to_string());

        // OpenCode v2 stores user message text directly in session_message.data without a session_part row.
        if part_str.is_empty() {
            if role == "user" {
                let text = msg.get("text").and_then(Value::as_str).unwrap_or("").trim();
                if !text.is_empty() {
                    let id = part_id.unwrap_or_else(|| self.next_id("oc-u"));
                    let images = extract_local_images(text, &self.images);
                    self.push_item(
                        ChatItem::User {
                            id,
                            timestamp: ts,
                            text: text.to_string(),
                            images,
                            chips: Vec::new(),
                        },
                        changed,
                    );
                }
            }
            return;
        }

        let Ok(part) = serde_json::from_str::<Value>(part_str) else {
            return;
        };
        let ptype = part.get("type").and_then(Value::as_str).unwrap_or("");

        match ptype {
            "text" => {
                let text = part
                    .get("text")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim();
                if text.is_empty() {
                    return;
                }
                let id = part_id.unwrap_or_else(|| self.next_id("oc"));
                let images = extract_local_images(text, &self.images);
                if role == "user" {
                    self.push_item(
                        ChatItem::User {
                            id,
                            timestamp: ts,
                            text: text.to_string(),
                            images,
                            chips: Vec::new(),
                        },
                        changed,
                    );
                } else {
                    self.push_item(
                        ChatItem::Assistant {
                            id,
                            timestamp: ts,
                            markdown: text.to_string(),
                            images,
                        },
                        changed,
                    );
                }
            }
            "reasoning" => {
                let text = part
                    .get("text")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim();
                if !text.is_empty() {
                    let id = part_id.unwrap_or_else(|| self.next_id("oc-th"));
                    self.push_item(
                        ChatItem::Thinking {
                            id,
                            timestamp: ts,
                            text: truncate(text, 4000),
                        },
                        changed,
                    );
                }
            }
            "compaction" => {
                let trigger = match part.get("auto").and_then(Value::as_bool) {
                    Some(true) => Some("auto"),
                    Some(false) => Some("manual"),
                    None => None,
                };
                let id = part_id.unwrap_or_else(|| self.next_id("oc-sys"));
                self.push_item(
                    ChatItem::System {
                        id,
                        timestamp: ts,
                        text: compaction_text(trigger, None),
                        status: Some(COMPACTED_STATUS.into()),
                        code: None,
                        http_status: None,
                    },
                    changed,
                );
            }
            "tool" => {
                let name = part
                    .get("name")
                    .or_else(|| part.get("tool"))
                    .and_then(Value::as_str)
                    .unwrap_or("tool")
                    .to_string();
                let state = part.get("state");
                let st_str = state
                    .and_then(|s| s.get("status"))
                    .and_then(Value::as_str)
                    .unwrap_or("running");
                let status = match st_str {
                    "completed" => ToolStatus::Ok,
                    "error" => ToolStatus::Error,
                    _ => ToolStatus::Running,
                };
                let input_val = state.and_then(|s| s.get("input"));
                let input = input_val.and_then(|v| serde_json::to_string_pretty(v).ok());
                let output = state
                    .and_then(|s| {
                        s.get("output")
                            .or_else(|| s.get("error"))
                            .and_then(Value::as_str)
                            .map(str::to_string)
                            .or_else(|| {
                                s.get("content")
                                    .and_then(Value::as_array)
                                    .map(|arr| {
                                        arr.iter()
                                            .filter_map(|c| c.get("text").and_then(Value::as_str))
                                            .collect::<Vec<_>>()
                                            .join("\n")
                                    })
                                    .filter(|s| !s.is_empty())
                            })
                    })
                    .map(|s| truncate(s.trim(), 8000));
                let title = state
                    .and_then(|s| s.get("title"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let summary = if !title.is_empty() {
                    title.to_string()
                } else {
                    input_val
                        .and_then(|v| {
                            v.get("command")
                                .or_else(|| v.get("path"))
                                .or_else(|| v.get("file_path"))
                                .or_else(|| v.get("pattern"))
                                .and_then(Value::as_str)
                                .map(|s| format!("{name} · {}", truncate(s.trim(), 80)))
                        })
                        .unwrap_or_else(|| name.clone())
                };
                let id = part_id.unwrap_or_else(|| self.next_id("oc-tc"));
                self.push_item(
                    ChatItem::ToolCall {
                        id,
                        timestamp: ts,
                        name,
                        summary,
                        input,
                        output,
                        status,
                        images: Vec::new(),
                        input_truncated: false,
                        output_truncated: false,
                    },
                    changed,
                );
            }
            _ => {}
        }
    }

    /// Shows a `<task-notification>` as a system line with its summary, once per task and status.
    fn push_task_notice(&mut self, text: &str, ts: Option<String>, changed: &mut Vec<ChatItem>) {
        let Some(summary) = task_notice_summary(text) else {
            return;
        };
        let status = task_notice_status(text);
        let task = tag_body(text, "task-id").unwrap_or_default().trim();
        if !task.is_empty() {
            // One that goes on can end the same way again, and go on again after that
            let again = status == "running";
            self.task_notices
                .retain(|(t, s)| t != task || (s == "running") == again);
            let said = if again {
                "running"
            } else {
                tag_body(text, "status").unwrap_or_default().trim()
            };
            if !self.task_notices.insert((task.into(), said.into())) {
                return;
            }
        }
        let id = self.next_id("sys");
        self.push_item(
            ChatItem::System {
                id,
                timestamp: ts,
                text: summary,
                status: Some(status),
                code: None,
                http_status: None,
            },
            changed,
        );
    }

    /// A message another Claude session sent to this one: a system line that names the sender, once
    /// per message (Claude records one that waited in its queue twice). False for anything else.
    fn push_peer_message(&mut self, v: &Value, changed: &mut Vec<ChatItem>) -> bool {
        let Some(origin) = v.get("origin").or_else(|| v.pointer("/attachment/origin")) else {
            return false;
        };
        let text = |key: &str| origin.get(key).and_then(Value::as_str).map(str::trim);
        if text("kind") != Some("peer") {
            return false;
        }
        let Some(body) = text("body").filter(|b| !b.is_empty()) else {
            return true;
        };
        if let Some(id) = text("msg_id")
            && !self.task_notices.insert((id.to_string(), "peer".into()))
        {
            return true;
        }
        // The first colon ends the name
        let name = text("name")
            .filter(|n| !n.is_empty())
            .unwrap_or("another session")
            .replace(':', " ");
        let line = format!("Message from {name}: {body}");
        self.push_system(line, PEER_STATUS, v, changed);
        true
    }

    fn push_system(&mut self, text: String, status: &str, v: &Value, changed: &mut Vec<ChatItem>) {
        let id = self.next_id("sys");
        let timestamp = v.get("timestamp").and_then(Value::as_str);
        self.push_item(
            ChatItem::System {
                id,
                timestamp: timestamp.map(str::to_string),
                text,
                status: Some(status.into()),
                code: None,
                http_status: None,
            },
            changed,
        );
    }

    /// The user message that carries a compaction's summary: the notice, unless the agent's own
    /// boundary record showed it already.
    fn push_compaction_summary(&mut self, ts: Option<String>, changed: &mut Vec<ChatItem>) {
        if std::mem::take(&mut self.compact_boundary_shown) {
            return;
        }
        self.push_compaction_notice(&compaction_text(None, None), ts, changed);
    }

    fn push_compaction_notice(
        &mut self,
        text: &str,
        ts: Option<String>,
        changed: &mut Vec<ChatItem>,
    ) {
        let id = self.next_id("sys");
        self.push_item(
            ChatItem::System {
                id,
                timestamp: ts,
                text: text.to_string(),
                status: Some(COMPACTED_STATUS.into()),
                code: None,
                http_status: None,
            },
            changed,
        );
    }

    fn next_id(&mut self, prefix: &str) -> String {
        let id = format!("{prefix}-{}", self.next_seq);
        self.next_seq += 1;
        id
    }

    fn push_item(&mut self, mut item: ChatItem, changed: &mut Vec<ChatItem>) {
        // The thumbnails stand for the paths of the images a user message shows.
        if let ChatItem::User {
            text,
            images,
            chips,
            ..
        } = &mut item
            && !images.is_empty()
        {
            *text = strip_image_paths(text);
            *chips = message_chips(text, images);
        }
        changed.push(item.clone());
        self.items.push(item);
    }

    fn ingest_claude(&mut self, v: &Value, changed: &mut Vec<ChatItem>) {
        let kind = v.get("type").and_then(Value::as_str).unwrap_or("");
        if kind == "system" && v.get("subtype").and_then(Value::as_str) == Some("compact_boundary")
        {
            let meta = v.get("compactMetadata");
            let text = compaction_text(
                meta.and_then(|m| m.get("trigger")).and_then(Value::as_str),
                meta.and_then(|m| m.get("preTokens"))
                    .and_then(Value::as_u64),
            );
            let ts = v
                .get("timestamp")
                .and_then(Value::as_str)
                .map(str::to_string);
            self.compact_boundary_shown = true;
            self.push_compaction_notice(&text, ts, changed);
            return;
        }
        // What Claude Code tells the user itself. A compaction has its own record
        if kind == "system" {
            let text = v
                .get("content")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            if v.get("subtype").and_then(Value::as_str) == Some("informational")
                && v.get("isSidechain").and_then(Value::as_bool) != Some(true)
                && !text.is_empty()
                && !text.starts_with("Compacted ")
            {
                self.push_system(text.to_string(), NOTICE_STATUS, v, changed);
            }
            return;
        }
        // These are meta records, which the rest below is not
        if (kind == "user" || kind == "attachment") && self.push_peer_message(v, changed) {
            return;
        }
        // A prompt typed while Claude works is recorded as a `queued_command`
        // attachment when it is delivered, never as a `user` record.
        if kind == "attachment" {
            if let Some(user) = queued_prompt_as_user(v) {
                self.ingest_claude(&user, changed);
            } else if let Some(text) = v
                .pointer("/attachment/prompt")
                .and_then(Value::as_str)
                .filter(|_| {
                    v.pointer("/attachment/commandMode").and_then(Value::as_str)
                        == Some("task-notification")
                })
            {
                let ts = v
                    .get("timestamp")
                    .and_then(Value::as_str)
                    .map(str::to_string);
                self.push_task_notice(text, ts, changed);
            }
            return;
        }
        // Meta records and sub-agent (sidechain) conversations are not chat
        let skipped: &[&str] = if self.sidechain {
            &["isMeta"]
        } else {
            &["isMeta", "isSidechain"]
        };
        if skipped
            .iter()
            .any(|k| v.get(*k).and_then(Value::as_bool).unwrap_or(false))
        {
            return;
        }
        let ts = v
            .get("timestamp")
            .and_then(Value::as_str)
            .map(str::to_string);
        let Some(msg) = v.get("message") else {
            return;
        };
        let Some(content) = msg.get("content") else {
            return;
        };

        match kind {
            "user" => {
                let is_compact_flag = v
                    .get("isCompactSummary")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                if let Some(text) = content.as_str() {
                    if is_compact_flag || is_compaction_summary_text(text) {
                        self.push_compaction_summary(ts, changed);
                        return;
                    }
                    if self.apply_claude_shell(text, ts.clone(), changed) {
                        return;
                    }
                    // A background task's notice ("Background command … completed"): one quiet
                    // line; text after it in the same record stays a user message
                    if text.trim_start().starts_with("<task-notification") {
                        self.push_task_notice(text, ts.clone(), changed);
                    }
                    let cleaned = strip_system_tags(text);
                    let text = cleaned.trim();
                    if !text.is_empty() {
                        let imgs = extract_local_images(text, &self.images);
                        let id = self.next_id("u");
                        self.push_item(
                            ChatItem::User {
                                id,
                                timestamp: ts,
                                text: text.to_string(),
                                images: imgs,
                                chips: Vec::new(),
                            },
                            changed,
                        );
                    }
                    return;
                }
                if let Some(blocks) = content.as_array() {
                    let mut text_parts = Vec::new();
                    let mut images = Vec::new();
                    for block in blocks {
                        match block.get("type").and_then(Value::as_str).unwrap_or("") {
                            "text" => {
                                if let Some(t) = block.get("text").and_then(Value::as_str) {
                                    if is_compact_flag || is_compaction_summary_text(t) {
                                        self.push_compaction_summary(ts.clone(), changed);
                                        return;
                                    }
                                    if self.apply_claude_shell(t, ts.clone(), changed) {
                                        continue;
                                    }
                                    let cleaned = strip_system_tags(t);
                                    let cleaned = cleaned.trim();
                                    if !cleaned.is_empty() {
                                        text_parts.push(cleaned.to_string());
                                    }
                                }
                            }
                            "image" => {
                                if let Some(img) = parse_claude_image(block, &self.images) {
                                    images.push(img);
                                }
                            }
                            "tool_result" => {
                                self.apply_claude_tool_result(block, changed);
                            }
                            _ => {}
                        }
                    }
                    if !text_parts.is_empty() || !images.is_empty() {
                        let text = text_parts.join("\n\n");
                        images.extend(extract_local_images(&text, &self.images));
                        let id = self.next_id("u");
                        self.push_item(
                            ChatItem::User {
                                id,
                                timestamp: ts,
                                text,
                                images,
                                chips: Vec::new(),
                            },
                            changed,
                        );
                    }
                }
            }
            "assistant" => {
                let Some(blocks) = content.as_array() else {
                    return;
                };
                // Claude Code writes an API failure as a synthetic assistant message with the
                // error text: an error item, not something the model said
                if v.get("isApiErrorMessage").and_then(Value::as_bool) == Some(true) {
                    let text = blocks
                        .iter()
                        .filter_map(|b| b.get("text").and_then(Value::as_str))
                        .collect::<Vec<_>>()
                        .join("\n");
                    let code = v.get("error").and_then(Value::as_str).map(str::to_string);
                    let http_status = v
                        .get("apiErrorStatus")
                        .and_then(Value::as_u64)
                        .and_then(|n| u16::try_from(n).ok());
                    let id = self.next_id("err");
                    let text = match text.trim() {
                        "" => code.clone().unwrap_or_else(|| "API error".into()),
                        t => t.to_string(),
                    };
                    self.push_error(id, ts, text, "error", code, http_status, changed);
                    return;
                }
                for block in blocks {
                    match block.get("type").and_then(Value::as_str).unwrap_or("") {
                        "thinking" => {
                            if let Some(t) = block.get("thinking").and_then(Value::as_str) {
                                let t = t.trim();
                                if !t.is_empty() {
                                    let id = self.next_id("th");
                                    self.push_item(
                                        ChatItem::Thinking {
                                            id,
                                            timestamp: ts.clone(),
                                            text: truncate(t, 4000),
                                        },
                                        changed,
                                    );
                                }
                            }
                        }
                        "text" => {
                            if let Some(t) = block.get("text").and_then(Value::as_str) {
                                let t = t.trim();
                                if !t.is_empty() {
                                    let imgs = extract_local_images(t, &self.images);
                                    let id = self.next_id("a");
                                    self.push_item(
                                        ChatItem::Assistant {
                                            id,
                                            timestamp: ts.clone(),
                                            markdown: t.to_string(),
                                            images: imgs,
                                        },
                                        changed,
                                    );
                                }
                            }
                        }
                        "tool_use" => {
                            let tool_id = block
                                .get("id")
                                .and_then(Value::as_str)
                                .map(str::to_string)
                                .unwrap_or_else(|| self.next_id("tc"));
                            let name = block
                                .get("name")
                                .and_then(Value::as_str)
                                .unwrap_or("tool")
                                .to_string();
                            let input = block.get("input");
                            let item = build_tool_or_diff(&tool_id, ts.clone(), &name, input);
                            let idx = self.items.len();
                            self.tool_index.insert(tool_id, idx);
                            self.push_item(item, changed);
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }

    /// Claude Code's `!` prompts: `<bash-input>` is the command the user ran,
    /// the next record's `<bash-stdout>`/`<bash-stderr>` its output. Returns
    /// whether `text` was one of them.
    fn apply_claude_shell(
        &mut self,
        text: &str,
        ts: Option<String>,
        changed: &mut Vec<ChatItem>,
    ) -> bool {
        let trimmed = text.trim_start();
        if let Some(command) = tag_body(trimmed, "bash-input") {
            let id = self.next_id("sh");
            self.pending_shell = Some(self.items.len());
            self.push_item(
                ChatItem::Shell {
                    id,
                    timestamp: ts,
                    command: command.trim().to_string(),
                    output: None,
                    status: ToolStatus::Running,
                    output_truncated: false,
                },
                changed,
            );
            return true;
        }
        if !(trimmed.starts_with("<bash-stdout>") || trimmed.starts_with("<bash-stderr>")) {
            return false;
        }
        let stdout = tag_body(trimmed, "bash-stdout").unwrap_or_default();
        let stderr = tag_body(trimmed, "bash-stderr").unwrap_or_default();
        let output = [stdout.trim_end(), stderr.trim_end()]
            .into_iter()
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("\n");
        let failed = stdout.trim().is_empty() && !stderr.trim().is_empty();
        // Output without its command (cut off by a resume): nothing to show
        if let Some(idx) = self.pending_shell.take()
            && let Some(ChatItem::Shell {
                output: item_out,
                status,
                ..
            }) = self.items.get_mut(idx)
        {
            *item_out = (!output.is_empty()).then_some(output);
            *status = if failed {
                ToolStatus::Error
            } else {
                ToolStatus::Ok
            };
            changed.push(self.items[idx].clone());
        }
        true
    }

    fn apply_claude_tool_result(&mut self, block: &Value, changed: &mut Vec<ChatItem>) {
        let Some(tool_id) = block.get("tool_use_id").and_then(Value::as_str) else {
            return;
        };
        let Some(&idx) = self.tool_index.get(tool_id) else {
            return;
        };
        let is_error = block
            .get("is_error")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let status = if is_error {
            ToolStatus::Error
        } else {
            ToolStatus::Ok
        };
        let mut out_parts = Vec::new();
        let mut imgs = Vec::new();
        if let Some(s) = block.get("content").and_then(Value::as_str) {
            out_parts.push(s.to_string());
        } else if let Some(arr) = block.get("content").and_then(Value::as_array) {
            for part in arr {
                match part.get("type").and_then(Value::as_str).unwrap_or("") {
                    "text" => {
                        if let Some(t) = part.get("text").and_then(Value::as_str) {
                            out_parts.push(t.to_string());
                        }
                    }
                    "image" => {
                        if let Some(img) = parse_claude_image(part, &self.images) {
                            imgs.push(img);
                        }
                    }
                    _ => {}
                }
            }
        }
        let output = out_parts.join("\n");
        imgs.extend(extract_local_images(&output, &self.images));
        if let Some(item) = self.items.get_mut(idx) {
            match item {
                ChatItem::ToolCall {
                    output: item_out,
                    status: item_status,
                    images: item_imgs,
                    ..
                } => {
                    *item_status = status;
                    if !output.trim().is_empty() {
                        *item_out = Some(truncate(output.trim(), 8000));
                    }
                    item_imgs.extend(imgs);
                    changed.push(item.clone());
                }
                ChatItem::Diff {
                    status: item_status,
                    ..
                } => {
                    *item_status = status;
                    changed.push(item.clone());
                }
                _ => {}
            }
        }
    }

    fn ingest_codex(&mut self, v: &Value, changed: &mut Vec<ChatItem>) {
        let record = v.get("type").and_then(Value::as_str).unwrap_or("");
        let compaction = match record {
            "compacted" => Some("compacted"),
            "event_msg"
                if v.pointer("/payload/type").and_then(Value::as_str)
                    == Some("context_compacted") =>
            {
                Some("context_compacted")
            }
            _ => None,
        };
        if let Some(kind) = compaction {
            // The other record of the same compaction was shown already
            if self.codex_compaction.take().is_some_and(|k| k != kind) {
                return;
            }
            self.codex_compaction = Some(kind);
            let ts = v
                .get("timestamp")
                .and_then(Value::as_str)
                .map(str::to_string);
            self.push_compaction_notice(&compaction_text(None, None), ts, changed);
            return;
        }
        if record == "event_msg" {
            self.ingest_codex_event(v, changed);
            return;
        }
        if record != "response_item" {
            return;
        }
        let ts = v
            .get("timestamp")
            .and_then(Value::as_str)
            .map(str::to_string);
        let Some(p) = v.get("payload") else {
            return;
        };
        let ptype = p.get("type").and_then(Value::as_str).unwrap_or("");
        match ptype {
            "message" => {
                let role = p.get("role").and_then(Value::as_str).unwrap_or("");
                if role != "user" && role != "assistant" {
                    return;
                }
                let mut text_parts = Vec::new();
                let mut images = Vec::new();
                if let Some(arr) = p.get("content").and_then(Value::as_array) {
                    for part in arr {
                        let kind = part.get("type").and_then(Value::as_str).unwrap_or("");
                        if let Some(t) = part.get("text").and_then(Value::as_str) {
                            if let Some(t) = codex_user_part(t, role) {
                                text_parts.push(t);
                            }
                        } else if kind == "input_image"
                            && let Some(url) = part.get("image_url").and_then(Value::as_str)
                            && let Some(img) = parse_data_url_image(url, &self.images)
                        {
                            images.push(img);
                        }
                    }
                }
                let text = text_parts.join("\n\n");
                if text.is_empty() && images.is_empty() {
                    return;
                }
                images.extend(extract_local_images(&text, &self.images));
                if role == "user" {
                    if is_compaction_summary_text(&text) {
                        self.push_compaction_summary(ts, changed);
                        return;
                    }
                    let id = self.next_id("u");
                    self.push_item(
                        ChatItem::User {
                            id,
                            timestamp: ts,
                            text,
                            images,
                            chips: Vec::new(),
                        },
                        changed,
                    );
                } else {
                    let id = self.next_id("a");
                    self.push_item(
                        ChatItem::Assistant {
                            id,
                            timestamp: ts,
                            markdown: text,
                            images,
                        },
                        changed,
                    );
                }
            }
            "reasoning" => {
                let mut parts = Vec::new();
                if let Some(arr) = p.get("summary").and_then(Value::as_array) {
                    for item in arr {
                        if let Some(t) = item.get("text").and_then(Value::as_str)
                            && !t.trim().is_empty()
                        {
                            parts.push(t.trim().to_string());
                        }
                    }
                }
                if !parts.is_empty() {
                    let id = self.next_id("th");
                    self.push_item(
                        ChatItem::Thinking {
                            id,
                            timestamp: ts,
                            text: truncate(&parts.join("\n"), 4000),
                        },
                        changed,
                    );
                }
            }
            "function_call" | "custom_tool_call" => {
                let call_id = p
                    .get("call_id")
                    .and_then(Value::as_str)
                    .map(str::to_string)
                    .unwrap_or_else(|| self.next_id("tc"));
                let name = p
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("tool")
                    .to_string();
                let raw_input = p.get("input").or_else(|| p.get("arguments"));
                let parsed_input = raw_input
                    .and_then(Value::as_str)
                    .and_then(|s| serde_json::from_str::<Value>(s).ok());
                let input_ref = parsed_input.as_ref().or(raw_input);
                let item = build_tool_or_diff(&call_id, ts, &name, input_ref);
                let idx = self.items.len();
                self.tool_index.insert(call_id, idx);
                self.push_item(item, changed);
            }
            "function_call_output" | "custom_tool_call_output" => {
                let Some(call_id) = p.get("call_id").and_then(Value::as_str) else {
                    return;
                };
                let Some(&idx) = self.tool_index.get(call_id) else {
                    return;
                };
                let output = p
                    .get("output")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim()
                    .to_string();
                let imgs = extract_local_images(&output, &self.images);
                if let Some(item) = self.items.get_mut(idx) {
                    match item {
                        ChatItem::ToolCall {
                            output: item_out,
                            status,
                            images,
                            ..
                        } => {
                            *status = ToolStatus::Ok;
                            if !output.is_empty() {
                                *item_out = Some(truncate(&output, 8000));
                            }
                            images.extend(imgs);
                            changed.push(item.clone());
                        }
                        ChatItem::Diff { status, .. } => {
                            *status = ToolStatus::Ok;
                            changed.push(item.clone());
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }

    /// Codex's `error` events (a turn failed) and `stream_error` events (the stream broke and
    /// Codex reconnects: a retry), with `codex_error_info` as the classification. Newer versions
    /// (seen in 0.179.0) write no `error` event: the `error` of `task_complete` has it.
    fn ingest_codex_event(&mut self, v: &Value, changed: &mut Vec<ChatItem>) {
        let Some(p) = v.get("payload") else {
            return;
        };
        let status = match p.get("type").and_then(Value::as_str) {
            Some("error") => "error",
            Some("stream_error") => "retrying",
            Some("task_complete" | "turn_complete") => "error",
            _ => return,
        };
        let p = match p.get("type").and_then(Value::as_str) {
            Some("task_complete" | "turn_complete") => match p.get("error") {
                Some(e) if e.is_object() => e,
                _ => return,
            },
            _ => p,
        };
        let ts = v
            .get("timestamp")
            .and_then(Value::as_str)
            .map(str::to_string);
        let (code, http_status) = codex_error_info(p.get("codex_error_info"));
        let text = match p.get("message").and_then(Value::as_str).map(str::trim) {
            Some(t) if !t.is_empty() => t.to_string(),
            _ => code.clone().unwrap_or_else(|| "Error".into()),
        };
        // An `error` event and the `error` of the turn's end tell the same failure
        if status == "error"
            && matches!(self.items.last(), Some(ChatItem::System { text: last, status: Some(s), .. })
                if s == "error" && *last == truncate(&text, 4000))
        {
            return;
        }
        let id = self.next_id("err");
        self.push_error(id, ts, text, status, code, http_status, changed);
    }

    /// agy's `ERROR_MESSAGE` steps (source `SYSTEM`): `API error (attempt 3): RESOURCE_EXHAUSTED
    /// (code 429): ...` is one try of eight that agy makes (a retry; the eighth is the last, the
    /// turn failed), anything else (`Error: model output error: ...`) an error the model is told
    /// to recover from. The run of attempts is one item, as Codex's reconnects.
    fn ingest_agy_error(&mut self, v: &Value, ts: Option<String>, changed: &mut Vec<ChatItem>) {
        let Some(text) = v
            .get("error")
            .or_else(|| v.get("content"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|t| !t.is_empty())
        else {
            return;
        };
        let (status, code, http_status) = agy_error_parts(text);
        let id = self.next_id("err");
        self.push_error(id, ts, text.to_string(), status, code, http_status, changed);
    }

    fn ingest_agy(&mut self, v: &Value, changed: &mut Vec<ChatItem>) {
        let step_type = v.get("type").and_then(Value::as_str).unwrap_or("");
        let ts = v
            .get("created_at")
            .and_then(Value::as_str)
            .map(str::to_string);
        match step_type {
            "USER_INPUT" => {
                if is_injected_agy_input(v) {
                    return;
                }
                self.agy_typed = true;
                if let Some(raw) = v.get("content").and_then(Value::as_str) {
                    if is_compaction_summary_text(raw) {
                        self.push_compaction_summary(ts, changed);
                        return;
                    }
                    let imgs = extract_local_images(raw, &self.images);
                    let cleaned = clean_agy_user_input(raw);
                    if !cleaned.is_empty() || !imgs.is_empty() {
                        let id = self.next_id("u");
                        self.push_item(
                            ChatItem::User {
                                id,
                                timestamp: ts,
                                text: cleaned,
                                images: imgs,
                                chips: Vec::new(),
                            },
                            changed,
                        );
                    }
                }
            }
            "ERROR_MESSAGE" => self.ingest_agy_error(v, ts, changed),
            "SYSTEM_MESSAGE" => {
                let Some((task, code)) = self.activity.agy_ended().cloned() else {
                    // What the parent asks of a subagent is all its conversation starts with
                    let asked = agy_message(v).filter(|(from, _)| agy_conversation(from));
                    if let (false, Some((_, text))) = (self.agy_typed, asked) {
                        let id = self.next_id("u");
                        self.push_item(
                            ChatItem::User {
                                id,
                                timestamp: ts,
                                text: text.to_string(),
                                images: Vec::new(),
                                chips: Vec::new(),
                            },
                            changed,
                        );
                    }
                    return;
                };
                let (text, status) = agy_task_notice(&task, code);
                let id = self.next_id("sys");
                self.push_item(
                    ChatItem::System {
                        id,
                        timestamp: ts,
                        text,
                        status: Some(status.into()),
                        code: None,
                        http_status: None,
                    },
                    changed,
                );
            }
            "PLANNER_RESPONSE" => {
                let step_status = match v.get("status").and_then(Value::as_str) {
                    Some("DONE") => Some(ToolStatus::Ok),
                    Some("ERROR") => Some(ToolStatus::Error),
                    _ => None,
                };
                if let Some(thinking) = v.get("thinking").and_then(Value::as_str) {
                    let t = thinking.trim();
                    if !t.is_empty() {
                        let id = self.next_id("th");
                        self.push_item(
                            ChatItem::Thinking {
                                id,
                                timestamp: ts.clone(),
                                text: truncate(t, 4000),
                            },
                            changed,
                        );
                    }
                }
                let body = v
                    .get("response")
                    .or_else(|| v.get("content"))
                    .or_else(|| v.get("text"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .unwrap_or("");
                if !body.is_empty() {
                    let imgs = extract_local_images(body, &self.images);
                    let id = self.next_id("a");
                    self.push_item(
                        ChatItem::Assistant {
                            id,
                            timestamp: ts.clone(),
                            markdown: body.to_string(),
                            images: imgs,
                        },
                        changed,
                    );
                }
                if let Some(calls) = v.get("tool_calls").and_then(Value::as_array) {
                    for call in calls {
                        let name = call
                            .get("name")
                            .and_then(Value::as_str)
                            .unwrap_or("tool")
                            .to_string();
                        let id = self.next_id("tc");
                        let mut item = build_tool_or_diff(&id, ts.clone(), &name, call.get("args"));
                        if let Some(done) = step_status {
                            match &mut item {
                                ChatItem::ToolCall { status, .. }
                                | ChatItem::Diff { status, .. } => *status = done,
                                _ => {}
                            }
                        }
                        self.push_item(item, changed);
                    }
                }
            }
            _ => {}
        }
    }
}

/// The line about a task of agy that ended, in the words Claude uses, and its status.
fn agy_task_notice(task: &Task, code: Option<i32>) -> (String, &'static str) {
    let what = match task.kind {
        TaskKind::Shell => "Background command",
        TaskKind::Monitor => "Timer",
        TaskKind::Agent => "Agent",
    };
    let (how, status) = match (task.status, task.kind) {
        (TaskStatus::Killed, _) => ("was stopped", "stopped"),
        (TaskStatus::Failed, _) => ("failed", "failed"),
        (_, TaskKind::Monitor) => ("fired", "ok"),
        _ => ("completed", "ok"),
    };
    let code = code.map(|c| format!(" (exit code {c})"));
    let text = format!(
        "{what} \"{}\" {how}{}",
        task.label,
        code.unwrap_or_default()
    );
    (text, status)
}

/// agy tries an API call this many times before the turn fails (its `attempt N` counter).
const AGY_MAX_ATTEMPTS: u32 = 8;

/// The status, classification and HTTP status of an agy error text.
/// `API error (attempt 2): RESOURCE_EXHAUSTED (code 429): Individual quota reached.` is a retry
/// (`resource_exhausted`, 429) until the last attempt; `UNAVAILABLE (code 503)` likewise. Other
/// texts are errors (`model_output_error` for `Error: model output error: ...`).
fn agy_error_parts(text: &str) -> (&'static str, Option<String>, Option<u16>) {
    let Some(rest) = text.strip_prefix("API error (attempt ") else {
        let code = text
            .strip_prefix("Error: ")
            .and_then(|r| r.split(':').next())
            .map(|w| w.trim().to_lowercase().replace(' ', "_"))
            .filter(|w| !w.is_empty() && w.len() <= 40);
        return ("error", code, None);
    };
    let attempt: u32 = rest
        .split(')')
        .next()
        .and_then(|n| n.parse().ok())
        .unwrap_or(1);
    let status = if attempt >= AGY_MAX_ATTEMPTS {
        "error"
    } else {
        "retrying"
    };
    let after = rest.split("): ").nth(1).unwrap_or("");
    let word = after.split(" (code ").next().unwrap_or("");
    let code = (!word.is_empty() && word.chars().all(|c| c.is_ascii_uppercase() || c == '_'))
        .then(|| word.to_lowercase());
    let http = after
        .split(" (code ")
        .nth(1)
        .and_then(|r| r.split(')').next())
        .and_then(|n| n.parse().ok());
    (status, code, http)
}

/// The classification and HTTP status of a Codex `CodexErrorInfo`: a bare word
/// (`"usage_limit_exceeded"`) or an object with one key and the status inside
/// (`{"http_connection_failed": {"http_status_code": 500}}`), in the rollout's snake_case or
/// the app-server's camelCase.
fn codex_error_info(info: Option<&Value>) -> (Option<String>, Option<u16>) {
    match info {
        Some(Value::String(word)) => (Some(snake_case(word)), None),
        Some(Value::Object(map)) => {
            let Some((key, inner)) = map.iter().next() else {
                return (None, None);
            };
            let status = inner
                .get("http_status_code")
                .or_else(|| inner.get("httpStatusCode"))
                .and_then(Value::as_u64)
                .and_then(|n| u16::try_from(n).ok());
            (Some(snake_case(key)), status)
        }
        _ => (None, None),
    }
}

/// `usageLimitExceeded` and `APIError` as `usage_limit_exceeded` and `api_error`; words that are
/// snake_case or dotted already stay as they are.
fn snake_case(word: &str) -> String {
    let chars: Vec<char> = word.chars().collect();
    let mut out = String::with_capacity(word.len() + 4);
    for (i, &c) in chars.iter().enumerate() {
        if c.is_uppercase() {
            let prev_lower =
                i > 0 && (chars[i - 1].is_lowercase() || chars[i - 1].is_ascii_digit());
            let acronym_end = i > 0
                && chars[i - 1].is_uppercase()
                && chars.get(i + 1).is_some_and(|n| n.is_lowercase());
            if prev_lower || acronym_end {
                out.push('_');
            }
            out.extend(c.to_lowercase());
        } else {
            out.push(c);
        }
    }
    out
}

fn build_tool_or_diff(
    id: &str,
    timestamp: Option<String>,
    name: &str,
    input: Option<&Value>,
) -> ChatItem {
    // Detect Edit / edit_file / apply_patch and build a clean Diff card.
    if let Some(obj) = input.and_then(Value::as_object) {
        let lower = name.to_ascii_lowercase();
        if lower == "edit" || lower == "edit_file" {
            let path = obj
                .get("file_path")
                .or_else(|| obj.get("Path"))
                .and_then(Value::as_str)
                .unwrap_or("file");
            let old = obj
                .get("old_string")
                .or_else(|| obj.get("Target"))
                .and_then(Value::as_str);
            let new = obj
                .get("new_string")
                .or_else(|| obj.get("Replacement"))
                .and_then(Value::as_str);
            if let (Some(old), Some(new)) = (old, new) {
                let (added, removed) = changed_lines(old, new);
                return ChatItem::Diff {
                    id: id.to_string(),
                    timestamp,
                    path: path.to_string(),
                    diff: format_unified_diff(old, new),
                    status: ToolStatus::Running,
                    diff_truncated: false,
                    added,
                    removed,
                };
            }
        }
    }
    if name == "apply_patch"
        && let Some(patch) = input.and_then(Value::as_str)
    {
        let starting = |c: char| patch.lines().filter(|l| l.starts_with(c)).count();
        return ChatItem::Diff {
            id: id.to_string(),
            timestamp,
            path: patched_file(patch).unwrap_or("patch").to_string(),
            diff: truncate(patch, 8000),
            status: ToolStatus::Running,
            diff_truncated: false,
            added: starting('+'),
            removed: starting('-'),
        };
    }

    let summary = summarize_tool(name, input);
    let input_str = input.map(|v| {
        if let Some(s) = v.as_str() {
            truncate(s, 4000)
        } else {
            truncate(&serde_json::to_string_pretty(v).unwrap_or_default(), 4000)
        }
    });
    ChatItem::ToolCall {
        id: id.to_string(),
        timestamp,
        name: name.to_string(),
        summary,
        input: input_str,
        output: None,
        status: ToolStatus::Running,
        images: Vec::new(),
        input_truncated: false,
        output_truncated: false,
    }
}

/// The last prompt the user gave agy, from the end of its transcript. The `lastUserInput` of
/// agy's hooks may be one that another hook injected.
pub fn last_agy_prompt(path: &std::path::Path) -> Option<String> {
    use std::io::{Read, Seek, SeekFrom};
    const TAIL: u64 = 1024 * 1024;
    let mut file = std::fs::File::open(path).ok()?;
    let len = file.metadata().ok()?.len();
    file.seek(SeekFrom::Start(len.saturating_sub(TAIL))).ok()?;
    let mut buf = Vec::new();
    file.take(TAIL).read_to_end(&mut buf).ok()?;
    String::from_utf8_lossy(&buf)
        .lines()
        .rev()
        .filter(|l| l.contains("USER_INPUT"))
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .filter(|v| v["type"] == "USER_INPUT" && !is_injected_agy_input(v))
        .filter_map(|v| Some(clean_agy_user_input(v.get("content")?.as_str()?)))
        .find(|t| !t.is_empty() && !is_compaction_summary_text(t))
}

/// Whether an SDK or the system wrote this input (Concord's watcher, a background task's
/// wake-up).
pub(crate) fn is_injected_agy_input(v: &Value) -> bool {
    v.get("source")
        .and_then(Value::as_str)
        .is_some_and(|source| source != "USER_EXPLICIT")
}

pub(crate) fn clean_agy_user_input(raw: &str) -> String {
    if let (Some(start), Some(end)) = (raw.find("<USER_REQUEST>"), raw.find("</USER_REQUEST>")) {
        let inner = &raw[start + "<USER_REQUEST>".len()..end];
        return inner.trim().to_string();
    }
    let stripped = if let Some(idx) = raw.find("<ADDITIONAL_METADATA>") {
        &raw[..idx]
    } else {
        raw
    };
    stripped.trim().to_string()
}

/// A human prompt delivered from Claude's queue (`attachment` of type
/// `queued_command`, `commandMode` `prompt`) as the `user` record it stands for.
/// Task notifications travel the same way and are not prompts.
/// The one-line summary of a `<task-notification>`, e.g. `Background command "x" completed (exit code 0)`.
fn task_notice_summary(text: &str) -> Option<String> {
    let summary = tag_body(text, "summary")
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| {
            let status = tag_body(text, "status")?.trim();
            (!status.is_empty()).then(|| format!("Background task {status}"))
        })?;
    let summary = summary.split_whitespace().collect::<Vec<_>>().join(" ");
    // Claude escapes it for the tags around it; the ampersand last, or it would undo two
    Some(
        summary
            .replace("&lt;", "<")
            .replace("&gt;", ">")
            .replace("&amp;", "&"),
    )
}

/// `ok` for a task that completed with exit code 0 (or none), `stopped` for one that was stopped,
/// `running` for an agent that goes on after its end, `failed` otherwise.
fn task_notice_status(text: &str) -> String {
    let status = tag_body(text, "status")
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    let summary = tag_body(text, "summary").unwrap_or_default();
    // An agent that goes on after its end has no status: `Agent "x" is working again: …`
    if status.is_empty() && summary.contains(" is working again") {
        return "running".into();
    }
    let exit_ok = summary
        .rfind("exit code ")
        .map(|i| {
            summary[i + "exit code ".len()..]
                .trim_start()
                .starts_with("0)")
                || summary[i + "exit code ".len()..].trim() == "0"
        })
        .unwrap_or(true);
    if matches!(
        status.as_str(),
        "completed" | "finished" | "done" | "success"
    ) && exit_ok
    {
        "ok".into()
    } else if matches!(
        status.as_str(),
        "killed" | "stopped" | "cancelled" | "canceled"
    ) {
        "stopped".into()
    } else {
        "failed".into()
    }
}

fn queued_prompt_as_user(v: &Value) -> Option<Value> {
    let a = v.get("attachment")?;
    if a.get("type").and_then(Value::as_str) != Some("queued_command")
        || a.get("commandMode").and_then(Value::as_str) != Some("prompt")
        || a.pointer("/origin/kind").and_then(Value::as_str) != Some("human")
    {
        return None;
    }
    let prompt = a.get("prompt")?;
    let mut user = serde_json::json!({"type": "user", "message": {"content": prompt}});
    if let Some(ts) = v.get("timestamp").or_else(|| a.get("timestamp")) {
        user["timestamp"] = ts.clone();
    }
    for flag in ["isMeta", "isSidechain"] {
        if let Some(f) = v.get(flag) {
            user[flag] = f.clone();
        }
    }
    Some(user)
}

fn short_tool_name(name: &str) -> String {
    let n = name.strip_prefix("default_api:").unwrap_or(name);
    if let Some(rest) = n.strip_prefix("mcp__") {
        let parts: Vec<&str> = rest.split("__").collect();
        if parts.len() >= 2 {
            let server = parts[0]
                .strip_prefix("plugin_hm_")
                .or_else(|| parts[0].strip_prefix("plugin_"))
                .unwrap_or(parts[0]);
            return format!("{server}/{}", parts[1..].join("/"));
        }
        return rest.to_string();
    }
    n.to_string()
}

fn summarize_tool(name: &str, input: Option<&Value>) -> String {
    let display = short_tool_name(name);
    let Some(obj) = input.and_then(Value::as_object) else {
        return display;
    };
    for key in [
        "toolSummary",
        "description",
        "command",
        "CommandLine",
        "file_path",
        "Path",
        "pattern",
        "query",
    ] {
        if let Some(val) = obj.get(key).and_then(Value::as_str) {
            let line = val.lines().next().unwrap_or("").trim();
            if !line.is_empty() {
                return format!("{display}: {}", truncate(line, 120));
            }
        }
    }
    display
}

/// How many lines were added and removed between two versions of a passage,
/// without the ones it begins and ends with in both.
fn changed_lines(old: &str, new: &str) -> (usize, usize) {
    let (old, new): (Vec<_>, Vec<_>) = (old.lines().collect(), new.lines().collect());
    let head = old.iter().zip(&new).take_while(|(a, b)| a == b).count();
    let (old, new) = (&old[head..], &new[head..]);
    let ends = old.iter().rev().zip(new.iter().rev());
    let tail = ends.take_while(|(a, b)| a == b).count();
    (new.len() - tail, old.len() - tail)
}

/// The file that a patch of Codex is for; `None` when there are several.
fn patched_file(patch: &str) -> Option<&str> {
    let mut files = patch.lines().filter_map(|l| {
        let l = l.strip_prefix("*** ")?;
        ["Update File: ", "Add File: ", "Delete File: "]
            .iter()
            .find_map(|kind| l.strip_prefix(kind))
    });
    files.next().filter(|_| files.next().is_none())
}

fn format_unified_diff(old: &str, new: &str) -> String {
    let mut out = String::new();
    for line in old.lines().take(60) {
        out.push('-');
        out.push_str(line);
        out.push('\n');
    }
    for line in new.lines().take(60) {
        out.push('+');
        out.push_str(line);
        out.push('\n');
    }
    truncate(&out, 8000)
}

fn parse_claude_image(block: &Value, images: &ImageStore) -> Option<ImageRef> {
    let source = block.get("source")?;
    if source.get("type").and_then(Value::as_str) != Some("base64") {
        return None;
    }
    let mime = source
        .get("media_type")
        .and_then(Value::as_str)
        .unwrap_or("image/png");
    let data = source.get("data").and_then(Value::as_str)?;
    images.register_base64(mime, data, None)
}

fn parse_data_url_image(url: &str, images: &ImageStore) -> Option<ImageRef> {
    let rest = url.strip_prefix("data:")?;
    let (meta, data) = rest.split_once(',')?;
    if !meta.ends_with(";base64") {
        return None;
    }
    let mime = meta.strip_suffix(";base64").unwrap_or("image/png");
    images.register_base64(mime, data, None)
}

/// The tokens of `text` that name a local image by an absolute path (`/x.png`
/// or `file:///x.png`): the token as written and the path.
fn local_image_tokens(text: &str) -> Vec<(&str, &str)> {
    text.split(|c: char| {
        c.is_whitespace() || matches!(c, '(' | ')' | '[' | ']' | '"' | '\'' | '<' | '>' | '`')
    })
    .filter_map(|token| {
        let candidate = token.strip_prefix("file://").unwrap_or(token);
        let lower = candidate.to_ascii_lowercase();
        (candidate.starts_with('/')
            && [".png", ".jpg", ".jpeg", ".webp", ".gif"]
                .iter()
                .any(|e| lower.ends_with(e)))
        .then_some((token, candidate))
    })
    .collect()
}

/// Find local image file paths mentioned in markdown or text (e.g. `file:///.../foo.png` or `/.../foo.png`).
fn extract_local_images(text: &str, images: &ImageStore) -> Vec<ImageRef> {
    let mut found = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for (_, candidate) in local_image_tokens(text) {
        if !seen.insert(candidate.to_string()) {
            continue;
        }
        if let Some(img) = images.register_file(Path::new(candidate), None) {
            found.push(img);
        }
    }
    found
}

/// A user message without the paths of the local images it shows as
/// thumbnails (a phone upload reaches the agent as its path, on a line of its
/// own): only lines that held such a path are tidied, and lines left empty go.
fn strip_image_paths(text: &str) -> String {
    let tokens: Vec<&str> = local_image_tokens(text)
        .into_iter()
        .filter(|(_, path)| Path::new(path).is_file())
        .map(|(token, _)| token)
        .collect();
    if tokens.is_empty() {
        return text.to_string();
    }
    let mut lines = Vec::new();
    for line in text.lines() {
        if !tokens.iter().any(|t| line.contains(t)) {
            lines.push(line.to_string());
            continue;
        }
        let mut l = line.to_string();
        for t in &tokens {
            l = l.replace(t, "");
        }
        let l = l.split_whitespace().collect::<Vec<_>>().join(" ");
        if !l.is_empty() {
            lines.push(l);
        }
    }
    lines.join("\n").trim().to_string()
}

/// Remove injected hook/system XML blocks (`<system-reminder>`, `<task-notification>`, etc.)
/// so they do not clutter the chat thread as user bubbles.
/// The `status` of the system item that marks a compaction.
pub const COMPACTED_STATUS: &str = "compacted";
/// `status` of a message from another session of the agent.
pub const PEER_STATUS: &str = "peer";
/// `status` of something the agent's program tells the user.
pub const NOTICE_STATUS: &str = "notice";

/// "Conversation compacted", with what is known of it: "· auto · 332k tokens".
fn compaction_text(trigger: Option<&str>, pre_tokens: Option<u64>) -> String {
    let mut text = String::from("Conversation compacted");
    if let Some(t) = trigger.filter(|t| !t.is_empty()) {
        text.push_str(" · ");
        text.push_str(t);
    }
    match pre_tokens {
        Some(n) if n >= 1000 => text.push_str(&format!(" · {}k tokens", (n + 500) / 1000)),
        Some(n) if n > 0 => text.push_str(&format!(" · {n} tokens")),
        _ => {}
    }
    text
}

/// One text part of a Codex message, as the chat shows it. Codex writes context of its own
/// as user parts (the AGENTS.md instructions, `<environment_context>`, the `<image>` tags
/// around an attached image): those are dropped. Answers to a question card come as
/// `<send_user_message_question_reply> [JSON]` and read as "question → answer" lines.
fn codex_user_part(text: &str, role: &str) -> Option<String> {
    let t = text.trim();
    if t.is_empty() {
        return None;
    }
    if role != "user" {
        return Some(t.to_string());
    }
    const INJECTED: [&str; 5] = [
        "# AGENTS.md instructions",
        "<environment_context>",
        "<user_instructions>",
        "<INSTRUCTIONS>",
        "</image>",
    ];
    if INJECTED.iter().any(|p| t.starts_with(p))
        || (t.starts_with("<image name=") && t.ends_with('>'))
    {
        return None;
    }
    if let Some(rest) = t.strip_prefix("<send_user_message_question_reply>") {
        let rest = rest.trim();
        let rest = rest
            .strip_suffix("</send_user_message_question_reply>")
            .unwrap_or(rest)
            .trim();
        if let Ok(Value::Array(items)) = serde_json::from_str::<Value>(rest) {
            let lines: Vec<String> = items
                .iter()
                .filter_map(|i| {
                    let a = i.get("answer").and_then(Value::as_str)?.trim();
                    match i.get("question").and_then(Value::as_str).map(str::trim) {
                        Some(q) if !q.is_empty() => Some(format!("{q} → {a}")),
                        _ => Some(a.to_string()),
                    }
                })
                .collect();
            if !lines.is_empty() {
                return Some(lines.join("\n"));
            }
        }
    }
    Some(t.to_string())
}

fn is_compaction_summary_text(text: &str) -> bool {
    let trimmed = text.trim();
    trimmed.starts_with("This session is being continued from a previous conversation")
        || trimmed.contains("If you need specific details from before compaction")
        || trimmed.contains(
            "The messages after this summary are the most recent messages from before compaction",
        )
        || trimmed.contains("<CONTEXT_SUMMARY>")
}

/// The text between `<tag>` and `</tag>`, or to the end when it is not closed.
fn tag_body<'a>(text: &'a str, tag: &str) -> Option<&'a str> {
    let open = format!("<{tag}>");
    let start = text.find(&open)? + open.len();
    let rest = &text[start..];
    Some(
        rest.find(&format!("</{tag}>"))
            .map_or(rest, |end| &rest[..end]),
    )
}

fn strip_system_tags(input: &str) -> String {
    let mut text = input.to_string();
    for tag in [
        "system-reminder",
        "task-notification",
        "command-message",
        "command-name",
        "command-args",
        "local-command-caveat",
        "local-command-stdout",
        "user-prompt-submit-hook",
    ] {
        let open = format!("<{tag}>");
        let close = format!("</{tag}>");
        while let Some(start) = text.find(&open) {
            if let Some(rel_end) = text[start..].find(&close) {
                text.replace_range(start..start + rel_end + close.len(), "");
            } else {
                text.truncate(start);
                break;
            }
        }
        // Also strip any stray closing tag if the opening tag was truncated earlier.
        text = text.replace(&close, "");
    }
    unwrap_pasted_content(&text)
}

/// Claude Code wraps a pasted block in `<pasted_content id="…">…</pasted_content id="…">`: the
/// content is what the user sent, the tags (and the line breaks right inside them) are not.
pub(crate) fn unwrap_pasted_content(input: &str) -> String {
    let mut text = input.to_string();
    for prefix in ["<pasted_content", "</pasted_content"] {
        while let Some(start) = text.find(prefix) {
            let Some(rel_end) = text[start..].find('>') else {
                break;
            };
            let mut end = start + rel_end + 1;
            let mut begin = start;
            if prefix.starts_with("</") {
                // The line break before the closing tag
                if text[..begin].ends_with('\n') {
                    begin -= 1;
                }
            } else if text[end..].starts_with('\n') {
                // The line break after the opening tag
                end += 1;
            }
            text.replace_range(begin..end, "");
        }
    }
    text
}

fn truncate(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max_chars).collect();
    out.push('…');
    out
}

/// What the transcript contributes to a session summary. The rest (the
/// waiting prompt, the open dialog, the state) is the live session's own and
/// is added by [`apply_summary`].
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TranscriptSummary {
    /// The first user message, shortened.
    pub title: Option<String>,
    /// The last user message, assistant text or running tool call.
    pub snippet: Option<String>,
    /// The last assistant text, for the quick options it offers.
    pub last_assistant: Option<String>,
    /// The last user message, so the hook's copy of it is not shown as what the agent waits for.
    pub last_user: Option<String>,
    /// The agent's last API or provider error, while no newer text followed it.
    pub last_error: Option<String>,
    /// The latest tool call that still runs.
    pub step: Option<Step>,
    /// The session's model and tasks.
    pub activity: Activity,
}

/// Maintains a [`TranscriptSummary`] from the items a parser emits, so a
/// summary never needs a re-parse: feed it every batch of items, including
/// items that changed in place.
#[derive(Clone, Debug, Default)]
pub struct SummaryFold {
    title: Option<String>,
    /// The snippet of the last user or assistant text.
    text_snippet: Option<String>,
    /// Id of the latest text item; `text_snippet` and `last_assistant` come
    /// from it (or from the assistant text before it).
    last_text_id: Option<String>,
    seen_text: HashSet<String>,
    last_assistant: Option<String>,
    last_user: Option<String>,
    last_error: Option<String>,
    /// Tool calls still running after the last text, in order, with their
    /// snippets; the last one is the snippet while it runs.
    running: Vec<(String, String, Step)>,
    activity: Activity,
}

/// How a text item relates to the ones before it.
enum TextKind {
    /// Newer than all earlier ones.
    New,
    /// The latest one, changed in place.
    Latest,
    /// An older one, changed in place: it cannot change the summary.
    Older,
}

impl SummaryFold {
    pub fn ingest(&mut self, items: &[ChatItem]) {
        for item in items {
            self.ingest_one(item);
        }
    }

    /// Sets the model and tasks of the session (the parser's
    /// [`ActivityFold`] keeps them current).
    pub fn set_activity(&mut self, activity: Activity) {
        self.activity = activity;
    }

    fn text_kind(&mut self, id: &str) -> TextKind {
        if self.last_text_id.as_deref() == Some(id) {
            TextKind::Latest
        } else if self.seen_text.contains(id) {
            TextKind::Older
        } else {
            self.seen_text.insert(id.to_string());
            self.last_text_id = Some(id.to_string());
            // A text after the running tool calls outranks them.
            self.running.clear();
            TextKind::New
        }
    }

    fn ingest_one(&mut self, item: &ChatItem) {
        match item {
            ChatItem::User { id, text, .. } => {
                let cleaned = single_line_excerpt(text, 80);
                if cleaned.is_empty() {
                    return;
                }
                if self.title.is_none() {
                    self.title = Some(truncate_chars(&cleaned, 52));
                }
                if !matches!(self.text_kind(id), TextKind::Older) {
                    self.text_snippet = Some(format!("You: {}", single_line_excerpt(text, 140)));
                    self.last_user = Some(text.trim().to_string());
                    self.last_error = None;
                }
            }
            ChatItem::Assistant { id, markdown, .. } => {
                let trimmed = markdown.trim();
                if trimmed.is_empty() {
                    return;
                }
                if matches!(self.text_kind(id), TextKind::Older) {
                    return;
                }
                self.last_assistant = Some(trimmed.to_string());
                self.last_error = None;
                let excerpt = single_line_excerpt(trimmed, 160);
                if !excerpt.is_empty() {
                    self.text_snippet = Some(excerpt);
                }
            }
            ChatItem::ToolCall {
                id,
                timestamp,
                name,
                summary,
                status,
                ..
            } => {
                let pos = self.running.iter().position(|(rid, ..)| rid == id);
                if *status == ToolStatus::Running {
                    let display = short_tool_name(name);
                    let excerpt = single_line_excerpt(summary, 120);
                    // Most summaries start with the tool's name already
                    let snippet = if excerpt.is_empty() || excerpt == display {
                        format!("Running {display}…")
                    } else if excerpt.starts_with(&format!("{display}: ")) {
                        excerpt
                    } else {
                        format!("{display}: {excerpt}")
                    };
                    let step = Step {
                        name: name.clone(),
                        summary: single_line_excerpt(summary, 160),
                        started_at: timestamp
                            .as_deref()
                            .and_then(crate::activity::parse_rfc3339_ms),
                    };
                    match pos {
                        Some(i) => self.running[i] = (id.clone(), snippet, step),
                        None => self.running.push((id.clone(), snippet, step)),
                    }
                } else if let Some(i) = pos {
                    self.running.remove(i);
                }
            }
            // An API or provider error the agent stopped on (or retries) is the latest news
            ChatItem::System {
                id, text, status, ..
            } if matches!(status.as_deref(), Some("error" | "retrying")) => {
                let excerpt = single_line_excerpt(text, 160);
                if excerpt.is_empty() || matches!(self.text_kind(id), TextKind::Older) {
                    return;
                }
                self.text_snippet = Some(excerpt.clone());
                self.last_error = Some(excerpt);
            }
            _ => {}
        }
    }

    pub fn summary(&self) -> TranscriptSummary {
        TranscriptSummary {
            title: self.activity.title.clone().or_else(|| self.title.clone()),
            snippet: self
                .running
                .last()
                .map(|(_, s, _)| s.clone())
                .or_else(|| self.text_snippet.clone()),
            last_assistant: self.last_assistant.clone(),
            last_user: self.last_user.clone(),
            last_error: self.last_error.clone(),
            step: self.running.last().map(|(.., step)| step.clone()),
            activity: self.activity.clone(),
        }
    }
}

/// Sets `title`, `last_snippet` and `options` of a session from the
/// transcript's summary and the session's own state, prompt and dialog. Cheap:
/// the daemon calls it whenever any of them changes.
pub fn apply_summary(session: &mut SessionInfo, summary: Option<&TranscriptSummary>) {
    let mut snippet = summary.and_then(|s| s.snippet.clone());
    let last_assistant = summary.and_then(|s| s.last_assistant.as_deref());
    let last_user = summary.and_then(|s| s.last_user.as_deref()).map(str::trim);
    let last_error = summary.and_then(|s| s.last_error.clone());

    if session.state.as_deref() == Some("error")
        && let Some(e) = last_error
    {
        // What went wrong, not the prompt it went wrong on
        snippet = Some(e);
    } else if let Some(prompt) = session.prompt.as_deref()
        // The hook keeps the user's last prompt: that is not what the agent waits for
        && last_user != Some(prompt.trim())
    {
        let trimmed = prompt.trim();
        let is_internal_xml = trimmed.starts_with("<task-notification")
            || trimmed.starts_with("<system-reminder")
            || trimmed.starts_with("<command-name")
            || trimmed.starts_with("<local-command");
        if !is_internal_xml {
            let p = single_line_excerpt(trimmed, 160);
            if !p.is_empty() && session.state.as_deref() == Some("waiting") {
                snippet = Some(p);
            }
        }
    }

    session.title = summary.and_then(|s| s.title.clone());
    session.model = summary.and_then(|s| s.activity.model.clone());
    // What a Codex rollout states about the settings; the app-server's facts
    // are laid over it afterwards
    if let Some(a) = summary.map(|s| &s.activity) {
        if a.permission_mode.is_some() {
            session.live.permission_mode = a.permission_mode;
        }
        // Claude's transcript has neither: its hooks and status line set them,
        // and nothing here must wipe those
        if a.effort.is_some() {
            session.live.effort = a.effort.clone();
        }
        if a.tokens.is_some() {
            session.live.tokens = a.tokens.clone();
        }
    }
    session.tasks = summary
        .map(|s| s.activity.tasks.clone())
        .unwrap_or_default();
    // agy records no end of what ended with its process, but a window of the shared server is
    // only a view of what runs there
    if session.agent == AgentKind::Agy
        && let Some(started) = session.process.and_then(|p| p.started_ms())
        && !crate::agy_log::is_client_conversation(session.id.trim_start_matches("agy:"))
    {
        crate::activity::end_before(&mut session.tasks, started);
    }
    session.artifacts = summary
        .map(|s| s.activity.artifacts.clone())
        .unwrap_or_default();
    let over = matches!(session.state.as_deref(), Some("done" | "idle"));
    session.live.step = summary
        .and_then(|s| s.step.clone())
        .filter(|_| session.state.as_deref() == Some("working"));
    session.live.last_words = last_assistant
        .filter(|_| over)
        .map(|text| closing_words(text, 320))
        .filter(|words| !words.is_empty() && Some(words) != snippet.as_ref());
    session.last_snippet = snippet;
    session.options = match &session.dialog {
        Some(dialog) => dialog_quick_options(dialog),
        None => detect_quick_options(
            session.state.as_deref(),
            session.prompt.as_deref(),
            last_assistant,
        ),
    };
}

/// The quick options of an open dialog: its first option (the approval) and
/// its "No" option, each answered with `option:N`.
fn dialog_quick_options(dialog: &Dialog) -> Vec<QuickOption> {
    let option = |key: &str, label: &str| QuickOption {
        label: label.to_string(),
        action: "respond".into(),
        value: format!("option:{key}"),
    };
    let mut out = Vec::new();
    if let Some(first) = dialog.options.first() {
        out.push(option(&first.key, "Approve"));
    }
    let no = dialog
        .options
        .iter()
        .skip(1)
        .find(|o| o.label.to_lowercase().starts_with("no"))
        .or(dialog.options.last().filter(|_| dialog.options.len() > 1));
    if let Some(no) = no {
        out.push(option(&no.key, "Deny"));
    }
    out
}

fn single_line_excerpt(text: &str, max_chars: usize) -> String {
    let mut parts = Vec::new();
    for line in text.lines() {
        let trimmed = line
            .trim()
            .trim_start_matches('#')
            .trim_start_matches(['-', '*', '>'])
            .trim();
        if trimmed.is_empty() || trimmed.starts_with("```") {
            continue;
        }
        parts.push(trimmed);
        if parts.iter().map(|s| s.len()).sum::<usize>() >= max_chars {
            break;
        }
    }
    let joined = parts.join(" ").replace("**", "").replace('`', "");
    truncate_chars(joined.trim(), max_chars)
}

/// How a message ends: its last lines, as many as fit, or the end of the last one.
fn closing_words(text: &str, max_chars: usize) -> String {
    let mut kept: Vec<String> = Vec::new();
    let mut size = 0;
    for line in text.lines().rev() {
        let line = single_line_excerpt(line, usize::MAX);
        // Table rules and the like say nothing
        if !line.chars().any(char::is_alphanumeric) {
            continue;
        }
        let length = line.chars().count() + 1;
        if size + length > max_chars {
            if kept.is_empty() {
                let end: String = line.chars().skip(length - max_chars).collect();
                let from = end.find(' ').map_or(0, |i| i + 1);
                kept.push(format!("…{}", &end[from..]));
            }
            break;
        }
        size += length;
        kept.push(line);
    }
    kept.reverse();
    kept.join(" ")
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    let mut out = String::new();
    for (i, ch) in s.chars().enumerate() {
        if i >= max_chars {
            out.push('…');
            return out;
        }
        out.push(ch);
    }
    out
}

/// The last line of a message, unless it is one point of a list: which of them would a "yes" answer?
fn closing_question(text: &str) -> Option<&str> {
    let line = text.trim_end().lines().next_back()?.trim();
    let point = line.trim_start_matches(|c: char| c.is_ascii_digit());
    let listed = line.starts_with(['-', '*', '•']) && !line.starts_with("**")
        || point.len() < line.len() && point.starts_with(['.', ')']);
    (!listed && line.matches('?').count() <= 1).then_some(line)
}

/// Extract up to 2 direct quick-answer buttons from the waiting prompt or last assistant message.
pub fn detect_quick_options(
    state: Option<&str>,
    prompt: Option<&str>,
    last_assistant: Option<&str>,
) -> Vec<QuickOption> {
    // 1. Numbered options the waiting prompt or the last assistant message asks to choose from.
    for source in [prompt, last_assistant].into_iter().flatten() {
        let numbered = extract_numbered_options(source);
        if numbered.len() >= 2 {
            return numbered.into_iter().take(2).collect();
        }
    }

    // 2. Look for explicit yes/no prompts. One tap sends the answer, so a message has to end with
    // that one question.
    for source in [prompt, last_assistant.and_then(closing_question)]
        .into_iter()
        .flatten()
    {
        let lower = source.to_lowercase();
        if lower.contains("(y/n)")
            || lower.contains("[y/n]")
            || lower.contains("yes/no")
            || lower.contains("yes or no")
        {
            return vec![
                QuickOption {
                    label: "Yes".into(),
                    action: "send".into(),
                    value: "yes".into(),
                },
                QuickOption {
                    label: "No".into(),
                    action: "send".into(),
                    value: "no".into(),
                },
            ];
        }
    }

    // 3. When waiting for tool/action approval, offer Approve / Deny.
    if state == Some("waiting") {
        return vec![
            QuickOption {
                label: "Approve".into(),
                action: "respond".into(),
                value: "approve".into(),
            },
            QuickOption {
                label: "Deny".into(),
                action: "respond".into(),
                value: "deny".into(),
            },
        ];
    }

    Vec::new()
}

fn extract_numbered_options(text: &str) -> Vec<QuickOption> {
    let lines: Vec<&str> = text.lines().collect();
    // Inspect only the tail of the message where options are presented.
    let start = lines.len().saturating_sub(14);
    let mut found: Vec<(u32, String)> = Vec::new();
    // The lines around the list: the one that leads into it, and what follows
    let (mut first, mut last) = (0, 0);
    for (at, line) in lines.iter().enumerate().skip(start) {
        let trimmed = line.trim().trim_start_matches(['-', '*', '>', '•']).trim();
        let Some((num, rest)) = parse_option_prefix(trimmed) else {
            continue;
        };
        let clean = rest.replace("**", "").replace('`', "");
        let clean = clean.trim();
        if clean.is_empty() || clean.len() > 140 {
            continue;
        }
        // Options must start at 1 and be sequential (1, 2, 3...) to avoid matching arbitrary lists.
        let expected = (found.len() as u32) + 1;
        if num == expected {
            found.push((num, clean.to_string()));
        } else if num == 1 {
            found.clear();
            found.push((1, clean.to_string()));
        } else {
            continue;
        }
        if num == 1 {
            first = at;
        }
        last = at;
    }
    if found.len() < 2 || found.len() > 4 || !asks_to_choose(&lines[..first], &lines[last + 1..]) {
        return Vec::new();
    }
    found
        .into_iter()
        .map(|(num, label)| {
            // Shorten at sentence/colon boundary for compact notification buttons.
            let short = label
                .split([':', '—', '–', '('])
                .next()
                .unwrap_or(&label)
                .trim();
            let display = truncate_chars(short, 14);
            QuickOption {
                label: format!("{num} · {display}"),
                action: "send".into(),
                value: num.to_string(),
            }
        })
        .collect()
}

/// Whether a numbered list is offered to choose from. A quick option sends its
/// number at one tap, and most lists report something, so the text around the
/// list has to ask: the line leading into it, or one of the few after it.
fn asks_to_choose(before: &[&str], after: &[&str]) -> bool {
    let after: Vec<&str> = after
        .iter()
        .copied()
        // A wrapped or explained option goes on indented
        .filter(|l| !l.trim().is_empty() && !l.starts_with([' ', '\t']))
        .collect();
    // Much text after the list: whatever it asked is not what the message ends on
    if after.len() > 2 {
        return false;
    }
    let lead = before.iter().rev().find(|l| !l.trim().is_empty());
    lead.into_iter().chain(&after).any(|line| {
        let line = line.trim().trim_end_matches(['*', '_', ' ']).to_lowercase();
        // A heading names what follows, it asks nothing
        if line.starts_with('#') {
            return false;
        }
        let request = [
            "reply with",
            "pick one",
            "choose one",
            "pick a number",
            "choose an option",
            "pick an option",
            "let me know which",
            "tell me which",
        ];
        let addressed = [
            "which", "you", "should i", "shall i", "prefer", "option", "approach", "proceed",
            "continue",
        ];
        matches!(line.as_str(), "options:" | "choices:")
            || line.ends_with("your options:")
            || request.iter().any(|p| line.contains(p))
            || (line.contains('?') && addressed.iter().any(|p| line.contains(p)))
    })
}

fn parse_option_prefix(line: &str) -> Option<(u32, &str)> {
    let bytes = line.as_bytes();
    if bytes.len() < 3 {
        return None;
    }
    // "[1] text"
    if bytes[0] == b'[' && bytes[1].is_ascii_digit() && bytes[2] == b']' {
        let num = (bytes[1] - b'0') as u32;
        return Some((num, line[3..].trim()));
    }
    // "1. text" or "1) text"
    if bytes[0].is_ascii_digit() && (bytes[1] == b'.' || bytes[1] == b')') && bytes[2] == b' ' {
        let num = (bytes[0] - b'0') as u32;
        return Some((num, line[3..].trim()));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_sent_message_maps_its_chips_to_its_images() {
        let dir = std::env::temp_dir().join(format!("tmuxh-chips-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let store = ImageStore::new(dir.join("store"));
        let mut parser = TranscriptParser::new(AgentKind::Claude, store);
        let mut changed = Vec::new();
        let png = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg==";
        parser.ingest_value(
            &json!({ "type": "user", "message": { "content": [
                { "type": "text", "text": "see [Image #1] and [Image #2]" },
                { "type": "image", "source": { "type": "base64", "media_type": "image/png", "data": png } },
            ] } }),
            &mut changed,
        );
        let ChatItem::User { images, chips, .. } = &parser.items[0] else {
            panic!("{:?}", parser.items[0]);
        };
        assert_eq!(images.len(), 1);
        assert_eq!(chips.len(), 2);
        assert_eq!(chips[0].marker, "[Image #1]");
        assert_eq!(chips[0].image.as_deref(), Some(images[0].id.as_str()));
        assert_eq!(chips[1].image, None);
        let v = serde_json::to_value(&parser.items[0]).unwrap();
        assert_eq!(
            v["chips"][1],
            json!({ "marker": "[Image #2]", "image": null })
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn uploaded_image_paths_leave_the_user_text() {
        let dir = std::env::temp_dir().join(format!("tmuxh-upl-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let img = dir.join("4f11.png");
        std::fs::write(&img, b"\x89PNG\r\n\x1a\n").unwrap();
        let img = img.to_str().unwrap().to_string();
        let store = ImageStore::new(dir.join("store"));
        let mut parser = TranscriptParser::new(AgentKind::Claude, store);
        let mut changed = Vec::new();
        let text = format!("{img}\nwhat is on this screenshot?\n    keep   this indent");
        parser.ingest_value(
            &json!({ "type": "user", "message": { "content": text } }),
            &mut changed,
        );
        let ChatItem::User { text, images, .. } = &parser.items[0] else {
            panic!("{:?}", parser.items[0]);
        };
        assert_eq!(images.len(), 1);
        assert_eq!(text, "what is on this screenshot?\n    keep   this indent");

        // Only the path, and a path in a sentence
        assert_eq!(strip_image_paths(&img), "");
        assert_eq!(
            strip_image_paths(&format!("see file://{img} here")),
            "see here"
        );
        // A path that is not a file stays
        assert_eq!(
            strip_image_paths("look at /nonexistent/x.png"),
            "look at /nonexistent/x.png"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn parses_claude_turns_tools_and_diffs() {
        let store = ImageStore::new(std::env::temp_dir().join("tmux-harness-test-claude"));
        let mut parser = TranscriptParser::new(AgentKind::Claude, store);
        let mut changed = Vec::new();

        parser.ingest_value(
            &json!({
                "type": "user",
                "timestamp": "2026-12-17T10:00:00Z",
                "message": { "content": "Fix the bug" }
            }),
            &mut changed,
        );
        parser.ingest_value(
            &json!({
                "type": "assistant",
                "timestamp": "2026-12-17T10:00:02Z",
                "message": {
                    "content": [
                        { "type": "thinking", "thinking": "Checking the file" },
                        { "type": "tool_use", "id": "tu_1", "name": "Edit", "input": { "file_path": "a.rs", "old_string": "foo", "new_string": "bar" } },
                        { "type": "text", "text": "Fixed it." }
                    ]
                }
            }),
            &mut changed,
        );
        parser.ingest_value(
            &json!({
                "type": "user",
                "timestamp": "2026-12-17T10:00:03Z",
                "message": {
                    "content": [
                        { "type": "tool_result", "tool_use_id": "tu_1", "content": "ok", "is_error": false }
                    ]
                }
            }),
            &mut changed,
        );

        assert_eq!(parser.items.len(), 4);
        assert!(matches!(parser.items[0], ChatItem::User { .. }));
        assert!(matches!(parser.items[1], ChatItem::Thinking { .. }));
        assert!(matches!(
            parser.items[2],
            ChatItem::Diff {
                status: ToolStatus::Ok,
                ..
            }
        ));
        assert!(matches!(parser.items[3], ChatItem::Assistant { .. }));
    }

    #[test]
    fn changed_lines_are_counted() {
        assert_eq!(changed_lines("a\nb\nc", "a\nx\ny\nc"), (2, 1));
        assert_eq!(changed_lines("a\na", "a\na\na"), (1, 0));
        assert_eq!(changed_lines("", "a"), (1, 0));
        let patch =
            "*** Begin Patch\n*** Update File: src/a.rs\n@@\n-old\n+new\n+more\n*** End Patch";
        let item = |patch: &str| build_tool_or_diff("1", None, "apply_patch", Some(&json!(patch)));
        let ChatItem::Diff {
            path,
            added,
            removed,
            ..
        } = item(patch)
        else {
            panic!("no diff");
        };
        assert_eq!((path.as_str(), added, removed), ("src/a.rs", 2, 1));
        let two = format!("{patch}\n*** Add File: b\n+x");
        assert!(matches!(item(&two), ChatItem::Diff { path, .. } if path == "patch"));
    }

    #[test]
    fn pasted_content_tags_are_unwrapped() {
        let text = "<pasted_content id=\"b4a1\">\nRetry due · attempt 8\n\nWe should surface these\n</pasted_content id=\"b4a1\">";
        assert_eq!(
            strip_system_tags(text),
            "Retry due · attempt 8\n\nWe should surface these"
        );
        assert_eq!(strip_system_tags("plain"), "plain");
    }

    #[test]
    fn task_notifications_are_one_system_line_each() {
        let images = ImageStore::new(std::env::temp_dir().join("th-notice-test"));
        let mut p = TranscriptParser::new(AgentKind::Claude, images);
        let mut out = Vec::new();
        let notice = "<task-notification>\n<task-id>b1</task-id>\n<status>completed</status>\n\
            <summary>Background command \"Wait for the app release\" completed (exit code 0)</summary>\n\
            </task-notification>";
        p.ingest_value(
            &json!({"type": "attachment", "timestamp": "2026-12-20T09:50:00Z",
                "attachment": {"type": "queued_command", "commandMode": "task-notification",
                    "origin": {"kind": "task-notification"}, "prompt": notice}}),
            &mut out,
        );
        p.ingest_value(
            &json!({"type": "user", "timestamp": "2026-12-20T09:50:01Z",
                "origin": {"kind": "task-notification"}, "message": {"content": notice}}),
            &mut out,
        );
        let lines: Vec<_> = out
            .iter()
            .filter_map(|i| match i {
                ChatItem::System { text, .. } => Some(text.clone()),
                ChatItem::User { .. } => panic!("a notice is no user message"),
                _ => None,
            })
            .collect();
        assert_eq!(
            lines,
            vec![
                "Background command \"Wait for the app release\" completed (exit code 0)"
                    .to_string()
            ]
        );
    }

    #[test]
    fn messages_of_other_sessions_and_notices_are_system_lines() {
        let images = ImageStore::new(std::env::temp_dir().join("th-peer-test"));
        let mut p = TranscriptParser::new(AgentKind::Claude, images);
        let mut out = Vec::new();
        let raw = "<cross-session-message from=\"uds:/run/x.sock\">\nMay I?\nMore.\n</cross-session-message>";
        let origin = json!({"kind": "peer", "from": "uds:/run/x.sock", "msg_id": "m1",
            "name": "helper: mesh", "body": "May I?\nMore."});
        for v in [
            json!({"type": "attachment", "attachment": {"type": "queued_command",
                "commandMode": "prompt", "isMeta": true, "origin": origin, "prompt": raw}}),
            json!({"type": "user", "isMeta": true, "origin": origin, "message": {"content": raw}}),
            json!({"type": "system", "subtype": "informational", "isMeta": false,
                "content": "It asked to be told."}),
            json!({"type": "system", "subtype": "informational",
                "content": "Compacted while idle, before the prompt cache expired"}),
            json!({"type": "system", "subtype": "turn_duration", "durationMs": 5}),
            json!({"type": "user", "isMeta": true, "message": {"content": "Caveat"}}),
        ] {
            p.ingest_value(&v, &mut out);
        }
        let lines: Vec<_> = out
            .iter()
            .map(|i| match i {
                ChatItem::System { text, status, .. } => (text.as_str(), status.as_deref()),
                other => panic!("{other:?}"),
            })
            .collect();
        assert_eq!(
            lines,
            [
                ("Message from helper  mesh: May I?\nMore.", Some("peer")),
                ("It asked to be told.", Some("notice")),
            ]
        );
    }

    #[test]
    fn an_agent_can_end_again_after_it_went_on() {
        let images = ImageStore::new(std::env::temp_dir().join("th-again-test"));
        let mut p = TranscriptParser::new(AgentKind::Claude, images);
        let mut out = Vec::new();
        let mut say = |status: &str, summary: &str| {
            let notice = format!(
                "<task-notification>\n<task-id>a1</task-id>\n{status}<summary>{summary}</summary>\n</task-notification>"
            );
            p.push_task_notice(&notice, None, &mut out);
        };
        let done = "<status>completed</status>\n";
        let again = "Agent \"Survey\" is working again: another agent sent it a message";
        for _ in 0..2 {
            // Each is recorded twice, and shown once
            for _ in 0..2 {
                say(done, "Agent \"Survey\" finished");
            }
            for _ in 0..2 {
                say("", again);
            }
        }
        let shown: Vec<_> = out
            .iter()
            .filter_map(|i| match i {
                ChatItem::System { status, .. } => status.as_deref(),
                _ => None,
            })
            .collect();
        assert_eq!(shown, ["ok", "running", "ok", "running"]);
    }

    #[test]
    fn an_agent_that_goes_on_has_not_failed() {
        let status = |s: &str| task_notice_status(&format!("<summary>{s}</summary>"));
        let again = "Agent \"Survey\" is working again: another agent (a1) sent it a message";
        assert_eq!(status(again), "running");
        assert_eq!(status("Agent \"Survey\" finished"), "failed");
    }

    #[test]
    fn a_task_notice_is_unescaped() {
        let notice =
            "<summary>Background command \"a 2&gt;&amp;1 &amp;&amp; b &lt;c\" completed</summary>";
        assert_eq!(
            task_notice_summary(notice).as_deref(),
            Some("Background command \"a 2>&1 && b <c\" completed")
        );
        assert_eq!(
            task_notice_summary("<summary>echo &amp;gt;</summary>").as_deref(),
            Some("echo &gt;")
        );
    }

    #[test]
    fn queued_prompts_are_user_messages_and_notifications_are_not() {
        let images = ImageStore::new(std::env::temp_dir().join("th-queued-test"));
        let mut p = TranscriptParser::new(AgentKind::Claude, images);
        let mut out = Vec::new();
        p.ingest_value(
            &json!({"type": "attachment", "timestamp": "2026-12-19T23:50:00Z",
                "attachment": {"type": "queued_command", "commandMode": "prompt",
                    "origin": {"kind": "human"}, "prompt": "and my last prompt?"}}),
            &mut out,
        );
        p.ingest_value(
            &json!({"type": "attachment", "timestamp": "2026-12-19T23:51:00Z",
                "attachment": {"type": "queued_command", "commandMode": "prompt",
                    "origin": {"kind": "human"}, "prompt": [
                        {"type": "text", "text": "[Image #13] two things"},
                        {"type": "image", "source": {"type": "base64", "media_type": "image/png",
                            "data": "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg=="}}]}}),
            &mut out,
        );
        p.ingest_value(
            &json!({"type": "attachment", "timestamp": "2026-12-19T23:52:00Z",
                "attachment": {"type": "queued_command", "commandMode": "task-notification",
                    "origin": {"kind": "task-notification"},
                    "prompt": "<task-notification><task-id>x</task-id></task-notification>"}}),
            &mut out,
        );
        let users: Vec<_> = out
            .iter()
            .filter_map(|i| match i {
                ChatItem::User { text, images, .. } => Some((text.clone(), images.len())),
                _ => None,
            })
            .collect();
        assert_eq!(
            users,
            vec![
                ("and my last prompt?".to_string(), 0),
                ("[Image #13] two things".to_string(), 1)
            ]
        );
    }

    #[test]
    fn claude_bang_command_becomes_a_shell_item_with_its_output() {
        let store = ImageStore::new(std::env::temp_dir().join("tmux-harness-test-shell"));
        let mut parser = TranscriptParser::new(AgentKind::Claude, store);
        let mut changed = Vec::new();
        parser.ingest_value(
            &json!({
                "type": "user",
                "message": { "content": "<bash-input> echo 'hello there'</bash-input>" }
            }),
            &mut changed,
        );
        assert_eq!(parser.items.len(), 1);
        assert!(matches!(
            &parser.items[0],
            ChatItem::Shell { command, output: None, status: ToolStatus::Running, .. }
                if command == "echo 'hello there'"
        ));
        changed.clear();
        parser.ingest_value(
            &json!({
                "type": "user",
                "message": { "content": "<bash-stdout>hello there</bash-stdout><bash-stderr></bash-stderr>" }
            }),
            &mut changed,
        );
        // The output updates the command; no extra bubble
        assert_eq!(parser.items.len(), 1);
        assert_eq!(changed.len(), 1);
        assert!(matches!(
            &parser.items[0],
            ChatItem::Shell { output: Some(out), status: ToolStatus::Ok, .. } if out == "hello there"
        ));
        let json = serde_json::to_value(&parser.items[0]).unwrap();
        assert_eq!(json["kind"], "shell");
    }

    #[test]
    fn claude_bang_command_with_only_stderr_failed() {
        let store = ImageStore::new(std::env::temp_dir().join("tmux-harness-test-shell-err"));
        let mut parser = TranscriptParser::new(AgentKind::Claude, store);
        let mut changed = Vec::new();
        for content in [
            "<bash-input>false-cmd</bash-input>",
            "<bash-stdout></bash-stdout><bash-stderr>zsh: command not found: false-cmd</bash-stderr>",
            // Output of a command from before the transcript was read: dropped
            "<bash-stdout>stray</bash-stdout><bash-stderr></bash-stderr>",
        ] {
            parser.ingest_value(
                &json!({ "type": "user", "message": { "content": content } }),
                &mut changed,
            );
        }
        assert_eq!(parser.items.len(), 1);
        assert!(matches!(
            &parser.items[0],
            ChatItem::Shell { output: Some(out), status: ToolStatus::Error, .. }
                if out.contains("command not found")
        ));
    }

    #[test]
    fn codex_context_parts_are_not_prompts() {
        assert_eq!(
            codex_user_part(
                "# AGENTS.md instructions for /x\n\n<INSTRUCTIONS>\nrules",
                "user"
            ),
            None
        );
        assert_eq!(
            codex_user_part("<environment_context>\n  <cwd>/x</cwd>", "user"),
            None
        );
        assert_eq!(
            codex_user_part("<image name=[Image #1] path=/tmp/a.png>", "user"),
            None
        );
        assert_eq!(codex_user_part("</image>", "user"), None);
        assert_eq!(
            codex_user_part("  fix the test ", "user").as_deref(),
            Some("fix the test")
        );
        // An assistant's text is never filtered
        assert_eq!(
            codex_user_part("<environment_context> is what Codex sends", "assistant").as_deref(),
            Some("<environment_context> is what Codex sends")
        );
        let reply = r#"<send_user_message_question_reply> [{"answer":"4 and 6","question":"Which pages?","questionItemId":"q1"}]"#;
        assert_eq!(
            codex_user_part(reply, "user").as_deref(),
            Some("Which pages? → 4 and 6")
        );
    }

    #[test]
    fn parses_codex_and_agy_turns() {
        let store = ImageStore::new(std::env::temp_dir().join("tmux-harness-test-codex"));
        let mut codex = TranscriptParser::new(AgentKind::Codex, store.clone());
        let mut changed = Vec::new();
        codex.ingest_value(
            &json!({
                "type": "response_item",
                "timestamp": "2026-12-17T10:00:00Z",
                "payload": {
                    "type": "message",
                    "role": "assistant",
                    "content": [{ "type": "output_text", "text": "Hello from Codex" }]
                }
            }),
            &mut changed,
        );
        assert_eq!(codex.items.len(), 1);

        let mut agy = TranscriptParser::new(AgentKind::Agy, store);
        agy.ingest_value(
            &json!({
                "type": "USER_INPUT",
                "created_at": "2026-12-17T10:00:00Z",
                "content": "Hi agy"
            }),
            &mut changed,
        );
        agy.ingest_value(
            &json!({
                "type": "PLANNER_RESPONSE",
                "created_at": "2026-12-17T10:00:01Z",
                "thinking": "Thinking...",
                "response": "Hello from agy",
                "tool_calls": [{ "name": "run_command", "args": { "CommandLine": "ls" } }]
            }),
            &mut changed,
        );
        assert_eq!(agy.items.len(), 4);
    }

    #[test]
    fn strips_claude_system_reminder_blocks() {
        let store = ImageStore::new(std::env::temp_dir().join("tmux-harness-test-strip"));
        let mut parser = TranscriptParser::new(AgentKind::Claude, store);
        let mut changed = Vec::new();

        parser.ingest_value(
            &json!({
                "type": "user",
                "message": { "content": "<task-notification>hook</task-notification>\n<system-reminder>noise</system-reminder>" }
            }),
            &mut changed,
        );
        assert!(parser.items.is_empty());

        parser.ingest_value(
            &json!({
                "type": "user",
                "message": { "content": "Real prompt\n<system-reminder>hidden</system-reminder>" }
            }),
            &mut changed,
        );
        assert_eq!(parser.items.len(), 1);
        match &parser.items[0] {
            ChatItem::User { text, .. } => assert_eq!(text, "Real prompt"),
            other => panic!("expected User, got {other:?}"),
        }
    }

    #[test]
    fn replays_only_items_after_initial_offset() {
        let dir = std::env::temp_dir().join("tmux-harness-test-replay");
        let _ = std::fs::create_dir_all(&dir);
        let file = dir.join("replay.jsonl");
        let line1 = "{\"type\":\"user\",\"message\":{\"content\":\"first\"}}\n";
        let line2 = "{\"type\":\"user\",\"message\":{\"content\":\"second\"}}\n";
        std::fs::write(&file, format!("{line1}{line2}")).unwrap();

        let store = ImageStore::new(dir.join("imgs"));
        let mut parser = TranscriptParser::new(AgentKind::Claude, store);
        let replayed = parser.read_new_after(&file, line1.len() as u64).unwrap();
        assert_eq!(parser.items.len(), 2);
        assert_eq!(replayed.len(), 1);
        match &replayed[0] {
            ChatItem::User { id, text, .. } => {
                assert_eq!(id, "u-1");
                assert_eq!(text, "second");
            }
            other => panic!("expected User u-1, got {other:?}"),
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn detects_numbered_and_approval_quick_options() {
        let numbered = detect_quick_options(
            Some("done"),
            None,
            Some(
                "Which approach do you want?\n1. Keep it simple: inline reply only\n2. Full Live Update with buttons",
            ),
        );
        assert_eq!(numbered.len(), 2);
        assert_eq!(numbered[0].value, "1");
        assert_eq!(numbered[0].label, "1 · Keep it simple");
        assert_eq!(numbered[1].value, "2");

        let approval = detect_quick_options(Some("waiting"), Some("Allow bash tool?"), None);
        assert_eq!(approval.len(), 2);
        assert_eq!(approval[0].action, "respond");
        assert_eq!(approval[0].value, "approve");
        assert_eq!(approval[1].value, "deny");
    }

    #[test]
    fn yes_and_no_answer_only_the_question_a_message_ends_with() {
        let labels = |text: &str| -> Vec<String> {
            let options = detect_quick_options(Some("done"), None, Some(text));
            options.into_iter().map(|o| o.label).collect()
        };
        assert_eq!(
            labels("All tests pass.\n\nPush it, yes or no?\n"),
            ["Yes", "No"]
        );
        assert_eq!(labels("**Push it?** (y/n)"), ["Yes", "No"]);
        for text in [
            "What I need from you\n\n1. **Tokens:** a new one.\n2. **Second cache:** yes or no? It is a hole.\n3. **Bridge:** nothing uses it. Delete it?",
            "Two things:\n- Which colour?\n- Push it, yes or no?",
            "Push it, yes or no? And which colour?",
            "The yes/no buttons are fixed.\n\nAll tests pass.",
        ] {
            assert!(labels(text).is_empty(), "{text}");
        }
    }

    #[test]
    fn dialog_options_answer_with_their_digit() {
        use crate::model::DialogOption;
        let option = |key: &str, label: &str| DialogOption {
            key: key.into(),
            label: label.into(),
            selected: false,
        };
        let dialog = Dialog {
            title: None,
            question: "Do you want to proceed?".into(),
            detail: Vec::new(),
            options: vec![
                option("1", "Yes"),
                option("2", "Yes, and always allow"),
                option("3", "No"),
            ],
            ..Default::default()
        };
        let options = dialog_quick_options(&dialog);
        let got: Vec<(&str, &str, &str)> = options
            .iter()
            .map(|o| (o.label.as_str(), o.action.as_str(), o.value.as_str()))
            .collect();
        assert_eq!(
            got,
            [
                ("Approve", "respond", "option:1"),
                ("Deny", "respond", "option:3")
            ]
        );
    }

    #[test]
    fn error_words_become_snake_case() {
        assert_eq!(snake_case("usageLimitExceeded"), "usage_limit_exceeded");
        assert_eq!(snake_case("APIError"), "api_error");
        assert_eq!(snake_case("server_error"), "server_error");
        assert_eq!(snake_case("provider.free-limit"), "provider.free-limit");
        assert_eq!(
            codex_error_info(Some(
                &json!({"httpConnectionFailed": {"httpStatusCode": 503}})
            )),
            (Some("http_connection_failed".into()), Some(503))
        );
        assert_eq!(codex_error_info(None), (None, None));
    }

    #[test]
    fn a_run_of_retries_is_one_item_that_ends_as_the_error() {
        let mut p = TranscriptParser::new(AgentKind::Codex, ImageStore::new(std::env::temp_dir()));
        let mut out = Vec::new();
        let event = |kind: &str, msg: &str| json!({"type": "event_msg", "payload": {"type": kind, "message": msg}});
        p.ingest_value(&event("stream_error", "Reconnecting... 1/5"), &mut out);
        p.ingest_value(&event("stream_error", "Reconnecting... 2/5"), &mut out);
        assert_eq!(p.items.len(), 1);
        p.ingest_value(&event("error", "gave up"), &mut out);
        assert_eq!(p.items.len(), 1);
        assert!(matches!(
            &p.items[0],
            ChatItem::System { text, status: Some(s), .. } if text == "gave up" && s == "error"
        ));
        // Same id each time, so a client updates the item in place
        assert!(out.windows(2).all(|w| w[0].id() == w[1].id()));
    }

    #[test]
    fn agy_error_steps_are_retries_that_end_as_the_error() {
        let mut p = TranscriptParser::new(AgentKind::Agy, ImageStore::new(std::env::temp_dir()));
        let mut out = Vec::new();
        let step = |n: u32| {
            json!({
                "type": "ERROR_MESSAGE", "source": "SYSTEM", "status": "DONE",
                "created_at": "2026-01-01T10:00:00Z",
                "error": format!("API error (attempt {n}): RESOURCE_EXHAUSTED (code 429): Quota reached. Resets in 2h")
            })
        };
        p.ingest_value(&step(1), &mut out);
        p.ingest_value(&step(2), &mut out);
        assert_eq!(p.items.len(), 1);
        assert!(matches!(
            &p.items[0],
            ChatItem::System { status: Some(s), code: Some(c), http_status: Some(429), .. }
                if s == "retrying" && c == "resource_exhausted"
        ));
        p.ingest_value(&step(8), &mut out);
        assert_eq!(p.items.len(), 1);
        assert!(matches!(&p.items[0], ChatItem::System { status: Some(s), .. } if s == "error"));
        assert!(out.windows(2).all(|w| w[0].id() == w[1].id()));
        // An error the model recovers from is an error item of its own
        p.ingest_value(
            &json!({"type": "ERROR_MESSAGE", "error": "Error: model output error: output was empty, try again"}),
            &mut out,
        );
        assert_eq!(p.items.len(), 2);
        assert!(matches!(
            &p.items[1],
            ChatItem::System { status: Some(s), code: Some(c), http_status: None, .. }
                if s == "error" && c == "model_output_error"
        ));
    }
}

#[cfg(test)]
mod summary_tests {
    use super::*;

    fn user(id: &str, text: &str) -> ChatItem {
        ChatItem::User {
            id: id.into(),
            timestamp: None,
            text: text.into(),
            images: Vec::new(),
            chips: Vec::new(),
        }
    }

    fn assistant(id: &str, text: &str) -> ChatItem {
        ChatItem::Assistant {
            id: id.into(),
            timestamp: None,
            markdown: text.into(),
            images: Vec::new(),
        }
    }

    fn tool(id: &str, status: ToolStatus) -> ChatItem {
        ChatItem::ToolCall {
            id: id.into(),
            timestamp: None,
            name: "Bash".into(),
            summary: "ls -l".into(),
            input: None,
            output: None,
            status,
            images: Vec::new(),
            input_truncated: false,
            output_truncated: false,
        }
    }

    #[test]
    fn title_is_the_first_user_message_and_snippet_the_latest_text() {
        let mut fold = SummaryFold::default();
        fold.ingest(&[user("u1", "Fix the build"), assistant("a1", "Looking now.")]);
        fold.ingest(&[user("u2", "Thanks")]);
        let s = fold.summary();
        assert_eq!(s.title.as_deref(), Some("Fix the build"));
        assert_eq!(s.snippet.as_deref(), Some("You: Thanks"));
        assert_eq!(s.last_assistant.as_deref(), Some("Looking now."));
    }

    #[test]
    fn running_tool_call_shows_until_it_completes_or_text_follows() {
        let mut fold = SummaryFold::default();
        fold.ingest(&[
            assistant("a1", "Starting."),
            tool("t1", ToolStatus::Running),
        ]);
        assert_eq!(fold.summary().snippet.as_deref(), Some("Bash: ls -l"));
        // Completion arrives as the same item changed in place.
        fold.ingest(&[tool("t1", ToolStatus::Ok)]);
        assert_eq!(fold.summary().snippet.as_deref(), Some("Starting."));
        fold.ingest(&[tool("t2", ToolStatus::Running), assistant("a2", "Done.")]);
        assert_eq!(fold.summary().snippet.as_deref(), Some("Done."));
    }

    #[test]
    fn the_step_is_there_while_the_agent_works_and_the_last_words_after() {
        let mut fold = SummaryFold::default();
        let mut running = tool("t1", ToolStatus::Running);
        if let ChatItem::ToolCall { timestamp, .. } = &mut running {
            *timestamp = Some("2026-12-25T10:00:00.500Z".into());
        }
        let answer = format!(
            "# Result\n\n{}\n\n| a |\n|---|\n\nAll **green**.",
            "word ".repeat(80)
        );
        fold.ingest(&[user("u1", "Go"), assistant("a1", &answer), running]);
        let mut session = SessionInfo::bare(AgentKind::Codex, "codex:s", "%1");
        session.state = Some("working".into());
        apply_summary(&mut session, Some(&fold.summary()));
        let step = session.live.step.clone().unwrap();
        assert_eq!(
            (step.name.as_str(), step.summary.as_str()),
            ("Bash", "ls -l")
        );
        assert_eq!(step.started_at, Some(1_798_192_800_500));
        assert_eq!(session.live.last_words, None);
        // Interrupted: the call never ended, but nothing runs
        session.state = Some("idle".into());
        apply_summary(&mut session, Some(&fold.summary()));
        assert_eq!(session.live.step, None);
        assert_eq!(session.live.last_words.as_deref(), Some("| a | All green."));
        // What the snippet says already is not sent twice
        fold.ingest(&[assistant("a2", "Done.")]);
        session.state = Some("done".into());
        apply_summary(&mut session, Some(&fold.summary()));
        assert_eq!(session.last_snippet.as_deref(), Some("Done."));
        assert_eq!(session.live.last_words, None);
    }

    #[test]
    fn a_long_last_line_keeps_its_end() {
        let text = format!("{}the end", "many words ".repeat(20));
        let words = closing_words(&text, 40);
        assert!(
            words.starts_with('…') && words.ends_with("words the end"),
            "{words}"
        );
        assert!(words.chars().count() <= 41, "{words}");
        assert_eq!(closing_words("```\n---\n", 40), "");
    }

    #[test]
    fn a_running_tool_is_named_once() {
        let running = |name: &str, input: Value| {
            let mut item = tool("t1", ToolStatus::Running);
            if let ChatItem::ToolCall {
                name: n, summary, ..
            } = &mut item
            {
                *n = name.into();
                *summary = summarize_tool(name, Some(&input));
            }
            let mut fold = SummaryFold::default();
            fold.ingest(&[item]);
            fold.summary().snippet
        };
        assert_eq!(
            running("Bash", serde_json::json!({"description": "Run the tests"})).as_deref(),
            Some("Bash: Run the tests")
        );
        assert_eq!(
            running("Bash", serde_json::json!({})).as_deref(),
            Some("Running Bash…")
        );
    }

    #[test]
    fn streaming_assistant_text_updates_in_place() {
        let mut fold = SummaryFold::default();
        fold.ingest(&[assistant("a1", "Par")]);
        fold.ingest(&[assistant("a1", "Partial answer")]);
        let s = fold.summary();
        assert_eq!(s.snippet.as_deref(), Some("Partial answer"));
        assert_eq!(s.last_assistant.as_deref(), Some("Partial answer"));
        // An older item changing later does not move the summary.
        fold.ingest(&[user("u1", "Next")]);
        fold.ingest(&[assistant("a1", "Partial answer, edited")]);
        assert_eq!(fold.summary().snippet.as_deref(), Some("You: Next"));
    }

    #[test]
    fn apply_summary_follows_state_prompt_and_dialog() {
        let mut fold = SummaryFold::default();
        fold.ingest(&[user("u1", "Go"), assistant("a1", "All done.")]);
        let summary = fold.summary();
        let mut session = SessionInfo {
            id: "claude:s".into(),
            agent: AgentKind::Claude,
            tmux_session: "$1".into(),
            tmux_session_name: "$1".into(),
            window_id: "@1".into(),
            window_index: 0,
            window_name: "w".into(),
            pane_id: "%1".into(),
            cwd: "/".into(),
            state: Some("idle".into()),
            since: None,
            prompt: None,
            transcript_path: String::new(),
            title: None,
            last_snippet: None,
            options: Vec::new(),
            dialog: None,
            model: None,
            tasks: Vec::new(),
            artifacts: Vec::new(),
            look: Default::default(),
            live: Default::default(),
            panels: Vec::new(),
            process: None,
        };
        apply_summary(&mut session, Some(&summary));
        assert_eq!(session.last_snippet.as_deref(), Some("All done."));
        assert!(session.options.is_empty());

        session.state = Some("waiting".into());
        session.prompt = Some("Allow this command?".into());
        apply_summary(&mut session, Some(&summary));
        assert_eq!(session.last_snippet.as_deref(), Some("Allow this command?"));
        assert_eq!(session.options.len(), 2);
        assert_eq!(session.title.as_deref(), Some("Go"));

        // Without a transcript summary the live parts still apply.
        apply_summary(&mut session, None);
        assert_eq!(session.title, None);
        assert_eq!(session.last_snippet.as_deref(), Some("Allow this command?"));

        // The hook's copy of the user's own prompt is never shown as the news; an error the
        // agent stopped on is
        let mut fold = SummaryFold::default();
        fold.ingest(&[
            user("u1", "add the netbox devices"),
            ChatItem::System {
                id: "e1".into(),
                timestamp: None,
                text: "API Error: 400 At most 4 image(s) may be provided".into(),
                status: Some("error".into()),
                code: None,
                http_status: Some(400),
            },
        ]);
        let summary = fold.summary();
        session.state = Some("error".into());
        session.prompt = Some("add the netbox devices".into());
        apply_summary(&mut session, Some(&summary));
        assert_eq!(
            session.last_snippet.as_deref(),
            Some("API Error: 400 At most 4 image(s) may be provided")
        );
        session.state = Some("waiting".into());
        apply_summary(&mut session, Some(&summary));
        assert_ne!(
            session.last_snippet.as_deref(),
            Some("add the netbox devices")
        );
        // A reply after the error clears it
        fold.ingest(&[assistant("a2", "Retried with fewer images.")]);
        assert_eq!(fold.summary().last_error, None);
    }

    #[test]
    fn claude_titles_prefer_custom_over_ai_over_summary_over_first_prompt() {
        use std::io::Write;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.jsonl");
        std::fs::write(
            &path,
            concat!(
                r#"{"type":"user","uuid":"u1","message":{"role":"user","content":"First prompt text"}}"#,
                "\n",
                r#"{"type":"summary","summary":"Summary topic"}"#,
                "\n",
            ),
        )
        .unwrap();
        let mut parser =
            TranscriptParser::new(AgentKind::Claude, ImageStore::new(dir.path().join("img")));
        let items = parser.read_new(&path).unwrap();
        let mut fold = SummaryFold::default();
        fold.ingest(&items);
        fold.set_activity(parser.activity.snapshot());
        assert_eq!(fold.summary().title.as_deref(), Some("Summary topic"));

        // ai-title outranks summary
        std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap()
            .write_all(b"{\"type\":\"ai-title\",\"aiTitle\":\"AI generated topic\"}\n")
            .unwrap();
        let items = parser.read_new(&path).unwrap();
        fold.ingest(&items);
        fold.set_activity(parser.activity.snapshot());
        assert_eq!(fold.summary().title.as_deref(), Some("AI generated topic"));

        // custom-title outranks ai-title, and a later ai-title does not overwrite it
        std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap()
            .write_all(
                concat!(
                    r#"{"type":"custom-title","customTitle":"User renamed topic"}"#,
                    "\n",
                    r#"{"type":"ai-title","aiTitle":"Later AI title"}"#,
                    "\n",
                )
                .as_bytes(),
            )
            .unwrap();
        let items = parser.read_new(&path).unwrap();
        fold.ingest(&items);
        fold.set_activity(parser.activity.snapshot());
        assert_eq!(fold.summary().title.as_deref(), Some("User renamed topic"));
        // Both are known apart, for a custom title that turns out to be no name of the user's
        let activity = parser.activity.activity();
        assert_eq!(activity.custom_title.as_deref(), Some("User renamed topic"));
        assert_eq!(activity.ai_title.as_deref(), Some("Later AI title"));
    }

    #[test]
    fn codex_session_index_supplies_and_updates_title() {
        use std::io::Write;
        let dir = tempfile::tempdir().unwrap();
        let rollout_dir = dir.path().join("sessions/2026/12/23");
        std::fs::create_dir_all(&rollout_dir).unwrap();
        let rollout = rollout_dir.join("rollout-2026-12-23-tid1.jsonl");
        std::fs::write(
            &rollout,
            r#"{"type":"event_msg","payload":{"type":"user_message","message":"fallback prompt"}}"#,
        )
        .unwrap();
        let index = dir.path().join("session_index.jsonl");
        std::fs::write(
            &index,
            "{\"id\":\"tid1\",\"thread_name\":\"Initial Codex Topic\"}\n",
        )
        .unwrap();
        let mut parser =
            TranscriptParser::new(AgentKind::Codex, ImageStore::new(dir.path().join("img")))
                .with_session_id("codex:tid1");
        let _ = parser.read_new(&rollout).unwrap();
        assert_eq!(
            parser.activity.activity().title.as_deref(),
            Some("Initial Codex Topic")
        );

        // Updating session_index.jsonl updates the title without modifying the rollout
        std::fs::OpenOptions::new()
            .append(true)
            .open(&index)
            .unwrap()
            .write_all(b"{\"id\":\"tid1\",\"thread_name\":\"Renamed Codex Topic\"}\n")
            .unwrap();
        let _ = parser.read_new(&rollout).unwrap();
        assert_eq!(
            parser.activity.activity().title.as_deref(),
            Some("Renamed Codex Topic")
        );
    }
}
