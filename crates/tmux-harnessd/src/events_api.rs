//! `GET /v1/events`: the global event stream. A WebSocket that starts with a
//! snapshot of the sessions and then carries every [`HubEvent`] as JSON.

use std::collections::HashMap;
use std::time::Duration;

use axum::Router;
use axum::body::Bytes;
use axum::extract::ws::{Message, WebSocketUpgrade};
use axum::extract::{Query, State};
use axum::response::Response;
use axum::routing::get;
use serde::Deserialize;
use serde_json::{Map, Value, json};
use tokio::sync::broadcast::error::RecvError;
use tokio::time::MissedTickBehavior;

use crate::hub::HubEvent;
use crate::model::SessionInfo;
use crate::server::AppState;
use crate::wire::Wire;

const PING_EVERY: Duration = Duration::from_secs(20);

pub fn routes() -> Router<AppState> {
    Router::new().route("/v1/events", get(events))
}

#[derive(Deserialize, Default)]
struct EventsQuery {
    /// Forward raw agent hook payloads (`hook` frames); off by default because
    /// hook payloads carry full tool inputs/outputs (up to 4 MiB) that UI
    /// clients do not use.
    #[serde(default)]
    hooks: Option<String>,
    /// Opt-in: send sparse `session.patched` frames (only changed/removed fields)
    /// instead of full `session.updated` objects.
    #[serde(default)]
    deltas: Option<String>,
    /// Opt-in: sessions with their `step` and `lastWords`. They change with every
    /// tool call, which is a lot for a phone that does not show them.
    #[serde(default)]
    steps: Option<String>,
    /// Opt-in: `windows.changed`, for a client that lists tmux windows.
    #[serde(default)]
    windows: Option<String>,
    /// Opt-in: binary messages, together one raw deflate stream (see [`Wire`]).
    #[serde(default)]
    deflate: Option<String>,
}

fn truthy(raw: Option<&str>) -> bool {
    matches!(raw.map(str::trim), Some("1" | "true" | "yes"))
}

async fn events(
    State(state): State<AppState>,
    Query(query): Query<EventsQuery>,
    ws: WebSocketUpgrade,
) -> Response {
    let want_hooks = truthy(query.hooks.as_deref());
    let want_windows = truthy(query.windows.as_deref());
    let tracker = SessionTracker {
        steps: truthy(query.steps.as_deref()),
        ..SessionTracker::new(truthy(query.deltas.as_deref()))
    };
    let deflate = truthy(query.deflate.as_deref());
    ws.on_upgrade(move |socket| {
        let wire = Wire::new(socket, deflate);
        stream(wire, state, want_hooks, want_windows, tracker)
    })
}

fn session_map(session: &SessionInfo) -> Option<Map<String, Value>> {
    match serde_json::to_value(session).ok()? {
        Value::Object(map) => Some(map),
        _ => None,
    }
}

/// Computes a sparse JSON patch from `prev` to `next`: changed/added keys carry
/// their new value, removed keys carry `null`. Returns `None` when identical.
fn diff_session(
    prev: &Map<String, Value>,
    next: &Map<String, Value>,
) -> Option<Map<String, Value>> {
    let mut patch = Map::new();
    for (k, v) in next {
        if prev.get(k) != Some(v) {
            patch.insert(k.clone(), v.clone());
        }
    }
    for k in prev.keys() {
        if !next.contains_key(k) {
            patch.insert(k.clone(), Value::Null);
        }
    }
    (!patch.is_empty()).then_some(patch)
}

#[derive(Default)]
struct SessionTracker {
    enabled: bool,
    /// Whether `step` and `lastWords` are wanted.
    steps: bool,
    sent: HashMap<String, Map<String, Value>>,
}

impl SessionTracker {
    fn new(enabled: bool) -> Self {
        Self {
            enabled,
            ..Self::default()
        }
    }

