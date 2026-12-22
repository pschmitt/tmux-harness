//! Claude Code's own session registry: `$CLAUDE_CONFIG_DIR/sessions/PID.json`, one file per
//! running process, with the session's id and whether it is busy, waiting or idle. It is what
//! `claude agents --json` prints (the documented form; a process per read), and it needs no
//! hooks. The `.key` files next to it are credentials and are never read.
//!
//! The daemon uses it for a session whose hooks do not arrive, and to end a `working` that no
//! hook ended. A read costs one `stat` while nothing changed.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use serde_json::Value;

use crate::state::State;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClaudeStatus {
    pub state: State,
    /// Unix seconds: when it became that.
    pub since: u64,
}

impl ClaudeStatus {
    /// The status in a registry file, when it is the one of `session`.
    pub fn parse(text: &str, session: &str) -> Option<Self> {
        let v: Value = serde_json::from_str(text).ok()?;
        if v.get("sessionId").and_then(Value::as_str) != Some(session) {
            return None;
        }
        let state = match v.get("status").and_then(Value::as_str)? {
            "busy" => State::Working,
            "waiting" => State::Waiting,
            // `shell`: at rest, with background shells
            "idle" | "shell" => State::Idle,
            _ => return None,
        };
        Some(Self {
            state,
            since: v.get("statusUpdatedAt").and_then(Value::as_u64)? / 1000,
        })
    }
}

fn mtime(path: &Path) -> Option<SystemTime> {
    fs::metadata(path).ok()?.modified().ok()
}

/// The registry file of one pane's session, read again only when it changed.
#[derive(Debug, Default)]
pub struct RegistryWatch {
    session: String,
    file: Option<(PathBuf, Option<SystemTime>)>,
    /// The directory's stamp when no file of the session was in it.
    missed: Option<SystemTime>,
    status: Option<ClaudeStatus>,
}

impl RegistryWatch {
    /// The status of `session`, whose transcript is
    /// `$CLAUDE_CONFIG_DIR/projects/DIR/SESSION.jsonl`.
    pub fn poll(&mut self, transcript: &str, session: &str) -> Option<&ClaudeStatus> {
        if self.session != session {
            *self = Self {
                session: session.to_string(),
                ..Self::default()
            };
        }
        if let Some((path, seen)) = &mut self.file {
            let now = mtime(path);
            if now.is_some() && now == *seen {
                return self.status.as_ref();
            }
            self.status = fs::read_to_string(&*path)
                .ok()
                .and_then(|t| ClaudeStatus::parse(&t, session));
            if self.status.is_some() {
                *seen = now;
                return self.status.as_ref();
            }
            // The process ended or shows another session
            self.file = None;
            self.missed = None;
        }
        let dir = Path::new(transcript).ancestors().nth(3)?.join("sessions");
        let stamp = mtime(&dir)?;
        if self.missed == Some(stamp) {
            return None;
        }
        self.missed = Some(stamp);
        for entry in fs::read_dir(&dir).ok()?.flatten() {
            let path = entry.path();
            if path.extension().is_none_or(|e| e != "json") {
                continue;
            }
            let seen = mtime(&path);
            let status = fs::read_to_string(&path)
                .ok()
                .and_then(|t| ClaudeStatus::parse(&t, session));
            if status.is_some() {
                self.file = Some((path, seen));
                self.status = status;
                return self.status.as_ref();
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(session: &str, status: &str) -> String {
        // The fields of 2.1.354 that matter here
        format!(
            r#"{{"pid":1,"sessionId":"{session}","status":"{status}","statusUpdatedAt":1797959011828,"kind":"interactive","version":"2.1.354"}}"#
        )
    }

    #[test]
    fn statuses_map_to_states() {
        let state = |s: &str| ClaudeStatus::parse(&entry("a", s), "a").map(|x| x.state);
        assert_eq!(state("busy"), Some(State::Working));
        assert_eq!(state("waiting"), Some(State::Waiting));
        assert_eq!(state("idle"), Some(State::Idle));
        assert_eq!(state("shell"), Some(State::Idle));
        assert_eq!(state("something new"), None);
        assert_eq!(ClaudeStatus::parse(&entry("a", "busy"), "b"), None);
        let s = ClaudeStatus::parse(&entry("a", "busy"), "a").unwrap();
        assert_eq!(s.since, 1_797_959_011);
    }

    #[test]
    fn the_file_of_the_session_is_found_and_followed() {
        let dir = tempfile::tempdir().unwrap();
        let sessions = dir.path().join("sessions");
        fs::create_dir_all(&sessions).unwrap();
        fs::write(sessions.join("1.json"), entry("other", "busy")).unwrap();
        fs::write(sessions.join("2.key"), "not json, never read").unwrap();
        let transcript = dir.path().join("projects/-x/a.jsonl");
        let transcript = transcript.to_str().unwrap();
        let mut w = RegistryWatch::default();
        assert_eq!(w.poll(transcript, "a"), None);

        let file = sessions.join("2.json");
        let set = |status: &str, at: u64| {
            fs::write(&file, entry("a", status)).unwrap();
            let t = SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(at);
            fs::File::options()
                .write(true)
                .open(&file)
                .unwrap()
                .set_modified(t)
                .unwrap();
        };
        set("busy", 100);
        // (The directory's stamp may not have moved within the clock's tick)
        w.missed = None;
        assert_eq!(w.poll(transcript, "a").unwrap().state, State::Working);
        set("idle", 200);
        assert_eq!(w.poll(transcript, "a").unwrap().state, State::Idle);
        fs::remove_file(&file).unwrap();
        assert_eq!(w.poll(transcript, "a"), None);
    }
}
