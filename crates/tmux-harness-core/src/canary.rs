//! The hook-activation canary: whether an agent's hooks ever reached the
//! daemon.
//!
//! Claude Code reads its hook configuration when it starts. A session that
//! started before the hooks were deployed never calls them, and nothing says
//! so: the state the daemon remembers (a stale `idle` from an earlier session
//! in the pane, say) simply stays while the agent works. The canary turns the
//! silence into evidence. Hooks that reach the daemon for a session prove
//! they are active; an agent turn that begins (a user prompt appended to the
//! transcript, the working spinner on the screen) while no hook has ever
//! arrived for the session, and keeps running for a grace period, proves they
//! are missing. The daemon then stops trusting hook-derived state for that
//! session. Pure logic over explicit times, tested without a daemon.

use std::io::{Read, Seek, SeekFrom};

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// How long after an accepted prompt the hook may take. The hook runs before
/// the prompt is processed, so this only has to cover a busy machine and the
/// daemon's 2 s poll.
pub const PROMPT_GRACE_SECS: u64 = 5;

/// How long a working spinner may run on the screen without a single hook
/// for the session. Longer than [`PROMPT_GRACE_SECS`]: a screen alone also
/// shows a turn that began before the daemon started, whose hooks arrived
/// earlier; the next tool call or the end of the turn proves them.
pub const SCREEN_GRACE_SECS: u64 = 20;

/// How many session ids with hook evidence a pane remembers.
const MAX_SEEN: usize = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HooksStatus {
    /// No evidence either way yet.
    Unknown,
    /// A hook with the session's id reached the daemon.
    Active,
    /// The session ran a turn and no hook ever came.
    Missing,
}

impl HooksStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Unknown => "unknown",
            Self::Active => "active",
            Self::Missing => "missing",
        }
    }
}

/// Per-pane canary state.
#[derive(Debug, Default)]
pub struct HookCanary {
    /// Ids of sessions a trusted hook event named.
    seen: Vec<String>,
    /// The session under watch (the id after the `claude:`), when resolved.
    session: Option<String>,
    /// The pane's session id is a placeholder (`pane-3`) until the agent's
    /// own id is found; any trusted hook then counts for it.
    placeholder: bool,
    /// When an accepted prompt was noticed without hook evidence.
    prompt_since: Option<u64>,
    /// When the working spinner was first noticed without hook evidence.
    screen_since: Option<u64>,
    missing: bool,
}

/// The session id and event name of a hook event that counts as evidence: a
/// real, non-empty session id and no `agent_id` (a subagent's own hook is a
/// sidechain). `None` for everything else.
pub fn trusted_hook(event: &Value) -> Option<String> {
    let text = |keys: &[&str]| {
        keys.iter()
            .find_map(|k| event.get(k).and_then(Value::as_str))
            .map(str::trim)
            .filter(|s| !s.is_empty())
    };
    text(&["hook_event_name", "hookEventName"])?;
    if text(&["agent_id", "agentId"]).is_some() {
        return None;
    }
    text(&["session_id", "sessionId"]).map(str::to_string)
}

impl HookCanary {
    /// Names the session the pane shows now. A different session starts with
    /// a clean slate (what was proven for another one proves nothing).
    pub fn watch(&mut self, session_id: &str, placeholder: bool) {
        if self.session.as_deref() != Some(session_id) {
            self.session = Some(session_id.to_string());
            self.prompt_since = None;
            self.screen_since = None;
            self.missing = false;
        }
        self.placeholder = placeholder;
    }

    /// Hooks of `session_id` reached an earlier daemon (`@harness_hooks_seen`).
    pub fn restore(&mut self, session_id: &str) {
        if !self.seen.iter().any(|s| s == session_id) {
            if self.seen.len() == MAX_SEEN {
                self.seen.remove(0);
            }
            self.seen.push(session_id.to_string());
        }
    }

