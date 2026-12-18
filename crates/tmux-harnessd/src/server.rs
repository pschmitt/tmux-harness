use std::collections::HashMap;
use std::convert::Infallible;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::body::Bytes;
use axum::extract::ws::{Message as WsMessage, WebSocket, WebSocketUpgrade};
use axum::extract::{Path as AxumPath, Query, Request, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use notify::{EventKind, RecursiveMode, Watcher};
use serde::Deserialize;
use tokio::sync::mpsc;
use tokio::time::MissedTickBehavior;
use tokio_stream::wrappers::ReceiverStream;

use crate::images::ImageStore;
use crate::model::{
    AgentUsage, CreateSessionRequest, DirEntryInfo, DirsResponse, HealthResponse, MessagesResponse,
    RespondRequest, SendRequest, SessionInfo, SessionsResponse, UploadResponse, UsageResponse,
};
use crate::tmux;
use crate::transcript::TranscriptParser;

#[derive(Clone)]
pub struct AppState {
    pub host: String,
    pub token: Option<Arc<String>>,
    pub images: ImageStore,
    pub usage_cache: Arc<Mutex<UsageCache>>,
}

#[derive(Default)]
pub struct CustomUsageEntry {
    pub usage: Option<AgentUsage>,
    pub fetched_at: Option<Instant>,
}

#[derive(Default)]
pub struct UsageCache {
    pub fetched_at: Option<Instant>,
    pub refreshing: bool,
    pub items: Vec<AgentUsage>,
    pub custom: HashMap<String, CustomUsageEntry>,
}

pub fn router(state: AppState) -> Router {
    // Warm usage cache asynchronously on startup so the first UI open is instant.
    trigger_usage_refresh(state.usage_cache.clone());

    let authed = Router::new()
        .route("/v1/sessions", get(list_sessions))
        .route("/v1/sessions/new", post(create_session))
        .route("/v1/dirs", get(list_dirs))
        .route("/v1/usage", get(get_usage).post(post_usage))
        .route("/v1/locate", get(locate_session))
        .route("/v1/sessions/{id}/messages", get(get_messages))
        .route("/v1/sessions/{id}/events", get(stream_events))
        .route("/v1/sessions/{id}/ws", get(ws_session))
        .route("/v1/sessions/{id}/send", post(send_message))
        .route("/v1/sessions/{id}/upload", post(upload_image))
        .route("/v1/sessions/{id}/respond", post(respond_session))
        .route("/v1/sessions/{id}/focus", post(focus_session))
        .route("/v1/sessions/{id}/file", get(get_session_file))
        .route("/v1/images/{id}", get(get_image))
        .layer(middleware::from_fn_with_state(state.clone(), require_auth));

    Router::new()
        .route("/v1/health", get(health))
        .merge(authed)
        .with_state(state)
}

async fn require_auth(
    State(state): State<AppState>,
    req: Request,
    next: Next,
) -> Result<Response, StatusCode> {
    if let Some(expected) = &state.token {
        let provided = req
            .headers()
            .get(header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.strip_prefix("Bearer "));
        if provided != Some(expected.as_str()) {
            return Err(StatusCode::UNAUTHORIZED);
        }
    }
    Ok(next.run(req).await)
}

async fn health(State(state): State<AppState>) -> Json<HealthResponse> {
    Json(HealthResponse {
        ok: true,
        host: state.host,
        version: env!("CARGO_PKG_VERSION"),
    })
}

#[derive(Deserialize, Default)]
struct SessionsQuery {
    #[serde(default)]
    summary: Option<String>,
}

async fn list_sessions(
    State(state): State<AppState>,
    Query(query): Query<SessionsQuery>,
) -> Json<SessionsResponse> {
    let images = state.images.clone();
    let want_summary = matches!(
        query.summary.as_deref().map(str::trim),
        Some("1" | "true" | "yes")
    );
    let sessions = tokio::task::spawn_blocking(move || {
        let mut sessions = tmux::discover_sessions();
        if want_summary {
            for session in &mut sessions {
                crate::transcript::summarize_session(session, &images);
            }
        }
        sessions
    })
    .await
    .unwrap_or_default();
    Json(SessionsResponse {
        host: state.host,
        sessions,
    })
}

async fn create_session(
    Json(req): Json<CreateSessionRequest>,
) -> Result<Json<SessionInfo>, (StatusCode, String)> {
    let session = tokio::task::spawn_blocking(move || {
        tmux::create_session(
            req.agent,
            req.command.as_deref(),
            req.cwd.as_deref(),
            req.tmux_session.as_deref(),
            req.window_name.as_deref(),
        )
    })
    .await
    .map_err(|_| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            "worker join error".into(),
        )
    })?
    .map_err(|e| (StatusCode::BAD_REQUEST, e))?;
    Ok(Json(session))
}

#[derive(Deserialize, Default)]
struct DirsQuery {
    #[serde(default)]
    path: Option<String>,
    #[serde(default)]
    q: Option<String>,
}

