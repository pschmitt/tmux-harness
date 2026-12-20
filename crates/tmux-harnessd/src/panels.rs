//! Panels: the panes an agent opened next to its own to show the user
//! something live (see `docs/design.md`, "Panels").
//!
//! `GET /v1/panels/{pane}/stream` is a WebSocket with the pane's visible lines
//! and colours: a `snapshot` on open, then `update` frames with the lines that
//! changed and `status` frames when the command ends. `POST
//! /v1/panels/{pane}/stop` sends Ctrl-C to that pane. Which panes are panels
//! (and their status) is the registry's business (`Hub::panel`); this module
//! reads a pane's content, and only while a stream is open, gated by the
//! pane's activity stamp like every other capture.

use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::Router;
use axum::extract::ws::{Message as WsMessage, WebSocket, WebSocketUpgrade};
use axum::extract::{Path as AxumPath, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::{get, post};
use serde_json::{Value, json};
use tokio::time::MissedTickBehavior;

use tmux_harness_core::gate::CaptureGate;
use tmux_harness_core::model::Panel;

use crate::hub::Hub;
use crate::registry::SAFETY_REFRESH;
use crate::server::{AppState, is_pane_id};
use crate::tmux;

/// A panel is captured no more often than this, however fast it scrolls.
const MIN_GAP: Duration = Duration::from_millis(500);

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/v1/panels/{pane}/stream", get(stream))
        .route("/v1/panels/{pane}/stop", post(stop))
}

/// The panel on `pane`: the registry's last listing, else (a panel opened a
/// moment ago) one look at tmux itself. The owner must be a known session.
async fn find_panel(hub: &Arc<Hub>, pane: &str) -> Option<Panel> {
    if let Some(panel) = hub.panel(pane) {
        return Some(panel);
    }
    let id = pane.to_string();
    let rows = tokio::task::spawn_blocking(move || tmux::list_pane_rows(Some(&id)))
        .await
        .ok()??;
    let (owner, panel) = tmux::panel_of(rows.first()?)?;
    hub.sessions()
        .iter()
        .any(|s| s.pane_id == owner)
        .then_some(panel)
}

async fn stream(
    ws: WebSocketUpgrade,
    State(state): State<AppState>,
    AxumPath(pane): AxumPath<String>,
) -> Result<Response, StatusCode> {
    if !is_pane_id(&pane) {
        return Err(StatusCode::BAD_REQUEST);
    }
    let panel = find_panel(&state.hub, &pane)
        .await
        .ok_or(StatusCode::NOT_FOUND)?;
    let hub = state.hub.clone();
    Ok(ws.on_upgrade(move |socket| serve(socket, hub, panel)))
}

async fn stop(
    State(state): State<AppState>,
    AxumPath(pane): AxumPath<String>,
) -> Result<StatusCode, (StatusCode, String)> {
    if !is_pane_id(&pane) {
        return Err((StatusCode::BAD_REQUEST, "invalid pane id".into()));
    }
    let panel = find_panel(&state.hub, &pane)
        .await
        .ok_or((StatusCode::NOT_FOUND, "panel not found".into()))?;
    if panel.running {
        tokio::task::spawn_blocking(move || tmux::send_interrupt(&panel.pane_id))
            .await
            .map_err(|_| {
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "worker join error".into(),
                )
            })?
            .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;
    }
    Ok(StatusCode::NO_CONTENT)
}

/// The frame a stream opens with.
fn snapshot_frame(lines: &[String], panel: &Panel) -> Value {
    json!({
        "type": "snapshot",
        "lines": lines,
        "running": panel.running,
        "exitStatus": panel.exit_status,
    })
}

/// The frame for the lines that changed since the last one sent, if any.
fn update_frame(old: &[String], new: &[String]) -> Option<Value> {
    let (count, changes) = tmux::diff_lines(old, new)?;
    let changes: Vec<Value> = changes
        .into_iter()
        .map(|(index, line)| json!([index, line]))
        .collect();
    Some(json!({"type": "update", "count": count, "changes": changes}))
}

fn status_frame(panel: &Panel) -> Value {
    json!({
        "type": "status",
        "running": panel.running,
        "exitStatus": panel.exit_status,
    })
}

async fn send(socket: &mut WebSocket, frame: Value) -> bool {
    socket
        .send(WsMessage::Text(frame.to_string().into()))
        .await
        .is_ok()
}

async fn capture(pane: &str) -> Option<Vec<String>> {
    let pane = pane.to_string();
    tokio::task::spawn_blocking(move || tmux::capture_visible_lines(&pane))
        .await
        .ok()
        .flatten()
}

fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// One open stream. It wakes when the registry publishes the stamps of a
/// listing (every 2 to 5 s, whether or not a stream is open) and captures the
/// pane only when its stamp says the screen changed; nothing runs between
/// two listings. The registry lists at its normal pace while a stream is open
/// (`Hub::panel_stream`).
async fn serve(mut socket: WebSocket, hub: Arc<Hub>, first: Panel) {
    let _open = hub.panel_stream();
    let pane = first.pane_id.clone();
    let mut stamps = hub.subscribe_stamps();
    let mut gate = CaptureGate::new(SAFETY_REFRESH).with_min_gap(MIN_GAP);

    let Some(mut shown) = capture(&pane).await else {
        let _ = socket.send(WsMessage::Close(None)).await;
        return;
    };
    gate.captured(&pane, hub.stamp(&pane).as_ref(), unix_now(), Instant::now());
    let mut panel = first;
    if !send(&mut socket, snapshot_frame(&shown, &panel)).await {
        return;
    }

    let mut ping = tokio::time::interval(Duration::from_secs(20));
    ping.set_missed_tick_behavior(MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            changed = stamps.changed() => {
                if changed.is_err() {
                    break;
                }
                let Some(now) = find_panel(&hub, &pane).await else {
                    // The pane is gone, or no longer a panel
                    break;
                };
                let status_changed = now.running != panel.running
                    || now.exit_status != panel.exit_status;
                // The last screen of a command that just ended is read even
                // if its stamp says nothing new
                if status_changed {
                    gate.forget(&pane);
                }
                if gate.due(&pane, hub.stamp(&pane).as_ref(), Instant::now()) {
                    let Some(lines) = capture(&pane).await else {
                        break;
                    };
                    gate.captured(&pane, hub.stamp(&pane).as_ref(), unix_now(), Instant::now());
                    if let Some(frame) = update_frame(&shown, &lines) {
                        if !send(&mut socket, frame).await {
                            return;
                        }
                        shown = lines;
                    }
                }
                if status_changed {
                    if !send(&mut socket, status_frame(&now)).await {
                        return;
                    }
                    panel = now;
                }
            }
            incoming = socket.recv() => {
                match incoming {
                    None | Some(Err(_) | Ok(WsMessage::Close(_))) => return,
                    Some(Ok(_)) => {}
                }
            }
            _ = ping.tick() => {
                if socket.send(WsMessage::Ping(Default::default())).await.is_err() {
                    return;
                }
            }
        }
    }
    let _ = socket.send(WsMessage::Close(None)).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(l: &[&str]) -> Vec<String> {
        l.iter().map(|s| s.to_string()).collect()
    }

    fn panel(running: bool, status: Option<i32>) -> Panel {
        Panel {
            pane_id: "%7".into(),
            title: "t".into(),
            running,
            exit_status: status,
        }
    }

    #[test]
    fn frames_have_the_wire_shape() {
        assert_eq!(
            snapshot_frame(&lines(&["a", "b"]), &panel(true, None)),
            json!({"type":"snapshot","lines":["a","b"],"running":true,"exitStatus":null})
        );
        assert_eq!(
            status_frame(&panel(false, Some(3))),
            json!({"type":"status","running":false,"exitStatus":3})
        );
        assert_eq!(
            update_frame(&lines(&["a", "b"]), &lines(&["a", "c", "d"])),
            Some(json!({"type":"update","count":3,"changes":[[1,"c"],[2,"d"]]}))
        );
        assert_eq!(update_frame(&lines(&["a"]), &lines(&["a"])), None);
    }

    use std::path::Path;
    use std::process::{Command, Stdio};

    use futures_util::StreamExt;
    use tokio::net::{UnixListener, UnixStream};
    use tokio_tungstenite::tungstenite::Message;

    use crate::followers::{Followers, PaneWatchers, isolate_tmux};
    use crate::images::ImageStore;
    use crate::model::{AgentKind, SessionInfo};
    use crate::server::UsageCache;

    /// `tmux` against the test's private server directory (`isolate_tmux`).
    /// The stdio is null: a server started by the call would keep the pipes
    /// of `output()` open.
    fn tmux(args: &[&str]) -> String {
        let file = std::env::temp_dir().join(format!("panels-out-{}", std::process::id()));
        let status = Command::new("tmux")
            .args(args)
            .env("SHELL", "/bin/sh")
            .env_remove("TMUX")
            .stdin(Stdio::null())
            .stdout(std::fs::File::create(&file).unwrap())
            .stderr(Stdio::null())
            .status()
            .unwrap();
        assert!(status.success(), "tmux {args:?}");
        std::fs::read_to_string(&file).unwrap().trim().to_string()
    }

    type Client = tokio_tungstenite::WebSocketStream<UnixStream>;

    async fn frame(client: &mut Client) -> Option<Value> {
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                match client.next().await? {
                    Ok(Message::Text(t)) => return serde_json::from_str(&t).ok(),
                    Ok(Message::Close(_)) | Err(_) => return None,
                    Ok(_) => continue,
                }
            }
        })
        .await
        .expect("no frame within 5 s")
    }

    /// What the registry does on a poll: list, find the panels, publish the stamps.
    fn poll(hub: &Hub, agent: &SessionInfo) {
        let rows = tmux::list_pane_rows(None).unwrap();
        hub.set_panels(crate::registry::session_panels(
            &rows,
            std::slice::from_ref(agent),
        ));
        hub.publish_stamps(rows.iter().map(|r| (r.pane_id.clone(), r.stamp)).collect());
    }

    #[tokio::test]
    async fn streams_a_panel_from_a_real_tmux_and_stops_it() {
        isolate_tmux();
        let dir = tempfile::tempdir().unwrap();
        let name = format!("panels-{}", std::process::id());
        let agent = tmux(&[
            "new-session",
            "-d",
            "-s",
            &name,
            "-x",
            "60",
            "-y",
            "10",
            "-P",
            "-F",
            "#{pane_id}",
            "sleep 60",
        ]);
        let panel = tmux(&[
            "split-window",
            "-d",
            "-v",
            "-t",
            &agent,
            "-P",
            "-F",
            "#{pane_id}",
            "echo one; read x; echo two; sleep 60",
        ]);
        tmux(&["set-option", "-p", "-t", &panel, "@follow_owner", &agent]);
        tmux(&["set-option", "-p", "-t", &panel, "remain-on-exit", "on"]);
        tmux(&["select-pane", "-t", &panel, "-T", "follow: demo"]);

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
        let session = SessionInfo {
            id: "claude:s1".into(),
            agent: AgentKind::Claude,
            tmux_session: name.clone(),
            window_id: "@0".into(),
            window_index: 0,
            window_name: "w".into(),
            pane_id: agent.clone(),
            cwd: "/".into(),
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
        };
        hub.replace_sessions(vec![session.clone()]);
        // Let the command print its first line
        tokio::time::sleep(Duration::from_millis(500)).await;
        poll(&hub, &session);

        let sock = dir.path().join("p.sock");
        let listener = UnixListener::bind(&sock).unwrap();
        let app = routes().with_state(state);
        tokio::spawn(async move { axum::serve(listener, app).await });
        let encoded = panel.replace('%', "%25");

        // Not a panel: 404, whatever the route
        let status = http(
            &sock,
            "POST",
            &format!("/v1/panels/{}/stop", agent.replace('%', "%25")),
        )
        .await;
        assert!(status.contains(" 404 "), "{status}");

        assert!(
            hub.panel(&panel).is_some(),
            "no panel {panel} of {agent}: {}",
            tmux(&[
                "list-panes",
                "-a",
                "-F",
                "#{pane_id} #{pane_pid} #{pane_dead} #{@follow_owner} #{pane_title}"
            ])
        );
        let stream = UnixStream::connect(&sock).await.unwrap();
        let url = format!("ws://localhost/v1/panels/{encoded}/stream");
        let mut client = tokio_tungstenite::client_async(url, stream)
            .await
            .unwrap()
            .0;
        let snap = frame(&mut client).await.unwrap();
        assert_eq!(snap["type"], "snapshot");
        assert_eq!(snap["lines"], json!(["one"]));
        assert_eq!(snap["running"], true);
        assert!(snap["exitStatus"].is_null());
        assert!(hub.panel_streams_open());

        // New output arrives as the changed lines
        tmux(&["send-keys", "-t", &panel, "go", "Enter"]);
        tokio::time::sleep(Duration::from_millis(1200)).await;
        poll(&hub, &session);
        let update = frame(&mut client).await.unwrap();
        assert_eq!(update["type"], "update");
        assert_eq!(update["count"], 3);
        let changes = update["changes"].as_array().unwrap();
        assert!(changes.iter().any(|c| c[1] == "two"), "{update}");

        // Stop sends Ctrl-C: the command ends, the pane stays, the status follows
        let status = http(&sock, "POST", &format!("/v1/panels/{encoded}/stop")).await;
        assert!(status.contains(" 204 "), "{status}");
        let mut got_status = None;
        for _ in 0..20 {
            tokio::time::sleep(Duration::from_millis(250)).await;
            poll(&hub, &session);
            if hub.panel(&panel).is_some_and(|p| !p.running) {
                break;
            }
        }
        while let Some(f) = frame(&mut client).await {
            if f["type"] == "status" {
                got_status = Some(f);
                break;
            }
        }
        let got = got_status.expect("no status frame");
        assert_eq!(got["running"], false);
        // Killed by the signal: no status to report
        assert!(got["exitStatus"].is_null(), "{got}");

        // The pane goes away: the socket closes
        tmux(&["kill-pane", "-t", &panel]);
        poll(&hub, &session);
        assert!(frame(&mut client).await.is_none());
        drop(client);
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(!hub.panel_streams_open());
        tmux(&["kill-session", "-t", &name]);
    }

    /// A bare HTTP request over the Unix socket; the status line comes back.
    async fn http(sock: &Path, method: &str, path: &str) -> String {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let mut stream = UnixStream::connect(sock).await.unwrap();
        stream
            .write_all(
                format!("{method} {path} HTTP/1.1\r\nHost: x\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                    .as_bytes(),
            )
            .await
            .unwrap();
        let mut out = String::new();
        stream.read_to_string(&mut out).await.unwrap();
        out.lines().next().unwrap_or_default().to_string()
    }
}
