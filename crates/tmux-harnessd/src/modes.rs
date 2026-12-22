//! `POST /v1/sessions/{id}/mode`: switches Claude Code's permission mode.
//!
//! The mode is cycled with Shift-Tab and read back from the status line after
//! every press (`tmux_harness_core::mode::cycle_to`); a press is never
//! counted blindly. Only while the agent is idle and no dialog or menu is
//! open: Shift-Tab is also a key of those.

use std::sync::Mutex;

use axum::extract::{Path as AxumPath, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::json;

use tmux_harness_core::dialog::detect_dialog;
use tmux_harness_core::mode::{ModePort, PermissionMode, cycle_to, screen_shows_working};
use tmux_harness_core::model::{AgentKind, Live, SessionInfo};

use crate::hub::Hub;
use crate::server::AppState;
use crate::tmux;

pub fn routes() -> Router<AppState> {
    Router::new().route("/v1/sessions/{id}/mode", post(set_mode))
}

#[derive(Deserialize)]
struct ModeRequest {
    mode: String,
}

/// The pane's port with the structured mode on top: the footer is read after each press as
/// before, but the mode the transcript's `permission-mode` record names comes first (when
/// Claude writes one after a Shift-Tab; if it does not, the screen's footer decides), and a
/// footer that is hidden (a custom status line) is no obstacle.
struct StructuredPort<'a> {
    inner: tmux::PaneModePort<'a>,
    hub: std::sync::Arc<Hub>,
    pane: String,
    path: String,
    mark: u64,
}

impl ModePort for StructuredPort<'_> {
    fn capture(&mut self) -> Result<String, String> {
        self.inner.capture()
    }
    fn press(&mut self) -> Result<(), String> {
        self.mark = self.hub.claude.mode_records(&self.pane);
        self.inner.press()
    }
    fn wait(&mut self, ms: u64) {
        self.inner.wait(ms)
    }
    fn structured(&self) -> bool {
        !self.path.is_empty()
    }
    fn known_mode(&mut self) -> Option<PermissionMode> {
        if !self.path.is_empty() {
            self.hub.claude.poll_transcript(&self.pane, &self.path);
        }
        self.hub.claude.permission_mode(&self.pane)
    }
    fn recorded_mode(&mut self) -> Option<PermissionMode> {
        if self.path.is_empty() {
            return None;
        }
        self.hub
            .claude
            .mode_record_since(&self.pane, &self.path, self.mark)
    }
}

/// The panes with a switch under way: two cycles must not interleave.
static RUNNING: Mutex<Vec<String>> = Mutex::new(Vec::new());

struct Running(String);

impl Running {
    fn take(pane: &str) -> Option<Self> {
        let mut running = RUNNING.lock().unwrap_or_else(|e| e.into_inner());
        if running.iter().any(|p| p == pane) {
            return None;
        }
        running.push(pane.to_string());
        Some(Self(pane.to_string()))
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        RUNNING
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|p| *p != self.0);
    }
}

fn refuse(status: StatusCode, reason: &str) -> Response {
    (status, Json(json!({"error": reason}))).into_response()
}

/// Why the agent cannot take Shift-Tab now, from what the registry knows.
fn busy_reason(session: &SessionInfo) -> Option<&'static str> {
    if session.dialog.is_some() {
        return Some("a dialog is open in the terminal");
    }
    match session.state.as_deref() {
        Some("working") => Some("the agent is working; try again when it is idle"),
        Some("waiting" | "error") => Some("the agent is waiting for an answer"),
        _ => None,
    }
}

/// Why it cannot, from the screen itself.
fn screen_reason(text: &str) -> Option<String> {
    if detect_dialog(text).is_some() {
        return Some("a dialog is open in the terminal".into());
    }
    if screen_shows_working(text) {
        return Some("the agent is working; try again when it is idle".into());
    }
    tmux::detect_open_modal_from_capture(text)
        .map(|label| format!("interactive menu open in terminal ({label})"))
}

async fn set_mode(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    Json(req): Json<ModeRequest>,
) -> Response {
    let Some(target) = PermissionMode::parse(req.mode.trim()) else {
        return refuse(
            StatusCode::BAD_REQUEST,
            "unknown mode; one of default, acceptEdits, plan, bypassPermissions, auto",
        );
    };
    let session = match state.hub.find(&id) {
        Some(s) => Some(s),
        None => {
            if !state.hub.rescan().await {
                return refuse(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "session registry unavailable",
                );
            }
            state.hub.find(&id)
        }
    };
    let Some(session) = session else {
        return refuse(StatusCode::NOT_FOUND, "session not found");
    };
    if session.agent == AgentKind::Codex {
        return match crate::codex::set_mode(&session.pane_id, target).await {
            Some(Ok(())) => (StatusCode::OK, Json(json!({"mode": target}))).into_response(),
            Some(Err(why)) => refuse(StatusCode::CONFLICT, &why),
            None => refuse(
                StatusCode::NOT_IMPLEMENTED,
                "not supported without the Codex app-server",
            ),
        };
    }
    if session.agent != AgentKind::Claude {
        return refuse(
            StatusCode::NOT_IMPLEMENTED,
            "only Claude Code and Codex switch their permission mode from here",
        );
    }
    if let Some(why) = busy_reason(&session) {
        return refuse(StatusCode::CONFLICT, why);
    }
    let Some(guard) = Running::take(&session.pane_id) else {
        return refuse(StatusCode::CONFLICT, "a mode switch is already running");
    };
    let pane = session.pane_id.clone();
    let (hub, path) = (state.hub.clone(), session.transcript_path.clone());
    let outcome = tokio::task::spawn_blocking(move || {
        let _guard = guard;
        match tmux::capture_plain(&pane, 60) {
            None => Err(("tmux capture-pane failed".to_string(), None, true)),
            Some(text) => match screen_reason(&text) {
                Some(why) => Err((why, None, false)),
                None => {
                    let mut port = StructuredPort {
                        inner: tmux::PaneModePort(&pane),
                        mark: hub.claude.mode_records(&pane),
                        hub,
                        pane: pane.clone(),
                        path,
                    };
                    cycle_to(&mut port, target).map_err(|e| (e.reason, e.reached, false))
                }
            },
        }
    })
    .await;
    let Ok(outcome) = outcome else {
        return refuse(StatusCode::INTERNAL_SERVER_ERROR, "worker join error");
    };
    let (mode, response) = match outcome {
        Ok(mode) => (
            Some(mode),
            (StatusCode::OK, Json(json!({"mode": mode}))).into_response(),
        ),
        Err((why, reached, internal)) => {
            let status = if internal {
                StatusCode::INTERNAL_SERVER_ERROR
            } else {
                StatusCode::CONFLICT
            };
            (
                reached,
                (status, Json(json!({"error": why, "mode": reached}))).into_response(),
            )
        }
    };
    // The registry would see it on its next poll; clients need not wait
    if let Some(mode) = mode {
        state.hub.set_pane_live(
            &session.pane_id,
            Live {
                permission_mode: Some(mode),
                ..session.live.clone()
            },
        );
    }
    response
}
