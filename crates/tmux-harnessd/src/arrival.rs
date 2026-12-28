//! A conversation that arrives from another host, until it runs here: what
//! became of its agent, and how to take back what was put here when nothing
//! comes of it. The gateway names the move; what the move did is written down
//! before it is done. See "Arriving" in `docs/design.md`.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::PathBuf;
use std::sync::{LazyLock, Mutex, PoisonError};
use std::time::Duration;

use axum::{Json, extract::State, http::StatusCode};
use serde::{Deserialize, Serialize};
use tmux_harness_core::model::{AgentKind, Dialog};
use tmux_harness_core::resume::{is_plain_id, now_secs, state_dir};
use tmux_harness_core::run::{Tmux, TmuxError, Tool, failed};
use tmux_harness_core::tmux::send_response;

use crate::hub::Hub;
use crate::server::AppState;
use crate::transfer::{Error, blocking, broken, error, git, private_dirs, set_aside};

/// How many lines of an agent that ended are told.
const SAID: usize = 12;
const DELETE: Duration = Duration::from_secs(60);
/// How long the question may stay on the screen after its answer.
const ANSWERED: u64 = 10;

/// A file as it was put here.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Put {
    pub path: PathBuf,
    pub size: u64,
    pub mtime: u64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Cloned {
    pub root: PathBuf,
    pub head: Option<String>,
    /// The topmost folder that was made for it.
    pub made: PathBuf,
}

/// What a move did here.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Receipt {
    #[serde(rename = "move")]
    pub token: String,
    pub kind: Option<AgentKind>,
    /// The agent's own id of the conversation.
    pub conversation: String,
    pub pane: Option<String>,
    /// Set right before the pane is opened: those that open the conversation
    /// already, and are somebody else's.
    pub others: Option<Vec<String>>,
    /// The transcript or database.
    pub main: Option<PathBuf>,
    /// Files that were not here before.
    pub files: Vec<Put>,
    /// Folders that were not here before, and that go when they are empty.
    pub folders: Vec<PathBuf>,
    /// What was replaced, and where it is.
    pub aside: Vec<(PathBuf, PathBuf)>,
    pub cloned: Option<Cloned>,
    /// What became of the project's checkout.
    pub tree: Option<crate::tree::Done>,
    /// OpenCode did not have the session before.
    pub imported: bool,
    /// It was put on the shelf.
    pub shelved: bool,
    /// All of it is here, and it was not to be opened.
    pub kept: bool,
    /// When the folder was trusted for the user, in seconds. Only once.
    pub trusted: Option<u64>,
}

fn receipts() -> PathBuf {
    state_dir().join("transfers/receipts")
}

fn place_of(token: &str) -> Option<PathBuf> {
    let sound = is_plain_id(token) && token.starts_with(|c: char| c.is_ascii_alphanumeric());
    sound.then(|| receipts().join(format!("{token}.json")))
}

impl Receipt {
    pub fn load(token: &str) -> Option<Self> {
        serde_json::from_slice(&fs::read(place_of(token)?).ok()?).ok()
    }

    pub fn save(&self) -> io::Result<()> {
        let path = place_of(&self.token).ok_or(io::ErrorKind::InvalidInput)?;
        private_dirs(&receipts())?;
        let new = path.with_extension("new");
        fs::write(&new, serde_json::to_vec(self)?)?;
        fs::rename(new, path)
    }

    pub fn forget(&self) {
        if let Some(path) = place_of(&self.token) {
            let _ = fs::remove_file(path);
        }
    }

    /// The id of its session.
    pub fn session(&self) -> String {
        let kind = self.kind.map_or("", |k| k.as_str());
        format!("{kind}:{}", self.conversation)
    }

    /// Its pane, also when the daemon ended before it could note it: what
    /// opens a conversation names it.
    fn find_pane(&self) -> Result<Option<Pane>, TmuxError> {
        let mine = |p: &Pane| match (&self.pane, &self.others) {
            (Some(own), _) => p.id == *own,
            (None, Some(others)) => !others.contains(&p.id),
            (None, None) => false,
        };
        let mut all = panes()?.into_iter();
        Ok(all.find(|p| p.opens(&self.conversation) && mine(p)))
    }

