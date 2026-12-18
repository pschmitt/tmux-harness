//! The hook endpoint: `tmux-harness hook` posts the agent's hook event here.

use axum::Router;
use axum::extract::{DefaultBodyLimit, State};
use axum::http::StatusCode;
use axum::routing::post;
use serde::Deserialize;
use serde_json::Value;

use crate::hub::HubEvent;
use crate::server::AppState;

#[derive(Deserialize)]
struct HookRequest {
    pane_id: String,
    event: Value,
}

pub fn routes() -> Router<AppState> {
    Router::new().route(
        "/v1/hook",
        // The hook command forwards up to 4 MiB of payload
        post(post_hook).layer(DefaultBodyLimit::max(8 << 20)),
    )
}

async fn post_hook(State(state): State<AppState>, body: axum::body::Bytes) -> StatusCode {
    match serde_json::from_slice::<HookRequest>(&body) {
        Ok(HookRequest { pane_id, event }) if pane_id.starts_with('%') => {
            state.hub.publish(HubEvent::Hook { pane_id, event });
            StatusCode::NO_CONTENT
        }
        _ => StatusCode::BAD_REQUEST,
    }
}
