//! `GET /v1/events`: the global event stream. A WebSocket that starts with a
//! snapshot of the sessions and then carries every [`HubEvent`] as JSON.

use std::time::Duration;

use axum::Router;
use axum::body::Bytes;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Query, State};
use axum::response::Response;
use axum::routing::get;
use serde::Deserialize;
use serde_json::json;
use tokio::sync::broadcast::error::RecvError;
use tokio::time::MissedTickBehavior;

use crate::hub::HubEvent;
use crate::server::AppState;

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
}

async fn events(
    State(state): State<AppState>,
    Query(query): Query<EventsQuery>,
    ws: WebSocketUpgrade,
) -> Response {
    let want_hooks = matches!(
        query.hooks.as_deref().map(str::trim),
        Some("1" | "true" | "yes")
    );
    ws.on_upgrade(move |socket| stream(socket, state, want_hooks))
}

fn snapshot(state: &AppState) -> Message {
    Message::Text(
        json!({
            "type": "snapshot",
            "host": state.host,
            // Sessions carry `title`, `lastSnippet` and `options`, kept current
            // by `session.updated`; clients of older daemons poll for them.
            "summaries": true,
            "sessions": state.hub.sessions(),
        })
        .to_string()
        .into(),
    )
}

/// Subscribes before taking the snapshot, so no event is lost; an event that
/// is already in the snapshot may arrive again, and clients treat
/// `session.added` and `session.updated` as upserts.
async fn stream(mut socket: WebSocket, state: AppState, want_hooks: bool) {
    let mut events = state.hub.subscribe();
    // While this connection lives, usage changes are watched and sent
    let _usage = crate::usage_pace::client_connected(&state);
    if socket.send(snapshot(&state)).await.is_err() {
        return;
    }
    let mut ping = tokio::time::interval(PING_EVERY);
    ping.set_missed_tick_behavior(MissedTickBehavior::Delay);
    ping.tick().await;
    loop {
        let frame = tokio::select! {
            event = events.recv() => match event {
                Ok(HubEvent::Hook { .. }) if !want_hooks => continue,
                Ok(event) => match serde_json::to_string(&event) {
                    Ok(text) => Message::Text(text.into()),
                    Err(_) => continue,
                },
                // Too slow: events were dropped, so start over.
                Err(RecvError::Lagged(_)) => snapshot(&state),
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
        let Message::Text(text) = snapshot(&state) else {
            panic!("snapshot is a text frame");
        };
        let frame: serde_json::Value = serde_json::from_str(text.as_str()).unwrap();
        assert_eq!(frame["type"], "snapshot");
        assert_eq!(frame["summaries"], true);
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

        hub.publish(HubEvent::Hook {
            pane_id: "%1".into(),
            event: json!({"hook_event_name": "PostToolUse", "tool_response": "huge"}),
        });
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
    }
}
