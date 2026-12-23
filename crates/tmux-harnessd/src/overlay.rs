//! What structured backends (the Codex app-server) know about a pane's
//! session that tmux and the process tree cannot tell: the real session id
//! and transcript, and the approval dialog the backend holds. The registry
//! applies it whenever it builds or re-inspects a session, so a backend's
//! facts survive the 2 s poll.

use std::collections::HashMap;
use std::sync::RwLock;

use crate::model::{AgentKind, Dialog, SessionInfo};

/// The session a backend bound to a pane.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Binding {
    pub agent: AgentKind,
    pub session_id: String,
    pub transcript_path: Option<String>,
}

#[derive(Default)]
pub struct Overlay {
    bindings: RwLock<HashMap<String, Binding>>,
    dialogs: RwLock<HashMap<String, Dialog>>,
}

impl Overlay {
    /// Binds a pane to a backend session; false when nothing changed.
    pub fn bind(&self, pane_id: &str, binding: Binding) -> bool {
        let mut map = self.bindings.write().unwrap_or_else(|e| e.into_inner());
        map.insert(pane_id.to_string(), binding.clone()) != Some(binding)
    }

    pub fn unbind(&self, pane_id: &str) {
        self.bindings
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .remove(pane_id);
        self.set_dialog(pane_id, None);
    }

    /// The panes bound to a session of `agent`.
    pub fn bound(&self, agent: AgentKind) -> Vec<String> {
        let map = self.bindings.read().unwrap_or_else(|e| e.into_inner());
        map.iter()
            .filter(|(_, b)| b.agent == agent)
            .map(|(pane, _)| pane.clone())
            .collect()
    }

    pub fn binding(&self, pane_id: &str) -> Option<Binding> {
        self.bindings
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(pane_id)
            .cloned()
    }

    pub fn set_dialog(&self, pane_id: &str, dialog: Option<Dialog>) {
        let mut map = self.dialogs.write().unwrap_or_else(|e| e.into_inner());
        match dialog {
            Some(d) => map.insert(pane_id.to_string(), d),
            None => map.remove(pane_id),
        };
    }

    pub fn dialog(&self, pane_id: &str) -> Option<Dialog> {
        self.dialogs
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(pane_id)
            .cloned()
    }

    /// `session` with its binding applied: the backend's session id, and its
    /// transcript while the process tree found none.
    pub fn apply(&self, mut session: SessionInfo) -> SessionInfo {
        if let Some(b) = self.binding(&session.pane_id)
            && b.agent == session.agent
        {
            session.id = format!("{}:{}", session.agent.as_str(), b.session_id);
            if let Some(path) = b.transcript_path
                && session.transcript_path.is_empty()
            {
                session.transcript_path = path;
            }
        }
        session
    }

    /// Whether a hook event of `pane_id` belongs to another session than the
    /// one bound to the pane. Agents behind a shared backend daemon run their
    /// hooks in the daemon's environment, which names the pane of whoever
    /// started the daemon, so such an event may come from another pane.
    pub fn is_foreign_hook(&self, pane_id: &str, event: &serde_json::Value) -> bool {
        let Some(b) = self.binding(pane_id) else {
            return false;
        };
        event
            .get("session_id")
            .and_then(serde_json::Value::as_str)
            .is_some_and(|sid| sid != b.session_id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn session(pane: &str, agent: AgentKind) -> SessionInfo {
        SessionInfo {
            id: format!("{}:pane-1", agent.as_str()),
            agent,
            tmux_session: "$1".into(),
            tmux_session_name: "$1".into(),
            window_id: "@1".into(),
            window_index: 0,
            window_name: "w".into(),
            pane_id: pane.into(),
            cwd: "/tmp".into(),
            state: None,
            since: None,
            prompt: None,
            transcript_path: String::new(),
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

    #[test]
    fn binding_replaces_the_fallback_id_and_fills_the_transcript() {
        let o = Overlay::default();
        let b = Binding {
            agent: AgentKind::Codex,
            session_id: "abc".into(),
            transcript_path: Some("/r.jsonl".into()),
        };
        assert!(o.bind("%1", b.clone()));
        assert!(!o.bind("%1", b));
        let s = o.apply(session("%1", AgentKind::Codex));
        assert_eq!(
            (s.id.as_str(), s.transcript_path.as_str()),
            ("codex:abc", "/r.jsonl")
        );
        // Another agent in the pane, or another pane: untouched
        assert_eq!(
            o.apply(session("%1", AgentKind::Claude)).id,
            "claude:pane-1"
        );
        assert_eq!(o.apply(session("%2", AgentKind::Codex)).id, "codex:pane-1");
        // A transcript found by the process tree wins
        let mut found = session("%1", AgentKind::Codex);
        found.transcript_path = "/other.jsonl".into();
        assert_eq!(o.apply(found).transcript_path, "/other.jsonl");
        o.unbind("%1");
        assert_eq!(o.apply(session("%1", AgentKind::Codex)).id, "codex:pane-1");
    }

    #[test]
    fn hooks_of_another_session_are_foreign() {
        let o = Overlay::default();
        let event = json!({"session_id": "other", "hook_event_name": "Stop"});
        assert!(!o.is_foreign_hook("%1", &event), "nothing bound");
        o.bind(
            "%1",
            Binding {
                agent: AgentKind::Codex,
                session_id: "abc".into(),
                transcript_path: None,
            },
        );
        assert!(o.is_foreign_hook("%1", &event));
        assert!(!o.is_foreign_hook("%1", &json!({"session_id": "abc"})));
        assert!(!o.is_foreign_hook("%1", &json!({"hook_event_name": "Stop"})));
    }

    #[test]
    fn dialogs_are_kept_per_pane() {
        let o = Overlay::default();
        let d = Dialog {
            title: None,
            question: "ok?".into(),
            detail: vec![],
            options: vec![],
            ..Default::default()
        };
        o.set_dialog("%1", Some(d.clone()));
        assert_eq!(o.dialog("%1"), Some(d));
        assert_eq!(o.dialog("%2"), None);
        o.set_dialog("%1", None);
        assert_eq!(o.dialog("%1"), None);
    }
}
