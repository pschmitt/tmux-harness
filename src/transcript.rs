use std::collections::HashMap;
use std::fs::File;
use std::io::{BufRead, BufReader, Seek, SeekFrom};
use std::path::Path;

use serde_json::Value;

use crate::images::ImageStore;
use crate::model::{AgentKind, ChatItem, ImageRef, ToolStatus};

/// Incremental parser state for a single agent JSONL transcript.
pub struct TranscriptParser {
    kind: AgentKind,
    images: ImageStore,
    pub items: Vec<ChatItem>,
    tool_index: HashMap<String, usize>,
    next_seq: usize,
    pub byte_offset: u64,
}

impl TranscriptParser {
    pub fn new(kind: AgentKind, images: ImageStore) -> Self {
        Self {
            kind,
            images,
            items: Vec::new(),
            tool_index: HashMap::new(),
            next_seq: 0,
            byte_offset: 0,
        }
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
        let mut file = File::open(path)?;
        let len = file.metadata()?.len();
        if len < self.byte_offset {
            // File was truncated/rotated; reset.
            self.items.clear();
            self.tool_index.clear();
            self.next_seq = 0;
            self.byte_offset = 0;
        }
        if len == self.byte_offset {
            return Ok(Vec::new());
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
                    emitted.extend(scratch.drain(..));
                }
            }
        }
        Ok(emitted)
    }

    /// Parse a single JSON value (also used by unit tests).
    pub fn ingest_value(&mut self, value: &Value, changed: &mut Vec<ChatItem>) {
        match self.kind {
            AgentKind::Claude => self.ingest_claude(value, changed),
            AgentKind::Codex => self.ingest_codex(value, changed),
            AgentKind::Agy => self.ingest_agy(value, changed),
        }
    }

    fn next_id(&mut self, prefix: &str) -> String {
        let id = format!("{prefix}-{}", self.next_seq);
        self.next_seq += 1;
        id
    }

    fn push_item(&mut self, item: ChatItem, changed: &mut Vec<ChatItem>) {
        changed.push(item.clone());
        self.items.push(item);
    }

    fn ingest_claude(&mut self, v: &Value, changed: &mut Vec<ChatItem>) {
        let kind = v.get("type").and_then(Value::as_str).unwrap_or("");
        if v.get("isMeta").and_then(Value::as_bool).unwrap_or(false) {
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
                if let Some(text) = content.as_str() {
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
        if v.get("type").and_then(Value::as_str) != Some("response_item") {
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
                            if !t.trim().is_empty() {
                                text_parts.push(t.trim().to_string());
                            }
                        } else if kind == "input_image" {
                            if let Some(url) = part.get("image_url").and_then(Value::as_str) {
                                if let Some(img) = parse_data_url_image(url, &self.images) {
                                    images.push(img);
                                }
                            }
                        }
                    }
                }
                let text = text_parts.join("\n\n");
                if text.is_empty() && images.is_empty() {
                    return;
                }
                images.extend(extract_local_images(&text, &self.images));
                if role == "user" {
                    let id = self.next_id("u");
                    self.push_item(
                        ChatItem::User {
                            id,
                            timestamp: ts,
                            text,
                            images,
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
                        if let Some(t) = item.get("text").and_then(Value::as_str) {
                            if !t.trim().is_empty() {
                                parts.push(t.trim().to_string());
                            }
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

    fn ingest_agy(&mut self, v: &Value, changed: &mut Vec<ChatItem>) {
        let step_type = v.get("type").and_then(Value::as_str).unwrap_or("");
        let ts = v
            .get("created_at")
            .and_then(Value::as_str)
            .map(str::to_string);
        match step_type {
            "USER_INPUT" => {
                // Skip SDK/system injected inputs (e.g. Concord watchers, background task wakeups).
                if let Some(src) = v.get("source").and_then(Value::as_str) {
                    if src != "USER_EXPLICIT" {
                        return;
                    }
                }
                if let Some(raw) = v.get("content").and_then(Value::as_str) {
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
                            },
                            changed,
                        );
                    }
                }
            }
            "PLANNER_RESPONSE" => {
                let step_done = v.get("status").and_then(Value::as_str) == Some("DONE");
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
                        if step_done {
                            match &mut item {
                                ChatItem::ToolCall { status, .. }
                                | ChatItem::Diff { status, .. } => *status = ToolStatus::Ok,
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
                return ChatItem::Diff {
                    id: id.to_string(),
                    timestamp,
                    path: path.to_string(),
                    diff: format_unified_diff(old, new),
                    status: ToolStatus::Running,
                };
            }
        }
    }
    if name == "apply_patch" {
        if let Some(patch) = input.and_then(Value::as_str) {
            return ChatItem::Diff {
                id: id.to_string(),
                timestamp,
                path: "patch".to_string(),
                diff: truncate(patch, 8000),
                status: ToolStatus::Running,
            };
        }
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
    }
}

fn clean_agy_user_input(raw: &str) -> String {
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

/// Find local image file paths mentioned in markdown or text (e.g. `file:///.../foo.png` or `/.../foo.png`).
fn extract_local_images(text: &str, images: &ImageStore) -> Vec<ImageRef> {
    let mut found = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for token in text.split(|c: char| {
        c.is_whitespace() || matches!(c, '(' | ')' | '[' | ']' | '"' | '\'' | '<' | '>' | '`')
    }) {
        let candidate = token.strip_prefix("file://").unwrap_or(token);
        if !candidate.starts_with('/') {
            continue;
        }
        let lower = candidate.to_ascii_lowercase();
        if !(lower.ends_with(".png")
            || lower.ends_with(".jpg")
            || lower.ends_with(".jpeg")
            || lower.ends_with(".webp")
            || lower.ends_with(".gif"))
        {
            continue;
        }
        if !seen.insert(candidate.to_string()) {
            continue;
        }
        if let Some(img) = images.register_file(Path::new(candidate), None) {
            found.push(img);
        }
    }
    found
}

/// Remove injected hook/system XML blocks (`<system-reminder>`, `<task-notification>`, etc.)
/// so they do not clutter the chat thread as user bubbles.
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
    text
}

fn truncate(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max_chars).collect();
    out.push_str("…");
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_claude_turns_tools_and_diffs() {
        let store = ImageStore::new(std::env::temp_dir().join("tpp-chatd-test-claude"));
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
    fn parses_codex_and_agy_turns() {
        let store = ImageStore::new(std::env::temp_dir().join("tpp-chatd-test-codex"));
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
        let store = ImageStore::new(std::env::temp_dir().join("tpp-chatd-test-strip"));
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
        let dir = std::env::temp_dir().join("tpp-chatd-test-replay");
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
}
