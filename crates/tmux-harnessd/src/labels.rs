//! The names and pins the user gave conversations, and the topics their agents
//! gave them. The daemon keeps them, not the agents: only some of them can
//! rename a conversation, and none knows a pin. See "Names and pins" and
//! "Topics" in `docs/design.md`.

use std::collections::HashMap;
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, RwLock};

use serde::{Deserialize, Serialize};

use crate::model::{Process, SessionInfo};

/// The most conversations remembered; the ones labelled longest ago go first.
const MAX_LABELS: usize = 1000;
/// The longest name, in characters.
const MAX_TITLE: usize = 200;
/// The longest topic, in characters.
const MAX_TOPIC: usize = 80;

/// What a conversation is about, as its agent said.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Topic {
    pub text: String,
    /// The titles Claude recorded that are older than the topic. Its records
    /// have no time; a title that is not among them came later.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub over: Vec<String>,
}

impl Topic {
    /// Whether the user renamed the conversation in the agent since.
    fn outdated_by(&self, renamed: &str) -> bool {
        renamed != self.text && !self.over.iter().any(|t| t == renamed)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Label {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    topic: Option<Topic>,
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
    /// What it is about, from its agent; an empty one takes the topic back.
    #[serde(default)]
    pub topic: Option<String>,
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
    /// Topics by pane, until it is known which conversation it holds.
    waiting: Mutex<HashMap<String, (Option<Process>, Topic)>>,
}

/// One line without control characters, or nothing.
fn line(raw: &str, max: usize) -> Option<String> {
    let clean = raw.replace(char::is_control, " ");
    let line = clean.split_whitespace().collect::<Vec<_>>().join(" ");
    let line: String = line.chars().take(max).collect();
    let line = line.trim_end();
    (!line.is_empty()).then(|| line.to_string())
}

/// The topic after `text` was given; `title` is what Claude records as the
/// title now.
fn next_topic(old: Option<Topic>, text: &str, title: Option<&str>) -> Option<Topic> {
    let text = line(text, MAX_TOPIC)?;
    if let Some(old) = &old
        && old.text == text
    {
        return Some(old.clone());
    }
    let mut over: Vec<String> = title.map(str::to_string).into_iter().collect();
    // A hook may hand Claude the last topic as the title, a little late
    if let Some(old) = old
        && !over.contains(&old.text)
    {
        over.push(old.text);
    }
    Some(Topic { text, over })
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

    fn waiting(&self) -> MutexGuard<'_, HashMap<String, (Option<Process>, Topic)>> {
        self.waiting.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Changes the label of a conversation; written before it counts.
    /// `agent_title` is the title Claude records for it now.
    pub fn set(
        &self,
        id: &str,
        change: &LabelRequest,
        agent_title: Option<&str>,
        now: u64,
    ) -> std::io::Result<()> {
        self.change(id, now, |label| {
            if let Some(title) = &change.title {
                label.title = line(title, MAX_TITLE);
            }
            if let Some(topic) = &change.topic {
                label.topic = next_topic(label.topic.take(), topic, agent_title);
            }
            if let Some(pinned) = change.pinned {
                label.pinned = pinned;
            }
            if let Some(rank) = change.rank {
                label.rank = (rank != 0).then_some(rank);
            }
        })
    }

    /// Gives a conversation a topic as it is.
    pub fn put_topic(&self, id: &str, topic: Topic, now: u64) -> std::io::Result<()> {
        self.change(id, now, |label| label.topic = Some(topic))
    }

    /// Keeps the topic of a pane whose conversation is not known yet.
    pub fn set_waiting(&self, session: &SessionInfo, topic: &str) {
        let mut waiting = self.waiting();
        let old = waiting.remove(&session.pane_id);
        let old = old.filter(|(p, _)| same(*p, session.process));
        if let Some(topic) = next_topic(old.map(|(_, t)| t), topic, None) {
            waiting.insert(session.pane_id.clone(), (session.process, topic));
        }
    }

    pub fn any_waiting(&self) -> bool {
        !self.waiting().is_empty()
    }

    /// Gives the conversations that are known by now the topics of their panes.
    pub fn settle(&self, sessions: &[SessionInfo], now: u64) {
        let known: Vec<(String, String, Topic)> = {
            let mut waiting = self.waiting();
            // What ran in the pane is gone
            waiting.retain(|pane, (process, _)| {
                let mut of_pane = sessions.iter().filter(|s| s.pane_id == *pane);
                of_pane.any(|s| same(*process, s.process))
            });
            sessions
                .iter()
                .filter(|s| nameable(&s.id))
                .filter_map(|s| {
                    let (_, topic) = waiting.get(&s.pane_id)?;
                    Some((s.pane_id.clone(), s.id.clone(), topic.clone()))
                })
                .collect()
        };
        for (pane, id, topic) in known {
            match self.put_topic(&id, topic, now) {
                Ok(()) => drop(self.waiting().remove(&pane)),
                Err(error) => tracing::warn!(%error, "the topic of a conversation is not saved"),
            }
        }
    }

    fn change(&self, id: &str, now: u64, change: impl FnOnce(&mut Label)) -> std::io::Result<()> {
        let path = self.path();
        let mut next = self.all.read().unwrap_or_else(|e| e.into_inner()).clone();
        let label = next.entry(id.to_string()).or_default();
        change(label);
        label.at = now;
        let named = label.title.is_some() || label.topic.is_some();
        if !named && !label.pinned && label.rank.is_none() {
            next.remove(id);
        }
        while next.len() > MAX_LABELS {
            let Some(oldest) = next
                .iter()
                // What the user said is worth more than a topic or a place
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

    pub fn topic(&self, id: &str) -> Option<Topic> {
        let all = self.all.read().unwrap_or_else(|e| e.into_inner());
        all.get(id)?.topic.clone()
    }

    /// What a conversation without a session is called: the user's name for
    /// it, else its topic.
    pub fn name(&self, id: &str) -> Option<String> {
        let all = self.all.read().unwrap_or_else(|e| e.into_inner());
        let label = all.get(id)?;
        let topic = || label.topic.as_ref().map(|t| t.text.clone());
        label.title.clone().or_else(topic)
    }

    pub fn pinned(&self, id: &str) -> bool {
        let all = self.all.read().unwrap_or_else(|e| e.into_inner());
        all.get(id).is_some_and(|l| l.pinned)
    }

    /// Puts name, topic, pin and place into a session whose title is the
    /// agent's own. `renamed` is that title when the user gave it, in the
    /// agent.
    pub fn apply(&self, session: &mut SessionInfo, renamed: Option<&str>) {
        let waiting = {
            let waiting = self.waiting();
            let topic = waiting.get(&session.pane_id);
            topic
                .filter(|(p, _)| same(*p, session.process))
                .map(|(_, t)| t.clone())
        };
        let all = self.all.read().unwrap_or_else(|e| e.into_inner());
        let label = all.get(&session.id);
        session.live.pinned = label.is_some_and(|l| l.pinned);
        session.live.rank = label.and_then(|l| l.rank);
        let topic = waiting.or_else(|| label.and_then(|l| l.topic.clone()));
        session.live.topic = topic.as_ref().map(|t| t.text.clone());
        if let Some(topic) = topic
            && !renamed.is_some_and(|r| topic.outdated_by(r))
        {
            session.title = Some(topic.text);
        }
        let title = label.and_then(|l| l.title.clone());
        session.live.renamed = title.is_some();
        if title.is_some() {
            session.title = title;
        }
    }
}

/// Whether both are the same process, as far as is known.
fn same(a: Option<Process>, b: Option<Process>) -> bool {
    a.is_none() || b.is_none() || a == b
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
            ..Default::default()
        }
    }

    fn topic(text: &str) -> LabelRequest {
        LabelRequest {
            topic: Some(text.into()),
            ..Default::default()
        }
    }

    /// The title shown for Claude's own `title`, which the user gave or not.
    fn shown(labels: &Labels, own: &str, renamed: bool) -> String {
        let mut s = SessionInfo::bare(AgentKind::Claude, "claude:1", "%1");
        s.title = Some(own.into());
        labels.apply(&mut s, renamed.then_some(own));
        s.title.unwrap()
    }

    #[test]
    fn a_topic_stands_between_the_users_name_and_the_agents_title() {
        let labels = Labels::default();
        let id = "claude:1";
        let raw = topic(" Tailscale\u{1b}[31m\n fallback ");
        labels.set(id, &raw, Some("Older"), 1).unwrap();
        assert_eq!(labels.name(id).as_deref(), Some("Tailscale [31m fallback"));
        labels
            .set(id, &topic("Fallback"), Some("Older"), 2)
            .unwrap();
        assert_eq!(shown(&labels, "Its own", false), "Fallback");
        // Renamed in the agent before the topic, and after it
        assert_eq!(shown(&labels, "Older", true), "Fallback");
        assert_eq!(shown(&labels, "Newer", true), "Newer");
        // A hook that is late hands Claude the topic before this one
        assert_eq!(shown(&labels, "Tailscale [31m fallback", true), "Fallback");
        // Saying the same again is no new topic
        labels
            .set(id, &topic("Fallback"), Some("Newer"), 3)
            .unwrap();
        assert_eq!(shown(&labels, "Newer", true), "Newer");
        labels.set(id, &topic("Next"), Some("Newer"), 4).unwrap();
        assert_eq!(shown(&labels, "Newer", true), "Next");

        labels
            .set(id, &change(Some("Mine"), None), None, 5)
            .unwrap();
        assert_eq!(shown(&labels, "Even newer", true), "Mine");
        assert_eq!(labels.name(id).as_deref(), Some("Mine"));
        labels.set(id, &change(Some(""), None), None, 6).unwrap();
        assert_eq!(shown(&labels, "Its own", false), "Next");
        labels.set(id, &topic(" "), None, 7).unwrap();
        assert_eq!(shown(&labels, "Its own", false), "Its own");
        assert!(labels.all.read().unwrap().is_empty());

        labels.set(id, &topic(&"x".repeat(500)), None, 8).unwrap();
        assert_eq!(labels.name(id).unwrap().len(), MAX_TOPIC);
    }

    #[test]
    fn a_topic_waits_in_its_pane_for_the_conversation() {
        let labels = Labels::default();
        let process = |pid| {
            Some(Process {
                pane_pid: 1,
                pid,
                started: 1,
            })
        };
        let mut s = SessionInfo::bare(AgentKind::Codex, "codex:pane-1", "%1");
        s.process = process(5);
        labels.set_waiting(&s, "Early");
        labels.settle(&[s.clone()], 1);
        labels.apply(&mut s, None);
        assert_eq!(s.title.as_deref(), Some("Early"));

        // Another agent in the same pane does not get it
        let mut other = s.clone();
        (other.title, other.process) = (None, process(6));
        labels.apply(&mut other, None);
        assert_eq!(other.title, None);

        s.id = "codex:abc".into();
        s.title = None;
        labels.settle(&[s.clone()], 2);
        assert_eq!(labels.name("codex:abc").as_deref(), Some("Early"));
        // The next conversation of the pane starts without
        let mut next = SessionInfo::bare(AgentKind::Codex, "codex:def", "%1");
        next.process = process(5);
        labels.apply(&mut next, None);
        assert_eq!(next.title, None);

        s.id = "codex:pane-1".into();
        labels.set_waiting(&s, "Lost");
        labels.settle(&[], 3);
        assert!(labels.waiting().is_empty(), "the pane is gone");
    }

    #[test]
    fn a_place_is_kept_until_it_is_taken_back() {
        let labels = Labels::default();
        let rank = |rank| LabelRequest {
            rank: Some(rank),
            ..Default::default()
        };
        let mut s = SessionInfo::bare(AgentKind::Codex, "codex:1", "%1");
        labels.set("codex:1", &rank(-5), None, 1).unwrap();
        labels
            .set("codex:1", &change(None, Some(true)), None, 2)
            .unwrap();
        labels.apply(&mut s, None);
        assert_eq!((s.live.rank, s.live.pinned), (Some(-5), true));
        labels
            .set("codex:1", &change(None, Some(false)), None, 3)
            .unwrap();
        labels.apply(&mut s, None);
        assert_eq!(s.live.rank, Some(-5));
        labels.set("codex:1", &rank(0), None, 4).unwrap();
        labels.apply(&mut s, None);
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
            .set("codex:1", &change(Some("  My\n name "), None), None, 1)
            .unwrap();
        labels
            .set("codex:1", &change(None, Some(true)), None, 2)
            .unwrap();

        let again = Labels::default();
        again.open(path.clone());
        let mut s = SessionInfo::bare(AgentKind::Codex, "codex:1", "%1");
        s.title = Some("Its own".into());
        again.apply(&mut s, None);
        assert_eq!(s.title.as_deref(), Some("My name"));
        assert!(s.live.pinned && s.live.renamed);

        again
            .set("codex:1", &change(Some(" "), None), None, 3)
            .unwrap();
        s.title = Some("Its own".into());
        again.apply(&mut s, None);
        assert_eq!(s.title.as_deref(), Some("Its own"));
        assert!(s.live.pinned && !s.live.renamed);
        again
            .set("codex:1", &change(None, Some(false)), None, 4)
            .unwrap();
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
                .set(
                    &format!("claude:{n}"),
                    &change(Some("x"), None),
                    None,
                    n as u64,
                )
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
