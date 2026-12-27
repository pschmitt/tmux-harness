//! The names and pins the user gave conversations. The daemon keeps them, not
//! the agents: only some of them can rename a conversation, and none knows a
//! pin. See "Names and pins" in `docs/design.md`.

use std::collections::HashMap;
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, RwLock};

use serde::{Deserialize, Serialize};

use crate::model::SessionInfo;

/// The most conversations remembered; the ones labelled longest ago go first.
const MAX_LABELS: usize = 1000;
/// The longest name, in characters.
const MAX_TITLE: usize = 200;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Label {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    title: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pinned: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    rank: Option<i64>,
    /// Unix seconds of the last change.
    #[serde(default)]
    at: u64,
}

/// What to change; what is left out stays as it is.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LabelRequest {
    /// The name; an empty one gives the agent's own title back.
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub pinned: Option<bool>,
    /// Its place in the user's own order; 0 takes it out of that.
    #[serde(default)]
    pub rank: Option<i64>,
}

/// Empty and in memory only until [`Labels::open`].
#[derive(Default)]
pub struct Labels {
    all: RwLock<HashMap<String, Label>>,
    /// Where they are kept; held while one is changed and written.
    path: Mutex<Option<PathBuf>>,
}

/// Whether the id names a conversation, not just the pane it is in.
pub fn nameable(id: &str) -> bool {
    let own = id.split_once(':').map_or(id, |(_, rest)| rest);
    !own.is_empty() && !own.starts_with("pane-") && !own.starts_with('%')
}

impl Labels {
    fn path(&self) -> MutexGuard<'_, Option<PathBuf>> {
        self.path.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Reads the file and keeps the labels there from now on.
    pub fn open(&self, path: PathBuf) {
        let read = match std::fs::read_to_string(&path) {
            Ok(text) => serde_json::from_str(&text).unwrap_or_else(|e| {
                tracing::warn!("{} is not readable, kept aside: {e}", path.display());
                let _ = std::fs::rename(&path, path.with_extension("json.corrupt"));
                HashMap::new()
            }),
            Err(_) => HashMap::new(),
        };
        *self.all.write().unwrap_or_else(|e| e.into_inner()) = read;
        *self.path() = Some(path);
    }

    /// Changes the label of a conversation; written before it counts.
    pub fn set(&self, id: &str, change: &LabelRequest, now: u64) -> std::io::Result<()> {
        let path = self.path();
        let mut next = self.all.read().unwrap_or_else(|e| e.into_inner()).clone();
        let label = next.entry(id.to_string()).or_default();
        if let Some(title) = &change.title {
            let line = title.split_whitespace().collect::<Vec<_>>().join(" ");
            let line: String = line.chars().take(MAX_TITLE).collect();
            label.title = (!line.is_empty()).then_some(line);
        }
        if let Some(pinned) = change.pinned {
            label.pinned = pinned;
        }
        if let Some(rank) = change.rank {
            label.rank = (rank != 0).then_some(rank);
        }
        label.at = now;
        if label.title.is_none() && !label.pinned && label.rank.is_none() {
            next.remove(id);
        }
        while next.len() > MAX_LABELS {
            let Some(oldest) = next
                .iter()
                // A name or a pin is worth more than a place
                .min_by_key(|(_, l)| (l.title.is_some() || l.pinned, l.at))
                .map(|(k, _)| k.clone())
            else {
                break;
            };
            next.remove(&oldest);
        }
        if let Some(path) = path.as_deref() {
            write(path, &next)?;
        }
        *self.all.write().unwrap_or_else(|e| e.into_inner()) = next;
        Ok(())
    }

    /// The name the user gave the conversation.
    pub fn title(&self, id: &str) -> Option<String> {
        let all = self.all.read().unwrap_or_else(|e| e.into_inner());
        all.get(id)?.title.clone()
    }

    pub fn pinned(&self, id: &str) -> bool {
        let all = self.all.read().unwrap_or_else(|e| e.into_inner());
        all.get(id).is_some_and(|l| l.pinned)
    }

