//! The daemon's shared state: one registry of agent sessions and one event
//! bus. Event sources (tmux, agent hooks, transcript followers) publish into
//! it; the HTTP and WebSocket handlers read from it instead of polling tmux or
//! walking `/proc` per request or per connection.

use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, RwLock};

use serde::Serialize;
use serde_json::Value;
use tokio::sync::{broadcast, mpsc, oneshot};

use crate::model::{Dialog, SessionInfo};
use crate::overlay::Overlay;
use crate::permissions::Permissions;
use crate::transcript::{TranscriptSummary, apply_summary};

/// One event on the bus. Serialized as `{"type": "...", ...}` for the event
/// stream clients subscribe to.
#[derive(Clone, Debug, Serialize)]
#[serde(tag = "type", rename_all_fields = "camelCase")]
pub enum HubEvent {
    /// An agent hook fired in a pane (reported by `tmux-harness hook`).
    /// `event` is the hook's JSON payload as the agent sent it.
    #[serde(rename = "hook")]
    Hook { pane_id: String, event: Value },
    #[serde(rename = "session.added")]
    SessionAdded { session: SessionInfo },
    #[serde(rename = "session.updated")]
    SessionUpdated { session: SessionInfo },
    #[serde(rename = "session.removed")]
    SessionRemoved { id: String, pane_id: String },
}

/// A request for the registry to rescan tmux now; it answers when done.
pub type RescanRequest = oneshot::Sender<()>;

pub struct Hub {
    /// What structured backends know about panes' sessions.
    pub overlay: Overlay,
    sessions: RwLock<Vec<SessionInfo>>,
    /// What the transcripts contribute to the sessions' `title`,
    /// `last_snippet` and `options`, by pane; kept current by the summary
    /// trackers. The sessions are stored with these applied.
    summaries: RwLock<HashMap<String, TranscriptSummary>>,
    /// Panes whose state and dialog a structured backend owns.
    backend_panes: RwLock<HashSet<String>>,
    events: broadcast::Sender<HubEvent>,
    rescan_tx: mpsc::UnboundedSender<RescanRequest>,
    rescan_rx: Mutex<Option<mpsc::UnboundedReceiver<RescanRequest>>>,
    /// Pending `PermissionRequest` hook requests (Claude).
    pub permissions: Permissions,
}

impl Default for Hub {
    fn default() -> Self {
        Self::new()
    }
}

impl Hub {
    pub fn new() -> Self {
        let (events, _) = broadcast::channel(1024);
        let (rescan_tx, rescan_rx) = mpsc::unbounded_channel();
        Self {
            overlay: Overlay::default(),
            sessions: RwLock::new(Vec::new()),
            summaries: RwLock::new(HashMap::new()),
            backend_panes: RwLock::new(HashSet::new()),
            events,
            rescan_tx,
            rescan_rx: Mutex::new(Some(rescan_rx)),
            permissions: Permissions::default(),
        }
    }

    /// Asks the registry for an immediate rescan and waits until it is done.
    /// Returns at once when no registry is running (tests).
    pub async fn rescan(&self) {
        let (tx, rx) = oneshot::channel();
        if self.rescan_tx.send(tx).is_ok() {
            let _ = rx.await;
        }
    }

    /// The registry's end of [`Hub::rescan`]; only the first caller gets it.
    pub fn take_rescan_requests(&self) -> Option<mpsc::UnboundedReceiver<RescanRequest>> {
        self.rescan_rx
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
    }

    /// Marks a pane as owned (or no longer owned) by a structured backend
    /// (OpenCode's server): the registry then neither scans its screen for
    /// dialogs nor applies its hooks, and the pane pollers report the
    /// session's dialog instead of the screen's.
    pub fn set_backend(&self, pane_id: &str, on: bool) {
        let mut panes = self
            .backend_panes
            .write()
            .unwrap_or_else(|e| e.into_inner());
        if on {
            panes.insert(pane_id.to_string());
        } else {
            panes.remove(pane_id);
        }
    }

    pub fn is_backend(&self, pane_id: &str) -> bool {
        self.backend_panes
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .contains(pane_id)
    }