    /// Takes everything back that this move did, except for what was changed
    /// since. The conversation itself is not deleted but set aside.
    pub fn undo(&mut self, hub: &Hub, with_clone: bool) {
        self.kept = false;
        if self.shelved {
            if let Err(error) = hub.off_the_shelf(&self.session()) {
                tracing::warn!(%error, "a conversation that did not arrive stays on the shelf");
            }
            self.shelved = false;
        }
        if let Ok(Some(pane)) = self.find_pane() {
            close(&pane);
        }
        self.pane = None;
        self.others = None;
        if self.imported {
            let gone = Tool::leaving_servers("opencode", DELETE)
                .args(["session", "delete", &self.conversation])
                .run();
            if !gone.is_ok_and(|answer| answer.success) {
                tracing::warn!("OpenCode keeps the copy of a conversation that did not arrive");
            }
            self.imported = false;
        }
        if let Some(main) = self.main.take()
            && let Err(error) = set_aside(&main, &self.conversation)
        {
            tracing::warn!(%error, "the copy of a conversation that did not arrive stays");
        }
        for put in self.files.drain(..) {
            let same = fs::symlink_metadata(&put.path).is_ok_and(|now| {
                now.is_symlink()
                    || (now.len() == put.size && u64::try_from(now.mtime()) == Ok(put.mtime))
            });
            if same {
                let _ = fs::remove_file(&put.path);
            }
        }
        // The deepest first; one that is not empty stays
        self.folders
            .sort_by_key(|f| std::cmp::Reverse(f.components().count()));
        for folder in self.folders.drain(..) {
            let _ = fs::remove_dir(folder);
        }
        for (from, kept) in self.aside.drain(..) {
            if !from.exists() {
                let _ = fs::rename(kept, from);
            }
        }
        let tree = self.tree.take();
        if let Some(tree) = &tree {
            tree.undo();
        }
        if with_clone
            && let Some(cloned) = self.cloned.take()
            && untouched(&cloned, tree.as_ref().map(|t| t.head.as_str()))
        {
            let _ = fs::remove_dir_all(&cloned.root);
            let mut at = cloned.root.parent();
            while let Some(dir) = at.filter(|dir| dir.starts_with(&cloned.made)) {
                if fs::remove_dir(dir).is_err() {
                    break;
                }
                at = dir.parent();
            }
        }
    }
}

/// Whether nothing was done in the clone: no change, no commit, no other branch
/// and no file that git does not know.
/// `brought`: the commit that the move brought into it.
fn untouched(cloned: &Cloned, brought: Option<&str>) -> bool {
    let root = cloned.root.to_string_lossy();
    let head = git(&root, &["rev-parse", "HEAD"]);
    let mut own = vec!["log", "--oneline", "-1", "--branches", "--not", "--remotes"];
    own.extend(brought);
    let empty = |args: &[&str]| git(&root, args).is_some_and(|out| out.is_empty());
    (head == cloned.head || head.as_deref() == brought)
        && empty(&["status", "--porcelain", "--ignored"])
        && empty(&["stash", "list"])
        && empty(&own)
}

struct Pane {
    id: String,
    pid: u32,
    dead: bool,
    status: Option<i32>,
    command: String,
}

impl Pane {
    fn opens(&self, conversation: &str) -> bool {
        !conversation.is_empty() && self.command.contains(conversation)
    }
}

fn panes() -> Result<Vec<Pane>, TmuxError> {
    const FORMAT: &str =
        "#{pane_id}\t#{pane_pid}\t#{pane_dead}\t#{pane_dead_status}\t#{pane_start_command}";
    let out = Tmux::query(["list-panes", "-a", "-F", FORMAT])
        .interactive()
        .run()?;
    let pane = |line: &str| {
        let mut fields = line.splitn(5, '\t');
        Some(Pane {
            id: fields.next()?.into(),
            pid: fields.next()?.parse().unwrap_or(0),
            dead: fields.next()? == "1",
            status: fields.next()?.parse().ok(),
            command: fields.next()?.into(),
        })
    };
    Ok(out.stdout.lines().filter_map(pane).collect())
}

/// The panes that were started to open the conversation and still run.
pub fn panes_opening(conversation: &str) -> Vec<String> {
    let all = panes().unwrap_or_default().into_iter();
    all.filter(|p| !p.dead && p.opens(conversation))
        .map(|p| p.id)
        .collect()
}

