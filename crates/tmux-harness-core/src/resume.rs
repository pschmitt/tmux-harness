//! Closing an agent's window and reopening it: what the daemon records about
//! a closed session, the command that resumes it, and the small store that
//! keeps the records (in memory and in a JSON file, so that a daemon restart
//! does not lose them). See `docs/design.md`, "Closing and resuming".

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{self, Read};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::{
    Mutex,
    atomic::{AtomicBool, Ordering},
};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::model::AgentKind;

/// How long a record is kept: the Undo of a client is a matter of seconds, a
/// day also covers a client that reconnects later.
pub const EXPIRY_SECS: u64 = 24 * 60 * 60;
const LOCK_TIMEOUT: Duration = Duration::from_secs(2);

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
    /// The model the session answered with when it was closed, as the agent
    /// names it (OpenCode: `provider/model[#variant]`); `None` when unknown.
    #[serde(default)]
    pub model: Option<String>,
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

/// The agent's own id of the conversation a session shows, or `None` when it
/// is not known for certain, so that nothing is resumed by guessing.
///
/// The id is what the daemon follows for the pane: the session id of the
/// registry. It is refused when the daemon only knows the pane (`pane-N`: no
/// transcript or conversation was found), when it would not be a plain word
/// (it ends up in a shell command line) and, for the agents that have a
/// transcript file, when the file the follower tails (`transcript_path`)
/// does not belong to that id.
///
/// OpenCode is the exception: it has no mapping from a TUI to its session, so
/// the exact id is resolved from the live pane by
/// [`crate::tmux::opencode_exact_session`] instead.
pub fn agent_session_of(kind: AgentKind, session_id: &str, transcript: &str) -> Option<String> {
    let id = session_id
        .strip_prefix(kind.as_str())
        .and_then(|r| r.strip_prefix(':'))
        .unwrap_or(session_id);
    if !is_plain_id(id) || id.starts_with("pane-") {
        return None;
    }
    let belongs = match kind {
        AgentKind::Claude => {
            transcript.is_empty()
                || std::path::Path::new(transcript)
                    .file_stem()
                    .is_some_and(|stem| stem == id)
        }
        AgentKind::Codex | AgentKind::Agy => transcript.is_empty() || transcript.contains(id),
        // Never taken from the registry (see above).
        AgentKind::Opencode => false,
    };
    belongs.then(|| id.to_string())
}

/// Whether `id` is a plain word that is safe in a shell command line.
pub fn is_plain_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && !id.starts_with('-')
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "._:-".contains(c))
}

/// The command line that resumes conversation `id` of an agent started with
/// `command`, with the model the session had (`model`; left out when it is
/// `None`, not a plain model id, or for OpenCode, whose TUI takes no
/// `--model`: its model is switched through the server after the start).
/// `id` must be a plain word (see [`agent_session_of`]).
///
/// - Claude Code: `claude --resume <uuid> --model <m>`
/// - Codex: `codex resume <id> --model <m>`
/// - OpenCode: `opencode --session <id>`
/// - Antigravity: `agy --conversation <id> --model <m>`
pub fn resume_command(kind: AgentKind, command: &str, id: &str, model: Option<&str>) -> String {
    let model = model
        .map(str::trim)
        .filter(|m| crate::tmux::valid_model(m))
        .map(|m| format!(" --model '{m}'"))
        .unwrap_or_default();
    match kind {
        AgentKind::Claude => format!("{command} --resume {id}{model}"),
        AgentKind::Codex => format!("{command} resume {id}{model}"),
        AgentKind::Opencode => format!("{command} --session {id}"),
        AgentKind::Agy => format!("{command} --conversation {id}{model}"),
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

/// The result of recording a closed session. If disk persistence fails, the
/// token remains usable in this daemon's memory until it restarts.
pub struct StoredClose {
    pub token: String,
    pub persistence_error: Option<io::Error>,
}

#[derive(Default)]
struct StoreState {
    volatile: HashMap<String, ClosedRecord>,
    reserved: HashSet<String>,
    /// A disk removal may fail after the pane has already been resumed. Do not
    /// offer that record again in this process, even if it is still on disk.
    consumed: HashMap<String, u64>,
}

impl StoreState {
    fn expire(&mut self, now: u64) {
        self.volatile
            .retain(|_, record| now.saturating_sub(record.closed_at) < EXPIRY_SECS);
        self.consumed
            .retain(|_, at| now.saturating_sub(*at) < EXPIRY_SECS);
    }
}

/// The records of closed sessions. Disk operations load the current file under
/// a separate, permanent advisory lock, so daemons for different tmux servers
/// can store records in the same directory without overwriting each other.
pub struct ClosedStore {
    path: PathBuf,
    state: Mutex<StoreState>,
    quarantined_corrupt: AtomicBool,
}

/// A resume is reserved within this daemon until it either creates a window or
/// fails. Dropping the reservation without completing it leaves the disk record
/// available for another attempt, including after a daemon crash.
pub struct ResumeReservation<'a> {
    guard: ReservedToken<'a>,
    record: ClosedRecord,
}

struct ReservedToken<'a> {
    store: &'a ClosedStore,
    token: String,
}