async fn list_dirs(
    Query(query): Query<DirsQuery>,
) -> Result<Json<DirsResponse>, (StatusCode, String)> {
    let raw_path = query.path;
    let filter = query.q.unwrap_or_default().trim().to_lowercase();
    let resp = tokio::task::spawn_blocking(move || {
        let home = std::env::var("HOME").unwrap_or_else(|_| "/tmp".into());
        let resolved = match raw_path.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            Some("~") => PathBuf::from(&home),
            Some(p) if p.starts_with("~/") => PathBuf::from(format!("{home}/{}", &p[2..])),
            Some(p) => PathBuf::from(p),
            None => PathBuf::from(&home),
        };
        let target = if resolved.is_dir() {
            resolved
        } else {
            PathBuf::from(&home)
        };
        let canonical = std::fs::canonicalize(&target).unwrap_or(target);
        let current = canonical.to_string_lossy().into_owned();
        let display_path = if current == home {
            "~".to_string()
        } else if let Some(rest) = current.strip_prefix(&format!("{home}/")) {
            format!("~/{rest}")
        } else {
            current.clone()
        };
        let parent = canonical
            .parent()
            .map(|p| p.to_string_lossy().into_owned())
            .filter(|p| p != &current);

        let mut entries = Vec::new();
        if let Ok(rd) = std::fs::read_dir(&canonical) {
            for entry in rd.flatten() {
                let p = entry.path();
                if !p.is_dir() {
                    continue;
                }
                let name = entry.file_name().to_string_lossy().into_owned();
                if name.starts_with('.') && filter.is_empty() {
                    continue;
                }
                if !filter.is_empty() && !name.to_lowercase().contains(&filter) {
                    continue;
                }
                let is_git_repo = p.join(".git").exists()
                    || p.join("HEAD").is_file() && p.join("objects").is_dir();
                entries.push(DirEntryInfo {
                    name,
                    path: p.to_string_lossy().into_owned(),
                    is_git_repo,
                });
            }
        }
        entries.sort_by(|a, b| {
            b.is_git_repo
                .cmp(&a.is_git_repo)
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
        });
        entries.truncate(120);
        DirsResponse {
            current,
            display_path,
            parent,
            entries,
        }
    })
    .await
    .map_err(|_| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            "worker join error".into(),
        )
    })?;
    Ok(Json(resp))
}

async fn get_usage(State(state): State<AppState>) -> Json<UsageResponse> {
    let (items, stale) = {
        let guard = state.usage_cache.lock().unwrap();
        let stale = guard
            .fetched_at
            .is_none_or(|t| t.elapsed() >= Duration::from_secs(180));
        (guard.items.clone(), stale)
    };
    if stale {
        trigger_usage_refresh(state.usage_cache.clone());
    }
    Json(UsageResponse { usage: items })
}

#[derive(Deserialize)]
struct UsageRequest {
    #[serde(default)]
    commands: HashMap<String, String>,
}

async fn post_usage(
    State(state): State<AppState>,
    Json(req): Json<UsageRequest>,
) -> Json<UsageResponse> {
    let base = get_usage(State(state.clone())).await.0.usage;
    if req.commands.is_empty() {
        return Json(UsageResponse { usage: base });
    }
    let mut by_id: HashMap<String, AgentUsage> =
        base.into_iter().map(|u| (u.agent_id.clone(), u)).collect();

    let mut to_run: Vec<(String, String)> = Vec::new();
    {
        let guard = state.usage_cache.lock().unwrap();
        for (agent_id, cmd) in &req.commands {
            let trimmed = cmd.trim();
            if trimmed.is_empty() {
                continue;
            }
            let cache_key = format!("{agent_id}\0{trimmed}");
            if let Some(entry) = guard.custom.get(&cache_key) {
                if entry
                    .fetched_at
                    .is_some_and(|t| t.elapsed() < Duration::from_secs(180))
                {
                    if let Some(u) = &entry.usage {
                        by_id.insert(agent_id.clone(), u.clone());
                    }
                    continue;
                }
            }
            to_run.push((agent_id.clone(), trimmed.to_string()));
        }
    }

    if !to_run.is_empty() {
        let fetched = tokio::task::spawn_blocking(move || {
            to_run
                .into_iter()
                .map(|(agent_id, cmd)| {
                    let parsed = run_custom_usage_command(&agent_id, &cmd);
                    (agent_id, cmd, parsed)
                })
                .collect::<Vec<_>>()
        })
        .await
        .unwrap_or_default();

        let mut guard = state.usage_cache.lock().unwrap();
        let now = Instant::now();
        for (agent_id, cmd, parsed) in fetched {
            let cache_key = format!("{agent_id}\0{cmd}");
            if let Some(u) = parsed.clone() {
                by_id.insert(agent_id, u);
            }
            guard.custom.insert(
                cache_key,
                CustomUsageEntry {
                    usage: parsed,
                    fetched_at: Some(now),
                },
            );
        }
    }

    Json(UsageResponse {
        usage: by_id.into_values().collect(),
    })
}

fn trigger_usage_refresh(cache: Arc<Mutex<UsageCache>>) {
    {
        let mut guard = cache.lock().unwrap();
        if guard.refreshing {
            return;
        }
        guard.refreshing = true;
    }
    tokio::spawn(async move {
        let fetched = tokio::task::spawn_blocking(fetch_builtin_usage)
            .await
            .unwrap_or_default();
        let mut guard = cache.lock().unwrap();
        if !fetched.is_empty() {
            guard.items = fetched;
        }
        guard.fetched_at = Some(Instant::now());
        guard.refreshing = false;
    });
}

fn fetch_builtin_usage() -> Vec<AgentUsage> {
    let (codexbar_items, agy_item) = std::thread::scope(|s| {
        let cb = s.spawn(fetch_codexbar_usage);
        let ag = s.spawn(fetch_agy_usage);
        (cb.join().unwrap_or_default(), ag.join().ok().flatten())
    });
    let mut by_id: HashMap<String, AgentUsage> = HashMap::new();
    for item in codexbar_items {
        by_id.insert(item.agent_id.clone(), item);
    }
    if let Some(agy) = agy_item {
        by_id.insert(agy.agent_id.clone(), agy);
    }
    by_id.into_values().collect()
}

