//! Closing an agent's window and reopening it: what the daemon records about
//! a closed session, the command that resumes it, and the small store that
//! keeps the records (in memory and in a JSON file, so that a daemon restart
//! does not lose them). See `docs/design.md`, "Closing and resuming".

use std::fs;
use std::io::Read;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::model::AgentKind;

/// How long a record is kept: the Undo of a client is a matter of seconds, a
/// day also covers a client that reconnects later.
pub const EXPIRY_SECS: u64 = 24 * 60 * 60;

/// Everything needed to start a closed session again.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClosedRecord {
    pub token: String,
    pub kind: AgentKind,
    /// The configured agent (variant) the session ran as, when known.
    #[serde(default)]
    pub agent_id: Option<String>,
    /// The agent command the session was started with.
    pub command: String,
    pub cwd: String,
    /// The agent's own id of the conversation (Claude: the transcript's
    /// file stem; Codex: the thread id; OpenCode: `ses_...`; agy: the
    /// conversation id).
    pub agent_session: String,
    pub tmux_session: String,
    pub window_name: String,
    pub window_index: u32,
    /// What a client shows for the conversation.
    pub label: String,
    /// Unix seconds.
    pub closed_at: u64,
}

pub fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// The agent's own conversation id in a session id (`kind:id`). `None` when
/// the daemon only knows the pane (`pane-N`: no transcript or conversation
/// was found, so there is nothing to resume) or when the id would not be a
/// plain word (it ends up in a shell command line).
pub fn agent_session_of(kind: AgentKind, session_id: &str) -> Option<String> {
    let id = session_id
        .strip_prefix(kind.as_str())
        .and_then(|r| r.strip_prefix(':'))
        .unwrap_or(session_id);
    let plain = !id.is_empty()
        && id.len() <= 128
        && !id.starts_with('-')
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "._:-".contains(c));
    (plain && !id.starts_with("pane-")).then(|| id.to_string())
}

/// The command line that resumes conversation `id` of an agent started with
/// `command`. `id` must be a plain word (see [`agent_session_of`]).
///
/// - Claude Code: `claude --resume <uuid>`
/// - Codex: `codex resume <id>`
/// - OpenCode: `opencode --session <id>`
/// - Antigravity: `agy --conversation <id>`
pub fn resume_command(kind: AgentKind, command: &str, id: &str) -> String {
    match kind {
        AgentKind::Claude => format!("{command} --resume {id}"),
        AgentKind::Codex => format!("{command} resume {id}"),
        AgentKind::Opencode => format!("{command} --session {id}"),
        AgentKind::Agy => format!("{command} --conversation {id}"),
    }
}