impl Drop for ReservedToken<'_> {
    fn drop(&mut self) {
        self.store.lock().reserved.remove(&self.token);
    }
}

impl ResumeReservation<'_> {
    pub fn record(&self) -> &ClosedRecord {
        &self.record
    }

    /// The new window exists. Consume the record, even when the disk cannot be
    /// updated (the caller reports that error without retrying the launch).
    pub fn complete(self) -> io::Result<()> {
        self.guard.store.discard(&self.record.token)
    }
}

impl ClosedStore {
    /// Open a store at `path`; disk reads happen at transaction time.
    pub fn open(path: PathBuf) -> Self {
        Self {
            path,
            state: Mutex::default(),
            quarantined_corrupt: AtomicBool::new(false),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, StoreState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn parent(&self) -> &Path {
        self.path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."))
    }

    /// Report a corrupt file quarantined by any recent transaction, once.
    pub fn take_corruption_notice(&self) -> bool {
        self.quarantined_corrupt.swap(false, Ordering::Relaxed)
    }

    /// Serialize load/change/rename across processes without holding the file
    /// lock across any tmux command. The lock inode is deliberately permanent.
    fn transaction<T>(
        &self,
        change: impl FnOnce(&mut Vec<ClosedRecord>) -> (T, bool),
    ) -> io::Result<T> {
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(self.parent())?;
        let mut lock_path = self.path.as_os_str().to_os_string();
        lock_path.push(".lock");
        let lock = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(lock_path)?;
        let deadline = Instant::now() + LOCK_TIMEOUT;
        loop {
            match lock.try_lock().map_err(io::Error::from) {
                Ok(()) => break,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    let remaining = deadline.saturating_duration_since(Instant::now());
                    if remaining.is_zero() {
                        return Err(io::Error::new(
                            io::ErrorKind::TimedOut,
                            "resume record store lock timed out",
                        ));
                    }
                    std::thread::sleep(remaining.min(Duration::from_millis(50)));
                }
                Err(e) => return Err(e),
            }
        }
        let mut records: Vec<ClosedRecord> = match fs::read_to_string(&self.path) {
            Ok(text) => match serde_json::from_str(&text) {
                Ok(records) => records,
                Err(_) => {
                    // Keep one forensic copy and allow future transactions to
                    // work. The advisory lock makes the rename exclusive.
                    fs::rename(&self.path, self.path.with_extension("json.corrupt"))?;
                    self.quarantined_corrupt.store(true, Ordering::Relaxed);
                    Vec::new()
                }
            },
            Err(e) if e.kind() == io::ErrorKind::NotFound => Vec::new(),
            Err(e) => return Err(e),
        };
        let now = now_secs();
        records.retain(|r| now.saturating_sub(r.closed_at) < EXPIRY_SECS);
        let (result, dirty) = change(&mut records);
        if dirty {
            self.persist(&records)?;
        }
        Ok(result)
    }

    fn persist(&self, records: &[ClosedRecord]) -> io::Result<()> {
        // The separate lock guarantees exclusive access to this temporary
        // path, including recovery from a crash before rename.
        let tmp = self.path.with_extension("json.tmp");
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(&tmp)?;
        let result = (|| {
            serde_json::to_writer(&mut file, records).map_err(io::Error::other)?;
            file.sync_all()?;
            fs::rename(&tmp, &self.path)?;
            fs::File::open(self.parent())?.sync_all()
        })();
        if result.is_err() {
            let _ = fs::remove_file(tmp);
        }
        result
    }

    /// Save recovery metadata before killing a pane. A failed disk write must
    /// not prevent closing an agent; retain a volatile record for this daemon.
    pub fn insert(&self, mut record: ClosedRecord) -> StoredClose {
        record.token = new_token();
        record.closed_at = now_secs();
        let token = record.token.clone();
        let persistence_error = self
            .transaction(|records| {
                records.push(record.clone());
                ((), true)
            })
            .err();
        let mut state = self.lock();
        state.expire(record.closed_at);
        if persistence_error.is_some() {
            state.volatile.insert(token.clone(), record);
        }
        StoredClose {
            token,
            persistence_error,
        }
    }

    /// Reserve a live record without removing it from disk yet. A second
    /// concurrent resume through this daemon sees an unavailable token.
    pub fn reserve(&self, token: &str) -> io::Result<Option<ResumeReservation<'_>>> {
        let volatile = {
            let mut state = self.lock();
            state.expire(now_secs());
            if state.reserved.contains(token) || state.consumed.contains_key(token) {
                return Ok(None);
            }
            state.reserved.insert(token.to_string());
            state.volatile.get(token).cloned()
        };
        let guard = ReservedToken {
            store: self,
            token: token.to_string(),
        };
        // Never hold the memory mutex while waiting for a disk lock or I/O.
        let record = match volatile {
            Some(record) => Some(record),
            None => self.transaction(|records| {
                (records.iter().find(|r| r.token == token).cloned(), false)
            })?,
        };
        Ok(record.map(|record| ResumeReservation { guard, record }))
    }

