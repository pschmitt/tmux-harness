//! Keeps the `title`, `last_snippet` and `options` of every session current
//! without parsing a transcript per request.
//!
//! One tracker task per session follows its transcript through the shared
//! [`Followers`] (one parse when the session shows up, then only what is
//! appended, woken by inotify), folds the items into a
//! [`TranscriptSummary`] and hands it to the [`Hub`], which applies it
//! together with the session's state, prompt and dialog and publishes
//! `session.updated` when the result changed. While a turn streams, the
//! summary is handed over at most once per [`MIN_INTERVAL`] per session; the
//! last change is never dropped, only delayed.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::broadcast::error::RecvError;
use tokio::task::AbortHandle;
use tokio::time::Instant;

use crate::activity::FailedTurn;
use crate::followers::{Followers, Replay};
use crate::hub::{Hub, HubEvent};
use crate::model::{AgentKind, SessionInfo};
use crate::transcript::SummaryFold;

/// The shortest time between two summary updates of one session.
const MIN_INTERVAL: Duration = Duration::from_secs(1);

pub fn spawn(hub: Arc<Hub>, followers: Followers) -> tokio::task::JoinHandle<()> {
    tokio::spawn(run(hub, followers, MIN_INTERVAL))
}

/// What a tracker follows; a session whose key changes gets a new tracker.
#[derive(Clone, Debug, PartialEq, Eq)]
struct TrackKey {
    kind: AgentKind,
    path: PathBuf,
    session_id: String,
}

impl TrackKey {
    fn of(session: &SessionInfo) -> Option<Self> {
        (!session.transcript_path.is_empty()).then(|| Self {
            kind: session.agent,
            path: PathBuf::from(&session.transcript_path),
            session_id: session.id.clone(),
        })
    }
}

struct Tracked {
    key: TrackKey,
    task: AbortHandle,
}

#[derive(Default)]
struct Trackers {
    tracked: HashMap<String, Tracked>,
}

impl Drop for Trackers {
    /// They end with their manager; the next one starts its own.
    fn drop(&mut self) {
        for t in self.tracked.values() {
            t.task.abort();
        }
    }
}

impl Trackers {
    fn stop(&mut self, pane_id: &str) {
        if let Some(t) = self.tracked.remove(pane_id) {
            t.task.abort();
        }
    }

    /// Starts, keeps or replaces the tracker of a session.
    fn sync(
        &mut self,
        session: &SessionInfo,
        hub: &Arc<Hub>,
        followers: &Followers,
        min_interval: Duration,
    ) {
        let key = TrackKey::of(session);
        if self.tracked.get(&session.pane_id).map(|t| &t.key) == key.as_ref() {
            return;
        }
        self.stop(&session.pane_id);
        let Some(key) = key else {
            // No transcript (any more): nothing to contribute.
            hub.set_pane_summary(&session.pane_id, None);
            return;
        };
        let task = tokio::spawn(track(
            hub.clone(),
            followers.clone(),
            session.pane_id.clone(),
            key.clone(),
            min_interval,
        ))
        .abort_handle();
        self.tracked
            .insert(session.pane_id.clone(), Tracked { key, task });
    }

    fn resync(&mut self, hub: &Arc<Hub>, followers: &Followers, min_interval: Duration) {
        let sessions = hub.sessions();
        let live: Vec<&str> = sessions.iter().map(|s| s.pane_id.as_str()).collect();
        let gone: Vec<String> = self
            .tracked
            .keys()
            .filter(|p| !live.contains(&p.as_str()))
            .cloned()
            .collect();
        for pane in gone {
            self.stop(&pane);
        }
        for session in &sessions {
            self.sync(session, hub, followers, min_interval);
        }
    }
}

async fn run(hub: Arc<Hub>, followers: Followers, min_interval: Duration) {
    // Subscribe first, so no session is missed between listing and listening.
    let mut events = hub.subscribe();
    let mut trackers = Trackers::default();
    trackers.resync(&hub, &followers, min_interval);
    loop {
        match events.recv().await {
            Ok(HubEvent::SessionAdded { session } | HubEvent::SessionUpdated { session }) => {
                trackers.sync(&session, &hub, &followers, min_interval);
            }
            Ok(HubEvent::SessionRemoved { pane_id, .. }) => trackers.stop(&pane_id),
            Ok(
                HubEvent::Hook { .. }
                | HubEvent::SessionReplaced { .. }
                | HubEvent::UsageUpdated { .. }
                | HubEvent::ShelfChanged { .. }
                | HubEvent::WindowsChanged {},
            ) => {}
            Err(RecvError::Lagged(_)) => trackers.resync(&hub, &followers, min_interval),
            Err(RecvError::Closed) => return,
        }
    }
}

