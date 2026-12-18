//! `GET /v1/events`: the global event stream. A WebSocket that starts with a
//! snapshot of the sessions and then carries every [`HubEvent`] as JSON.

use std::time::Duration;

use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::response::Response;
use axum::routing::get;
use serde_json::json;
use tokio::sync::broadcast::error::RecvError;
use tokio::time::MissedTickBehavior;

use crate::server::AppState;

const PING_EVERY: Duration = Duration::from_secs(20);

pub fn routes() -> Router<AppState> {
    Router::new().route("/v1/events", get(events))
}

async fn events(State(state): State<AppState>, ws: WebSocketUpgrade) -> Response {
    ws.on_upgrade(move |socket| stream(socket, state))
}

fn snapshot(state: &AppState) -> Message {
    Message::Text(
        json!({
            "type": "snapshot",
            "host": state.host,
            "sessions": state.hub.sessions(),
        })
        .to_string()
        .into(),
    )
}

/// Subscribes before taking the snapshot, so no event is lost; an event that
/// is already in the snapshot may arrive again, and clients treat
/// `session.added` and `session.updated` as upserts.
async fn stream(mut socket: WebSocket, state: AppState) {
    let mut events = state.hub.subscribe();
    if socket.send(snapshot(&state)).await.is_err() {
        return;
    }
    let mut ping = tokio::time::interval(PING_EVERY);
    ping.set_missed_tick_behavior(MissedTickBehavior::Delay);
    ping.tick().await;
    loop {
        let frame = tokio::select! {
            event = events.recv() => match event {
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