fn fetch_agy_usage() -> Option<AgentUsage> {
    let output = std::process::Command::new("agy")
        .args(["usage", "--json"])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let val = serde_json::from_slice::<serde_json::Value>(&output.stdout).ok()?;
    parse_agy_usage_json("agy", &val)
}

fn parse_agy_usage_json(agent_id: &str, val: &serde_json::Value) -> Option<AgentUsage> {
    let groups = val
        .get("command")
        .and_then(|c| c.get("data"))
        .and_then(|d| d.get("groups"))
        .and_then(|g| g.as_array())?;
    let group = groups
        .iter()
        .find(|g| {
            g.get("name")
                .and_then(|n| n.as_str())
                .is_some_and(|n| n.to_lowercase().contains("gemini"))
        })
        .or_else(|| groups.first())?;
    let buckets = group.get("buckets").and_then(|b| b.as_array())?;
    let mut primary: Option<u32> = None;
    let mut secondary: Option<u32> = None;
    let mut reset: Option<String> = None;
    for b in buckets {
        let Some(rem) = b.get("remaining_fraction").and_then(|v| v.as_f64()) else {
            continue;
        };
        let used = ((1.0 - rem) * 100.0).round().clamp(0.0, 100.0) as u32;
        let win = b
            .get("window")
            .and_then(|w| w.as_str())
            .unwrap_or("")
            .to_lowercase();
        if win == "5h" || win.contains("hour") {
            primary = Some(used);
            if reset.is_none() {
                reset = b
                    .get("reset_time")
                    .and_then(|v| v.as_str())
                    .map(str::to_string);
            }
        } else if win == "weekly" || win.contains("week") {
            secondary = Some(used);
            if reset.is_none() {
                reset = b
                    .get("reset_time")
                    .and_then(|v| v.as_str())
                    .map(str::to_string);
            }
        } else if primary.is_none() {
            primary = Some(used);
        } else if secondary.is_none() {
            secondary = Some(used);
        }
    }
    if primary.is_none() && secondary.is_none() {
        return None;
    }
    Some(AgentUsage {
        agent_id: agent_id.to_string(),
        primary_percent: primary,
        secondary_percent: secondary,
        reset,
    })
}

fn run_custom_usage_command(agent_id: &str, cmd: &str) -> Option<AgentUsage> {
    let output = std::process::Command::new("sh")
        .args(["-c", cmd])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(val) = serde_json::from_str::<serde_json::Value>(trimmed) {
        if let Some(agy) = parse_agy_usage_json(agent_id, &val) {
            return Some(agy);
        }
        let target = if let Some(arr) = val.as_array() {
            arr.first()
        } else {
            Some(&val)
        };
        if let Some(obj) = target {
            if let Some(u) = obj.get("usage") {
                let primary = u
                    .get("primary")
                    .and_then(|p| p.get("usedPercent"))
                    .and_then(|v| v.as_f64())
                    .map(|v| v.round().clamp(0.0, 100.0) as u32);
                let secondary = u
                    .get("secondary")
                    .and_then(|p| p.get("usedPercent"))
                    .and_then(|v| v.as_f64())
                    .map(|v| v.round().clamp(0.0, 100.0) as u32);
                if primary.is_some() || secondary.is_some() {
                    let reset = u
                        .get("primary")
                        .and_then(|p| p.get("resetDescription"))
                        .and_then(|v| v.as_str())
                        .map(str::to_string);
                    return Some(AgentUsage {
                        agent_id: agent_id.to_string(),
                        primary_percent: primary,
                        secondary_percent: secondary,
                        reset,
                    });
                }
            }
            let primary = obj
                .get("primaryPercent")
                .or_else(|| obj.get("primary_percent"))
                .or_else(|| obj.get("percent"))
                .or_else(|| obj.get("usedPercent"))
                .or_else(|| obj.get("used"))
                .and_then(|v| v.as_f64())
                .map(|v| v.round().clamp(0.0, 100.0) as u32)
                .or_else(|| {
                    obj.get("remaining")
                        .or_else(|| obj.get("remainingPercent"))
                        .and_then(|v| v.as_f64())
                        .map(|v| (100.0 - v).round().clamp(0.0, 100.0) as u32)
                });
            let secondary = obj
                .get("secondaryPercent")
                .or_else(|| obj.get("secondary_percent"))
                .and_then(|v| v.as_f64())
                .map(|v| v.round().clamp(0.0, 100.0) as u32);
            if primary.is_some() || secondary.is_some() {
                let reset = obj
                    .get("reset")
                    .and_then(|v| v.as_str())
                    .map(str::to_string);
                return Some(AgentUsage {
                    agent_id: agent_id.to_string(),
                    primary_percent: primary,
                    secondary_percent: secondary,
                    reset,
                });
            }
        }
    }

    let mut nums: Vec<u32> = Vec::new();
    for token in trimmed.split(|c: char| !(c.is_ascii_digit() || c == '.' || c == '%')) {
        let t = token.trim_end_matches('%');
        if t.is_empty() {
            continue;
        }
        if let Ok(v) = t.parse::<f64>() {
            if (0.0..=100.0).contains(&v) {
                nums.push(v.round() as u32);
                if nums.len() == 2 {
                    break;
                }
            }
        }
    }
    if nums.is_empty() {
        return None;
    }
    Some(AgentUsage {
        agent_id: agent_id.to_string(),
        primary_percent: nums.first().copied(),
        secondary_percent: nums.get(1).copied(),
        reset: None,
    })
}

