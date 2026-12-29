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
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::{get, post};
use serde_json::{Value, json};
use tokio::time::MissedTickBehavior;

use tmux_harness_core::gate::CaptureGate;
use tmux_harness_core::model::{Panel, PanelKind};
use tmux_harness_core::resume;
use tmux_harness_core::tmux::PanelScreen;

use crate::hub::Hub;
use crate::registry::SAFETY_REFRESH;
use crate::server::{AppState, FileQuery, is_pane_id, serve_file};
use crate::tmux;

/// A panel is captured no more often than this, however fast it scrolls.
const MIN_GAP: Duration = Duration::from_millis(500);

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/v1/panels/{pane}/stream", get(stream))
        .route("/v1/panels/{pane}/stop", post(stop))
        .route("/v1/panels/{pane}/close", post(close))
        .route("/v1/panels/{pane}/content", get(content))
}

#[derive(serde::Deserialize)]
struct ContentQuery {
    /// `dark` or `light`: highlight a file panel's text.
    highlight: Option<String>,
}

/// What a diff, image or file panel shows, in the shape of the file endpoints
/// (`GET /v1/panes/{pane}/file`): the text (a diff's unified diff included) or
/// an `imageUrl`. Only the panel's own `src` is read, never a path the client
/// names; a diff must live in the harness's panel directory, since a diff
/// panel is the one whose source the CLI wrote itself. (A file or image panel
/// shows what its agent named, as the file endpoints do for any path.) A log
/// or progress panel has no content (400): its stream and `progress` are the
/// content.
async fn content(
    State(state): State<AppState>,
    AxumPath(pane): AxumPath<String>,
    Query(query): Query<ContentQuery>,
    headers: axum::http::HeaderMap,
) -> Result<Response, (StatusCode, String)> {
    if !is_pane_id(&pane) {
        return Err((StatusCode::BAD_REQUEST, "invalid pane id".into()));
    }
    let panel = find_panel(&state.hub, &pane)
        .await
        .map_err(panel_lookup_error)?;
    let src = panel
        .src
        .clone()
        .ok_or((StatusCode::BAD_REQUEST, "panel has no source".into()))?;
    let path = match panel.kind {
        PanelKind::Diff => confined_diff(&resume::state_dir().join("panels"), &src)?,
        PanelKind::Image | PanelKind::File => src,
        PanelKind::Log | PanelKind::Progress => {
            return Err((StatusCode::BAD_REQUEST, "panel has no content".into()));
        }
    };
    serve_file(
        &state,
        "/",
        FileQuery {
            path,
            raw: false,
            highlight: query.highlight,
        },
        &headers,
    )
}

/// `src` as a path under the panel directory (symlinks and `..` resolved).
fn confined_diff(dir: &std::path::Path, src: &str) -> Result<String, (StatusCode, String)> {
    let dir = std::fs::canonicalize(dir)
        .map_err(|_| (StatusCode::NOT_FOUND, "no panel directory".into()))?;
    let file = std::fs::canonicalize(src)
        .map_err(|_| (StatusCode::NOT_FOUND, "diff file not found".into()))?;
    if !file.starts_with(&dir) {
        return Err((
            StatusCode::FORBIDDEN,
            "diff outside the panel directory".into(),
        ));
    }
    Ok(file.to_string_lossy().into_owned())
}

/// The panel on `pane`: the registry's last listing, else (a panel opened a
/// moment ago) one look at tmux itself. The owner must be a known session.
async fn find_panel(hub: &Arc<Hub>, pane: &str) -> Result<Panel, StatusCode> {
    if let Some(panel) = hub.panel(pane) {
        return Ok(panel);
    }
    if hub.tmux_answer.state() == Some("stale") {
        return Err(StatusCode::SERVICE_UNAVAILABLE);
    }
    let id = pane.to_string();
    let result = tokio::task::spawn_blocking(move || tmux::list_pane_rows(Some(&id)))
        .await
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    let rows = match result {
        Ok(rows) => rows,
        Err(tmux_harness_core::run::TmuxError::NoServer) => return Err(StatusCode::NOT_FOUND),
        Err(_) => return Err(StatusCode::SERVICE_UNAVAILABLE),
    };
    let (owner, panel) =
        tmux::panel_of(rows.first().ok_or(StatusCode::NOT_FOUND)?).ok_or(StatusCode::NOT_FOUND)?;
    hub.sessions()
        .iter()
        .any(|s| s.pane_id == owner)
        .then_some(panel)
        .ok_or(StatusCode::NOT_FOUND)
}