/// Follows one transcript for as long as the task lives.
async fn track(
    hub: Arc<Hub>,
    followers: Followers,
    pane_id: String,
    key: TrackKey,
    min_interval: Duration,
) {
    let Some(mut sub) = followers
        .follow(key.kind, &key.path, &key.session_id, Replay::All)
        .await
    else {
        return;
    };
    let mut fold = SummaryFold::default();
    fold.ingest(&std::mem::take(&mut sub.replay));
    let mut activity = sub.activity.clone();
    fold.set_activity(activity.borrow_and_update().clone());
    hub.set_pane_summary(&pane_id, Some(fold.summary()));
    let mut failed = None;
    turn_failed(&hub, &pane_id, &activity.borrow().failed_turn, &mut failed);
    let mut last_publish = Instant::now();
    loop {
        // What arrives is the transcript's items, or a change of its model
        // or tasks that has no item (a notification that a task ended).
        tokio::select! {
            update = sub.recv() => fold.ingest(&update.items),
            _ = activity.changed() => {}
        }
        fold.set_activity(activity.borrow_and_update().clone());
        // Debounce: absorb what arrives until `min_interval` has passed since
        // the last hand-over, then hand over the latest.
        let deadline = last_publish + min_interval;
        loop {
            tokio::select! {
                biased;
                _ = tokio::time::sleep_until(deadline) => break,
                update = sub.recv() => fold.ingest(&update.items),
                _ = activity.changed() => {}
            }
        }
        fold.set_activity(activity.borrow_and_update().clone());
        hub.set_pane_summary(&pane_id, Some(fold.summary()));
        turn_failed(&hub, &pane_id, &activity.borrow().failed_turn, &mut failed);
        last_publish = Instant::now();
    }
}