fn fetch_codexbar_usage() -> Vec<AgentUsage> {
    let Ok(output) = std::process::Command::new("codexbar")
        .args(["usage", "--format", "json", "--json-only"])
        .output()
    else {
        return Vec::new();
    };
    if !output.status.success() {
        return Vec::new();
    }
    let Ok(entries) = serde_json::from_slice::<Vec<serde_json::Value>>(&output.stdout) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in entries {
        let provider = entry
            .get("provider")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_lowercase();
        let account = entry
            .get("account")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_lowercase();
        let agent_id = match provider.as_str() {
            "claude" if account == "work" => "claude-work",
            "claude" => "claude",
            "codex" => "codex",
            "antigravity" => "agy",
            _ => continue,
        };
        let usage = entry.get("usage");
        let primary = usage
            .and_then(|u| u.get("primary"))
            .and_then(|p| p.get("usedPercent"))
            .and_then(|v| v.as_f64())
            .map(|v| v.round().clamp(0.0, 100.0) as u32);
        let secondary = usage
            .and_then(|u| u.get("secondary"))
            .and_then(|p| p.get("usedPercent"))
            .and_then(|v| v.as_f64())
            .map(|v| v.round().clamp(0.0, 100.0) as u32);
        let reset = usage
            .and_then(|u| u.get("primary"))
            .and_then(|p| p.get("resetDescription"))
            .and_then(|v| v.as_str())
            .map(str::to_string);
        if primary.is_none() && secondary.is_none() {
            continue;
        }
        out.push(AgentUsage {
            agent_id: agent_id.to_string(),
            primary_percent: primary,
            secondary_percent: secondary,
            reset,
        });
    }
    out
}

#[derive(Deserialize)]
struct LocateQuery {
    window: Option<String>,
    session: Option<String>,
}

async fn locate_session(Query(query): Query<LocateQuery>) -> Result<Json<SessionInfo>, StatusCode> {
    let sessions = tokio::task::spawn_blocking(tmux::discover_sessions)
        .await
        .unwrap_or_default();
    let found = sessions.into_iter().find(|s| {
        let win_ok = query
            .window
            .as_deref()
            .is_none_or(|w| s.window_id == w || s.window_index.to_string() == w);
        let sess_ok = query
            .session
            .as_deref()
            .is_none_or(|ts| s.tmux_session == ts);
        win_ok && sess_ok
    });
    found.map(Json).ok_or(StatusCode::NOT_FOUND)
}

#[derive(Deserialize)]
struct MessagesQuery {
    limit: Option<usize>,
    before: Option<usize>,
}

async fn get_messages(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    Query(query): Query<MessagesQuery>,
) -> Result<Json<MessagesResponse>, StatusCode> {
    let session = find_session(&id).await.ok_or(StatusCode::NOT_FOUND)?;
    let images = state.images.clone();
    let kind = session.agent;
    let path = PathBuf::from(&session.transcript_path);
    let limit = query.limit.unwrap_or(50).clamp(1, 500);
    let before = query.before;

    let sid_for_parser = session.id.clone();
    let (items, next_cursor, total, byte_offset) = tokio::task::spawn_blocking(move || {
        let mut parser = TranscriptParser::new(kind, images).with_session_id(sid_for_parser);
        let _ = parser.read_new(&path);
        let total = parser.items.len();
        let end = before.map_or(total, |b| b.min(total));
        let start = end.saturating_sub(limit);
        let slice = parser.items[start..end].to_vec();
        let next_cursor = (start > 0).then_some(start);
        (slice, next_cursor, total, parser.byte_offset)
    })
    .await
    .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;

    let pane_id_for_draft = session.pane_id.clone();
    let images_for_draft = state.images.clone();
    let (pending_prompt, pending_attachments) = tokio::task::spawn_blocking(move || {
        tmux::capture_pending_state(&pane_id_for_draft, &images_for_draft)
    })
    .await
    .unwrap_or((None, Vec::new()));

    Ok(Json(MessagesResponse {
        session,
        items,
        next_cursor,
        total,
        byte_offset,
        pending_prompt,
        pending_attachments,
    }))
}

#[derive(Deserialize)]
struct EventsQuery {
    offset: Option<u64>,
}

async fn stream_events(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    Query(query): Query<EventsQuery>,
) -> Result<Sse<impl futures_core::Stream<Item = Result<Event, Infallible>>>, StatusCode> {
    let session = find_session(&id).await.ok_or(StatusCode::NOT_FOUND)?;
    let (tx, rx) = mpsc::channel::<Result<Event, Infallible>>(64);
    let images = state.images.clone();
    let path = PathBuf::from(&session.transcript_path);
    let pane_id = session.pane_id.clone();
    let kind = session.agent;
    let initial_offset = query.offset.unwrap_or(0);

    let sid_for_sse = session.id.clone();
    tokio::spawn(async move {
        let mut parser = TranscriptParser::new(kind, images).with_session_id(sid_for_sse);
        // Prime parser up to current EOF so tool_index is populated; only emit after initial_offset.
        let _ = parser.read_new(&path);
        if initial_offset == 0 {
            // Send the last 50 items if caller didn't pre-load with /messages.
            let start = parser.items.len().saturating_sub(50);
            for item in &parser.items[start..] {
                if let Ok(data) = serde_json::to_string(item) {
                    if tx
                        .send(Ok(Event::default().event("item").data(data)))
                        .await
                        .is_err()
                    {
                        return;
                    }
                }
            }
        }
        let mut last_state: (Option<String>, Option<String>) = (None, None);
        let mut last_draft: Option<String> = tmux::capture_pending_prompt(&pane_id);
        let mut tick = tokio::time::interval(Duration::from_millis(250));
        loop {
            tick.tick().await;
            if tx.is_closed() {
                break;
            }
            if let Ok(changed) = parser.read_new(&path) {
                for item in changed {
                    if let Ok(data) = serde_json::to_string(&item) {
                        if tx
                            .send(Ok(Event::default().event("item").data(data)))
                            .await
                            .is_err()
                        {
                            return;
                        }
                    }
                }
            }
            let current_state = tmux::pane_state(&pane_id);
            if current_state != last_state {
                last_state = current_state.clone();
                let payload = serde_json::json!({
                    "state": current_state.0,
                    "prompt": current_state.1,
                });
                if tx
                    .send(Ok(Event::default()
                        .event("state")
                        .data(payload.to_string())))
                    .await
                    .is_err()
                {
                    return;
                }
            }
            let current_draft = tmux::capture_pending_prompt(&pane_id);
            if current_draft != last_draft {
                last_draft = current_draft.clone();
                let payload = serde_json::json!({
                    "text": current_draft.unwrap_or_default(),
                });
                if tx
                    .send(Ok(Event::default()
                        .event("draft")
                        .data(payload.to_string())))
                    .await
                    .is_err()
                {
                    return;
                }
            }
        }
    });

    Ok(Sse::new(ReceiverStream::new(rx)).keep_alive(
        KeepAlive::new()
            .interval(Duration::from_secs(15))
            .text("ping"),
    ))
}