fn panel_lookup_error(status: StatusCode) -> (StatusCode, String) {
    let message = if status == StatusCode::NOT_FOUND {
        "panel not found"
    } else {
        "panel registry unavailable"
    };
    (status, message.into())
}

async fn stream(
    ws: WebSocketUpgrade,
    State(state): State<AppState>,
    AxumPath(pane): AxumPath<String>,
) -> Result<Response, StatusCode> {
    if !is_pane_id(&pane) {
        return Err(StatusCode::BAD_REQUEST);
    }
    if state.hub.tmux_answer.state() == Some("stale") {
        return Err(StatusCode::SERVICE_UNAVAILABLE);
    }
    let panel = find_panel(&state.hub, &pane).await?;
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
    if state.hub.tmux_answer.state() == Some("stale") {
        return Err(panel_lookup_error(StatusCode::SERVICE_UNAVAILABLE));
    }
    let panel = find_panel(&state.hub, &pane)
        .await
        .map_err(panel_lookup_error)?;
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

/// Kills a panel's pane (running or not), the agent's `panel close` from the phone. Only a
/// pane the registry knows as a panel of a known agent; anything else is 404.
async fn close(
    State(state): State<AppState>,
    AxumPath(pane): AxumPath<String>,
) -> Result<StatusCode, (StatusCode, String)> {
    if !is_pane_id(&pane) {
        return Err((StatusCode::BAD_REQUEST, "invalid pane id".into()));
    }
    if state.hub.tmux_answer.state() == Some("stale") {
        return Err(panel_lookup_error(StatusCode::SERVICE_UNAVAILABLE));
    }
    let panel = find_panel(&state.hub, &pane)
        .await
        .map_err(panel_lookup_error)?;
    tokio::task::spawn_blocking(move || tmux::kill_pane(&panel.pane_id))
        .await
        .map_err(|_| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                "worker join error".into(),
            )
        })?
        .map_err(|e| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                tmux_harness_core::run::failed("kill-pane", &e),
            )
        })?;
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
pub(crate) fn update_frame(old: &[String], new: &[String]) -> Option<Value> {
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

async fn capture(
    pane: &str,
    history: usize,
) -> Result<PanelScreen, tmux_harness_core::run::TmuxError> {
    let pane = pane.to_string();
    tokio::task::spawn_blocking(move || tmux::capture_panel(&pane, history))
        .await
        .map_err(|_| {
            tmux_harness_core::run::TmuxError::Failed("panel capture worker failed".into())
        })?
}

/// The history lines a snapshot carries, the newest ones.
const HISTORY_KEEP: usize = 5000;

/// The newest kept history lines that every read reads again. A program that clears the pane and
/// prints as many lines anew (`while :; do clear; ...; done`) leaves the same `history_size`;
/// only the lines tell.
const HISTORY_TAIL: usize = 200;

/// After a clear, how often and how many times to look again until the output is back.
const REDRAW_GAP: Duration = Duration::from_millis(750);
const REDRAW_LOOKS: usize = 4;
/// The kept history may grow to this before the front is cut (with a new
/// snapshot): cutting at every update past [`HISTORY_KEEP`] would send the
/// whole list each time.
const HISTORY_MAX: usize = HISTORY_KEEP + HISTORY_KEEP / 5;

/// What to read of a panel's pane next.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Fetch {
    /// The visible screen only: the history did not move.
    Screen,
    /// The screen and this many new history lines.
    Delta(u32),
    /// All of it again.
    Full,
}

/// What a read turned into.
#[derive(Debug, PartialEq)]
enum Out {
    Snapshot(Vec<String>),
    Update(Value),
    Unchanged,
    /// The read does not fit what was assumed (the pane moved meanwhile):
    /// read it again in full.
    Inconsistent,
}

/// The list a stream shows: the history kept so far, then the screen.
#[derive(Default)]
struct Feed {
    started: bool,
    /// The kept history lines (oldest first).
    history: Vec<String>,
    /// `#{history_size}` as of the last read.
    size: u32,
    /// The full list as the client has it.
    shown: Vec<String>,
}

