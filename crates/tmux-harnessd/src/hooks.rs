//! The hook endpoint: `tmux-harness hook` posts the agent's hook event here.
//!
//! `{"pane_id", "event"}` is reported and answered with 204. With `"wait":
//! true` a `PermissionRequest` event is held until a client answers it, and
//! the response is 200 with the hook output to print; 204 means no decision
//! (cancelled, or not a request the phone can answer). The hook closing the
//! connection abandons the request.

use axum::Json;
use axum::Router;
use axum::extract::{DefaultBodyLimit, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use serde::Deserialize;
use serde_json::Value;

use crate::hub::HubEvent;
use crate::permissions;
use crate::server::AppState;

#[derive(Deserialize)]
struct HookRequest {
    pane_id: String,
    event: Value,
    #[serde(default)]
    wait: bool,
    /// The hook ran in an agent that another agent of the pane started.
    #[serde(default)]
    nested: bool,
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route(
            "/v1/hook",
            // The hook command forwards up to 4 MiB of payload
            post(post_hook).layer(DefaultBodyLimit::max(8 << 20)),
        )
        .route(
            "/v1/statusline",
            // `tmux-harness statusline` forwards Claude's status-line JSON, a few KiB
            post(post_statusline).layer(DefaultBodyLimit::max(1 << 20)),
        )
}

#[derive(Deserialize)]
struct StatusLineRequest {
    pane_id: String,
    status: Value,
}

/// Claude's status-line input of a pane (see `tmux-harness statusline`): model, context,
/// rate limits and cost, stored per pane. Always 204; the command does not wait for more.
async fn post_statusline(State(state): State<AppState>, body: axum::body::Bytes) -> Response {
    let Ok(StatusLineRequest { pane_id, status }) = serde_json::from_slice(&body) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    if !pane_id.starts_with('%') {
        return StatusCode::BAD_REQUEST.into_response();
    }
    if state.hub.claude.on_statusline(&pane_id, &status) {
        state.hub.refresh_claude(&pane_id);
    }
    StatusCode::NO_CONTENT.into_response()
}

async fn post_hook(State(state): State<AppState>, body: axum::body::Bytes) -> Response {
    let Ok(HookRequest {
        pane_id,
        event,
        wait,
        nested,
    }) = serde_json::from_slice::<HookRequest>(&body)
    else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    if !pane_id.starts_with('%') {
        return StatusCode::BAD_REQUEST.into_response();
    }
    // The pane shows the outer agent: a `claude -p` run from its shell must not move its state,
    // answer its dialogs or prove its hooks
    if nested && !is_session_of(&state.hub, &pane_id, &event) {
        return StatusCode::NO_CONTENT.into_response();
    }
    // What the payload says about the session, before anybody reads the facts
    if state.hub.claude.on_hook(&pane_id, &event) {
        state.hub.refresh_claude(&pane_id);
    }
    let held = permissions::is_permission_request(&event)
        // Claude shows an MCP form only after this hook: never keep it from somebody who
        // looks at the terminal
        || permissions::is_elicitation(&event) && !looked_at(&pane_id).await;
    if wait && held {
        return match permissions::wait(&state.hub, &pane_id, &event).await {
            Some(output) => Json(output).into_response(),
            None => StatusCode::NO_CONTENT.into_response(),
        };
    }
    // Whatever the event says is over is not asked any more
    permissions::on_event(&state.hub, &pane_id, &event);
    state.hub.publish(HubEvent::Hook { pane_id, event });
    StatusCode::NO_CONTENT.into_response()
}

/// Whether the event names the session the pane is known to show.
fn is_session_of(hub: &crate::hub::Hub, pane: &str, event: &Value) -> bool {
    let id = ["session_id", "sessionId", "conversationId"]
        .iter()
        .find_map(|k| event.get(k).and_then(Value::as_str));
    let Some(session) = hub.find(pane) else {
        return false;
    };
    id.is_some() && session.id.split_once(':').map(|(_, sid)| sid) == id
}

async fn looked_at(pane: &str) -> bool {
    let pane = pane.to_string();
    tokio::task::spawn_blocking(move || crate::tmux::pane_looked_at(&pane))
        .await
        .unwrap_or(true)
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::sync::Arc;
    use std::time::Duration;

    use serde_json::json;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::{UnixListener, UnixStream};

    use super::*;
    use crate::followers::{Followers, PaneWatchers};
    use crate::hub::Hub;
    use crate::images::ImageStore;
    use crate::permissions::Respond;
    use crate::server::UsageCache;

    fn serve(dir: &Path) -> (Arc<Hub>, std::path::PathBuf) {
        let images = ImageStore::new(dir.join("images"));
        let hub = Arc::new(Hub::new());
        let state = AppState {
            host: "test".into(),
            images: images.clone(),
            usage_cache: Arc::new(std::sync::Mutex::new(UsageCache::default())),
            followers: Followers::new(images.clone()),
            panes: PaneWatchers::new(images, hub.clone()),
            hub: hub.clone(),
        };
        let sock = dir.join("h.sock");
        let listener = UnixListener::bind(&sock).unwrap();
        let app = routes().with_state(state);
        tokio::spawn(async move { axum::serve(listener, app).await });
        (hub, sock)
    }

    fn request(body: &Value) -> Vec<u8> {
        let body = body.to_string();
        format!(
            "POST /v1/hook HTTP/1.1\r\nHost: x\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
        .into_bytes()
    }

    async fn send(sock: &Path, body: &Value) -> UnixStream {
        let mut s = UnixStream::connect(sock).await.unwrap();
        s.write_all(&request(body)).await.unwrap();
        s
    }

    /// The status and body of the response, read to the end.
    async fn finish(mut s: UnixStream) -> (u16, String) {
        let mut buf = String::new();
        tokio::time::timeout(Duration::from_secs(5), s.read_to_string(&mut buf))
            .await
            .expect("response")
            .unwrap();
        let (head, body) = buf.split_once("\r\n\r\n").unwrap();
        let status = head.split_whitespace().nth(1).unwrap().parse().unwrap();
        (status, body.to_string())
    }

    fn permission(wait: bool) -> Value {
        json!({"pane_id": "%1", "wait": wait, "event": {
            "hook_event_name": "PermissionRequest", "session_id": "s",
            "tool_name": "Bash", "tool_input": {"command": "touch x"}}})
    }

    async fn pending(hub: &Hub) -> bool {
        for _ in 0..50 {
            if hub.permissions.dialog("%1").is_some() {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        false
    }

    #[tokio::test]
    async fn answer_reaches_the_waiting_hook() {
        let dir = tempfile::tempdir().unwrap();
        let (hub, sock) = serve(dir.path());
        let hook = send(&sock, &permission(true)).await;
        assert!(pending(&hub).await);
        assert_eq!(hub.permissions.dialog("%1").unwrap().detail, ["touch x"]);

        assert_eq!(
            permissions::respond(&hub, "%1", "approve", None, None),
            Respond::Done
        );
        // First answer wins
        assert_eq!(
            permissions::respond(&hub, "%1", "deny", None, None),
            Respond::NoRequest
        );
        let (status, body) = finish(hook).await;
        assert_eq!(status, 200);
        let out: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(
            out["hookSpecificOutput"],
            json!({"hookEventName": "PermissionRequest", "decision": {"behavior": "allow"}})
        );
        assert!(hub.permissions.dialog("%1").is_none());
    }

    #[tokio::test]
    async fn post_tool_use_cancels_the_request() {
        let dir = tempfile::tempdir().unwrap();
        let (hub, sock) = serve(dir.path());
        let hook = send(&sock, &permission(true)).await;
        assert!(pending(&hub).await);

        // The human answered in the TUI: the tool ran
        let ran = json!({"pane_id": "%1", "event": {
            "hook_event_name": "PostToolUse", "session_id": "s",
            "tool_name": "Bash", "tool_input": {"command": "touch x"}}});
        // Not by an agent that runs in the pane's agent
        let mut nested = ran.clone();
        nested["nested"] = json!(true);
        assert_eq!(finish(send(&sock, &nested).await).await.0, 204);
        assert!(hub.permissions.dialog("%1").is_some());
        // ... and not another call
        let mut other = ran.clone();
        other["event"]["tool_input"] = json!({"command": "ls"});
        assert_eq!(finish(send(&sock, &other).await).await.0, 204);
        assert!(hub.permissions.dialog("%1").is_some());

        let (status, _) = finish(send(&sock, &ran).await).await;
        assert_eq!(status, 204);
        let (status, body) = finish(hook).await;
        assert_eq!((status, body.as_str()), (204, ""));
        assert!(hub.permissions.dialog("%1").is_none());
    }

    #[tokio::test]
    async fn a_hook_that_goes_away_abandons_the_request() {
        let dir = tempfile::tempdir().unwrap();
        let (hub, sock) = serve(dir.path());
        let hook = send(&sock, &permission(true)).await;
        assert!(pending(&hub).await);
        drop(hook);
        for _ in 0..100 {
            if hub.permissions.dialog("%1").is_none() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("the request outlived its hook");
    }

    #[tokio::test]
    async fn without_wait_the_request_is_only_reported() {
        let dir = tempfile::tempdir().unwrap();
        let (hub, sock) = serve(dir.path());
        let mut events = hub.subscribe();
        let (status, _) = finish(send(&sock, &permission(false)).await).await;
        assert_eq!(status, 204);
        assert!(hub.permissions.dialog("%1").is_none());
        assert!(matches!(events.try_recv(), Ok(HubEvent::Hook { .. })));
    }

    #[tokio::test]
    async fn hook_payloads_and_the_status_line_reach_the_facts() {
        let dir = tempfile::tempdir().unwrap();
        let (hub, sock) = serve(dir.path());
        let pre = json!({"pane_id": "%1", "event": {
            "hook_event_name": "PreToolUse", "tool_name": "Bash", "tool_use_id": "t1",
            "permission_mode": "plan", "tool_input": {"command": "sleep 3"}}});
        let (status, _) = finish(send(&sock, &pre).await).await;
        assert_eq!(status, 204);
        assert_eq!(hub.claude.foreground("%1").map(|f| f.len()), Some(1));
        assert_eq!(
            hub.claude.permission_mode("%1"),
            Some(tmux_harness_core::mode::PermissionMode::Plan)
        );
        let post = json!({"pane_id": "%1", "event": {
            "hook_event_name": "PostToolUse", "tool_name": "Bash", "tool_use_id": "t1"}});
        finish(send(&sock, &post).await).await;
        assert_eq!(hub.claude.foreground("%1").map(|f| f.len()), Some(0));

        let line = json!({"pane_id": "%1", "status": {"model": {"id": "claude-x-1"}}});
        let mut s = UnixStream::connect(&sock).await.unwrap();
        let body = line.to_string();
        s.write_all(
            format!(
                "POST /v1/statusline HTTP/1.1\r\nHost: x\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .as_bytes(),
        )
        .await
        .unwrap();
        assert_eq!(finish(s).await.0, 204);
        assert_eq!(hub.claude.model("%1").as_deref(), Some("claude-x-1"));
    }

    #[tokio::test]
    async fn bad_requests_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let (_hub, sock) = serve(dir.path());
        let (status, _) = finish(send(&sock, &json!({"pane_id": "x", "event": {}})).await).await;
        assert_eq!(status, 400);
    }
}