async fn ws_session(
    ws: WebSocketUpgrade,
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    Query(query): Query<EventsQuery>,
) -> Result<Response, StatusCode> {
    let session = find_session(&id).await.ok_or(StatusCode::NOT_FOUND)?;
    let initial_offset = query.offset.unwrap_or(0);
    Ok(ws.on_upgrade(move |socket| handle_ws(socket, state, session, initial_offset)))
}

async fn handle_ws(
    mut socket: WebSocket,
    state: AppState,
    session: SessionInfo,
    initial_offset: u64,
) {
    let images = state.images.clone();
    let mut path = PathBuf::from(&session.transcript_path);
    let pane_id = session.pane_id.clone();
    let mut parser =
        TranscriptParser::new(session.agent, images.clone()).with_session_id(&session.id);

    // Prime parser from byte 0 so tool_index / next_seq match GET /messages deterministically,
    // and replay any items appended strictly after `initial_offset` (lossless across reconnects!).
    let replayed = if path.as_os_str().is_empty() || !path.is_file() {
        Vec::new()
    } else if initial_offset > 0 {
        parser
            .read_new_after(&path, initial_offset)
            .unwrap_or_default()
    } else {
        let _ = parser.read_new(&path);
        let start = parser.items.len().saturating_sub(50);
        parser.items[start..].to_vec()
    };

    let current_offset = parser.byte_offset;
    for item in replayed {
        let frame = serde_json::json!({
            "type": "item",
            "item": item,
            "byteOffset": current_offset,
        });
        if socket
            .send(WsMessage::Text(frame.to_string().into()))
            .await
            .is_err()
        {
            return;
        }
    }
    let ready_frame = serde_json::json!({
        "type": "ready",
        "byteOffset": current_offset,
    });
    if socket
        .send(WsMessage::Text(ready_frame.to_string().into()))
        .await
        .is_err()
    {
        return;
    }

    // Kernel inotify watcher on the transcript's parent directory for <1ms wakeups on file writes.
    // CRITICAL: Only wake on Modify/Create events (NEVER Access/Open/Close) to prevent feedback loops!
    let (fs_tx, mut fs_rx) = mpsc::channel::<()>(16);
    let _watcher = {
        let tx = fs_tx.clone();
        let watch_dir = path
            .parent()
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."));
        let target_name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let mut w = notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
            let Ok(event) = res else {
                return;
            };
            if !matches!(event.kind, EventKind::Modify(_) | EventKind::Create(_)) {
                return;
            }
            if !target_name.is_empty()
                && !event.paths.is_empty()
                && !event.paths.iter().any(|p| {
                    p.file_name()
                        .and_then(|n| n.to_str())
                        .is_some_and(|n| n == target_name || n.starts_with(&target_name))
                })
            {
                return;
            }
            let _ = tx.try_send(());
        })
        .ok();
        if let Some(ref mut watcher) = w {
            let _ = watcher.watch(&watch_dir, RecursiveMode::NonRecursive);
        }
        w
    };

    let mut last_state: (Option<String>, Option<String>) = (None, None);
    let mut last_modal: Option<String> = None;
    let mut last_pane_error: Option<String> = None;
    let (mut last_draft, mut last_attachments) = tmux::capture_pending_state(&pane_id, &images);
    let mut ignore_draft_until: Option<Instant> = None;

    // Immediately push any pending draft or staged attachment already present in the terminal
    // so fresh connects and reconnects never open with an empty composer.
    if last_draft.is_some() || !last_attachments.is_empty() {
        let draft_frame = serde_json::json!({
            "type": "draft",
            "text": last_draft.as_deref().unwrap_or(""),
            "attachments": last_attachments,
        });
        if socket
            .send(WsMessage::Text(draft_frame.to_string().into()))
            .await
            .is_err()
        {
            return;
        }
    }

    // Decoupled single-process tmux poll (750ms, Skip missed ticks) so CPU stays <1%.
    let mut tmux_tick = tokio::time::interval(Duration::from_millis(750));
    tmux_tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
    // Low-frequency fallback tick in case a filesystem misses an inotify event.
    let mut fs_fallback = tokio::time::interval(Duration::from_secs(5));
    fs_fallback.set_missed_tick_behavior(MissedTickBehavior::Skip);
    let mut ping_tick = tokio::time::interval(Duration::from_secs(20));
    ping_tick.set_missed_tick_behavior(MissedTickBehavior::Skip);

    loop {
        tokio::select! {
            biased;
            incoming = socket.recv() => {
                let Some(Ok(msg)) = incoming else {
                    break;
                };
                match msg {
                    WsMessage::Text(txt) => {
                        if let Ok(val) = serde_json::from_str::<serde_json::Value>(&txt) {
                            let kind = val.get("type").and_then(|v| v.as_str()).unwrap_or("");
                            match kind {
                                "draft" => {
                                    let text = val
                                        .get("text")
                                        .and_then(|v| v.as_str())
                                        .unwrap_or("")
                                        .trim()
                                        .to_string();
                                    let clear_first = val
                                        .get("clearFirst")
                                        .and_then(|v| v.as_bool())
                                        .unwrap_or(false);
                                    last_draft = (!text.is_empty()).then_some(text.clone());
                                    ignore_draft_until = Some(Instant::now() + Duration::from_millis(450));
                                    let p = pane_id.clone();
                                    let _ = tokio::task::spawn_blocking(move || {
                                        tmux::send_text_opts(&p, &text, false, clear_first)
                                    })
                                    .await;
                                }
                                "send" => {
                                    let text = val.get("text").and_then(|v| v.as_str()).unwrap_or("").trim();
                                    let clear_first = val
                                        .get("clearFirst")
                                        .and_then(|v| v.as_bool())
                                        .unwrap_or(false);
                                    let mut parts = Vec::new();
                                    if let Some(arr) = val.get("images").and_then(|v| v.as_array()) {
                                        for img_id in arr.iter().filter_map(|v| v.as_str()) {
                                            if let Some(fp) = images.file_path(img_id) {
                                                parts.push(fp.to_string_lossy().into_owned());
                                            }
                                        }
                                    }
                                    if !text.is_empty() {
                                        parts.push(text.to_string());
                                    }
                                    if !parts.is_empty() {
                                        let combined = parts.join("\n");
                                        let p_check = pane_id.clone();
                                        let modal = tokio::task::spawn_blocking(move || {
                                            tmux::detect_open_modal(&p_check)
                                        })
                                        .await
                                        .unwrap_or(None);
                                        if let Some(label) = modal {
                                            let err_frame = serde_json::json!({
                                                "type": "error",
                                                "code": "modal_open",
                                                "message": format!("Interactive menu open in terminal ({label}) — close it first or tap Send Esc"),
                                            });
                                            let _ = socket
                                                .send(WsMessage::Text(err_frame.to_string().into()))
                                                .await;
                                        } else {
                                            last_draft = None;
                                            last_attachments.clear();
                                            ignore_draft_until = Some(Instant::now() + Duration::from_millis(500));
                                            let p = pane_id.clone();
                                            let res = tokio::task::spawn_blocking(move || {
                                                tmux::send_text_opts(&p, &combined, true, clear_first)
                                            })
                                            .await;
                                            let send_err = match res {
                                                Ok(Ok(())) => None,
                                                Ok(Err(e)) => Some(e),
                                                Err(_) => Some("worker join error".into()),
                                            };
                                            if let Some(msg) = send_err {
                                                let err_frame = serde_json::json!({
                                                    "type": "error",
                                                    "code": "send_failed",
                                                    "message": msg,
                                                });
                                                let _ = socket
                                                    .send(WsMessage::Text(err_frame.to_string().into()))
                                                    .await;
                                            }
                                        }
                                    }
                                }
                                "respond" => {
                                    let action = val
                                        .get("action")
                                        .and_then(|v| v.as_str())
                                        .unwrap_or("")
                                        .to_string();
                                    let text = val
                                        .get("text")
                                        .and_then(|v| v.as_str())
                                        .map(str::to_string);
                                    if !action.is_empty() {
                                        let p = pane_id.clone();
                                        let _ = tokio::task::spawn_blocking(move || {
                                            tmux::send_response(&p, &action, text.as_deref())
                                        })
                                        .await;
                                    }
                                }
                                _ => {}
                            }
                        }
                    }
                    WsMessage::Close(_) => break,
                    _ => {}
                }
            }
            Some(()) = fs_rx.recv() => {
                // Coalesce bursty writes arriving in the same microsecond.
                while fs_rx.try_recv().is_ok() {}
                if let Ok(changed) = parser.read_new(&path) {
                    let offset = parser.byte_offset;
                    for item in changed {
                        let frame = serde_json::json!({
                            "type": "item",
                            "item": item,
                            "byteOffset": offset,
                        });
                        if socket
                            .send(WsMessage::Text(frame.to_string().into()))
                            .await
                            .is_err()
                        {
                            return;
                        }
                    }
                }
            }
            _ = fs_fallback.tick() => {
                // If this was a brand-new pane with no transcript/session_id yet, re-check discovery to attach once created.
                if path.as_os_str().is_empty() || !parser.has_session_id() {
                    let p_lookup = pane_id.clone();
                    if let Ok(Some(found)) = tokio::task::spawn_blocking(move || {
                        tmux::discover_sessions()
                            .into_iter()
                            .find(|s| s.pane_id == p_lookup && !s.transcript_path.is_empty())
                    })
                    .await
                    {
                        path = PathBuf::from(found.transcript_path);
                        parser.set_session_id(&found.id);
                    }
                }
                if !path.as_os_str().is_empty() {
                    if let Ok(changed) = parser.read_new(&path) {
                        let offset = parser.byte_offset;
                        for item in changed {
                            let frame = serde_json::json!({
                                "type": "item",
                                "item": item,
                                "byteOffset": offset,
                            });
                            if socket
                                .send(WsMessage::Text(frame.to_string().into()))
                                .await
                                .is_err()
                            {
                                return;
                            }
                        }
                    }
                }
            }
            _ = tmux_tick.tick() => {
                let include_draft = ignore_draft_until.is_none_or(|t| Instant::now() >= t);
                if include_draft {
                    ignore_draft_until = None;
                }
                let p_state = pane_id.clone();
                let imgs_snap = images.clone();
                let snap = tokio::task::spawn_blocking(move || {
                    tmux::poll_pane_snapshot(&p_state, &imgs_snap, include_draft)
                })
                .await
                .unwrap_or(tmux::PaneSnapshot {
                    state: (None, None),
                    modal: None,
                    pane_error: None,
                    draft: None,
                    attachments: Vec::new(),
                });
                if snap.state != last_state
                    || snap.modal != last_modal
                    || snap.pane_error != last_pane_error
                {
                    last_state = snap.state.clone();
                    last_modal = snap.modal.clone();
                    last_pane_error = snap.pane_error.clone();
                    let frame = serde_json::json!({
                        "type": "state",
                        "state": snap.state.0,
                        "prompt": snap.state.1,
                        "modal": snap.modal,
                        "paneError": snap.pane_error,
                    });
                    if socket
                        .send(WsMessage::Text(frame.to_string().into()))
                        .await
                        .is_err()
                    {
                        return;
                    }
                }
                if include_draft
                    && (snap.draft != last_draft || snap.attachments != last_attachments)
                {
                    last_draft = snap.draft.clone();
                    last_attachments = snap.attachments.clone();
                    let frame = serde_json::json!({
                        "type": "draft",
                        "text": snap.draft.unwrap_or_default(),
                        "attachments": snap.attachments,
                    });
                    if socket
                        .send(WsMessage::Text(frame.to_string().into()))
                        .await
                        .is_err()
                    {
                        return;
                    }
                }
            }
            _ = ping_tick.tick() => {
                if socket.send(WsMessage::Ping(Bytes::new())).await.is_err() {
                    break;
                }
            }
        }
    }
}