    /// Takes away what was not asked for.
    fn strip(&self, session: &mut SessionInfo) {
        if !self.steps {
            (session.live.step, session.live.last_words) = (None, None);
        }
    }

    fn reset_from(&mut self, sessions: &[SessionInfo]) {
        if !self.enabled {
            return;
        }
        self.sent.clear();
        for s in sessions {
            if let Some(map) = session_map(s) {
                self.sent.insert(s.pane_id.clone(), map);
            }
        }
    }

    /// Encodes a [`HubEvent`] into a wire frame; returns `None` if an unchanged
    /// update was elided.
    fn encode(&mut self, mut event: HubEvent) -> Option<String> {
        if let HubEvent::SessionAdded { session } | HubEvent::SessionUpdated { session } =
            &mut event
        {
            self.strip(session);
        }
        let event = &event;
        if !self.enabled {
            return serde_json::to_string(event).ok();
        }
        match event {
            HubEvent::SessionAdded { session } => {
                if let Some(map) = session_map(session) {
                    self.sent.insert(session.pane_id.clone(), map);
                }
                serde_json::to_string(event).ok()
            }
            HubEvent::SessionRemoved { pane_id, .. } => {
                self.sent.remove(pane_id);
                serde_json::to_string(event).ok()
            }
            HubEvent::SessionUpdated { session } => {
                let next = session_map(session)?;
                if let Some(prev) = self.sent.get(&session.pane_id) {
                    let patch = diff_session(prev, &next)?;
                    let frame = json!({
                        "type": "session.patched",
                        "id": session.id,
                        "paneId": session.pane_id,
                        "patch": patch,
                    });
                    self.sent.insert(session.pane_id.clone(), next);
                    Some(frame.to_string())
                } else {
                    self.sent.insert(session.pane_id.clone(), next);
                    serde_json::to_string(event).ok()
                }
            }
            _ => serde_json::to_string(event).ok(),
        }
    }
}

fn snapshot(state: &AppState, tracker: &mut SessionTracker) -> Message {
    let mut sessions = state.hub.sessions();
    for session in &mut sessions {
        tracker.strip(session);
    }
    tracker.reset_from(&sessions);
    Message::Text(
        json!({
            "type": "snapshot",
            "host": state.host,
            // Sessions carry `title`, `lastSnippet` and `options`, kept current
            // by `session.updated`; clients of older daemons poll for them.
            "summaries": true,
            "sessions": sessions,
            "shelf": state.hub.shelf_items(),
        })
        .to_string()
        .into(),
    )
}