    /// A hook event arrived for the pane. True when it was trusted evidence
    /// for the session under watch.
    pub fn on_hook(&mut self, event: &Value) -> bool {
        let Some(sid) = trusted_hook(event) else {
            return false;
        };
        if !self.seen.contains(&sid) {
            if self.seen.len() == MAX_SEEN {
                self.seen.remove(0);
            }
            self.seen.push(sid.clone());
        }
        // An event of another session (a nested agent run in the pane's
        // shell) says nothing about this one.
        let ours = self.session.as_deref() == Some(sid.as_str()) || self.placeholder;
        if ours {
            self.prompt_since = None;
            self.screen_since = None;
            self.missing = false;
        }
        ours
    }

    fn proven(&self) -> bool {
        match &self.session {
            Some(s) if !self.placeholder => self.seen.contains(s),
            _ => !self.seen.is_empty() && self.placeholder,
        }
    }

    pub fn status(&self) -> HooksStatus {
        if self.proven() {
            HooksStatus::Active
        } else if self.missing {
            HooksStatus::Missing
        } else {
            HooksStatus::Unknown
        }
    }

    /// A user prompt was accepted (it appeared in the transcript).
    pub fn prompt_accepted(&mut self, now: u64) {
        if !self.proven() {
            self.prompt_since.get_or_insert(now);
        }
    }

    /// Whether the screen shows a turn in progress right now.
    pub fn screen_working(&mut self, working: bool, now: u64) {
        if working && !self.proven() {
            self.screen_since.get_or_insert(now);
        } else {
            self.screen_since = None;
        }
    }

    /// Judges the evidence at `now`; true when the status changed to
    /// `missing`.
    pub fn tick(&mut self, now: u64) -> bool {
        if self.proven() || self.missing {
            return false;
        }
        let late =
            |since: Option<u64>, grace: u64| since.is_some_and(|s| now.saturating_sub(s) >= grace);
        if late(self.prompt_since, PROMPT_GRACE_SECS) || late(self.screen_since, SCREEN_GRACE_SECS)
        {
            self.missing = true;
            return true;
        }
        false
    }
}

// ---------------------------------------------------------------------------
// Accepted prompts in the transcript

/// The most a single poll reads of a transcript that grew a lot.
const MAX_READ: u64 = 4 << 20;

/// Counts the user prompts appended to a Claude transcript since the last
/// poll. The first poll of a file only records its end: prompts from before
/// the daemon looked say nothing about the hooks now.
#[derive(Debug, Default)]
pub struct PromptWatch {
    path: String,
    offset: Option<u64>,
}

impl PromptWatch {
    /// New real prompts in `path` since the last call.
    pub fn poll(&mut self, path: &str) -> usize {
        if self.path != path {
            self.path = path.to_string();
            self.offset = None;
        }
        // A stat settles the common case (nothing appended) without opening the file.
        let Ok(len) = std::fs::metadata(path).map(|m| m.len()) else {
            self.offset = None;
            return 0;
        };
        let Some(mut offset) = self.offset else {
            self.offset = Some(len);
            return 0;
        };
        if len < offset {
            // Rewritten: start over from its end
            self.offset = Some(len);
            return 0;
        }
        if len == offset {
            return 0;
        }
        let Ok(mut file) = std::fs::File::open(path) else {
            self.offset = None;
            return 0;
        };
        let skipped = len - offset > MAX_READ;
        if skipped {
            offset = len - MAX_READ;
        }
        let mut buf = Vec::new();
        if file.seek(SeekFrom::Start(offset)).is_err()
            || file.take(len - offset).read_to_end(&mut buf).is_err()
        {
            return 0;
        }
        // Only whole lines: the writer may be in the middle of one
        let Some(end) = buf.iter().rposition(|b| *b == b'\n') else {
            if skipped {
                self.offset = Some(len);
            }
            return 0;
        };
        self.offset = Some(offset + end as u64 + 1);
        let mut lines = buf[..end].split(|b| *b == b'\n');
        if skipped {
            // The first line is cut in the middle
            lines.next();
        }
        lines.filter(|l| is_accepted_prompt(l)).count()
    }
}