async fn send_message(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    Json(req): Json<SendRequest>,
) -> Result<StatusCode, (StatusCode, String)> {
    let session = find_session(&id)
        .await
        .ok_or((StatusCode::NOT_FOUND, "session not found".into()))?;
    let mut parts = Vec::new();
    for img_id in &req.images {
        if let Some(path) = state.images.file_path(img_id) {
            parts.push(path.to_string_lossy().into_owned());
        }
    }
    if !req.text.trim().is_empty() {
        parts.push(req.text.trim().to_string());
    }
    if parts.is_empty() && !(req.clear_first && !req.submit) {
        return Err((StatusCode::BAD_REQUEST, "empty message".into()));
    }
    let combined = parts.join("\n");
    let pane_id = session.pane_id;
    let submit = req.submit;
    let clear_first = req.clear_first;
    if submit {
        let p_check = pane_id.clone();
        if let Ok(Some(label)) =
            tokio::task::spawn_blocking(move || tmux::detect_open_modal(&p_check)).await
        {
            return Err((
                StatusCode::CONFLICT,
                format!("Interactive menu open in terminal ({label})"),
            ));
        }
    }
    tokio::task::spawn_blocking(move || {
        tmux::send_text_opts(&pane_id, &combined, submit, clear_first)
    })
    .await
    .map_err(|_| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            "worker join error".into(),
        )
    })?
    .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;
    Ok(StatusCode::NO_CONTENT)
}