    /// The current sessions, as the registry last saw them.
    pub fn sessions(&self) -> Vec<SessionInfo> {
        self.sessions
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// A session by its id, window id or pane id.
    pub fn find(&self, id: &str) -> Option<SessionInfo> {
        self.sessions
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .find(|s| s.id == id || s.window_id == id || s.pane_id == id)
            .cloned()
    }

    pub fn subscribe(&self) -> broadcast::Receiver<HubEvent> {
        self.events.subscribe()
    }

    /// Sends an event to every subscriber; nobody listening is fine.
    pub fn publish(&self, event: HubEvent) {
        let _ = self.events.send(event);
    }

    /// Replaces the registry with `fresh` and publishes what changed, keyed
    /// by pane: added, updated (any field differs) and removed sessions.
    pub fn replace_sessions(&self, mut fresh: Vec<SessionInfo>) {
        let changes = {
            let mut current = self.sessions.write().unwrap_or_else(|e| e.into_inner());
            // Under the lock, so a summary set meanwhile is not overwritten.
            for s in &mut fresh {
                self.decorate(s);
            }
            let old: HashMap<&str, &SessionInfo> =
                current.iter().map(|s| (s.pane_id.as_str(), s)).collect();
            let new_panes: HashSet<&str> = fresh.iter().map(|s| s.pane_id.as_str()).collect();
            let mut changes = Vec::new();
            for s in &fresh {
                match old.get(s.pane_id.as_str()) {
                    None => changes.push(HubEvent::SessionAdded { session: s.clone() }),
                    Some(prev) if *prev != s => {
                        changes.push(HubEvent::SessionUpdated { session: s.clone() })
                    }
                    Some(_) => {}
                }
            }
            for s in current.iter() {
                if !new_panes.contains(s.pane_id.as_str()) {
                    changes.push(HubEvent::SessionRemoved {
                        id: s.id.clone(),
                        pane_id: s.pane_id.clone(),
                    });
                }
            }
            *current = fresh;
            changes
        };
        {
            let live: HashSet<String> = self
                .sessions
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .iter()
                .map(|s| s.pane_id.clone())
                .collect();
            self.summaries
                .write()
                .unwrap_or_else(|e| e.into_inner())
                .retain(|pane, _| live.contains(pane));
        }
        for change in changes {
            self.publish(change);
        }
    }

    /// Adds or replaces the session of one pane and publishes `session.added`
    /// or `session.updated`; nothing when it is unchanged.
    pub fn upsert_session(&self, mut session: SessionInfo) {
        let event = {
            let mut current = self.sessions.write().unwrap_or_else(|e| e.into_inner());
            self.decorate(&mut session);
            match current.iter_mut().find(|s| s.pane_id == session.pane_id) {
                Some(prev) if *prev == session => return,
                Some(prev) => {
                    *prev = session.clone();
                    HubEvent::SessionUpdated { session }
                }
                None => {
                    current.push(session.clone());
                    HubEvent::SessionAdded { session }
                }
            }
        };
        self.publish(event);
    }

    /// Drops the session of one pane and publishes `session.removed`.
    pub fn remove_pane(&self, pane_id: &str) {
        let removed = {
            let mut current = self.sessions.write().unwrap_or_else(|e| e.into_inner());
            current
                .iter()
                .position(|s| s.pane_id == pane_id)
                .map(|i| current.remove(i))
        };
        if let Some(s) = removed {
            self.forget_summary(&s.pane_id);
            self.publish(HubEvent::SessionRemoved {
                id: s.id,
                pane_id: s.pane_id,
            });
        }
    }

    /// Applies the pane's transcript summary and the session's own state,
    /// prompt and dialog to its `title`, `last_snippet` and `options`.
    fn decorate(&self, session: &mut SessionInfo) {
        let summaries = self.summaries.read().unwrap_or_else(|e| e.into_inner());
        apply_summary(session, summaries.get(&session.pane_id));
    }

    fn forget_summary(&self, pane_id: &str) {
        self.summaries
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .remove(pane_id);
    }

    /// Sets what the transcript of a pane's session contributes to its
    /// summary (`None`: nothing yet, or no transcript any more) and publishes
    /// `session.updated` when the session's title, snippet or options changed.
    /// False when the pane has no session.
    pub fn set_pane_summary(&self, pane_id: &str, summary: Option<TranscriptSummary>) -> bool {
        {
            let mut summaries = self.summaries.write().unwrap_or_else(|e| e.into_inner());
            match summary {
                Some(summary) => summaries.insert(pane_id.to_string(), summary),
                None => summaries.remove(pane_id),
            };
        }
        let updated = {
            let mut current = self.sessions.write().unwrap_or_else(|e| e.into_inner());
            let Some(s) = current.iter_mut().find(|s| s.pane_id == pane_id) else {
                self.forget_summary(pane_id);
                return false;
            };
            let mut next = s.clone();
            self.decorate(&mut next);
            if next == *s {
                return true;
            }
            *s = next.clone();
            next
        };
        self.publish(HubEvent::SessionUpdated { session: updated });
        true
    }

    /// Sets the dialog of a known pane's session and publishes
    /// `session.updated` when it changed. False when the pane has no session.
    pub fn set_pane_dialog(&self, pane_id: &str, dialog: Option<Dialog>) -> bool {
        let updated = {
            let mut current = self.sessions.write().unwrap_or_else(|e| e.into_inner());
            let Some(s) = current.iter_mut().find(|s| s.pane_id == pane_id) else {
                return false;
            };
            if s.dialog == dialog {
                return true;
            }
            let mut next = s.clone();
            next.dialog = dialog;
            self.decorate(&mut next);
            *s = next.clone();
            next
        };
        self.publish(HubEvent::SessionUpdated { session: updated });
        true
    }

    /// Sets the state, its start time and the prompt of a known pane's
    /// session and publishes `session.updated` when they changed. False when
    /// the pane has no session.
    pub fn set_pane_state(
        &self,
        pane_id: &str,
        state: Option<String>,
        since: Option<u64>,
        prompt: Option<String>,
    ) -> bool {
        let updated = {
            let mut current = self.sessions.write().unwrap_or_else(|e| e.into_inner());
            let Some(s) = current.iter_mut().find(|s| s.pane_id == pane_id) else {
                return false;
            };
            if s.state == state && s.since == since && s.prompt == prompt {
                return true;
            }
            let mut next = s.clone();
            next.state = state;
            next.since = since;
            next.prompt = prompt;
            self.decorate(&mut next);
            *s = next.clone();
            next
        };
        self.publish(HubEvent::SessionUpdated { session: updated });
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::AgentKind;

    fn session(pane: &str, state: Option<&str>) -> SessionInfo {
        SessionInfo {
            id: format!("claude:pane-{}", pane.trim_start_matches('%')),
            agent: AgentKind::Claude,
            tmux_session: "$1".into(),
            window_id: "@1".into(),
            window_index: 0,
            window_name: "w".into(),
            pane_id: pane.into(),
            cwd: "/tmp".into(),
            state: state.map(str::to_string),
            since: None,
            prompt: None,
            transcript_path: String::new(),
            title: None,
            last_snippet: None,
            options: Vec::new(),
            dialog: None,
            model: None,
            tasks: Vec::new(),
            look: Default::default(),
        }
    }

    fn drain(rx: &mut broadcast::Receiver<HubEvent>) -> Vec<String> {
        let mut out = Vec::new();
        while let Ok(ev) = rx.try_recv() {
            out.push(match ev {
                HubEvent::SessionAdded { session } => format!("added {}", session.pane_id),
                HubEvent::SessionUpdated { session } => format!("updated {}", session.pane_id),
                HubEvent::SessionRemoved { pane_id, .. } => format!("removed {pane_id}"),
                HubEvent::Hook { pane_id, .. } => format!("hook {pane_id}"),
            });
        }
        out
    }

    #[test]
    fn replace_sessions_diffs_by_pane() {
        let hub = Hub::new();
        let mut rx = hub.subscribe();
        hub.replace_sessions(vec![session("%1", None), session("%2", None)]);
        assert_eq!(drain(&mut rx), ["added %1", "added %2"]);
        hub.replace_sessions(vec![session("%1", Some("working")), session("%3", None)]);
        assert_eq!(drain(&mut rx), ["updated %1", "added %3", "removed %2"]);
        hub.replace_sessions(vec![session("%1", Some("working")), session("%3", None)]);
        assert!(drain(&mut rx).is_empty());
    }

    #[test]
    fn incremental_updates_publish_only_changes() {
        let hub = Hub::new();
        let mut rx = hub.subscribe();
        hub.upsert_session(session("%1", None));
        hub.upsert_session(session("%1", None));
        assert!(!hub.set_pane_state("%9", None, None, None));
        assert!(hub.set_pane_state("%1", Some("waiting".into()), Some(7), Some("ok?".into())));
        assert!(hub.set_pane_state("%1", Some("waiting".into()), Some(7), Some("ok?".into())));
        assert_eq!(hub.find("%1").unwrap().state.as_deref(), Some("waiting"));
        hub.remove_pane("%1");
        hub.remove_pane("%1");
        assert_eq!(drain(&mut rx), ["added %1", "updated %1", "removed %1"]);
    }

    #[test]
    fn summary_survives_rescans_and_follows_state() {
        let hub = Hub::new();
        let mut rx = hub.subscribe();
        hub.upsert_session(session("%1", None));
        let summary = TranscriptSummary {
            title: Some("Fix it".into()),
            snippet: Some("Done.".into()),
            last_assistant: Some("Done. Proceed?\n1. Yes please\n2. Not now".into()),
            activity: Default::default(),
        };
        assert!(hub.set_pane_summary("%1", Some(summary.clone())));
        // Same summary again: no event.
        assert!(hub.set_pane_summary("%1", Some(summary.clone())));
        assert!(!hub.set_pane_summary("%9", Some(summary)));
        let s = hub.find("%1").unwrap();
        assert_eq!(s.title.as_deref(), Some("Fix it"));
        assert_eq!(s.last_snippet.as_deref(), Some("Done."));
        assert_eq!(s.options[0].label, "1 · Yes please");

        // The registry's rescans replace the sessions without a summary.
        hub.replace_sessions(vec![session("%1", None)]);
        assert_eq!(hub.find("%1").unwrap().title.as_deref(), Some("Fix it"));

        // State and prompt changes recompute the options and the snippet.
        hub.set_pane_state("%1", Some("waiting".into()), None, Some("Allow?".into()));
        let s = hub.find("%1").unwrap();
        assert_eq!(s.last_snippet.as_deref(), Some("Allow?"));
        assert_eq!(s.options.len(), 2);
        assert_eq!(drain(&mut rx), ["added %1", "updated %1", "updated %1"]);

        // Gone with the session.
        hub.remove_pane("%1");
        hub.upsert_session(session("%1", None));
        assert_eq!(hub.find("%1").unwrap().title, None);
    }
}
