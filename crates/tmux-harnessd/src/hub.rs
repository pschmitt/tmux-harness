//! The daemon's shared state: one registry of agent sessions and one event
//! bus. Event sources (tmux, agent hooks, transcript followers) publish into
//! it; the HTTP and WebSocket handlers read from it instead of polling tmux or
//! walking `/proc` per request or per connection.

use std::collections::HashMap;
use std::sync::RwLock;

use serde::Serialize;
use serde_json::Value;
use tokio::sync::broadcast;

use crate::model::SessionInfo;

/// One event on the bus. Serialized as `{"type": "...", ...}` for the event
/// stream clients subscribe to.
#[derive(Clone, Debug, Serialize)]
#[serde(tag = "type")]
pub enum HubEvent {
    /// An agent hook fired in a pane (reported by `tmux-harness hook`).
    /// `event` is the hook's JSON payload as the agent sent it.
    #[serde(rename = "hook")]
    Hook { pane_id: String, event: Value },
    #[allow(dead_code)] // Published by the registry, not landed yet.
    #[serde(rename = "session.added")]
    SessionAdded { session: SessionInfo },
    #[allow(dead_code)] // Published by the registry, not landed yet.
    #[serde(rename = "session.updated")]
    SessionUpdated { session: SessionInfo },
    #[allow(dead_code)] // Published by the registry, not landed yet.
    #[serde(rename = "session.removed")]
    SessionRemoved { id: String, pane_id: String },
}

pub struct Hub {
    sessions: RwLock<Vec<SessionInfo>>,
    events: broadcast::Sender<HubEvent>,
}

impl Default for Hub {
    fn default() -> Self {
        Self::new()
    }
}

impl Hub {
    pub fn new() -> Self {
        let (events, _) = broadcast::channel(1024);
        Self {
            sessions: RwLock::new(Vec::new()),
            events,
        }
    }

    /// The current sessions, as the registry last saw them.
    #[allow(dead_code)] // Used by the registry, not landed yet.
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
    #[allow(dead_code)] // Used by the registry, not landed yet.
    pub fn replace_sessions(&self, fresh: Vec<SessionInfo>) {
        let changes = {
            let mut current = self.sessions.write().unwrap_or_else(|e| e.into_inner());
            let old: HashMap<&str, &SessionInfo> =
                current.iter().map(|s| (s.pane_id.as_str(), s)).collect();
            let new_panes: std::collections::HashSet<&str> =
                fresh.iter().map(|s| s.pane_id.as_str()).collect();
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
        for change in changes {
            self.publish(change);
        }
    }
}