async fn upload_image(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<UploadResponse>, (StatusCode, String)> {
    let _session = find_session(&id)
        .await
        .ok_or((StatusCode::NOT_FOUND, "session not found".into()))?;
    let mime = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("application/octet-stream")
        .to_string();
    let filename = headers
        .get("x-filename")
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    let images = state.images.clone();
    let (img_ref, path) =
        tokio::task::spawn_blocking(move || images.save_upload(&mime, filename.as_deref(), &body))
            .await
            .map_err(|_| {
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "worker join error".into(),
                )
            })?
            .map_err(|e| (StatusCode::BAD_REQUEST, e))?;
    Ok(Json(UploadResponse {
        id: img_ref.id,
        path: path.to_string_lossy().into_owned(),
        url: img_ref.url,
        mime_type: img_ref.mime_type,
    }))
}

async fn respond_session(
    AxumPath(id): AxumPath<String>,
    Json(req): Json<RespondRequest>,
) -> Result<StatusCode, (StatusCode, String)> {
    let session = find_session(&id)
        .await
        .ok_or((StatusCode::NOT_FOUND, "session not found".into()))?;
    let pane_id = session.pane_id;
    tokio::task::spawn_blocking(move || {
        tmux::send_response(&pane_id, &req.action, req.text.as_deref())
    })
    .await
    .map_err(|_| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            "worker join error".into(),
        )
    })?
    .map_err(|e| (StatusCode::BAD_REQUEST, e))?;
    Ok(StatusCode::NO_CONTENT)
}

async fn focus_session(AxumPath(id): AxumPath<String>) -> Result<StatusCode, (StatusCode, String)> {
    let session = find_session(&id)
        .await
        .ok_or((StatusCode::NOT_FOUND, "session not found".into()))?;
    let window_id = session.window_id;
    let pane_id = session.pane_id;
    tokio::task::spawn_blocking(move || tmux::focus_pane(&window_id, &pane_id))
        .await
        .map_err(|_| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                "worker join error".into(),
            )
        })?
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
struct ImageQuery {
    w: Option<u32>,
}