/// Ends the agent and waits for that: it may still write.
fn close(pane: &Pane) {
    let _ = tmux_harness_core::tmux::kill_pane(&pane.id);
    let process = PathBuf::from(format!("/proc/{}", pane.pid));
    for _ in 0..60 {
        if pane.dead || pane.pid == 0 || !process.exists() {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// What the agent said last.
fn last_lines(pane: &str) -> Vec<String> {
    let out = Tmux::query(["capture-pane", "-p", "-J", "-S", "-60", "-t", pane])
        .interactive()
        .run();
    let text = out.map(|out| out.stdout).unwrap_or_default();
    let lines: Vec<String> = text
        .lines()
        .map(|line| line.trim_end().chars().take(300).collect::<String>())
        // tmux's own note
        .filter(|line| !line.trim().is_empty() && !line.starts_with("Pane is dead"))
        .collect();
    lines[lines.len().saturating_sub(SAID)..].to_vec()
}

/// It is an ordinary window from now on.
fn forget_when_dead(pane: &str) {
    let _ = Tmux::write(["set-option", "-pu", "-t", pane, "remain-on-exit"]).run();
}

/// The moves whose archive is being taken right now.
static ARRIVING: LazyLock<Mutex<HashMap<String, usize>>> = LazyLock::new(Mutex::default);

/// Those that are called off while their archive is still being taken.
static ABANDONED: LazyLock<Mutex<HashSet<String>>> = LazyLock::new(Mutex::default);

pub fn is_abandoned(token: &str) -> bool {
    let all = ABANDONED.lock().unwrap_or_else(PoisonError::into_inner);
    all.contains(token)
}

fn is_arriving(token: &str) -> bool {
    let all = ARRIVING.lock().unwrap_or_else(PoisonError::into_inner);
    all.contains_key(token)
}

pub struct Arriving(String);

impl Arriving {
    pub fn of(token: &str) -> Self {
        let mut all = ARRIVING.lock().unwrap_or_else(PoisonError::into_inner);
        *all.entry(token.to_string()).or_default() += 1;
        Self(token.to_string())
    }
}

impl Drop for Arriving {
    fn drop(&mut self) {
        let mut all = ARRIVING.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(n) = all.get_mut(&self.0) {
            *n -= 1;
            if *n == 0 {
                all.remove(&self.0);
            }
        }
    }
}

#[derive(Deserialize)]
pub struct MoveRequest {
    #[serde(rename = "move")]
    token: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "lowercase")]
enum Stage {
    /// Nothing of it is here, or not all.
    None,
    /// It is being taken, or the project cloned.
    Arriving,
    /// The agent runs and shows nothing yet.
    Starting,
    /// It asks something before it opens the conversation.
    Asking,
    /// It shows the conversation.
    Running,
    /// It ended.
    Ended,
    /// It is here, and is not to be opened.
    Kept,
}

#[derive(Debug, Serialize)]
pub struct Arrival {
    state: Stage,
    /// The session it is, by the id it has now.
    #[serde(skip_serializing_if = "Option::is_none")]
    session: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    question: Option<String>,
    /// The exit status, and the last lines.
    #[serde(skip_serializing_if = "Option::is_none")]
    status: Option<i32>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    said: Vec<String>,
}

impl From<Stage> for Arrival {
    fn from(state: Stage) -> Self {
        Self {
            state,
            session: None,
            question: None,
            status: None,
            said: Vec::new(),
        }
    }
}

/// Whether the folder is, or was just now, trusted for the user, who trusted it
/// for this conversation on the host it comes from. When the question is still
/// there after that, or no key could be sent, it is the user's.
async fn trust(
    mut receipt: Receipt,
    pane: String,
    agent: AgentKind,
    dialog: Dialog,
) -> Result<bool, Error> {
    if let Some(at) = receipt.trusted {
        return Ok(now_secs().saturating_sub(at) < ANSWERED);
    }
    blocking(move || {
        let Some(key) = dialog.trusting() else {
            return Ok(false);
        };
        // Before the key: an answer that is given twice could hit what comes next
        receipt.trusted = Some(now_secs());
        receipt.save().map_err(broken)?;
        let action = format!("option:{key}");
        let sent = send_response(&pane, agent, &action, None, dialog.id.as_deref());
        match &sent {
            Ok(()) => tracing::info!(%pane, "trusted the folder of a conversation that arrived"),
            Err(error) => tracing::warn!(%pane, %error, "the folder was not trusted"),
        }
        Ok(sent.is_ok())
    })
    .await
}

/// How far the agent of a conversation that arrived is. tmux says whether it
/// is there, whatever the registry knows.
pub async fn arrival(
    State(state): State<AppState>,
    Json(request): Json<MoveRequest>,
) -> Result<Json<Arrival>, Error> {
    if is_arriving(&request.token) {
        return Ok(Json(Stage::Arriving.into()));
    }
    let token = request.token.clone();
    let found = blocking(move || {
        let Some(mut receipt) = Receipt::load(&token) else {
            return Ok(None);
        };
        let noted = receipt.pane.is_some();
        let pane = receipt.find_pane().map_err(|e| {
            let why = failed("list-panes", &e);
            error(StatusCode::SERVICE_UNAVAILABLE, "tmux", why)
        })?;
        if let Some(pane) = pane.as_ref().filter(|_| !noted) {
            receipt.pane = Some(pane.id.clone());
            receipt.save().map_err(broken)?;
        }
        let said = pane.as_ref().filter(|p| p.dead).map(|p| last_lines(&p.id));
        Ok(Some((receipt, noted, pane, said.unwrap_or_default())))
    })
    .await?;
    let Some((receipt, noted, pane, said)) = found else {
        return Ok(Json(Stage::None.into()));
    };
    if receipt.kept {
        return Ok(Json(Arrival {
            session: Some(receipt.session()),
            ..Stage::Kept.into()
        }));
    }
    let Some(pane) = pane else {
        // Never opened, or closed by hand
        return Ok(Json(if noted { Stage::Ended } else { Stage::None }.into()));
    };
    if pane.dead {
        return Ok(Json(Arrival {
            status: pane.status,
            said,
            ..Stage::Ended.into()
        }));
    }
    let Some(session) = state.hub.find(&pane.id) else {
        return Ok(Json(Stage::Starting.into()));
    };
    let own = session.id == receipt.session();
    let asks = session.dialog.is_some() || session.state.as_deref() == Some("waiting");
    let stage = match (own, asks) {
        (true, _) => Stage::Running,
        (false, true) => Stage::Asking,
        (false, false) => Stage::Starting,
    };
    if matches!(stage, Stage::Asking)
        && let Some(dialog) = session.dialog.clone().filter(|d| d.trusting().is_some())
        && trust(receipt, pane.id, session.agent, dialog).await?
    {
        return Ok(Json(Stage::Starting.into()));
    }
    Ok(Json(Arrival {
        question: session.dialog.map(|d| d.question),
        session: Some(session.id),
        ..stage.into()
    }))
}

/// Nothing comes of the move: its agent ends, and what it put here goes.
pub async fn abandon(
    State(state): State<AppState>,
    Json(request): Json<MoveRequest>,
) -> Result<StatusCode, Error> {
    let token = request.token.clone();
    let abandoned = |on: bool| {
        let mut all = ABANDONED.lock().unwrap_or_else(PoisonError::into_inner);
        if on {
            all.insert(token.clone())
        } else {
            all.remove(&token)
        }
    };
    abandoned(true);
    // It gives up at its next step; a clone it lets finish
    while is_arriving(&token) {
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let _one = crate::transfer::RECEIVING.lock().await;
    abandoned(false);
    let hub = state.hub.clone();
    blocking(move || {
        if let Some(mut receipt) = Receipt::load(&request.token) {
            receipt.undo(&hub, true);
            receipt.forget();
        }
        Ok(())
    })
    .await?;
    state.hub.rescan().await;
    Ok(StatusCode::NO_CONTENT)
}

/// It is here for good.
pub async fn settled(Json(request): Json<MoveRequest>) -> Result<StatusCode, Error> {
    blocking(move || {
        if let Some(receipt) = Receipt::load(&request.token) {
            if let Some(pane) = &receipt.pane {
                forget_when_dead(pane);
            }
            receipt.forget();
        }
        Ok(())
    })
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_what_the_move_put_there_goes() {
        let dir = tempfile::tempdir().unwrap();
        let at = |name: &str| dir.path().join(name);
        fs::create_dir_all(at("own/deep")).unwrap();
        fs::create_dir_all(at("shared")).unwrap();
        let put = |name: &str| {
            fs::write(at(name), name).unwrap();
            let meta = fs::metadata(at(name)).unwrap();
            Put {
                path: at(name),
                size: meta.len(),
                mtime: meta.mtime() as u64,
            }
        };
        let files = vec![put("own/deep/a"), put("shared/b"), put("shared/changed")];
        fs::write(at("shared/changed"), "by somebody else").unwrap();
        fs::write(at("shared/theirs"), "x").unwrap();
        fs::write(at("old.kept"), "old").unwrap();
        let mut receipt = Receipt {
            conversation: "no-pane-has-this-one".into(),
            files,
            folders: vec![at("own"), at("own/deep"), at("shared")],
            aside: vec![(at("old"), at("old.kept"))],
            ..Receipt::default()
        };
        receipt.undo(&Hub::new(), true);
        assert!(!at("own").exists());
        assert!(!at("shared/b").exists());
        assert!(at("shared/changed").exists() && at("shared/theirs").exists());
        assert_eq!(fs::read_to_string(at("old")).unwrap(), "old");
    }

    #[test]
    fn a_token_is_a_harmless_file_name() {
        assert!(place_of("1766-3").is_some());
        assert!(place_of("../x").is_none() && place_of("").is_none() && place_of(".x").is_none());
    }
}