/// `$TMUX_HARNESS_STATE_DIR`, else `$XDG_STATE_HOME/tmux-harness`, else
/// `~/.local/state/tmux-harness`.
pub fn state_dir() -> PathBuf {
    let env = |k: &str| std::env::var_os(k).filter(|v| !v.is_empty());
    if let Some(dir) = env("TMUX_HARNESS_STATE_DIR") {
        return PathBuf::from(dir);
    }
    let base = env("XDG_STATE_HOME").map(PathBuf::from).unwrap_or_else(|| {
        let home = env("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("/tmp"));
        home.join(".local/state")
    });
    base.join("tmux-harness")
}

fn new_token() -> String {
    let mut bytes = [0u8; 16];
    let read = fs::File::open("/dev/urandom").and_then(|mut f| f.read_exact(&mut bytes));
    if read.is_err() {
        static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let t = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        bytes = (t ^ ((n as u128) << 64) ^ u128::from(std::process::id())).to_le_bytes();
    }
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// The records of closed sessions.
pub struct ClosedStore {
    path: PathBuf,
    records: Mutex<Vec<ClosedRecord>>,
}

impl ClosedStore {
    /// A store backed by the file `path` (read now, expired records dropped).
    pub fn open(path: PathBuf) -> Self {
        let mut records: Vec<ClosedRecord> = fs::read_to_string(&path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        let now = now_secs();
        records.retain(|r| now.saturating_sub(r.closed_at) < EXPIRY_SECS);
        Self {
            path,
            records: Mutex::new(records),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Vec<ClosedRecord>> {
        self.records.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn persist(&self, records: &[ClosedRecord]) {
        let write = || -> std::io::Result<()> {
            use std::io::Write;
            use std::os::unix::fs::OpenOptionsExt;
            if let Some(parent) = self.path.parent() {
                fs::create_dir_all(parent)?;
            }
            let tmp = self.path.with_extension("json.tmp");
            let mut f = fs::OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(true)
                .mode(0o600)
                .open(&tmp)?;
            f.write_all(&serde_json::to_vec(records).unwrap_or_default())?;
            fs::rename(&tmp, &self.path)
        };
        // Persistence is best effort: the in-memory record still works.
        let _ = write();
    }

    /// Keeps `record` (its `token` and `closed_at` are set here) and returns
    /// the token.
    pub fn insert(&self, mut record: ClosedRecord) -> String {
        record.token = new_token();
        record.closed_at = now_secs();
        let token = record.token.clone();
        let mut records = self.lock();
        let now = record.closed_at;
        records.retain(|r| now.saturating_sub(r.closed_at) < EXPIRY_SECS);
        records.push(record);
        self.persist(&records);
        token
    }

    /// Removes and returns the live record of `token`.
    pub fn take(&self, token: &str) -> Option<ClosedRecord> {
        let mut records = self.lock();
        let now = now_secs();
        let i = records.iter().position(|r| r.token == token)?;
        let record = records.remove(i);
        self.persist(&records);
        (now.saturating_sub(record.closed_at) < EXPIRY_SECS).then_some(record)
    }

    /// Puts a record back after a resume that failed.
    pub fn restore(&self, record: ClosedRecord) {
        let mut records = self.lock();
        records.push(record);
        self.persist(&records);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record() -> ClosedRecord {
        ClosedRecord {
            token: String::new(),
            kind: AgentKind::Claude,
            agent_id: Some("claude".into()),
            command: "claude".into(),
            cwd: "/w".into(),
            agent_session: "0b6d4a52-1111-4222-8333-444455556666".into(),
            tmux_session: "main".into(),
            window_name: "w".into(),
            window_index: 3,
            label: "Fix it".into(),
            closed_at: 0,
        }
    }

    #[test]
    fn resume_commands_per_agent() {
        let id = "abc-1";
        assert_eq!(
            resume_command(AgentKind::Claude, "claude-w", id),
            "claude-w --resume abc-1"
        );
        assert_eq!(
            resume_command(AgentKind::Codex, "codex", id),
            "codex resume abc-1"
        );
        assert_eq!(
            resume_command(AgentKind::Opencode, "opencode", "ses_X1"),
            "opencode --session ses_X1"
        );
        assert_eq!(
            resume_command(AgentKind::Agy, "agy", id),
            "agy --conversation abc-1"
        );
    }

    #[test]
    fn agent_session_ids() {
        let k = AgentKind::Claude;
        assert_eq!(
            agent_session_of(k, "claude:abc-1").as_deref(),
            Some("abc-1")
        );
        assert_eq!(agent_session_of(k, "claude:pane-12"), None);
        assert_eq!(agent_session_of(k, "claude:a b"), None);
        assert_eq!(agent_session_of(k, "claude:$(x)"), None);
        assert_eq!(agent_session_of(k, "claude:-rf"), None);
        assert_eq!(
            agent_session_of(AgentKind::Opencode, "opencode:ses_1a").as_deref(),
            Some("ses_1a")
        );
    }

    #[test]
    fn store_persists_takes_and_expires() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sub/closed.json");
        let store = ClosedStore::open(path.clone());
        let token = store.insert(record());
        assert_eq!(token.len(), 32);
        assert_ne!(token, store.insert(record()));

        // A restart keeps the records.
        let again = ClosedStore::open(path.clone());
        let got = again.take(&token).expect("persisted");
        assert_eq!(got.window_index, 3);
        assert!(again.take(&token).is_none(), "taken once");
        again.restore(got);
        assert!(ClosedStore::open(path.clone()).take(&token).is_some());

        // Old records are dropped when the file is read.
        let mut old = record();
        old.token = "old".into();
        old.closed_at = now_secs() - EXPIRY_SECS - 5;
        fs::write(&path, serde_json::to_vec(&[old]).unwrap()).unwrap();
        assert!(ClosedStore::open(path).take("old").is_none());
    }
}