    /// Puts name, pin and place into a session whose title is the agent's own.
    pub fn apply(&self, session: &mut SessionInfo) {
        let all = self.all.read().unwrap_or_else(|e| e.into_inner());
        let label = all.get(&session.id);
        session.live.pinned = label.is_some_and(|l| l.pinned);
        session.live.rank = label.and_then(|l| l.rank);
        let title = label.and_then(|l| l.title.clone());
        session.live.renamed = title.is_some();
        if title.is_some() {
            session.title = title;
        }
    }
}

fn write(path: &Path, labels: &HashMap<String, Label>) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)?;
    }
    let tmp = path.with_extension("json.tmp");
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&tmp)?;
    file.write_all(&serde_json::to_vec(labels)?)?;
    file.sync_all()?;
    std::fs::rename(&tmp, path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::AgentKind;

    fn change(title: Option<&str>, pinned: Option<bool>) -> LabelRequest {
        LabelRequest {
            title: title.map(str::to_string),
            pinned,
            rank: None,
        }
    }

    #[test]
    fn a_place_is_kept_until_it_is_taken_back() {
        let labels = Labels::default();
        let rank = |rank| LabelRequest {
            rank: Some(rank),
            ..Default::default()
        };
        let mut s = SessionInfo::bare(AgentKind::Codex, "codex:1", "%1");
        labels.set("codex:1", &rank(-5), 1).unwrap();
        labels.set("codex:1", &change(None, Some(true)), 2).unwrap();
        labels.apply(&mut s);
        assert_eq!((s.live.rank, s.live.pinned), (Some(-5), true));
        labels
            .set("codex:1", &change(None, Some(false)), 3)
            .unwrap();
        labels.apply(&mut s);
        assert_eq!(s.live.rank, Some(-5));
        labels.set("codex:1", &rank(0), 4).unwrap();
        labels.apply(&mut s);
        assert_eq!(s.live.rank, None);
        assert!(labels.all.read().unwrap().is_empty());
    }

    #[test]
    fn a_label_is_applied_kept_and_taken_back() {
        let dir = std::env::temp_dir().join(format!("tmux-harness-labels-{}", std::process::id()));
        let path = dir.join("labels.json");
        let labels = Labels::default();
        labels.open(path.clone());
        labels
            .set("codex:1", &change(Some("  My\n name "), None), 1)
            .unwrap();
        labels.set("codex:1", &change(None, Some(true)), 2).unwrap();

        let again = Labels::default();
        again.open(path.clone());
        let mut s = SessionInfo::bare(AgentKind::Codex, "codex:1", "%1");
        s.title = Some("Its own".into());
        again.apply(&mut s);
        assert_eq!(s.title.as_deref(), Some("My name"));
        assert!(s.live.pinned && s.live.renamed);

        again.set("codex:1", &change(Some(" "), None), 3).unwrap();
        s.title = Some("Its own".into());
        again.apply(&mut s);
        assert_eq!(s.title.as_deref(), Some("Its own"));
        assert!(s.live.pinned && !s.live.renamed);
        again.set("codex:1", &change(None, Some(false)), 4).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "{}");

        std::fs::write(&path, "broken").unwrap();
        Labels::default().open(path.clone());
        assert!(path.with_extension("json.corrupt").exists());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn the_oldest_label_makes_room() {
        let labels = Labels::default();
        for n in 0..=MAX_LABELS {
            labels
                .set(&format!("claude:{n}"), &change(Some("x"), None), n as u64)
                .unwrap();
        }
        assert_eq!(labels.title("claude:0"), None);
        assert!(labels.title("claude:1").is_some());
    }

    #[test]
    fn a_pane_is_no_conversation() {
        assert!(nameable("claude:0d9c") && nameable("opencode:ses_1") && nameable("0d9c"));
        assert!(!nameable("codex:pane-5") && !nameable("%5") && !nameable("claude:"));
    }
}