#[derive(Deserialize)]
struct FileQuery {
    path: String,
    #[serde(default)]
    raw: bool,
}

async fn get_session_file(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    Query(query): Query<FileQuery>,
) -> Result<Response, (StatusCode, String)> {
    let session = find_session(&id)
        .await
        .ok_or((StatusCode::NOT_FOUND, "session not found".into()))?;
    let mut cleaned = query.path.trim().to_string();
    if let Some(stripped) = cleaned.strip_prefix("file://") {
        cleaned = stripped.to_string();
    }
    if let Some((before, _)) = cleaned.split_once('#') {
        cleaned = before.to_string();
    }
    // Strip trailing :line, :line:col, or :line-end suffixes (e.g. src/tmux.rs:710 or foo.java:12:4)
    while let Some((before, after)) = cleaned.rsplit_once(':') {
        if !after.is_empty()
            && after.chars().all(|c| c.is_ascii_digit() || c == '-')
            && after.chars().any(|c| c.is_ascii_digit())
        {
            cleaned = before.to_string();
        } else {
            break;
        }
    }
    if let Some(rest) = cleaned.strip_prefix("~/") {
        if let Ok(home) = std::env::var("HOME") {
            cleaned = format!("{home}/{rest}");
        }
    }
    let resolved = {
        let p = PathBuf::from(&cleaned);
        if p.is_absolute() {
            p
        } else {
            PathBuf::from(&session.cwd).join(p)
        }
    };
    let meta = std::fs::metadata(&resolved).map_err(|_| {
        (
            StatusCode::NOT_FOUND,
            format!("file not found: {}", resolved.display()),
        )
    })?;
    if !meta.is_file() {
        return Err((StatusCode::BAD_REQUEST, "not a regular file".into()));
    }
    let size = meta.len();
    let name = resolved
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "file".into());
    let mime = guess_mime(&resolved);

    if query.raw {
        if size > 50 * 1024 * 1024 {
            return Err((
                StatusCode::PAYLOAD_TOO_LARGE,
                "file too large (>50 MiB)".into(),
            ));
        }
        let bytes = std::fs::read(&resolved)
            .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
        let mut resp = Response::new(axum::body::Body::from(bytes));
        resp.headers_mut().insert(
            header::CONTENT_TYPE,
            header::HeaderValue::from_str(mime)
                .unwrap_or_else(|_| header::HeaderValue::from_static("application/octet-stream")),
        );
        if let Ok(cd) = header::HeaderValue::from_str(&format!("attachment; filename=\"{name}\"")) {
            resp.headers_mut().insert(header::CONTENT_DISPOSITION, cd);
        }
        return Ok(resp);
    }

    if mime.starts_with("image/") {
        if let Some(img_ref) = state.images.register_file(&resolved, None) {
            return Ok(Json(serde_json::json!({
                "path": resolved.to_string_lossy(),
                "name": name,
                "size": size,
                "mimeType": mime,
                "isText": false,
                "imageUrl": img_ref.url,
            }))
            .into_response());
        }
    }

    const PREVIEW_LIMIT: usize = 256 * 1024;
    let raw_bytes =
        std::fs::read(&resolved).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    let truncated = raw_bytes.len() > PREVIEW_LIMIT;
    let slice = if truncated {
        &raw_bytes[..PREVIEW_LIMIT]
    } else {
        &raw_bytes[..]
    };
    let looks_binary = slice.contains(&0);
    if !looks_binary {
        if let Ok(text) = std::str::from_utf8(slice) {
            return Ok(Json(serde_json::json!({
                "path": resolved.to_string_lossy(),
                "name": name,
                "size": size,
                "mimeType": mime,
                "isText": true,
                "truncated": truncated,
                "content": text,
            }))
            .into_response());
        }
    }

    Ok(Json(serde_json::json!({
        "path": resolved.to_string_lossy(),
        "name": name,
        "size": size,
        "mimeType": mime,
        "isText": false,
    }))
    .into_response())
}

fn guess_mime(path: &std::path::Path) -> &'static str {
    match path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .as_deref()
    {
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("webp") => "image/webp",
        Some("gif") => "image/gif",
        Some("svg") => "image/svg+xml",
        Some("pdf") => "application/pdf",
        Some("json") => "application/json",
        Some("md" | "markdown") => "text/markdown",
        Some(
            "txt" | "log" | "rs" | "java" | "kt" | "nix" | "py" | "ts" | "tsx" | "js" | "sh"
            | "zsh" | "toml" | "yaml" | "yml" | "xml" | "html" | "css" | "c" | "h" | "cpp" | "go",
        ) => "text/plain",
        _ => "application/octet-stream",
    }
}

async fn get_image(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    Query(query): Query<ImageQuery>,
) -> Result<Response, StatusCode> {
    let images = state.images.clone();
    let id_clone = id.clone();
    let w = query.w;
    let (bytes, mime) = tokio::task::spawn_blocking(move || images.get(&id_clone, w))
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?
        .ok_or(StatusCode::NOT_FOUND)?;
    Ok((
        [
            (header::CONTENT_TYPE, mime),
            (header::CACHE_CONTROL, "public, max-age=86400".to_string()),
            (header::ETAG, format!("\"{id}\"")),
        ],
        bytes,
    )
        .into_response())
}

async fn find_session(id: &str) -> Option<SessionInfo> {
    let id = id.to_string();
    tokio::task::spawn_blocking(move || {
        tmux::discover_sessions()
            .into_iter()
            .find(|s| s.id == id || s.window_id == id || s.pane_id == id)
    })
    .await
    .ok()
    .flatten()
}