/// Passes on a failed turn of the transcript once.
fn turn_failed(hub: &Hub, pane_id: &str, now: &Option<FailedTurn>, told: &mut Option<FailedTurn>) {
    if now == told {
        return;
    }
    told.clone_from(now);
    if let Some(turn) = now {
        crate::codex::turn_failed(hub, pane_id, turn);
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use super::*;
    use crate::images::ImageStore;

    fn session(pane: &str, path: &str) -> SessionInfo {
        SessionInfo {
            id: "claude:00000000-0000-4000-8000-000000000001".into(),
            agent: AgentKind::Claude,
            tmux_session: "$1".into(),
            tmux_session_name: "$1".into(),
            window_id: "@1".into(),
            window_index: 0,
            window_name: "w".into(),
            pane_id: pane.into(),
            cwd: "/tmp".into(),
            state: Some("idle".into()),
            since: None,
            prompt: None,
            transcript_path: path.into(),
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
        }
    }

    fn user_line(text: &str) -> String {
        format!(
            "{{\"type\":\"user\",\"uuid\":\"u-{text}\",\"message\":{{\"role\":\"user\",\"content\":\"{text}\"}}}}\n"
        )
    }

    fn assistant_line(id: &str, text: &str) -> String {
        format!(
            "{{\"type\":\"assistant\",\"uuid\":\"{id}\",\"message\":{{\"id\":\"{id}\",\"role\":\"assistant\",\"content\":[{{\"type\":\"text\",\"text\":\"{text}\"}}]}}}}\n"
        )
    }

    fn append(path: &std::path::Path, line: &str) {
        let mut f = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .unwrap();
        f.write_all(line.as_bytes()).unwrap();
    }

    async fn until(hub: &Hub, what: &str, check: impl Fn(&SessionInfo) -> bool) -> SessionInfo {
        for _ in 0..200 {
            if let Some(s) = hub.find("%1")
                && check(&s)
            {
                return s;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        panic!("timed out waiting for {what}: {:?}", hub.find("%1"));
    }

    #[tokio::test]
    async fn a_codex_turn_that_hit_the_usage_limit_ends() {
        crate::followers::isolate_tmux();
        let dir = tempfile::tempdir().unwrap();
        let transcript = dir.path().join("rollout.jsonl");
        let end = unix_now();
        let failed = serde_json::json!({
            "timestamp": rfc3339(end),
            "type": "event_msg",
            "payload": {"type": "task_complete", "error": {
                "message": "You\u{2019}ve hit your usage limit.",
                "codex_error_info": "usage_limit_exceeded"}}
        });
        append(&transcript, &format!("{failed}\n"));
        let hub = Arc::new(Hub::new());
        let mut events = hub.subscribe();
        let images = ImageStore::new(dir.path().join("images"));
        let codex = |pane: &str, since| SessionInfo {
            id: format!("codex:{pane}"),
            agent: AgentKind::Codex,
            state: Some("working".into()),
            since: Some(since),
            ..session(pane, &transcript.to_string_lossy())
        };
        // The second one works on a turn that began later
        hub.replace_sessions(vec![codex("%1", end - 60), codex("%2", end + 60)]);
        tokio::spawn(run(
            hub.clone(),
            Followers::new(images),
            Duration::from_millis(20),
        ));
        let s = until(&hub, "the limit", |s| s.live.limit_hit.is_some()).await;
        let limit = s.live.limit_hit.unwrap();
        assert_eq!(limit.since, end);
        assert!(limit.detail.unwrap().contains("usage limit"));
        tokio::time::sleep(Duration::from_millis(300)).await;
        let mut told = Vec::new();
        while let Ok(ev) = events.try_recv() {
            if let HubEvent::Hook { pane_id, event } = ev {
                told.push((pane_id, event["hook_event_name"].clone()));
            }
        }
        assert_eq!(told, [("%1".to_string(), "StopFailure".into())]);
    }

    fn unix_now() -> u64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs()
    }

    fn rfc3339(secs: u64) -> String {
        let out = std::process::Command::new("date")
            .args(["-u", "-d", &format!("@{secs}"), "+%Y-%m-%dT%H:%M:%SZ"])
            .output()
            .unwrap();
        String::from_utf8(out.stdout).unwrap().trim().to_string()
    }

    #[tokio::test]
    async fn summary_follows_the_transcript_and_the_state() {
        crate::followers::isolate_tmux();
        let dir = tempfile::tempdir().unwrap();
        let transcript = dir.path().join("t.jsonl");
        append(&transcript, &user_line("Fix the build"));
        append(
            &transcript,
            &assistant_line("a1", "Which one?\\n1. Keep it\\n2. Rewrite"),
        );

        let hub = Arc::new(Hub::new());
        let followers = Followers::new(ImageStore::new(dir.path().join("images")));
        tokio::spawn(run(hub.clone(), followers, Duration::from_millis(100)));
        let mut events = hub.subscribe();
        hub.upsert_session(session("%1", &transcript.to_string_lossy()));

        // One parse on discovery fills the title and the snippet.
        let s = until(&hub, "title", |s| s.title.is_some()).await;
        assert_eq!(s.title.as_deref(), Some("Fix the build"));
        assert_eq!(
            s.last_snippet.as_deref(),
            Some("Which one? 1. Keep it 2. Rewrite")
        );

        // The options of a numbered question come from the last assistant text.
        hub.set_pane_state("%1", Some("waiting".into()), None, None);
        let s = hub.find("%1").unwrap();
        assert_eq!(s.options.len(), 2);

        // Appended items reach the session without any request.
        append(&transcript, &user_line("Keep it"));
        let s = until(&hub, "snippet", |s| {
            s.last_snippet.as_deref() == Some("You: Keep it")
        })
        .await;
        assert_eq!(s.title.as_deref(), Some("Fix the build"));

        // Every change was published as an update carrying the summary.
        let mut snippets = Vec::new();
        while let Ok(ev) = events.try_recv() {
            if let HubEvent::SessionUpdated { session } = ev {
                snippets.push(session.last_snippet);
            }
        }
        assert!(
            snippets.contains(&Some("You: Keep it".to_string())),
            "{snippets:?}"
        );
    }

    #[tokio::test]
    async fn streaming_churn_is_debounced() {
        crate::followers::isolate_tmux();
        let dir = tempfile::tempdir().unwrap();
        let transcript = dir.path().join("t.jsonl");
        append(&transcript, &user_line("Go"));

        let hub = Arc::new(Hub::new());
        let followers = Followers::new(ImageStore::new(dir.path().join("images")));
        tokio::spawn(run(hub.clone(), followers, Duration::from_millis(600)));
        hub.upsert_session(session("%1", &transcript.to_string_lossy()));
        until(&hub, "title", |s| s.title.is_some()).await;
        let mut events = hub.subscribe();

        // Twenty streamed chunks of one assistant message within ~400 ms.
        for i in 0..20 {
            append(&transcript, &assistant_line("a1", &format!("chunk {i}")));
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let s = until(&hub, "last chunk", |s| {
            s.last_snippet.as_deref() == Some("chunk 19")
        })
        .await;
        assert_eq!(s.title.as_deref(), Some("Go"));
        tokio::time::sleep(Duration::from_millis(100)).await;
        let mut updates = 0;
        while let Ok(ev) = events.try_recv() {
            if matches!(ev, HubEvent::SessionUpdated { .. }) {
                updates += 1;
            }
        }
        assert!(
            (1..=3).contains(&updates),
            "{updates} updates for 20 chunks"
        );
    }

    #[tokio::test]
    async fn model_and_tasks_follow_the_transcript_without_items() {
        use tmux_harness_core::activity::TaskStatus;
        crate::followers::isolate_tmux();
        let dir = tempfile::tempdir().unwrap();
        let transcript = dir.path().join("t.jsonl");
        let line = |v: serde_json::Value| format!("{v}\n");
        append(&transcript, &user_line("Go"));
        append(
            &transcript,
            &line(
                serde_json::json!({"type": "assistant", "timestamp": "2026-01-01T00:00:00Z",
                "message": {"role": "assistant", "model": "model-a", "content": [
                    {"type": "tool_use", "id": "t1", "name": "Bash",
                     "input": {"command": "sleep 5", "run_in_background": true}}]}}),
            ),
        );
        append(
            &transcript,
            &line(
                serde_json::json!({"type": "user", "timestamp": "2026-01-01T00:00:01Z",
                "toolUseResult": {"backgroundTaskId": "bg1"},
                "message": {"role": "user", "content": [
                    {"type": "tool_result", "tool_use_id": "t1", "content": "started"}]}}),
            ),
        );

        let hub = Arc::new(Hub::new());
        let followers = Followers::new(ImageStore::new(dir.path().join("images")));
        tokio::spawn(run(hub.clone(), followers, Duration::from_millis(100)));
        hub.upsert_session(session("%1", &transcript.to_string_lossy()));

        let s = until(&hub, "running task", |s| !s.tasks.is_empty()).await;
        assert_eq!(s.model.as_deref(), Some("model-a"));
        assert_eq!(s.tasks[0].label, "sleep 5");
        assert_eq!(s.tasks[0].status, TaskStatus::Running);

        // The notification that ends it is no chat item, yet the session is
        // updated and published.
        let mut events = hub.subscribe();
        append(
            &transcript,
            &line(
                serde_json::json!({"type": "user", "timestamp": "2026-01-01T00:00:09Z",
                "origin": {"kind": "task-notification"},
                "message": {"role": "user", "content":
                    "<task-notification>\n<task-id>bg1</task-id>\n<tool-use-id>t1</tool-use-id>\n<status>completed</status>\n<summary>done</summary>\n</task-notification>"}}),
            ),
        );
        let s = until(&hub, "finished task", |s| {
            s.tasks[0].status == TaskStatus::Completed
        })
        .await;
        assert_eq!(s.tasks[0].ended_at, Some(1_767_225_609_000));
        let mut published = false;
        while let Ok(ev) = events.try_recv() {
            published |= matches!(ev, HubEvent::SessionUpdated { session } if session.tasks[0].status == TaskStatus::Completed);
        }
        assert!(published, "session.updated carries the finished task");

        // A model change shows with the next assistant record.
        append(
            &transcript,
            &line(
                serde_json::json!({"type": "assistant", "timestamp": "2026-01-01T00:00:10Z",
                "message": {"role": "assistant", "model": "model-b", "content": [
                    {"type": "text", "text": "Done."}]}}),
            ),
        );
        until(&hub, "new model", |s| s.model.as_deref() == Some("model-b")).await;
    }

    #[tokio::test]
    async fn session_without_transcript_and_removal() {
        let hub = Arc::new(Hub::new());
        let followers = Followers::new(ImageStore::new(std::env::temp_dir().join("th-none")));
        tokio::spawn(run(hub.clone(), followers, Duration::from_millis(50)));
        tokio::time::sleep(Duration::from_millis(50)).await;
        let mut s = session("%1", "");
        s.state = Some("waiting".into());
        s.prompt = Some("Allow this command?".into());
        hub.upsert_session(s);
        let s = hub.find("%1").unwrap();
        // No transcript: the live parts alone make the summary.
        assert_eq!(s.title, None);
        assert_eq!(s.last_snippet.as_deref(), Some("Allow this command?"));
        assert_eq!(s.options.len(), 2);
        hub.remove_pane("%1");
        assert!(hub.find("%1").is_none());
    }
}