/// A transcript record of a human prompt: type `user`, not a sidechain or
/// meta record, with text that is not an injected block (`<task-notification>`,
/// `<command-name>`, `<system-reminder>`, ...) and not only tool results.
pub fn is_accepted_prompt(line: &[u8]) -> bool {
    // Cheap filter before the parse; Claude writes compact JSON
    if !line.windows(6).any(|w| w == b"\"user\"") {
        return false;
    }
    let Ok(v) = serde_json::from_slice::<Value>(line) else {
        return false;
    };
    if v.get("type").and_then(Value::as_str) != Some("user") {
        return false;
    }
    let flag = |k: &str| v.get(k).and_then(Value::as_bool) == Some(true);
    if flag("isSidechain") || flag("isMeta") {
        return false;
    }
    let text = match v.pointer("/message/content") {
        Some(Value::String(s)) => s.trim().to_string(),
        Some(Value::Array(blocks)) => blocks
            .iter()
            .filter(|b| b.get("type").and_then(Value::as_str) == Some("text"))
            .filter_map(|b| b.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("\n")
            .trim()
            .to_string(),
        _ => return false,
    };
    !text.is_empty() && !text.starts_with('<')
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::io::Write;

    fn hook(name: &str, sid: &str) -> Value {
        json!({"hook_event_name": name, "session_id": sid})
    }

    fn watched(sid: &str) -> HookCanary {
        let mut c = HookCanary::default();
        c.watch(sid, false);
        c
    }

    #[test]
    fn unknown_until_there_is_evidence() {
        let mut c = watched("s1");
        assert_eq!(c.status(), HooksStatus::Unknown);
        // Nothing happened: nothing is judged, however late
        assert!(!c.tick(10_000));
        assert_eq!(c.status(), HooksStatus::Unknown);
    }

    #[test]
    fn a_hook_for_the_session_proves_it() {
        let mut c = watched("s1");
        assert!(c.on_hook(&hook("SessionStart", "s1")));
        assert_eq!(c.status(), HooksStatus::Active);
        // An accepted prompt afterwards is no problem
        c.prompt_accepted(100);
        assert!(!c.tick(200));
        assert_eq!(c.status(), HooksStatus::Active);
    }

    #[test]
    fn untrusted_events_prove_nothing() {
        let mut c = watched("s1");
        // A subagent's hook, an event without a session id or a name
        assert!(
            !c.on_hook(&json!({"hook_event_name": "Stop", "session_id": "s1", "agent_id": "a1"}))
        );
        assert!(!c.on_hook(&json!({"hook_event_name": "Stop", "session_id": ""})));
        assert!(!c.on_hook(&json!({"hook_event_name": "Stop"})));
        assert!(!c.on_hook(&json!({"session_id": "s1"})));
        // Another session's event (a nested agent in the pane)
        assert!(!c.on_hook(&hook("UserPromptSubmit", "other")));
        assert_eq!(c.status(), HooksStatus::Unknown);
        c.prompt_accepted(0);
        assert!(c.tick(PROMPT_GRACE_SECS));
        assert_eq!(c.status(), HooksStatus::Missing);
    }

    #[test]
    fn an_accepted_prompt_without_a_hook_is_missing_after_the_grace() {
        let mut c = watched("s1");
        c.prompt_accepted(100);
        assert!(!c.tick(100 + PROMPT_GRACE_SECS - 1));
        assert_eq!(c.status(), HooksStatus::Unknown);
        assert!(c.tick(100 + PROMPT_GRACE_SECS));
        assert_eq!(c.status(), HooksStatus::Missing);
        // Reported once
        assert!(!c.tick(1000));
    }

    #[test]
    fn a_hook_inside_the_grace_wins_the_race() {
        // The transcript line can land before the hook is posted
        let mut c = watched("s1");
        c.prompt_accepted(100);
        c.on_hook(&hook("UserPromptSubmit", "s1"));
        assert!(!c.tick(200));
        assert_eq!(c.status(), HooksStatus::Active);
    }

    #[test]
    fn a_late_hook_recovers_from_missing() {
        let mut c = watched("s1");
        c.prompt_accepted(0);
        assert!(c.tick(10));
        c.on_hook(&hook("Stop", "s1"));
        assert_eq!(c.status(), HooksStatus::Active);
    }

    #[test]
    fn the_screen_alone_needs_a_longer_grace() {
        let mut c = watched("s1");
        c.screen_working(true, 100);
        assert!(!c.tick(100 + PROMPT_GRACE_SECS));
        c.screen_working(true, 110);
        assert!(c.tick(100 + SCREEN_GRACE_SECS));
        assert_eq!(c.status(), HooksStatus::Missing);

        // A turn that ends before the grace is no evidence
        let mut c = watched("s2");
        c.screen_working(true, 0);
        c.screen_working(false, 5);
        assert!(!c.tick(1000));
        assert_eq!(c.status(), HooksStatus::Unknown);
    }

    #[test]
    fn another_session_starts_clean() {
        let mut c = watched("s1");
        c.prompt_accepted(0);
        assert!(c.tick(10));
        // /clear or a resume: a new session id, not judged yet
        c.watch("s2", false);
        assert_eq!(c.status(), HooksStatus::Unknown);
        // Proven sessions stay proven when the pane returns to them
        c.on_hook(&hook("SessionStart", "s2"));
        assert_eq!(c.status(), HooksStatus::Active);
        c.watch("s1", false);
        assert_eq!(c.status(), HooksStatus::Unknown);
        c.watch("s2", false);
        assert_eq!(c.status(), HooksStatus::Active);
    }

    #[test]
    fn a_placeholder_id_takes_any_trusted_hook() {
        let mut c = HookCanary::default();
        c.watch("pane-3", true);
        assert!(c.on_hook(&hook("SessionStart", "real")));
        assert_eq!(c.status(), HooksStatus::Active);
        // Resolved to the real id: still active
        c.watch("real", false);
        assert_eq!(c.status(), HooksStatus::Active);
    }

    #[test]
    fn the_remembered_sessions_are_bounded() {
        let mut c = watched("s0");
        for i in 0..20 {
            c.on_hook(&hook("Stop", &format!("x{i}")));
        }
        assert!(c.seen.len() <= MAX_SEEN);
    }

    fn user_line(content: Value) -> String {
        json!({"type": "user", "message": {"role": "user", "content": content}}).to_string()
    }

    #[test]
    fn which_user_records_are_prompts() {
        let ok = |s: &str| is_accepted_prompt(s.as_bytes());
        assert!(ok(&user_line(json!("fix the bug"))));
        assert!(ok(&user_line(json!([{"type": "text", "text": "fix"}]))));
        // Tool results, injected blocks, meta and sidechain records are not
        assert!(!ok(&user_line(
            json!([{"type": "tool_result", "tool_use_id": "t", "content": "x"}])
        )));
        assert!(!ok(&user_line(json!(
            "<task-notification>done</task-notification>"
        ))));
        assert!(!ok(&user_line(json!(
            "<command-name>/model</command-name>"
        ))));
        assert!(!ok(&user_line(json!(""))));
        let meta = json!({"type": "user", "isMeta": true, "message": {"content": "Caveat"}});
        assert!(!ok(&meta.to_string()));
        let side = json!({"type": "user", "isSidechain": true, "message": {"content": "x"}});
        assert!(!ok(&side.to_string()));
        assert!(!ok(r#"{"type":"assistant","message":{"content":"user"}}"#));
        assert!(!ok("not json \"user\""));
    }

    #[test]
    fn the_watch_counts_only_what_is_appended() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.jsonl");
        let p = path.to_str().unwrap();
        let append = |text: &str| {
            let mut f = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&path)
                .unwrap();
            f.write_all(text.as_bytes()).unwrap();
        };
        append(&format!("{}\n", user_line(json!("old prompt"))));
        let mut w = PromptWatch::default();
        // The first look only marks the end
        assert_eq!(w.poll(p), 0);
        assert_eq!(w.poll(p), 0);
        append(&format!(
            "{}\n{}\n",
            json!({"type": "assistant", "message": {"content": "hi"}}),
            user_line(json!("new prompt"))
        ));
        assert_eq!(w.poll(p), 1);
        assert_eq!(w.poll(p), 0);
        // A half-written line waits for its end
        let line = user_line(json!("third"));
        append(&line[..10]);
        assert_eq!(w.poll(p), 0);
        append(&format!("{}\n", &line[10..]));
        assert_eq!(w.poll(p), 1);
        // Another file starts over; a vanished one costs nothing
        let other = dir.path().join("o.jsonl");
        assert_eq!(w.poll(other.to_str().unwrap()), 0);
    }
}