/// Subscribes before taking the snapshot, so no event is lost; an event that
/// is already in the snapshot may arrive again, and clients treat
/// `session.added` and `session.updated` as upserts.
async fn stream(
    mut socket: Wire,
    state: AppState,
    want_hooks: bool,
    want_windows: bool,
    mut tracker: SessionTracker,
) {
    let mut events = state.hub.subscribe();
    // While this connection lives, usage changes are watched and sent
    let _usage = crate::usage_pace::client_connected(&state);
    if socket.send(snapshot(&state, &mut tracker)).await.is_err() {
        return;
    }
    let mut ping = tokio::time::interval(PING_EVERY);
    ping.set_missed_tick_behavior(MissedTickBehavior::Delay);
    ping.tick().await;
    loop {
        let frame = tokio::select! {
            event = events.recv() => match event {
                Ok(HubEvent::Hook { .. }) if !want_hooks => continue,
                Ok(HubEvent::WindowsChanged {}) if !want_windows => continue,
                Ok(event) => match tracker.encode(event) {
                    Some(text) => Message::Text(text.into()),
                    None => continue,
                },
                // Too slow: events were dropped, so start over.
                Err(RecvError::Lagged(_)) => snapshot(&state, &mut tracker),
                Err(RecvError::Closed) => return,
            },
            _ = ping.tick() => Message::Ping(Bytes::new()),
            incoming = socket.recv() => match incoming {
                None | Some(Err(_)) | Some(Ok(Message::Close(_))) => return,
                Some(Ok(_)) => continue,
            },
        };
        if socket.send(frame).await.is_err() {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::followers::{Followers, PaneWatchers};
    use crate::hub::Hub;
    use crate::images::ImageStore;
    use crate::model::{AgentKind, SessionInfo};
    use crate::server::UsageCache;
    use crate::transcript::TranscriptSummary;

    #[test]
    fn snapshot_carries_summaries() {
        let dir = tempfile::tempdir().unwrap();
        let images = ImageStore::new(dir.path().join("images"));
        let hub = Arc::new(Hub::new());
        let state = AppState {
            host: "test".into(),
            images: images.clone(),
            usage_cache: Arc::new(std::sync::Mutex::new(UsageCache::default())),
            followers: Followers::new(images.clone()),
            panes: PaneWatchers::new(images, hub.clone()),
            hub,
        };
        state.hub.upsert_session(SessionInfo {
            id: "claude:s1".into(),
            agent: AgentKind::Claude,
            tmux_session: "$1".into(),
            tmux_session_name: "$1".into(),
            window_id: "@1".into(),
            window_index: 0,
            window_name: "w".into(),
            pane_id: "%1".into(),
            cwd: "/".into(),
            state: Some("waiting".into()),
            since: None,
            prompt: Some("Allow this command?".into()),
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
        });
        state.hub.set_pane_summary(
            "%1",
            Some(TranscriptSummary {
                title: Some("Fix it".into()),
                snippet: Some("Done.".into()),
                last_assistant: None,
                ..Default::default()
            }),
        );
        let Message::Text(text) = snapshot(&state, &mut SessionTracker::default()) else {
            panic!("snapshot is a text frame");
        };
        let frame: serde_json::Value = serde_json::from_str(text.as_str()).unwrap();
        assert_eq!(frame["type"], "snapshot");
        assert_eq!(frame["summaries"], true);
        assert_eq!(frame["shelf"], json!([]));
        let session = &frame["sessions"][0];
        assert_eq!(session["title"], "Fix it");
        // The prompt outranks the transcript while the agent waits.
        assert_eq!(session["lastSnippet"], "Allow this command?");
        assert_eq!(session["options"][0]["value"], "approve");
        assert_eq!(session["options"][1]["value"], "deny");
    }

    #[tokio::test]
    async fn hook_events_are_omitted_by_default_and_opt_in_via_query() {
        use futures_util::StreamExt;
        use tokio::net::{UnixListener, UnixStream};
        use tokio_tungstenite::tungstenite::Message as TMsg;

        let dir = tempfile::tempdir().unwrap();
        let images = ImageStore::new(dir.path().join("images"));
        let hub = Arc::new(Hub::new());
        let state = AppState {
            host: "test".into(),
            images: images.clone(),
            usage_cache: Arc::new(std::sync::Mutex::new(UsageCache::default())),
            followers: Followers::new(images.clone()),
            panes: PaneWatchers::new(images, hub.clone()),
            hub: hub.clone(),
        };
        let sock = dir.path().join("ev.sock");
        let listener = UnixListener::bind(&sock).unwrap();
        let app = routes().with_state(state);
        tokio::spawn(async move { axum::serve(listener, app).await });

        let connect = |q: &str| {
            let sock = sock.clone();
            let url = format!("ws://localhost/v1/events{q}");
            async move {
                let s = UnixStream::connect(&sock).await.unwrap();
                let (mut ws, _) = tokio_tungstenite::client_async(url, s).await.unwrap();
                // Drain initial snapshot
                let first = ws.next().await.unwrap().unwrap();
                assert!(matches!(first, TMsg::Text(_)));
                ws
            }
        };

        let mut default_ws = connect("").await;
        let mut hooks_ws = connect("?hooks=1").await;
        let mut windows_ws = connect("?windows=1").await;

        hub.publish(HubEvent::Hook {
            pane_id: "%1".into(),
            event: json!({"hook_event_name": "PostToolUse", "tool_response": "huge"}),
        });
        hub.publish(HubEvent::WindowsChanged {});
        hub.publish(HubEvent::SessionRemoved {
            id: "claude:s1".into(),
            pane_id: "%1".into(),
        });

        // Collect frames until `session.removed` arrives (ignoring any background `usage.updated`).
        async fn recv_until_removed(
            ws: &mut tokio_tungstenite::WebSocketStream<UnixStream>,
        ) -> Vec<String> {
            let mut types = Vec::new();
            loop {
                let msg = tokio::time::timeout(Duration::from_secs(2), ws.next())
                    .await
                    .unwrap()
                    .unwrap()
                    .unwrap();
                let TMsg::Text(t) = msg else { continue };
                let v: serde_json::Value = serde_json::from_str(&t).unwrap();
                let ty = v["type"].as_str().unwrap_or("").to_string();
                let done = ty == "session.removed";
                types.push(ty);
                if done {
                    return types;
                }
            }
        }

        // Default client skips the hook frame and sees session.removed directly
        let default_types = recv_until_removed(&mut default_ws).await;
        assert!(
            !default_types.iter().any(|t| t == "hook"),
            "default stream must not receive hook frames: {default_types:?}"
        );

        // Opt-in client receives the hook frame before session.removed
        let hooks_types = recv_until_removed(&mut hooks_ws).await;
        assert!(
            hooks_types.iter().any(|t| t == "hook"),
            "opt-in stream must receive hook frames: {hooks_types:?}"
        );

        let told = |types: &[String]| types.iter().any(|t| t == "windows.changed");
        assert!(told(&recv_until_removed(&mut windows_ws).await));
        assert!(!told(&default_types) && !told(&hooks_types));
    }

    #[test]
    fn deltas_mode_emits_sparse_session_patched_with_null_removals() {
        let mut s = SessionInfo::bare(AgentKind::Claude, "claude:s1", "%1");
        s.title = Some("Keep me".into());
        s.last_snippet = Some("Old snippet".into());
        s.prompt = Some("Allow?".into());
        s.state = Some("waiting".into());

        let mut tracker = SessionTracker::new(true);
        tracker.reset_from(std::slice::from_ref(&s));

        // Identical update is elided
        assert!(
            tracker
                .encode(HubEvent::SessionUpdated { session: s.clone() })
                .is_none()
        );

        // Changing snippet and clearing prompt emits only those two keys
        let mut next = s.clone();
        next.last_snippet = Some("New snippet".into());
        next.prompt = None;
        next.state = Some("working".into());
        let raw = tracker
            .encode(HubEvent::SessionUpdated { session: next })
            .expect("patched frame");
        let v: Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(v["type"], "session.patched");
        assert_eq!(v["id"], "claude:s1");
        assert_eq!(v["paneId"], "%1");
        assert_eq!(
            v["patch"],
            json!({
                "lastSnippet": "New snippet",
                "prompt": null,
                "state": "working",
            })
        );
    }

    #[test]
    fn steps_are_only_for_those_who_ask() {
        let before = SessionInfo::bare(AgentKind::Claude, "claude:s1", "%1");
        let mut session = before.clone();
        session.live.last_words = Some("All green.".into());
        let update = || HubEvent::SessionUpdated {
            session: session.clone(),
        };
        let mut tracker = SessionTracker::new(true);
        tracker.reset_from(std::slice::from_ref(&before));
        assert_eq!(tracker.encode(update()), None, "nothing else has changed");
        for deltas in [false, true] {
            let mut tracker = SessionTracker::new(deltas);
            tracker.reset_from(std::slice::from_ref(&before));
            assert!(
                !tracker
                    .encode(update())
                    .unwrap_or_default()
                    .contains("lastWords")
            );
            tracker.steps = true;
            assert!(
                tracker
                    .encode(update())
                    .unwrap_or_default()
                    .contains("lastWords")
            );
        }
    }
}