impl Feed {
    /// What to read, given the history size of the registry's last listing
    /// (`None` before one exists).
    fn plan(&self, listed: Option<u32>) -> Fetch {
        match listed {
            Some(n) if self.started && n == self.size => Fetch::Screen,
            Some(n)
                if self.started
                    && n > self.size
                    && self.history.len() + (n - self.size) as usize <= HISTORY_MAX =>
            {
                Fetch::Delta(n - self.size)
            }
            _ => Fetch::Full,
        }
    }

    /// How many of the kept history lines a read that adds to them reads again.
    fn tail(&self) -> usize {
        self.history.len().min(HISTORY_TAIL)
    }

    /// The history a read has to ask for.
    fn wanted(&self, fetch: Fetch) -> usize {
        match fetch {
            Fetch::Screen => self.tail(),
            Fetch::Delta(d) => self.tail() + d as usize,
            Fetch::Full => HISTORY_KEEP,
        }
    }

    /// The new history lines of a read that asked for the kept tail and `new` more, if the tail
    /// is what was kept.
    fn after_tail(&self, mut history: Vec<String>, new: usize) -> Option<Vec<String>> {
        let tail = self.tail();
        if history.len() != tail + new
            || history[..tail] != self.history[self.history.len() - tail..]
        {
            return None;
        }
        Some(history.split_off(tail))
    }

    /// Whether the pane was cleared since the last read, so that its program may be about to
    /// print all of it again.
    fn cleared(&self, cap: &PanelScreen) -> bool {
        let before = self.size as usize + (self.shown.len() - self.history.len());
        let now = cap.history_size as usize + cap.screen.len();
        self.started && (cap.history_size < self.size || now * 2 < before)
    }

    /// Applies a read made for `fetch`. A new snapshot is the answer when the
    /// history was cleared or shrank, or the front has to be cut; else the
    /// diff of the list by index.
    fn take(&mut self, fetch: Fetch, cap: PanelScreen) -> Out {
        let snapshot = match fetch {
            Fetch::Screen => {
                if cap.history_size != self.size || self.after_tail(cap.history, 0).is_none() {
                    return Out::Inconsistent;
                }
                false
            }
            Fetch::Delta(d) => {
                if cap.history_size != self.size + d {
                    return Out::Inconsistent;
                }
                let Some(new) = self.after_tail(cap.history, d as usize) else {
                    return Out::Inconsistent;
                };
                self.history.extend(new);
                self.size = cap.history_size;
                false
            }
            Fetch::Full => {
                // Only send a full snapshot on first read, when history shrank/cleared,
                // or when history grew past the kept window (shifting indices at the front).
                // A safety refresh when history_size did not move only diffs the lines.
                let snapshot = !self.started
                    || cap.history_size < self.size
                    || (cap.history_size > self.size && cap.history.len() >= HISTORY_KEEP);
                self.history = cap.history;
                self.size = cap.history_size;
                self.started = true;
                snapshot
            }
        };
        let mut list = self.history.clone();
        list.extend(cap.screen);
        if snapshot {
            if self.shown == list && !list.is_empty() {
                return Out::Unchanged;
            }
            self.shown = list.clone();
            return Out::Snapshot(list);
        }
        let out = update_frame(&self.shown, &list).map_or(Out::Unchanged, Out::Update);
        self.shown = list;
        out
    }
}

fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// Reads the pane as `feed` needs (all of it when `full`) and applies it. While its program
/// `running`, a cleared pane is looked at again until its output is back: else each round of a
/// redraw loop shows it empty for a moment.
async fn read(
    feed: &mut Feed,
    pane: &str,
    hub: &Hub,
    full: bool,
    running: bool,
) -> Result<Out, tmux_harness_core::run::TmuxError> {
    let listed = hub.stamp(pane).map(|s| s.history);
    let fetch = if full { Fetch::Full } else { feed.plan(listed) };
    let mut cap = capture(pane, feed.wanted(fetch)).await?;
    if running && feed.cleared(&cap) {
        for _ in 0..REDRAW_LOOKS {
            tokio::time::sleep(REDRAW_GAP).await;
            cap = capture(pane, HISTORY_KEEP).await?;
            if !feed.cleared(&cap) {
                break;
            }
        }
        return Ok(feed.take(Fetch::Full, cap));
    }
    let out = feed.take(fetch, cap);
    if out != Out::Inconsistent || fetch == Fetch::Full {
        return Ok(out);
    }
    Ok(feed.take(Fetch::Full, capture(pane, HISTORY_KEEP).await?))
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

    let mut feed = Feed::default();
    let Ok(Out::Snapshot(lines)) = read(&mut feed, &pane, &hub, true, first.running).await else {
        let _ = socket.send(WsMessage::Close(None)).await;
        return;
    };
    gate.captured(&pane, hub.stamp(&pane).as_ref(), unix_now(), Instant::now());
    let mut last_full = Instant::now();
    let mut panel = first;
    if !send(&mut socket, snapshot_frame(&lines, &panel)).await {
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
                if hub.tmux_answer.state() == Some("stale") {
                    continue;
                }
                let now = match find_panel(&hub, &pane).await {
                    Ok(panel) => panel,
                    Err(StatusCode::NOT_FOUND) => break,
                    Err(_) => continue,
                };
                let status_changed = now.running != panel.running
                    || now.exit_status != panel.exit_status;
                // The last screen of a command that just ended is read even
                // if its stamp says nothing new
                if status_changed {
                    gate.forget(&pane);
                }
                if gate.due(&pane, hub.stamp(&pane).as_ref(), Instant::now()) {
                    // A full read now and then keeps a missed history change from lasting
                    let full = last_full.elapsed() >= SAFETY_REFRESH;
                    let out = match read(&mut feed, &pane, &hub, full, now.running).await {
                        Ok(out) => out,
                        Err(tmux_harness_core::run::TmuxError::NoServer) => break,
                        Err(tmux_harness_core::run::TmuxError::Failed(message)) if message.starts_with("can't find pane: ") => break,
                        Err(_) => continue,
                    };
                    if full {
                        last_full = Instant::now();
                    }
                    gate.captured(&pane, hub.stamp(&pane).as_ref(), unix_now(), Instant::now());
                    let frame = match out {
                        Out::Snapshot(lines) => Some(snapshot_frame(&lines, &now)),
                        Out::Update(frame) => Some(frame),
                        Out::Unchanged | Out::Inconsistent => None,
                    };
                    if let Some(frame) = frame
                        && !send(&mut socket, frame).await
                    {
                        return;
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

    #[test]
    fn a_diff_must_live_in_the_panel_directory() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("panels");
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(dir.join("a.diff"), "x").unwrap();
        std::fs::write(tmp.path().join("secret"), "x").unwrap();
        let ok = |p: &std::path::Path| confined_diff(&dir, &p.to_string_lossy());
        assert!(ok(&dir.join("a.diff")).is_ok());
        assert_eq!(
            ok(&tmp.path().join("secret")).unwrap_err().0,
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            ok(&dir.join("../secret")).unwrap_err().0,
            StatusCode::FORBIDDEN
        );
        std::os::unix::fs::symlink(tmp.path().join("secret"), dir.join("l.diff")).unwrap();
        assert_eq!(
            ok(&dir.join("l.diff")).unwrap_err().0,
            StatusCode::FORBIDDEN
        );
        assert_eq!(ok(&dir.join("nope")).unwrap_err().0, StatusCode::NOT_FOUND);
    }

    fn lines(l: &[&str]) -> Vec<String> {
        l.iter().map(|s| s.to_string()).collect()
    }

    fn panel(running: bool, status: Option<i32>) -> Panel {
        Panel {
            pane_id: "%7".into(),
            title: "t".into(),
            running,
            exit_status: status,
            ..Default::default()
        }
    }

    fn cap(size: u32, history: &[&str], screen: &[&str]) -> PanelScreen {
        PanelScreen {
            history_size: size,
            history: lines(history),
            screen: lines(screen),
        }
    }

    fn started(history: &[&str], screen: &[&str]) -> Feed {
        let mut feed = Feed::default();
        let out = feed.take(Fetch::Full, cap(history.len() as u32, history, screen));
        assert!(matches!(out, Out::Snapshot(_)));
        feed
    }

    #[test]
    fn the_first_read_is_a_snapshot_with_the_history_first() {
        let mut feed = Feed::default();
        assert_eq!(feed.plan(Some(2)), Fetch::Full);
        let out = feed.take(Fetch::Full, cap(2, &["h1", "h2"], &["s1", "s2"]));
        assert_eq!(out, Out::Snapshot(lines(&["h1", "h2", "s1", "s2"])));
    }

    #[test]
    fn lines_that_scrolled_into_history_are_appended_and_only_new_ones_sent() {
        let mut feed = started(&["h1", "h2"], &["s1", "s2"]);
        // Nothing moved in the history: the screen alone is read
        assert_eq!(feed.plan(Some(2)), Fetch::Screen);
        assert_eq!(
            feed.take(Fetch::Screen, cap(2, &["h1", "h2"], &["s1", "s2", "s3"])),
            Out::Update(json!({"type":"update","count":5,"changes":[[4,"s3"]]}))
        );
        // One line scrolled off: history +1, the screen is the same list shifted
        assert_eq!(feed.plan(Some(3)), Fetch::Delta(1));
        let out = feed.take(
            Fetch::Delta(1),
            cap(3, &["h1", "h2", "s1"], &["s2", "s3", "s4"]),
        );
        assert_eq!(
            out,
            Out::Update(json!({"type":"update","count":6,"changes":[[5,"s4"]]}))
        );
        assert_eq!(feed.history, lines(&["h1", "h2", "s1"]));
        // The same read again changes nothing
        assert_eq!(
            feed.take(
                Fetch::Screen,
                cap(3, &["h1", "h2", "s1"], &["s2", "s3", "s4"])
            ),
            Out::Unchanged
        );
    }

    #[test]
    fn a_cleared_history_is_a_new_snapshot() {
        let mut feed = started(&["h1", "h2", "h3"], &["s1"]);
        assert_eq!(feed.plan(Some(0)), Fetch::Full);
        let out = feed.take(Fetch::Full, cap(0, &[], &["new"]));
        assert_eq!(out, Out::Snapshot(lines(&["new"])));
        assert!(feed.history.is_empty());
    }

    #[test]
    fn output_that_is_cleared_and_printed_again_at_the_same_length_is_seen() {
        let mut feed = started(&["== a", "1m"], &["== b", "1m"]);
        assert_eq!(feed.plan(Some(2)), Fetch::Screen);
        let again = cap(2, &["== a", "2m"], &["== b", "2m"]);
        assert!(!feed.cleared(&again));
        assert_eq!(feed.take(Fetch::Screen, again.clone()), Out::Inconsistent);
        assert_eq!(
            feed.take(Fetch::Full, again),
            Out::Update(json!({"type":"update","count":4,"changes":[[1,"2m"],[3,"2m"]]}))
        );
        // Longer than before
        assert_eq!(
            feed.take(Fetch::Delta(1), cap(3, &["== a", "3m", "3m"], &["== b"])),
            Out::Inconsistent
        );
    }

    #[test]
    fn a_pane_in_the_middle_of_a_redraw_is_known() {
        let feed = started(&["h1", "h2"], &["s1", "s2"]);
        assert!(feed.cleared(&cap(0, &[], &["h1"])));
        assert!(!feed.cleared(&cap(2, &["h1", "h2"], &["s1"])));
        // Nothing was in the history: the screen got empty
        let feed = started(&[], &["s1", "s2", "s3"]);
        assert!(feed.cleared(&cap(0, &[], &["s1"])));
        assert!(!feed.cleared(&cap(0, &[], &["s1", "s2"])));
        assert!(!Feed::default().cleared(&cap(0, &[], &[])));
    }

    #[test]
    fn only_the_end_of_a_long_history_is_read_again() {
        let all: Vec<String> = (0..1000).map(|i| format!("h{i}")).collect();
        let mut feed = Feed::default();
        let read = |history: &[String]| PanelScreen {
            history_size: 1000,
            history: history.to_vec(),
            screen: lines(&["s"]),
        };
        feed.take(Fetch::Full, read(&all));
        assert_eq!(feed.wanted(Fetch::Screen), HISTORY_TAIL);
        assert_eq!(feed.wanted(Fetch::Delta(3)), HISTORY_TAIL + 3);
        let end = read(&all[1000 - HISTORY_TAIL..]);
        assert_eq!(feed.take(Fetch::Screen, end), Out::Unchanged);
        assert_eq!(feed.history.len(), 1000);
    }

    #[test]
    fn a_read_that_does_not_fit_is_asked_again_in_full() {
        let mut feed = started(&["h1"], &["s1"]);
        // The listing said +1 but the pane moved on by 3
        assert_eq!(
            feed.take(Fetch::Delta(1), cap(4, &["a"], &["s"])),
            Out::Inconsistent
        );
        assert_eq!(
            feed.take(Fetch::Screen, cap(2, &[], &["s"])),
            Out::Inconsistent
        );
        assert_eq!(feed.history, lines(&["h1"]), "nothing was applied");
    }

    #[test]
    fn the_front_is_cut_only_with_a_new_snapshot_and_not_at_every_line() {
        let big: Vec<String> = (0..HISTORY_KEEP).map(|i| format!("h{i}")).collect();
        let mut feed = Feed::default();
        let out = feed.take(
            Fetch::Full,
            PanelScreen {
                history_size: HISTORY_KEEP as u32,
                history: big,
                screen: lines(&["s"]),
            },
        );
        assert!(matches!(out, Out::Snapshot(_)));
        // Some growth still fits: appended, no snapshot
        assert_eq!(feed.plan(Some(HISTORY_KEEP as u32 + 10)), Fetch::Delta(10));
        // Past the maximum: read again (and snapshot)
        let over = (HISTORY_MAX + 1) as u32;
        assert_eq!(feed.plan(Some(over)), Fetch::Full);
    }

    #[test]
    fn safety_refresh_with_full_history_does_not_resend_snapshot() {
        let big: Vec<String> = (0..HISTORY_KEEP).map(|i| format!("h{i}")).collect();
        let mut feed = Feed::default();
        let out = feed.take(
            Fetch::Full,
            PanelScreen {
                history_size: HISTORY_KEEP as u32,
                history: big.clone(),
                screen: lines(&["s1"]),
            },
        );
        assert!(matches!(out, Out::Snapshot(_)));
        // Safety refresh when nothing changed: no snapshot, no update
        assert_eq!(
            feed.take(
                Fetch::Full,
                PanelScreen {
                    history_size: HISTORY_KEEP as u32,
                    history: big.clone(),
                    screen: lines(&["s1"]),
                },
            ),
            Out::Unchanged
        );
        // Safety refresh when only the screen changed: diff update, not a 5,000-line snapshot
        let out = feed.take(
            Fetch::Full,
            PanelScreen {
                history_size: HISTORY_KEEP as u32,
                history: big,
                screen: lines(&["s2"]),
            },
        );
        assert_eq!(
            out,
            Out::Update(json!({
                "type": "update",
                "count": HISTORY_KEEP + 1,
                "changes": [[HISTORY_KEEP, "s2"]],
            }))
        );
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
            "i=1; while [ $i -le 20 ]; do echo line$i; i=$((i+1)); done; read x; echo two; sleep 60",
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
            tmux_session_name: name.clone(),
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
            process: None,
        };
        hub.replace_sessions(vec![session.clone()]);
        // Let the command print all its lines, however busy the machine is
        for _ in 0..100 {
            if tmux(&["capture-pane", "-p", "-t", &panel]).contains("line20") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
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
        // 20 lines in a pane of a few rows: the ones that scrolled off are in it
        let all = snap["lines"].as_array().unwrap();
        assert_eq!(all.len(), 20, "{snap}");
        assert_eq!(all[0], "line1");
        assert_eq!(all[19], "line20");
        assert_eq!(snap["running"], true);
        assert!(snap["exitStatus"].is_null());
        assert!(hub.panel_streams_open());

        // New output arrives as the changed lines
        tmux(&["send-keys", "-t", &panel, "go", "Enter"]);
        tokio::time::sleep(Duration::from_millis(1200)).await;
        poll(&hub, &session);
        let update = frame(&mut client).await.unwrap();
        assert_eq!(update["type"], "update");
        // The typed "go" and "two" are appended; nothing before them is resent
        assert_eq!(update["count"], 22, "{update}");
        let changes = update["changes"].as_array().unwrap();
        assert!(
            changes.iter().any(|c| c[0] == 21 && c[1] == "two"),
            "{update}"
        );
        assert!(
            changes.iter().all(|c| c[0].as_u64().unwrap() >= 20),
            "{update}"
        );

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