    /// Withdraw a record after a definite failed kill, or consume one after a
    /// successful resume. Mark it unavailable in memory before accessing disk.
    pub fn discard(&self, token: &str) -> io::Result<()> {
        {
            let mut state = self.lock();
            let now = now_secs();
            state.expire(now);
            state.volatile.remove(token);
            state.consumed.insert(token.to_string(), now);
        }
        let result = self.transaction(|records| {
            let before = records.len();
            records.retain(|record| record.token != token);
            ((), before != records.len())
        });
        if result.is_ok() {
            self.lock().consumed.remove(token);
        }
        result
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
            model: Some("claude-opus-4-7".into()),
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
            resume_command(AgentKind::Claude, "claude-w", id, None),
            "claude-w --resume abc-1"
        );
        assert_eq!(
            resume_command(AgentKind::Claude, "claude-w", id, Some("opus[1m]")),
            "claude-w --resume abc-1 --model 'opus[1m]'"
        );
        assert_eq!(
            resume_command(AgentKind::Codex, "codex", id, Some("gpt-5.5")),
            "codex resume abc-1 --model 'gpt-5.5'"
        );
        assert_eq!(
            resume_command(AgentKind::Agy, "agy", id, Some("gemini-neon")),
            "agy --conversation abc-1 --model 'gemini-neon'"
        );
        // OpenCode's TUI takes no --model; a bad model id is left out.
        assert_eq!(
            resume_command(AgentKind::Opencode, "opencode", "ses_X1", Some("a/b")),
            "opencode --session ses_X1"
        );
        assert_eq!(
            resume_command(AgentKind::Codex, "codex", id, Some("x'; rm -rf ~")),
            "codex resume abc-1"
        );
    }

    #[test]
    fn agent_session_ids() {
        let k = AgentKind::Claude;
        assert_eq!(
            agent_session_of(k, "claude:abc-1", "").as_deref(),
            Some("abc-1")
        );
        assert_eq!(agent_session_of(k, "claude:pane-12", ""), None);
        assert_eq!(agent_session_of(k, "claude:a b", ""), None);
        assert_eq!(agent_session_of(k, "claude:$(x)", ""), None);
        assert_eq!(agent_session_of(k, "claude:-rf", ""), None);
        // The transcript the follower tails must be the conversation's.
        assert_eq!(
            agent_session_of(k, "claude:abc-1", "/p/abc-1.jsonl").as_deref(),
            Some("abc-1")
        );
        assert_eq!(agent_session_of(k, "claude:abc-1", "/p/other.jsonl"), None);
        let c = AgentKind::Codex;
        assert_eq!(
            agent_session_of(c, "codex:t-1", "/s/rollout-2026-t-1.jsonl").as_deref(),
            Some("t-1")
        );
        assert_eq!(
            agent_session_of(c, "codex:t-1", "/s/rollout-t-2.jsonl"),
            None
        );
        // OpenCode's id is resolved from the live pane, not taken from here.
        assert_eq!(
            agent_session_of(AgentKind::Opencode, "opencode:ses_1a", ""),
            None
        );
    }

    #[test]
    fn store_preserves_recovery_record_until_resume_succeeds_and_expires() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sub/closed.json");
        let store = ClosedStore::open(path.clone());
        let saved = store.insert(record());
        assert!(saved.persistence_error.is_none());
        let token = saved.token;
        assert_eq!(token.len(), 32);
        assert_ne!(token, store.insert(record()).token);

        let again = ClosedStore::open(path.clone());
        let reservation = again.reserve(&token).unwrap().expect("persisted");
        assert_eq!(reservation.record().window_index, 3);
        assert!(again.reserve(&token).unwrap().is_none(), "reserved once");
        // If a launch fails or the daemon stops before completing it, the
        // record is still on disk and the local reservation is released.
        drop(reservation);
        let recovered = ClosedStore::open(path.clone());
        let reservation = recovered.reserve(&token).unwrap().unwrap();
        reservation.complete().unwrap();
        assert!(again.reserve(&token).unwrap().is_none());
        assert!(
            ClosedStore::open(path.clone())
                .reserve(&token)
                .unwrap()
                .is_none()
        );

        let mut old = record();
        old.token = "old".into();
        old.closed_at = now_secs() - EXPIRY_SECS - 5;
        fs::write(&path, serde_json::to_vec(&[old]).unwrap()).unwrap();
        assert!(ClosedStore::open(path).reserve("old").unwrap().is_none());
    }

    #[test]
    fn concurrent_stores_do_not_lose_each_others_records() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("closed.json");
        let first = ClosedStore::open(path.clone());
        let second = ClosedStore::open(path.clone());
        let tokens = std::thread::scope(|scope| {
            let save = |store: &ClosedStore| {
                (0..5)
                    .filter_map(|_| {
                        let saved = store.insert(record());
                        // A busy disk may hold the other store's lock for too long; then this
                        // record is known not to be saved
                        if let Some(error) = saved.persistence_error {
                            assert_eq!(error.kind(), io::ErrorKind::TimedOut);
                            return None;
                        }
                        Some(saved.token)
                    })
                    .collect::<Vec<_>>()
            };
            let a = scope.spawn(move || save(&first));
            let b = scope.spawn(move || save(&second));
            [a.join().unwrap(), b.join().unwrap()].concat()
        });
        let stored: Vec<ClosedRecord> = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
        assert!(!tokens.is_empty());
        assert_eq!(stored.len(), tokens.len());
        assert!(
            tokens
                .iter()
                .all(|token| stored.iter().any(|r| &r.token == token))
        );
    }

    #[test]
    fn failed_disk_write_retains_a_volatile_record_and_never_resurrects_it() {
        let dir = tempfile::tempdir().unwrap();
        let parent = dir.path().join("file");
        fs::write(&parent, "not a directory").unwrap();
        let store = ClosedStore::open(parent.join("closed.json"));
        let saved = store.insert(record());
        assert!(saved.persistence_error.is_some());
        let reservation = store.reserve(&saved.token).unwrap().unwrap();
        assert!(store.reserve(&saved.token).unwrap().is_none());
        drop(reservation);
        let reservation = store.reserve(&saved.token).unwrap().unwrap();
        assert!(reservation.complete().is_err());
        assert!(store.reserve(&saved.token).unwrap().is_none());
    }

    #[test]
    fn corrupt_store_is_quarantined_and_recovers() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("closed.json");
        fs::write(&path, "corrupt").unwrap();
        fs::write(
            path.with_extension("json.corrupt"),
            "previous corrupt content",
        )
        .unwrap();
        let store = ClosedStore::open(path.clone());
        let saved = store.insert(record());
        assert!(saved.persistence_error.is_none());
        assert_eq!(
            fs::read_to_string(path.with_extension("json.corrupt")).unwrap(),
            "corrupt"
        );
        assert!(store.take_corruption_notice());
        assert!(!store.take_corruption_notice());
        assert!(
            ClosedStore::open(path)
                .reserve(&saved.token)
                .unwrap()
                .is_some()
        );
    }

    #[test]
    fn held_disk_lock_times_out_and_volatile_close_remains_resumable() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("closed.json");
        let lock = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(dir.path().join("closed.json.lock"))
            .unwrap();
        lock.lock().unwrap();
        let store = ClosedStore::open(path);
        let started = Instant::now();
        let saved = store.insert(record());
        assert_eq!(
            saved.persistence_error.unwrap().kind(),
            io::ErrorKind::TimedOut
        );
        assert!(started.elapsed() < LOCK_TIMEOUT + Duration::from_secs(2));
        assert!(store.reserve(&saved.token).unwrap().is_some());
        assert_eq!(
            store.reserve("missing").err().unwrap().kind(),
            io::ErrorKind::TimedOut
        );
        drop(lock);
        assert!(store.reserve("missing").unwrap().is_none());
    }

    #[test]
    fn record_saved_before_kill_survives_restart_but_definite_failure_withdraws_it() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("closed.json");
        let store = ClosedStore::open(path.clone());
        let saved = store.insert(record());
        assert!(saved.persistence_error.is_none());
        drop(store);
        let recovered = ClosedStore::open(path.clone());
        // No kill outcome was recorded before the daemon stopped. Preserve the
        // metadata, rather than losing the only way to recover the conversation.
        assert!(recovered.reserve(&saved.token).unwrap().is_some());
        recovered.discard(&saved.token).unwrap();
        assert!(
            ClosedStore::open(path)
                .reserve(&saved.token)
                .unwrap()
                .is_none()
        );
    }
}
