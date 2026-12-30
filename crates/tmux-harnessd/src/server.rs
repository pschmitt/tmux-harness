use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::body::Bytes;
use axum::extract::ws::{Message as WsMessage, WebSocketUpgrade};
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use tokio::sync::mpsc;
use tokio::time::MissedTickBehavior;

use crate::followers::{
    BACKLOG, FollowKey, Followers, PaneView, PaneWatchers, Replay, Subscription, Update,
    raw_session_id,
};
use crate::highlight;
use crate::hub::HubEvent;
use crate::images::ImageStore;
use crate::model::{
    AgentKind, AgentUsage, ChatItem, CreateSessionRequest, CreateWindowRequest, Dialog,
    DirEntryInfo, DirsResponse, HealthResponse, ImageChip, MessagesResponse, PendingAttachment,
    RespondRequest, SendRequest, SessionInfo, SessionsResponse, UploadResponse, UsageResponse,
    WindowInfo,
};
use crate::operations::{self, Started};
use crate::order::{self, Place, Target};
use crate::tmux;
use crate::wire::Wire;
use tmux_harness_core::config::{AgentConfig, AgentInfo};
use tmux_harness_core::dialog::detect_dialog;
use tmux_harness_core::effort::{self, Outcome};
use tmux_harness_core::pace;
use tmux_harness_core::quick;
use tmux_harness_core::run::{TmuxError, Tool, failed};
use tmux_harness_core::send::{SendError, SendOptions, draft_chips, send_prompt};
use tmux_harness_core::send_now::{SendNow, TakeBack};
use tmux_harness_core::window_move::{self, MoveError};

#[derive(Clone)]
pub struct AppState {
    pub host: String,
    pub images: ImageStore,
    pub usage_cache: Arc<Mutex<UsageCache>>,
    /// Session registry and event bus shared by all handlers.
    pub hub: Arc<crate::hub::Hub>,
    /// Shared transcript followers and pane pollers behind the chat connections.
    pub followers: Followers,
    pub panes: PaneWatchers,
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
    /// When `agy usage` last ran (see `refresh_agy_usage`).
    pub agy_command_at: Option<Instant>,
    pub custom: HashMap<String, CustomUsageEntry>,
    /// What Home Assistant answered (see `usage_pace`).
    pub ha: crate::homeassistant::HaCache,
    /// Event-stream connections, and whether a watcher serves them.
    pub event_clients: usize,
    pub watcher_running: bool,
    /// Stands in for the config file's (tests).
    pub config: Option<Arc<AgentConfig>>,
}

pub fn router(state: AppState) -> Router {
    // Warm usage cache asynchronously on startup so the first UI open is instant.
    trigger_usage_refresh(state.usage_cache.clone());
    let _ = HUB.set(state.hub.clone());

    Router::new()
        .route("/v1/health", get(health))
        .route("/v1/sessions", get(list_sessions))
        .route("/v1/sessions/new", post(create_session))
        .route("/v1/sessions/resume", post(resume_session))
        .route("/v1/windows/new", post(create_window))
        .route("/v1/sessions/{id}/close", post(close_session))
        .route("/v1/sessions/{id}/branch", post(branch_session))
        .route("/v1/sessions/{id}/label", post(label_session))
        .route("/v1/sessions/{id}/move", post(move_session))
        .route("/v1/agents", get(list_agents))
        .route("/v1/dirs", get(list_dirs))
        .route("/v1/usage", get(get_usage).post(post_usage))
        .route("/v1/sessions/{id}/messages", get(get_messages))
        .route("/v1/sessions/{id}/items/{item_id}", get(get_session_item))
        .route("/v1/sessions/{id}/ws", get(ws_session))
        .route("/v1/sessions/{id}/send", post(send_message))
        .route("/v1/sessions/{id}/upload", upload_route())
        .merge(crate::operations::routes())
        .merge(crate::resets::routes())
        .merge(crate::status::routes())
        .route("/v1/sessions/{id}/respond", post(respond_session))
        .route("/v1/sessions/{id}/queue/send", post(send_queued))
        .route("/v1/sessions/{id}/queue/take", post(take_queued))
        .route("/v1/sessions/{id}/model", post(set_model))
        .route("/v1/sessions/{id}/effort", post(set_effort))
        .route("/v1/sessions/{id}/tasks/{task}/items", get(get_task_items))
        .route("/v1/sessions/{id}/focus", post(focus_session))
        .route("/v1/sessions/{id}/file", get(get_session_file))
        .route("/v1/sessions/{id}/complete", get(complete_session))
        .route("/v1/panes/{pane}/file", get(get_pane_file))
        .route("/v1/images/{id}", get(get_image))
        .merge(crate::hooks::routes())
        .merge(crate::modes::routes())
        .merge(crate::panels::routes())
        .merge(crate::tasks::routes())
        .merge(crate::shelf::routes())
        .merge(crate::quick::routes())
        .merge(crate::clients::routes())
        .merge(crate::events_api::routes())
        .merge(crate::history::routes())
        .merge(crate::transfer::routes())
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            replaced_hint,
        ))
        .layer(axum::middleware::from_fn(compress_response))
        .with_state(state)
}

/// Minimum body size before gzip compression is attempted.
const GZIP_MIN_BYTES: usize = 512;

/// Whether the client's `Accept-Encoding` header permits `gzip` (ignoring `gzip;q=0`).
fn accepts_gzip(headers: &HeaderMap) -> bool {
    let Some(raw) = headers
        .get(header::ACCEPT_ENCODING)
        .and_then(|v| v.to_str().ok())
    else {
        return false;
    };
    raw.split(',').any(|part| {
        let mut pieces = part.split(';');
        let Some(enc) = pieces.next().map(str::trim) else {
            return false;
        };
        if !enc.eq_ignore_ascii_case("gzip") {
            return false;
        }
        // Reject explicit q=0
        !pieces.any(|param| {
            let Some((k, v)) = param.split_once('=') else {
                return false;
            };
            k.trim().eq_ignore_ascii_case("q") && v.trim().parse::<f32>().is_ok_and(|q| q <= 0.0)
        })
    })
}

fn is_compressible_content_type(headers: &HeaderMap) -> bool {
    let Some(ct) = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
    else {
        return false;
    };
    let mime = ct.split(';').next().unwrap_or("").trim();
    mime.eq_ignore_ascii_case("application/json")
        || mime.starts_with("text/")
        || mime.eq_ignore_ascii_case("image/svg+xml")
}

/// Transparently gzip-compresses compressible `200 OK` responses (>= 512 B)
/// when the client sends `Accept-Encoding: gzip`. Weakens strong ETags per
/// RFC 9110 §8.8.3.3 (`etag_matches` uses weak comparison so `304` still works).
async fn compress_response(req: axum::extract::Request, next: axum::middleware::Next) -> Response {
    let want_gzip = accepts_gzip(req.headers());
    let resp = next.run(req).await;
    if !want_gzip
        || resp.status() != StatusCode::OK
        || resp.headers().contains_key(header::CONTENT_ENCODING)
        || !is_compressible_content_type(resp.headers())
    {
        return resp;
    }
    let (mut parts, body) = resp.into_parts();
    let Ok(bytes) = axum::body::to_bytes(body, 64 * 1024 * 1024).await else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    if bytes.len() < GZIP_MIN_BYTES {
        return Response::from_parts(parts, axum::body::Body::from(bytes));
    }
    let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    use std::io::Write;
    if encoder.write_all(&bytes).is_err() {
        return Response::from_parts(parts, axum::body::Body::from(bytes));
    }
    let Ok(compressed) = encoder.finish() else {
        return Response::from_parts(parts, axum::body::Body::from(bytes));
    };
    if compressed.len() >= bytes.len() {
        return Response::from_parts(parts, axum::body::Body::from(bytes));
    }
    parts.headers.insert(
        header::CONTENT_ENCODING,
        header::HeaderValue::from_static("gzip"),
    );
    parts.headers.append(
        header::VARY,
        header::HeaderValue::from_static("accept-encoding"),
    );
    parts.headers.remove(header::CONTENT_LENGTH);
    if let Some(etag) = parts
        .headers
        .get(header::ETAG)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string)
        && !etag.starts_with("W/")
        && !etag.starts_with("w/")
        && let Ok(weak) = header::HeaderValue::from_str(&format!("W/{etag}"))
    {
        parts.headers.insert(header::ETAG, weak);
    }
    Response::from_parts(parts, axum::body::Body::from(compressed))
}

/// A request for `/v1/sessions/{id}/...` that is a 404 because the session got
/// another id in the last ten minutes (`session.replaced`) answers with where
/// it went: 404 `{"error":"replaced","replacedBy":"<new id>"}`. The status
/// stays 404 for clients that know nothing of the hint.
async fn replaced_hint(
    State(state): State<AppState>,
    req: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    let id = session_id_in_path(req.uri().path());
    let response = next.run(req).await;
    if response.status() == StatusCode::NOT_FOUND
        && let Some(new) = id.and_then(|id| state.hub.replaced_by(&id))
    {
        return (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({"error": "replaced", "replacedBy": new})),
        )
            .into_response();
    }
    response
}

/// The session id of a `/v1/sessions/{id}[/...]` path, percent-decoded.
fn session_id_in_path(path: &str) -> Option<String> {
    let rest = path.strip_prefix("/v1/sessions/")?;
    let raw = rest.split('/').next().filter(|r| !r.is_empty())?;
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = bytes
            .get(i + 1..i + 3)
            .and_then(|h| std::str::from_utf8(h).ok())
            .and_then(|h| u8::from_str_radix(h, 16).ok());
        match (bytes[i], hex) {
            (b'%', Some(b)) => {
                out.push(b);
                i += 3;
            }
            (b, _) => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8(out).ok()
}

async fn health(State(state): State<AppState>) -> Json<HealthResponse> {
    Json(health_of(&state))
}

pub(crate) fn health_of(state: &AppState) -> HealthResponse {
    let age = state.hub.registry_age();
    let failed_workers = state.hub.failed_workers();
    HealthResponse {
        ok: failed_workers.is_empty() && age.is_some_and(|age| age < Duration::from_secs(30)),
        failed_workers,
        worker_restarts: state.hub.worker_restarts(),
        pass_failures: state.hub.pass_failures(),
        registry_age_seconds: age.map(|age| age.as_secs()),
        tmux: state.hub.tmux_answer.state(),
        stale_seconds: state.hub.tmux_answer.stale_for().map(|t| t.as_secs()),
        host: state.host.clone(),
        version: env!("CARGO_PKG_VERSION"),
        revision: option_env!("TMUX_HARNESS_REV"),
        protocol: crate::model::PROTOCOL,
        capabilities: crate::model::CAPABILITIES,
        unknown_codex_methods: crate::codex::unknown_methods(),
    }
}

/// Default preview length (in chars) when a client passes `?compact=1` without `maxBody`.
const COMPACT_DEFAULT_MAX_BODY: usize = 256;
/// Upper bound accepted for `?maxBody=N`.
const MAX_BODY_CEILING: usize = 8000;

fn parse_bool_flag(raw: Option<&str>) -> bool {
    matches!(raw.map(str::trim), Some("1" | "true" | "yes"))
}

fn resolve_max_body(max_body: Option<usize>, compact: Option<&str>) -> Option<usize> {
    max_body
        .map(|n| n.min(MAX_BODY_CEILING))
        .or_else(|| parse_bool_flag(compact).then_some(COMPACT_DEFAULT_MAX_BODY))
}

/// Whether `If-None-Match` in `headers` matches `etag` (weak comparison per RFC 9110 §13.1.2).
pub(crate) fn etag_matches(headers: &HeaderMap, etag: &str) -> bool {
    let Some(raw) = headers
        .get(header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
    else {
        return false;
    };
    fn strip_weak(s: &str) -> &str {
        let s = s.trim();
        s.strip_prefix("W/")
            .or_else(|| s.strip_prefix("w/"))
            .unwrap_or(s)
    }
    let target = strip_weak(etag);
    raw.split(',').any(|part| {
        let p = part.trim();
        p == "*" || strip_weak(p) == target
    })
}

/// Serialize `value` as JSON with a strong content-hash `ETag`, returning
/// `304 Not Modified` when `If-None-Match` already matches.
fn json_with_etag<T: serde::Serialize>(headers: &HeaderMap, value: &T) -> Response {
    let Ok(bytes) = serde_json::to_vec(value) else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    let etag = format!("\"{}\"", crate::images::content_hash(&bytes));
    if etag_matches(headers, &etag) {
        return (StatusCode::NOT_MODIFIED, [(header::ETAG, etag)]).into_response();
    }
    (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, "application/json".to_string()),
            (header::ETAG, etag),
        ],
        bytes,
    )
        .into_response()
}

#[derive(Deserialize, Default)]
struct SessionsQuery {
    #[serde(default)]
    summary: Option<String>,
}

async fn list_sessions(
    State(state): State<AppState>,
    Query(query): Query<SessionsQuery>,
    headers: HeaderMap,
) -> Response {
    let want_summary = parse_bool_flag(query.summary.as_deref());
    // The hub keeps titles, snippets and options current (see `summaries`),
    // so this is a copy of the registry. `title` is always included so clients
    // can show the conversation topic without `?summary=1`; only `lastSnippet`,
    // `lastWords`, `step` and `options` are gated on `summary=1`.
    let mut sessions = state.hub.sessions();
    if !want_summary {
        for session in &mut sessions {
            session.last_snippet = None;
            session.live.last_words = None;
            session.live.step = None;
            session.options.clear();
        }
    }
    json_with_etag(
        &headers,
        &SessionsResponse {
            host: state.host,
            sessions,
        },
    )
}

async fn agents_response() -> AgentsResponse {
    // OpenCode's variants come from its server, not from a CLI.
    let variants = crate::opencode::variants().await;
    // One stat; the registry's poll normally keeps the copy current.
    tmux_harness_core::config::refresh(false);
    // The model lists come from the agents' CLIs: loaded at startup and served
    // from the cache, a stale one is refreshed in the background. Only lists
    // never loaded are waited for, all at once.
    let agents = tokio::task::spawn_blocking(|| {
        use tmux_harness_core::{config, default_model, model_lists};
        let config = config::current();
        model_lists::discovered_all(&config.asked());
        let mut agents = config.launchable_with(&|key| {
            let models = model_lists::discovered(key);
            if models.is_empty() {
                config::builtin_models(key.kind)
            } else {
                models
            }
        });
        default_model::fill(&config, &mut agents);
        agents
    })
    .await
    .unwrap_or_default();
    let mut agents = agents;
    for agent in agents.iter_mut().filter(|a| a.kind == "opencode") {
        for model in &mut agent.models {
            if let Some(levels) = variants.get(&model.id) {
                model.efforts = levels.clone();
            }
        }
    }
    let quick = tmux_harness_core::config::current().quick().enable;
    AgentsResponse { agents, quick }
}

/// The configured agents a client can start (see `docs/design.md`).
async fn list_agents(headers: HeaderMap) -> Response {
    json_with_etag(&headers, &agents_response().await)
}

async fn create_session(
    State(state): State<AppState>,
    Json(req): Json<CreateSessionRequest>,
) -> Response {
    let Some(id) = req.operation_id.clone() else {
        return match start_agent(&state.hub, req).await {
            Ok((headers, session)) => (headers, Json(session)).into_response(),
            Err(refused) => refused.into_response(),
        };
    };
    if !operations::valid(&id) {
        let why = "operationId: 1 to 64 letters, digits, - and _";
        return start_error(&SendError::before_write("invalid_operation", why));
    }
    let hub = state.hub.clone();
    let start = async move {
        match start_agent(&hub, req).await {
            Ok((_, session)) => Ok(Started {
                pane_pid: session.process.map(|p| p.pane_pid),
                pane_id: session.pane_id.clone(),
                session: serde_json::to_value(session).unwrap_or_default(),
            }),
            Err((StatusCode::BAD_REQUEST, why)) => Err(SendError::before_write("not_started", why)),
            Err((_, why)) => Err(SendError::after_enter("not_started", why)),
        }
    };
    match operations::starts().once(id, start).await {
        Ok(started) => match current(started, |pane| state.hub.find(pane)) {
            Some(session) => Json(session).into_response(),
            None => (
                StatusCode::GONE,
                Json(SendError::before_write("session_ended", "the session has ended").to_json()),
            )
                .into_response(),
        },
        Err(e) => start_error(&e),
    }
}

/// The session of a start as it is now: it may have its own id since. `None`: its pane is
/// another one's by now.
fn current(
    started: Started,
    find: impl Fn(&str) -> Option<SessionInfo>,
) -> Option<serde_json::Value> {
    let Some(now) = find(&started.pane_id) else {
        // Not recognised yet, or gone; the client sees which
        return Some(started.session);
    };
    let pid = now.process.map(|p| p.pane_pid);
    let same = pid.is_none() || started.pane_pid.is_none() || pid == started.pane_pid;
    same.then(|| serde_json::to_value(now).unwrap_or_default())
}

/// `duplicateRisk`: it may have started.
fn start_error(e: &SendError) -> Response {
    let status = if e.duplicate_risk {
        StatusCode::BAD_GATEWAY
    } else {
        StatusCode::BAD_REQUEST
    };
    (status, Json(e.to_json())).into_response()
}

async fn start_agent(
    hub: &crate::hub::Hub,
    req: CreateSessionRequest,
) -> Result<(HeaderMap, SessionInfo), (StatusCode, String)> {
    let session = tokio::task::spawn_blocking(move || {
        let mut req = req;
        let mut scratch = None;
        if req.quick {
            let place = quick::place(req.prompt.as_deref().unwrap_or_default())?;
            req.cwd = Some(place.cwd.to_string_lossy().into_owned());
            req.tmux_session = Some(place.tmux_session);
            req.window_name = Some(place.window_name);
            scratch = Some(place.cwd);
        }
        let mut started = tmux::create_session(&req);
        match (&mut started, scratch) {
            (Ok(session), Some(_)) => session.live.quick = true,
            (Err(_), Some(folder)) => quick::tidy(&folder),
            _ => {}
        }
        started
    })
    .await
    .map_err(|_| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            "worker join error".into(),
        )
    })?
    .map_err(|e| (StatusCode::BAD_REQUEST, e))?;
    // Show it in the registry (and to event subscribers) right away.
    let complete = hub.rescan().await;
    let headers = rescan_headers(complete);
    let session = if complete {
        hub.find(&session.pane_id).unwrap_or(session)
    } else {
        session
    };
    Ok((headers, session))
}

async fn create_window(
    Json(req): Json<CreateWindowRequest>,
) -> Result<Json<WindowInfo>, (StatusCode, String)> {
    tokio::task::spawn_blocking(move || tmux::create_shell_window(&req))
        .await
        .map_err(|_| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                "worker join error".into(),
            )
        })?
        .map(Json)
        .map_err(|e| (StatusCode::BAD_REQUEST, e))
}

/// The records of closed sessions (the state dir is read on first use).
fn closed_store() -> &'static crate::resume::ClosedStore {
    static STORE: std::sync::OnceLock<crate::resume::ClosedStore> = std::sync::OnceLock::new();
    STORE.get_or_init(|| {
        crate::resume::ClosedStore::open(crate::resume::state_dir().join("closed.json"))
    })
}

fn log_closed_store_recovery() {
    if closed_store().take_corruption_notice() {
        tracing::warn!("quarantined corrupt closed-session store as closed.json.corrupt");
    }
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CloseResponse {
    /// Token for `POST /v1/sessions/resume`; absent when not resumable.
    #[serde(skip_serializing_if = "Option::is_none")]
    resume: Option<String>,
    resumable: bool,
    /// What to call the conversation: its title, else its window's name.
    label: String,
}

/// Closes an agent: records what resuming needs, then kills its pane (its
/// window when it is the only pane). See `docs/design.md`.
async fn close_session(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
) -> Result<(HeaderMap, Json<CloseResponse>), (StatusCode, String)> {
    let session = lookup_session(&state.hub, &id)
        .await
        .map_err(session_lookup_error)?;
    let place = order::queue(&session.pane_id);
    let target = Target::named(session, &id);
    order::complete(close(state, place, target))
        .await
        .ok_or_else(|| {
            let message = "worker join error; close outcome unknown";
            (StatusCode::INTERNAL_SERVER_ERROR, message.to_string())
        })?
}

/// The agent's own id of the conversation the pane shows; `None` when it is
/// not known for certain.
pub(crate) async fn exact_conversation(session: &SessionInfo) -> Option<String> {
    if session.agent == AgentKind::Opencode {
        let (pane, cwd) = (session.pane_id.clone(), session.cwd.clone());
        return tokio::task::spawn_blocking(move || tmux::opencode_exact_session(&pane, &cwd))
            .await
            .ok()
            .flatten();
    }
    crate::resume::agent_session_of(session.agent, &session.id, &session.transcript_path)
}

/// The model it answers with, to resume with it. OpenCode's reported model
/// has no provider, so the server is asked for the full reference.
pub(crate) async fn resume_model(
    session: &SessionInfo,
    conversation: Option<&str>,
) -> Option<String> {
    match (conversation, session.agent) {
        (Some(id), AgentKind::Opencode) => crate::opencode::session_model(id)
            .await
            .or_else(|| session.model.clone().filter(|m| m.contains('/'))),
        _ => session.model.clone(),
    }
}

/// Names or pins a conversation or says its topic; answers with the session as it is then.
async fn label_session(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    Json(change): Json<crate::labels::LabelRequest>,
) -> Result<Json<SessionInfo>, (StatusCode, String)> {
    let session = lookup_session(&state.hub, &id)
        .await
        .map_err(session_lookup_error)?;
    let topic_only = change.topic.is_some()
        && change.title.is_none()
        && change.pinned.is_none()
        && change.rank.is_none();
    // A topic can wait in the pane
    if !crate::labels::nameable(&session.id) && !topic_only {
        return Err((
            StatusCode::CONFLICT,
            "conversation not identified yet. Send a message first".into(),
        ));
    }
    let hub = state.hub.clone();
    tokio::task::spawn_blocking(move || {
        hub.set_label(&session.id, &change, crate::resume::now_secs())
            .map_err(|e| {
                let message = format!("couldn't save: {e}");
                (StatusCode::INTERNAL_SERVER_ERROR, message)
            })?;
        Ok(Json(hub.find(&session.id).unwrap_or(session)))
    })
    .await
    .map_err(|_| {
        let message = "worker join error".to_string();
        (StatusCode::INTERNAL_SERVER_ERROR, message)
    })?
}

#[derive(Deserialize)]
struct BranchRequest {
    /// The id of the user item to go back to.
    item: String,
}

/// Opens a second conversation with everything before a prompt, in a new
/// window. The first one stays as it is. See "Branching at a prompt" in
/// `docs/design.md`.
async fn branch_session(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    Json(req): Json<BranchRequest>,
) -> Result<(HeaderMap, Json<SessionInfo>), (StatusCode, String)> {
    use crate::branch::{self, BranchError, Cut};
    fn refused(error: BranchError) -> (StatusCode, String) {
        match error {
            BranchError::UnknownPrompt => (
                StatusCode::NOT_FOUND,
                "this prompt is no longer in the conversation".into(),
            ),
            BranchError::MidTurn => (
                StatusCode::CONFLICT,
                "Codex can only go back to a prompt that started a turn; this one was added \
                 while it worked"
                    .into(),
            ),
            BranchError::Failed(message) => (StatusCode::BAD_GATEWAY, message),
        }
    }
    let session = lookup_session(&state.hub, &id)
        .await
        .map_err(session_lookup_error)?;
    if session.agent == AgentKind::Agy {
        return Err((
            StatusCode::CONFLICT,
            "Antigravity cannot go on from an earlier prompt".into(),
        ));
    }
    let conversation = exact_conversation(&session).await.ok_or((
        StatusCode::CONFLICT,
        "conversation not identified".to_string(),
    ))?;
    let model = resume_model(&session, Some(&conversation)).await;
    let opencode = if session.agent == AgentKind::Opencode {
        let message = branch::opencode_message(&req.item)
            .ok_or_else(|| refused(BranchError::UnknownPrompt))?;
        let forked = crate::opencode::fork(&conversation, message).await;
        Some(forked.map_err(|e| (StatusCode::BAD_GATEWAY, e))?)
    } else {
        None
    };
    let images = state.images.clone();
    let shown = session.clone();
    let start_model = model.clone();
    let (opened, new) = tokio::task::spawn_blocking(move || {
        let path = std::path::Path::new(&shown.transcript_path);
        let new = match opencode {
            Some(id) => Some(id),
            None => match branch::find_cut(shown.agent, path, &req.item, images)? {
                Cut::Start => None,
                Cut::Line(line) => {
                    let id = branch::new_uuid()?;
                    branch::copy_claude(path, line, &id)?;
                    Some(id)
                }
                Cut::Turn(turn) => {
                    let home = branch::codex_home(path)
                        .ok_or_else(|| BranchError::Failed("no CODEX_HOME".into()))?;
                    Some(branch::fork_codex("codex", home, &conversation, &turn)?)
                }
            },
        };
        let opened = match &new {
            Some(new) => tmux::branch_conversation(&shown, new, start_model.as_deref()),
            None => tmux::create_session(&CreateSessionRequest {
                cwd: Some(shown.cwd.clone()),
                tmux_session: Some(shown.tmux_session.clone()),
                window_name: Some(shown.window_name.clone()),
                agent_id: shown.look.agent_id.clone(),
                model: start_model,
                ..CreateSessionRequest::of(shown.agent)
            }),
        };
        Ok((opened.map_err(BranchError::Failed)?, new))
    })
    .await
    .map_err(|_| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            "worker join error; branch outcome unknown".to_string(),
        )
    })?
    .map_err(refused)?;
    // OpenCode's TUI takes no --model: switch it through the server.
    if session.agent == AgentKind::Opencode
        && let (Some(new), Some(model)) = (new, model)
    {
        crate::opencode::restore_model(new, model);
    }
    let complete = state.hub.rescan().await;
    let headers = rescan_headers(complete);
    let opened = state.hub.find(&opened.pane_id).unwrap_or(opened);
    Ok((headers, Json(opened)))
}

/// What to call the conversation: its title, else its window's name.
fn label_of(session: &SessionInfo) -> String {
    session
        .title
        .as_deref()
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .unwrap_or(&session.window_name)
        .to_string()
}

/// What starts the conversation the pane shows again. `None` when it is not
/// known exactly which one that is (see `resume::agent_session_of` and
/// `tmux::opencode_exact_session`).
pub(crate) async fn closing_record(session: &SessionInfo) -> Option<crate::resume::ClosedRecord> {
    let agent_session = exact_conversation(session).await?;
    let model = resume_model(session, Some(&agent_session)).await;
    Some(crate::resume::ClosedRecord {
        token: String::new(),
        kind: session.agent,
        agent_id: session.look.agent_id.clone(),
        command: tmux::agent_command(session.agent, session.look.agent_id.as_deref()),
        cwd: session.cwd.clone(),
        agent_session,
        model,
        // The quick chats' ends with the last of them, and gets another number then
        tmux_session: if session.live.quick {
            session.tmux_session_name.clone()
        } else {
            session.tmux_session.clone()
        },
        window_name: session.window_name.clone(),
        window_index: session.window_index,
        label: label_of(session),
        closed_at: 0,
    })
}

pub(crate) async fn close(
    state: AppState,
    place: Place,
    target: Target,
) -> Result<(HeaderMap, Json<CloseResponse>), (StatusCode, String)> {
    let (_turn, session) = order::admit(&state.hub, place, &target).await?;
    let record = closing_record(&session).await;
    let label = label_of(&session);
    let pane = session.pane_id.clone();
    let saved = tokio::task::spawn_blocking(move || {
        // Persist the recovery record before the destructive call. If the
        // worker or daemon disappears during the kill, the record survives.
        let saved = record.map(|r| closed_store().insert(r));
        log_closed_store_recovery();
        if let Some(error) = saved.as_ref().and_then(|r| r.persistence_error.as_ref()) {
            tracing::warn!(%error, "resume record could not be saved to disk; kept in memory");
        }
        if let Err(error) = tmux::kill_pane(&pane) {
            let message = failed("kill-pane", &error);
            if error == TmuxError::TimedOut {
                // The pane may still go: its record stays
                return Err(message);
            }
            if let Some(record) = &saved
                && let Err(discard_error) = closed_store().discard(&record.token)
            {
                tracing::warn!(%discard_error, "could not withdraw failed close record");
            }
            log_closed_store_recovery();
            return Err(message);
        }
        Ok(saved)
    })
    .await
    .map_err(|_| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            "worker join error; close outcome unknown".into(),
        )
    })?
    .map_err(|e| (StatusCode::BAD_GATEWAY, e))?;
    let volatile = saved
        .as_ref()
        .is_some_and(|r| r.persistence_error.is_some());
    let token = saved.map(|r| r.token);
    quick::tidy(std::path::Path::new(&session.cwd));
    // Drop it from the registry and the event stream now, not at the next poll.
    state.hub.remove_pane(&session.pane_id);
    let mut headers = rescan_headers(state.hub.rescan().await);
    if volatile {
        headers.insert(
            "x-tmux-harness-resume-volatile",
            header::HeaderValue::from_static("true"),
        );
    }
    Ok((
        headers,
        Json(CloseResponse {
            resumable: token.is_some(),
            resume: token,
            label,
        }),
    ))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct MoveRequest {
    /// Put the window directly before the window of this session.
    before: Option<String>,
    /// Put the window directly after the window of this session.
    after: Option<String>,
    /// Put the window at this position (0 is first) of its tmux session.
    index: Option<usize>,
    /// The tmux session (`$N`) to move it to. Alone, the window goes to its
    /// end; `before`, `after` and `index` then count there. Without it, a
    /// window never leaves its tmux session.
    tmux_session: Option<String>,
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct MoveResponse {
    /// Whether the order changed (false: it was in place already).
    moved: bool,
    /// The window's index in its tmux session afterwards.
    window_index: Option<u32>,
}

/// Moves the session's tmux window: within its tmux session, so the order in
/// every client (and in tmux's own status line and window picker) follows, or,
/// when `tmuxSession` asks for it, into another one. A window with several
/// agent panes moves as a whole. An anchor session must live in the tmux
/// session the window goes to (409 otherwise). Windows are never created or
/// killed.
async fn move_session(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    Json(req): Json<MoveRequest>,
) -> Result<(HeaderMap, Json<MoveResponse>), (StatusCode, String)> {
    let session = lookup_session(&state.hub, &id)
        .await
        .map_err(session_lookup_error)?;
    let target = match req.tmux_session {
        // An id only: tmux would take a name for a pattern
        Some(t)
            if !t
                .strip_prefix('$')
                .is_some_and(|n| n.parse::<u32>().is_ok()) =>
        {
            return Err((
                StatusCode::BAD_REQUEST,
                "tmuxSession is a session id ($N)".into(),
            ));
        }
        Some(t) => Some(t),
        None => None,
    };
    let into = target
        .clone()
        .unwrap_or_else(|| session.tmux_session.clone());
    let anchor = |anchor_id: &str| {
        state.hub.find(anchor_id).ok_or((
            StatusCode::NOT_FOUND,
            format!("session {anchor_id} not found"),
        ))
    };
    let is_before = req.before.is_some();
    let placement = match (req.before, req.after, req.index) {
        (Some(other), None, None) | (None, Some(other), None) => {
            let other_session = anchor(&other)?;
            if other_session.tmux_session != into {
                return Err((
                    StatusCode::CONFLICT,
                    "the sessions are in different tmux sessions".into(),
                ));
            }
            if other_session.window_id == session.window_id {
                // The same window: nothing to move.
                return Ok((
                    HeaderMap::new(),
                    Json(MoveResponse {
                        moved: false,
                        window_index: Some(session.window_index),
                    }),
                ));
            }
            if is_before {
                tmux::Placement::Before(other_session.window_id)
            } else {
                tmux::Placement::After(other_session.window_id)
            }
        }
        (None, None, Some(n)) => tmux::Placement::Index(n),
        (None, None, None) if target.is_some() => tmux::Placement::Index(usize::MAX),
        _ => {
            return Err((
                StatusCode::BAD_REQUEST,
                "give exactly one of before, after and index".into(),
            ));
        }
    };
    let (from, window_id) = (session.tmux_session.clone(), session.window_id.clone());
    let moved = tokio::task::spawn_blocking(move || {
        if into == from {
            return tmux::move_window(&from, &window_id, &placement).map_err(MoveError::Failed);
        }
        window_move::move_to_session(&from, &window_id, &into, &placement).map(|()| true)
    })
    .await
    .map_err(|_| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            "worker join error".into(),
        )
    })?
    .map_err(|e| match e {
        MoveError::NoTarget(message) => (StatusCode::NOT_FOUND, message),
        MoveError::Refused(message) => (StatusCode::CONFLICT, message),
        MoveError::Failed(message) => (StatusCode::BAD_GATEWAY, message),
    })?;
    // Every window after the new place changed its index: a session.updated
    // for each, now rather than at the next poll.
    let complete = state.hub.rescan().await;
    let headers = rescan_headers(complete);
    Ok((
        headers,
        Json(MoveResponse {
            moved,
            window_index: if complete {
                state.hub.find(&session.id).map(|s| s.window_index)
            } else {
                None
            },
        }),
    ))
}

#[derive(Deserialize)]
struct ResumeRequest {
    token: String,
}

/// Reopens a closed session from the token `close` returned.
async fn resume_session(
    State(state): State<AppState>,
    Json(req): Json<ResumeRequest>,
) -> Result<(HeaderMap, Json<SessionInfo>), (StatusCode, String)> {
    let token = req.token.trim().to_string();
    let (session, kind, agent_session, model) = tokio::task::spawn_blocking(move || {
        // Keep the disk record until tmux has created a window. A concurrent
        // request through this daemon cannot reserve the same token again.
        let reserved = closed_store().reserve(&token);
        log_closed_store_recovery();
        let reservation = reserved
            .map_err(|error| {
                tracing::warn!(%error, "could not read resume record");
                (
                    if error.kind() == std::io::ErrorKind::TimedOut {
                        StatusCode::SERVICE_UNAVAILABLE
                    } else {
                        StatusCode::INTERNAL_SERVER_ERROR
                    },
                    "could not read resume record".into(),
                )
            })?
            .ok_or((
                StatusCode::NOT_FOUND,
                "unknown, expired or reserved resume token".into(),
            ))?;
        let record = reservation.record();
        let kind = record.kind;
        let agent_session = record.agent_session.clone();
        let model = record.model.clone();
        let session = tmux::resume_session(record).map_err(|e| (StatusCode::BAD_GATEWAY, e))?;
        if let Err(error) = reservation.complete() {
            // Launch succeeded. Returning an error could encourage a duplicate
            // resume; the store keeps a local tombstone for this token.
            tracing::warn!(%error, "resumed session but could not remove disk record");
        }
        log_closed_store_recovery();
        Ok::<_, (StatusCode, String)>((session, kind, agent_session, model))
    })
    .await
    .map_err(|_| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            "worker join error; resume outcome unknown".into(),
        )
    })??;
    // OpenCode's TUI takes no --model: switch it through the server.
    if kind == AgentKind::Opencode
        && let Some(model) = model
    {
        crate::opencode::restore_model(agent_session, model);
    }
    let complete = state.hub.rescan().await;
    let headers = rescan_headers(complete);
    let session = if complete {
        state.hub.find(&session.pane_id).unwrap_or(session)
    } else {
        session
    };
    Ok((headers, Json(session)))
}

#[derive(serde::Serialize)]
struct AgentsResponse {
    agents: Vec<AgentInfo>,
    /// Quick chats can be started here.
    quick: bool,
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

/// Usage that an agent's own server reported (the Codex app-server's rate
/// limits, OpenCode's usage limits), by agent id, and when.
static PUSHED_USAGE: Mutex<Vec<(AgentUsage, Instant)>> = Mutex::new(Vec::new());

/// Records usage that an agent's server reported: it is served instead of
/// the built-in numbers of that agent until those are fetched again.
pub fn push_usage(item: AgentUsage) {
    let mut pushed = PUSHED_USAGE.lock().unwrap_or_else(|e| e.into_inner());
    pushed.retain(|(u, _)| u.agent_id != item.agent_id);
    pushed.push((item, Instant::now()));
}

/// `items` with what agents' servers reported: the newer of the two wins.
fn merge_pushed(items: &mut Vec<AgentUsage>, fetched_at: Option<Instant>) {
    let pushed = PUSHED_USAGE.lock().unwrap_or_else(|e| e.into_inner());
    for (item, at) in pushed.iter() {
        match items.iter_mut().find(|u| u.agent_id == item.agent_id) {
            Some(slot) if fetched_at.is_none_or(|f| *at >= f) => *slot = item.clone(),
            Some(_) => {}
            None => items.push(item.clone()),
        }
    }
}

/// The built-in numbers as last fetched; fetches again (in the background)
/// when they are older than `max_age`.
pub fn raw_usage(cache: &Arc<Mutex<UsageCache>>, max_age: Duration) -> Vec<AgentUsage> {
    let (mut items, stale, fetched_at) = {
        let guard = cache.lock().unwrap();
        let stale = guard.fetched_at.is_none_or(|t| t.elapsed() >= max_age);
        (guard.items.clone(), stale, guard.fetched_at)
    };
    if stale {
        trigger_usage_refresh(cache.clone());
    }
    merge_pushed(&mut items, fetched_at);
    items
}

async fn get_usage(State(state): State<AppState>) -> Json<UsageResponse> {
    let raw = crate::usage_pace::with_statusline(
        &state.hub,
        raw_usage(&state.usage_cache, Duration::from_secs(180)),
    );
    Json(UsageResponse {
        usage: crate::usage_pace::enrich(&state.usage_cache, raw).await,
    })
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
    let base = crate::usage_pace::with_statusline(
        &state.hub,
        raw_usage(&state.usage_cache, Duration::from_secs(180)),
    );
    if req.commands.is_empty() {
        return Json(UsageResponse {
            usage: crate::usage_pace::enrich(&state.usage_cache, base).await,
        });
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
            if let Some(entry) = guard.custom.get(&cache_key)
                && entry
                    .fetched_at
                    .is_some_and(|t| t.elapsed() < Duration::from_secs(180))
            {
                if let Some(u) = &entry.usage {
                    by_id.insert(agent_id.clone(), u.clone());
                }
                continue;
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
        usage: crate::usage_pace::enrich(&state.usage_cache, by_id.into_values().collect()).await,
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
    tokio::spawn(refresh_usage(cache));
}

/// Reads the built-in numbers now.
pub async fn refresh_usage(cache: Arc<Mutex<UsageCache>>) {
    // Asked only when a client wanted usage
    let (agy, opencode) = tokio::join!(refresh_agy_usage(&cache), crate::opencode::usage_limits());
    if let Some(item) = opencode {
        push_usage(item);
    }
    let mut guard = cache.lock().unwrap();
    if let Some(agy) = agy {
        guard.items = vec![agy];
    }
    guard.fetched_at = Some(Instant::now());
    guard.refreshing = false;
}

/// How long a command that asks for an account's usage may take (they ask their servers).
const USAGE_LIMIT: Duration = Duration::from_secs(60);

/// `agy usage` starts every MCP server that agy is configured with (10 s of CPU and more), and
/// no option of 1.6.4 stops it. So it runs only where no server can be asked, and not often.
const AGY_COMMAND_EVERY: Duration = Duration::from_secs(3600);

/// agy's limits from the server of an open window, else from its command. `None` leaves the
/// numbers as they are.
async fn refresh_agy_usage(cache: &Mutex<UsageCache>) -> Option<AgentUsage> {
    if let Some(answer) = crate::resets::refresh_agy().await
        && let Some(usage) = parse_agy_usage_json("agy", &answer)
    {
        return Some(usage);
    }
    {
        let mut guard = cache.lock().unwrap();
        if !agy_command_due(guard.agy_command_at) {
            return None;
        }
        guard.agy_command_at = Some(Instant::now());
    }
    let command = tokio::task::spawn_blocking(fetch_agy_usage);
    command.await.ok().flatten()
}

fn agy_command_due(last: Option<Instant>) -> bool {
    last.is_none_or(|at| at.elapsed() >= AGY_COMMAND_EVERY)
}

fn fetch_agy_usage() -> Option<AgentUsage> {
    // Not into agy's own log directory: a log is named by the second and truncated at the
    // start, so this call would wipe the log of a window that started in the same second
    let output = Tool::leaving_servers("agy", USAGE_LIMIT)
        .args(["--log-file", "/dev/null", "usage", "--json"])
        .run()
        .ok()?
        .complete()?;
    let val = serde_json::from_slice::<serde_json::Value>(&output).ok()?;
    parse_agy_usage_json("agy", &val)
}

/// The output of `agy usage --json`, or `RetrieveUserQuotaSummary` of agy's server: the same
/// groups under other names.
fn parse_agy_usage_json(agent_id: &str, val: &serde_json::Value) -> Option<AgentUsage> {
    let groups = val
        .pointer("/command/data/groups")
        .or_else(|| val.pointer("/response/groups"))
        .and_then(|g| g.as_array())?;
    let group = groups
        .iter()
        .find(|g| {
            g.get("name")
                .or_else(|| g.get("displayName"))
                .and_then(|n| n.as_str())
                .is_some_and(|n| n.to_lowercase().contains("gemini"))
        })
        .or_else(|| groups.first())?;
    let buckets = group.get("buckets").and_then(|b| b.as_array())?;
    let mut primary: Option<u32> = None;
    let mut secondary: Option<u32> = None;
    let mut reset: Option<String> = None;
    let mut weekly: Option<f64> = None;
    let mut weekly_reset: Option<i64> = None;
    let now = crate::usage_pace::now_epoch();
    let offset = crate::usage_pace::local_offset(now);
    for b in buckets {
        let resets = b.get("reset_time").or_else(|| b.get("resetTime"));
        let left = b
            .get("remaining_fraction")
            .or_else(|| b.get("remainingFraction"))
            .and_then(|v| v.as_f64());
        // Proto JSON leaves a zero out: a limit used up has only its reset
        let Some(rem) = left.or_else(|| b.get("resetTime").map(|_| 0.0)) else {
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
                reset = resets.and_then(|v| v.as_str()).map(str::to_string);
            }
        } else if win == "weekly" || win.contains("week") {
            secondary = Some(used);
            weekly = Some(pace::round1((1.0 - rem).clamp(0.0, 1.0) * 100.0));
            weekly_reset =
                resets.and_then(|v| crate::usage_pace::weekly_reset_from_json(v, now, offset));
            if reset.is_none() {
                reset = resets.and_then(|v| v.as_str()).map(str::to_string);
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
        weekly_percent: weekly,
        weekly_reset_epoch: weekly_reset,
        ..AgentUsage::default()
    })
}

#[cfg(test)]
mod agy_usage_tests {
    use super::*;

    #[test]
    fn server_and_command_give_the_same() {
        let server: serde_json::Value = serde_json::from_str(include_str!(
            "../../tmux-harness-core/tests/fixtures/agy/quota-summary-1.6.4.json"
        ))
        .unwrap();
        let command = serde_json::json!({"command": {"data": {"groups": [
            {"name": "Claude and GPT models", "buckets": [
                {"window": "5h", "remaining_fraction": 1.0}]},
            {"name": "Gemini Models", "buckets": [
                {"window": "weekly", "remaining_fraction": 0.8281074,
                 "reset_time": "2026-12-29T09:54:30Z"},
                {"window": "5h", "remaining_fraction": 0.0046528666,
                 "reset_time": "2026-12-29T01:46:41Z"}]}]}}});
        let a = parse_agy_usage_json("agy", &server).unwrap();
        let b = parse_agy_usage_json("agy", &command).unwrap();
        assert_eq!(
            (a.primary_percent, a.secondary_percent),
            (Some(100), Some(17))
        );
        assert_eq!(a.weekly_percent, Some(17.2));
        assert!(a.weekly_reset_epoch.is_some());
        assert_eq!(
            serde_json::to_value(&a).unwrap(),
            serde_json::to_value(&b).unwrap()
        );
        assert_eq!(a.weekly_reset_epoch, b.weekly_reset_epoch);
    }

    #[test]
    fn a_limit_used_up_has_no_fraction() {
        let answer = serde_json::json!({"response": {"groups": [{"displayName": "Gemini Models",
            "buckets": [{"window": "5h", "resetTime": "2026-12-29T01:46:41Z"},
                        {"window": "weekly"}]}]}});
        let usage = parse_agy_usage_json("agy", &answer).unwrap();
        assert_eq!(
            (usage.primary_percent, usage.secondary_percent),
            (Some(100), None)
        );
    }

    #[test]
    fn the_command_does_not_run_often() {
        assert!(agy_command_due(None));
        assert!(!agy_command_due(Some(Instant::now())));
    }
}

fn run_custom_usage_command(agent_id: &str, cmd: &str) -> Option<AgentUsage> {
    let output = Tool::new("sh", USAGE_LIMIT)
        .args(["-c", cmd])
        .run()
        .ok()?
        .complete()?;
    let text = String::from_utf8_lossy(&output);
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
                        ..AgentUsage::default()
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
                    ..AgentUsage::default()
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
        if let Ok(v) = t.parse::<f64>()
            && (0.0..=100.0).contains(&v)
        {
            nums.push(v.round() as u32);
            if nums.len() == 2 {
                break;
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
        ..AgentUsage::default()
    })
}

/// The most items one page holds, whatever the client asks for.
const MAX_PAGE: usize = 500;

/// Which part of a transcript a client asks for. The defaults give the newest
/// 50 items.
#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct MessagesQuery {
    limit: Option<usize>,
    /// The `nextCursor` of the page after this one.
    before: Option<usize>,
    /// The id of the item at `before`, the oldest one the client has. The
    /// cursor is a position, which means something else once the transcript
    /// was replaced or shortened; the id tells.
    before_id: Option<String>,
    /// Extend the page until it holds this many of the user's prompts.
    turns: Option<usize>,
    /// Opt-in: truncate tool inputs/outputs, diffs and shell outputs to this
    /// many characters (0 omits them) and set `*_truncated` flags; clients
    /// fetch the full item on tap via `GET /v1/sessions/{id}/items/{itemId}`.
    max_body: Option<usize>,
    /// Shorthand for `maxBody=256` when `maxBody` is not set.
    #[serde(default)]
    compact: Option<String>,
}

impl MessagesQuery {
    /// The range of `items` to send; none when the item the client has is no
    /// longer there, so its pages do not belong to this transcript.
    fn range(&self, items: &[ChatItem]) -> Option<std::ops::Range<usize>> {
        let at = self.before.unwrap_or(items.len()).min(items.len());
        let end = match &self.before_id {
            Some(id) if items.get(at).is_none_or(|i| i.id() != id) => {
                items.iter().rposition(|i| i.id() == id)?
            }
            _ => at,
        };
        let mut start = end.saturating_sub(self.limit.unwrap_or(50).clamp(1, MAX_PAGE));
        if let Some(turns) = self.turns.filter(|t| *t > 0) {
            let oldest = items[..end]
                .iter()
                .enumerate()
                .rev()
                .filter(|(_, i)| matches!(i, ChatItem::User { .. }))
                .nth(turns - 1)
                .map_or(0, |(at, _)| at);
            start = start.min(oldest).max(end.saturating_sub(MAX_PAGE));
        }
        Some(start..end)
    }
}

async fn get_messages(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    Query(query): Query<MessagesQuery>,
    headers: HeaderMap,
) -> Result<Response, StatusCode> {
    let session = lookup_session(&state.hub, &id).await?;
    let path = PathBuf::from(&session.transcript_path);
    let max_body = resolve_max_body(query.max_body, query.compact.as_deref());

    // From the live follower when a connection has the transcript open, else
    // from a one-off parse.
    let (mut items, next_cursor, total, byte_offset) = state
        .followers
        .snapshot(session.agent, &path, &session.id, move |all, offset| {
            let range = query.range(all)?;
            let next_cursor = (range.start > 0).then_some(range.start);
            Some((all[range].to_vec(), next_cursor, all.len(), offset))
        })
        .await
        .ok_or(StatusCode::INTERNAL_SERVER_ERROR)?
        .ok_or(StatusCode::GONE)?;

    if let Some(limit) = max_body {
        for item in &mut items {
            item.compact(limit);
        }
    }

    // The draft comes from the pane's poller when one runs, else from a capture.
    let (pending_prompt, pending_attachments) = match state.panes.peek(&session.pane_id) {
        Some(view) => (view.draft, view.attachments),
        // The dialog stands in the place of the composer
        None if session.dialog.is_some() => (None, Vec::new()),
        None => {
            let pane_id = session.pane_id.clone();
            let images = state.images.clone();
            tokio::task::spawn_blocking(move || tmux::capture_pending_state(&pane_id, &images))
                .await
                .unwrap_or((None, Vec::new()))
        }
    };

    let pending_chips = pending_prompt
        .as_deref()
        .map(|t| draft_chips(&session.pane_id, t, &state.images))
        .unwrap_or_default();

    Ok(json_with_etag(
        &headers,
        &MessagesResponse {
            session,
            items,
            next_cursor,
            total,
            byte_offset,
            pending_prompt,
            pending_attachments,
            pending_chips,
        },
    ))
}

/// Fetch one full, un-compacted transcript item by id (used when a client
/// expands a truncated tool/diff/shell item from `?compact=1` / `?maxBody=N`).
async fn get_session_item(
    State(state): State<AppState>,
    AxumPath((id, item_id)): AxumPath<(String, String)>,
    headers: HeaderMap,
) -> Result<Response, StatusCode> {
    let session = lookup_session(&state.hub, &id).await?;
    let path = PathBuf::from(&session.transcript_path);
    let item = state
        .followers
        .snapshot(session.agent, &path, &session.id, move |all, _| {
            all.iter().rev().find(|i| i.id() == item_id).cloned()
        })
        .await
        .ok_or(StatusCode::INTERNAL_SERVER_ERROR)?
        .ok_or(StatusCode::NOT_FOUND)?;
    Ok(json_with_etag(&headers, &item))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct EventsQuery {
    offset: Option<u64>,
    max_body: Option<usize>,
    #[serde(default)]
    compact: Option<String>,
    /// Opt-in: emit `item.append` (for growing Assistant/Thinking text) and
    /// `item.patch` (for ToolCall/Diff/Shell updates) instead of resending the
    /// whole `ChatItem` on every in-place update.
    #[serde(default)]
    deltas: Option<String>,
    /// Opt-in: binary messages, together one raw deflate stream (see [`Wire`]).
    #[serde(default)]
    deflate: Option<String>,
}

/// A connection's view of one transcript: a shared follower, re-pointed when
/// the session's transcript changes.
struct TranscriptFeed {
    followers: Followers,
    kind: AgentKind,
    path: PathBuf,
    session_id: String,
    key: Option<FollowKey>,
    sub: Option<Subscription>,
}

impl TranscriptFeed {
    /// Starts following; returns the feed, the replay and the offset it is
    /// current up to. Without a transcript path yet the replay is empty.
    async fn open(
        followers: Followers,
        kind: AgentKind,
        path: PathBuf,
        session_id: String,
        replay: Replay,
    ) -> (Self, Vec<ChatItem>, u64) {
        let mut sub = followers.follow(kind, &path, &session_id, replay).await;
        let (items, offset) = sub.as_mut().map_or((Vec::new(), 0), |s| {
            (std::mem::take(&mut s.replay), s.offset)
        });
        let key = sub
            .is_some()
            .then(|| FollowKey::new(kind, &path, &session_id));
        let feed = Self {
            followers,
            kind,
            path,
            session_id,
            key,
            sub,
        };
        (feed, items, offset)
    }

    /// Whether the session's transcript is still unknown. OpenCode also needs
    /// its session id to query the database.
    fn needs_discovery(&self) -> bool {
        self.path.as_os_str().is_empty()
            || (self.kind == AgentKind::Opencode && raw_session_id(&self.session_id).is_none())
    }

    /// Follows another transcript if `path` and `session_id` name one. Returns
    /// all of its items and its offset, or `None` when nothing changed.
    async fn retarget(
        &mut self,
        path: PathBuf,
        session_id: String,
    ) -> Option<(Vec<ChatItem>, u64)> {
        if path.as_os_str().is_empty() {
            return None;
        }
        let key = FollowKey::new(self.kind, &path, &session_id);
        if self.key.as_ref() == Some(&key) {
            return None;
        }
        // Follow the new one before letting go of the old one.
        let mut sub = self
            .followers
            .follow(self.kind, &path, &session_id, Replay::All)
            .await?;
        let replay = (std::mem::take(&mut sub.replay), sub.offset);
        self.path = path;
        self.session_id = session_id;
        self.key = Some(key);
        self.sub = Some(sub);
        Some(replay)
    }

    /// The next update; never resolves without a transcript.
    async fn recv(&mut self) -> Update {
        match self.sub.as_mut() {
            Some(sub) => sub.recv().await,
            None => std::future::pending().await,
        }
    }
}

async fn ws_session(
    ws: WebSocketUpgrade,
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    Query(query): Query<EventsQuery>,
) -> Result<Response, StatusCode> {
    let session = find_session(&id).await?;
    let max_body = resolve_max_body(query.max_body, query.compact.as_deref());
    let deltas = parse_bool_flag(query.deltas.as_deref());
    Ok(serve_ws_opts(
        ws,
        state,
        session,
        query.offset.unwrap_or(0),
        max_body,
        deltas,
        parse_bool_flag(query.deflate.as_deref()),
    ))
}

#[cfg(test)]
pub(crate) fn serve_ws(
    ws: WebSocketUpgrade,
    state: AppState,
    session: SessionInfo,
    initial_offset: u64,
    deflate: bool,
) -> Response {
    serve_ws_opts(ws, state, session, initial_offset, None, false, deflate)
}

pub(crate) fn serve_ws_opts(
    ws: WebSocketUpgrade,
    state: AppState,
    session: SessionInfo,
    initial_offset: u64,
    max_body: Option<usize>,
    deltas: bool,
    deflate: bool,
) -> Response {
    ws.on_upgrade(move |socket| {
        let wire = Wire::new(socket, deflate);
        handle_ws(wire, state, session, initial_offset, max_body, deltas)
    })
}

/// Tracks the last sent (already compacted) version of each `ChatItem` on a
/// chat WebSocket so in-place updates can emit `item.append` or `item.patch`
/// instead of resending the entire item.
#[derive(Default)]
struct ItemDeltaTracker {
    enabled: bool,
    sent: HashMap<String, ChatItem>,
}

impl ItemDeltaTracker {
    fn new(enabled: bool) -> Self {
        Self {
            enabled,
            sent: HashMap::new(),
        }
    }

    fn clear(&mut self) {
        self.sent.clear();
    }

    /// Returns the JSON frame to send for `item`, or `None` if identical to the
    /// last version already sent on this connection.
    fn frame_for(&mut self, item: &ChatItem, offset: u64) -> Option<serde_json::Value> {
        if !self.enabled {
            return Some(serde_json::json!({
                "type": "item",
                "item": item,
                "byteOffset": offset,
            }));
        }
        let id = item.id().to_string();
        if let Some(prev) = self.sent.get(&id) {
            if prev == item {
                return None;
            }
            if let Some(delta_frame) = compute_item_delta(prev, item, offset) {
                self.sent.insert(id, item.clone());
                return Some(delta_frame);
            }
        }
        self.sent.insert(id, item.clone());
        Some(serde_json::json!({
            "type": "item",
            "item": item,
            "byteOffset": offset,
        }))
    }
}

/// Computes an `item.append` (for growing Assistant/Thinking text) or
/// `item.patch` (for ToolCall/Diff/Shell updates) frame between two versions of
/// the same item; returns `None` to fall back to a full `item` frame.
fn compute_item_delta(prev: &ChatItem, next: &ChatItem, offset: u64) -> Option<serde_json::Value> {
    match (prev, next) {
        (
            ChatItem::Assistant {
                id,
                timestamp: t1,
                markdown: m1,
                images: i1,
            },
            ChatItem::Assistant {
                timestamp: t2,
                markdown: m2,
                images: i2,
                ..
            },
        ) if t1 == t2 && i1 == i2 && m2.len() > m1.len() && m2.starts_with(m1.as_str()) => {
            Some(serde_json::json!({
                "type": "item.append",
                "id": id,
                "field": "markdown",
                "from": m1.len(),
                "delta": &m2[m1.len()..],
                "byteOffset": offset,
            }))
        }
        (
            ChatItem::Thinking {
                id,
                timestamp: t1,
                text: s1,
            },
            ChatItem::Thinking {
                timestamp: t2,
                text: s2,
                ..
            },
        ) if t1 == t2 && s2.len() > s1.len() && s2.starts_with(s1.as_str()) => {
            Some(serde_json::json!({
                "type": "item.append",
                "id": id,
                "field": "text",
                "from": s1.len(),
                "delta": &s2[s1.len()..],
                "byteOffset": offset,
            }))
        }
        (ChatItem::ToolCall { .. }, ChatItem::ToolCall { id, .. })
        | (ChatItem::Diff { .. }, ChatItem::Diff { id, .. })
        | (ChatItem::Shell { .. }, ChatItem::Shell { id, .. }) => {
            let (serde_json::Value::Object(p), serde_json::Value::Object(n)) = (
                serde_json::to_value(prev).ok()?,
                serde_json::to_value(next).ok()?,
            ) else {
                return None;
            };
            let mut patch = serde_json::Map::new();
            for (k, v) in &n {
                if p.get(k) != Some(v) {
                    patch.insert(k.clone(), v.clone());
                }
            }
            for k in p.keys() {
                if !n.contains_key(k) {
                    patch.insert(k.clone(), serde_json::Value::Null);
                }
            }
            if patch.is_empty() {
                return None;
            }
            Some(serde_json::json!({
                "type": "item.patch",
                "id": id,
                "patch": patch,
                "byteOffset": offset,
            }))
        }
        _ => None,
    }
}

async fn send_frame(socket: &mut Wire, frame: serde_json::Value) -> bool {
    socket
        .send(WsMessage::Text(frame.to_string().into()))
        .await
        .is_ok()
}

async fn send_items(
    socket: &mut Wire,
    items: &[ChatItem],
    offset: u64,
    max_body: Option<usize>,
    tracker: &mut ItemDeltaTracker,
) -> bool {
    for item in items {
        let compacted;
        let item = match max_body {
            Some(limit) => {
                compacted = {
                    let mut c = item.clone();
                    c.compact(limit);
                    c
                };
                &compacted
            }
            None => item,
        };
        let Some(frame) = tracker.frame_for(item, offset) else {
            continue;
        };
        if !send_frame(socket, frame).await {
            return false;
        }
    }
    true
}

/// What this connection last told its client about the pane, so that it only
/// sends what changed.
#[derive(Default)]
struct PaneSent {
    state: (Option<String>, Option<String>),
    modal: Option<String>,
    dialog: Option<Dialog>,
    pane_error: Option<String>,
    queued: bool,
    queue_size: u32,
    queue: Vec<String>,
    send_now: Option<SendNow>,
    take_back: Option<TakeBack>,
    can_background: bool,
    compacting: bool,
    draft: Option<String>,
    attachments: Vec<PendingAttachment>,
}

impl PaneSent {
    /// The `state` and `draft` frames `view` calls for. While the client's own
    /// draft is still being typed into the pane (`include_draft` false) the
    /// pane's draft is not reported back.
    fn frames(
        &mut self,
        view: &PaneView,
        include_draft: bool,
        chips: impl FnOnce(&str) -> Vec<ImageChip>,
    ) -> Vec<serde_json::Value> {
        let mut frames = Vec::new();
        let state = (view.effective_state(), view.prompt.clone());
        if state != self.state
            || view.modal != self.modal
            || view.dialog != self.dialog
            || view.pane_error != self.pane_error
            || view.queued != self.queued
            || view.queue_size != self.queue_size
            || view.queue != self.queue
            || view.send_now != self.send_now
            || view.take_back != self.take_back
            || view.can_background != self.can_background
            || view.compacting != self.compacting
        {
            self.state = state;
            self.modal = view.modal.clone();
            self.dialog = view.dialog.clone();
            self.pane_error = view.pane_error.clone();
            self.queued = view.queued;
            self.queue_size = view.queue_size;
            self.queue = view.queue.clone();
            self.send_now = view.send_now.clone();
            self.take_back = view.take_back.clone();
            self.can_background = view.can_background;
            self.compacting = view.compacting;
            let mut frame = serde_json::json!({
                "type": "state",
                "state": view.effective_state(),
                "prompt": view.prompt,
                "modal": view.modal,
                "dialog": view.dialog,
                "paneError": view.pane_error,
                "queued": view.queued,
            });
            // Omitted when none
            if view.queue_size > 0 {
                frame["queueSize"] = view.queue_size.into();
            }
            if !view.queue.is_empty() {
                frame["queue"] = view.queue.clone().into();
            }
            if let Some(send_now) = &view.send_now {
                frame["sendNow"] = serde_json::json!(send_now);
            }
            if let Some(take_back) = &view.take_back {
                frame["takeBack"] = serde_json::json!(take_back);
            }
            // Omitted when false
            if view.can_background {
                frame["canBackground"] = true.into();
            }
            if view.compacting {
                frame["compacting"] = true.into();
            }
            frames.push(frame);
        }
        if include_draft && (view.draft != self.draft || view.attachments != self.attachments) {
            self.draft = view.draft.clone();
            self.attachments = view.attachments.clone();
            frames.push(serde_json::json!({
                "type": "draft",
                "text": view.draft.clone().unwrap_or_default(),
                "attachments": view.attachments,
                "chips": chips(view.draft.as_deref().unwrap_or("")),
            }));
        }
        frames
    }
}

/// Whether the agent's latest word in the transcript is a structured error or retry item. The
/// screen's pane error (`PaneView::pane_error`) is the fallback for agents without such an item:
/// while the transcript already tells of the error, the pane error would show it a second time,
/// so it is left out until something else follows (see "Errors" in docs/design.md).
#[derive(Default)]
struct StructuredError(bool);

impl StructuredError {
    /// Folds items in; returns whether the flag changed.
    fn observe(&mut self, items: &[ChatItem]) -> bool {
        let before = self.0;
        for item in items {
            match item {
                ChatItem::System {
                    status: Some(status),
                    ..
                } if status == "error" || status == "retrying" => self.0 = true,
                // Notices (compaction, background tasks) say nothing about the turn
                ChatItem::System { .. } => {}
                _ => self.0 = false,
            }
        }
        self.0 != before
    }

    fn apply<'a>(&self, view: &'a PaneView) -> std::borrow::Cow<'a, PaneView> {
        if self.0 && view.pane_error.is_some() {
            let mut view = view.clone();
            view.pane_error = None;
            std::borrow::Cow::Owned(view)
        } else {
            std::borrow::Cow::Borrowed(view)
        }
    }
}

async fn push_pane_view(
    socket: &mut Wire,
    sent: &mut PaneSent,
    view: &PaneView,
    structured: &StructuredError,
    include_draft: bool,
    pane_id: &str,
    images: &ImageStore,
) -> bool {
    let view = structured.apply(view);
    for frame in sent.frames(&view, include_draft, |t| draft_chips(pane_id, t, images)) {
        if !send_frame(socket, frame).await {
            return false;
        }
    }
    true
}

async fn handle_ws(
    mut socket: Wire,
    state: AppState,
    mut session: SessionInfo,
    initial_offset: u64,
    max_body: Option<usize>,
    deltas: bool,
) {
    let images = state.images.clone();
    let pane_id = session.pane_id.clone();
    let mut item_tracker = ItemDeltaTracker::new(deltas);

    // Replay any items appended strictly after `initial_offset` (lossless across
    // reconnects!), or the last 50 for a fresh connection.
    let replay = if initial_offset > 0 {
        Replay::After(initial_offset)
    } else {
        Replay::Last(BACKLOG)
    };
    let (mut feed, replayed, current_offset) = TranscriptFeed::open(
        state.followers.clone(),
        session.agent,
        PathBuf::from(&session.transcript_path),
        session.id.clone(),
        replay,
    )
    .await;
    if !send_items(
        &mut socket,
        &replayed,
        current_offset,
        max_body,
        &mut item_tracker,
    )
    .await
    {
        return;
    }
    let mut structured = StructuredError::default();
    structured.observe(&replayed);
    let ready_frame = serde_json::json!({
        "type": "ready",
        "byteOffset": current_offset,
    });
    if !send_frame(&mut socket, ready_frame).await {
        return;
    }

    let mut pane = state.panes.watch(&pane_id).await;
    let mut hub_events = state.hub.subscribe();
    let mut sent = PaneSent::default();
    let mut ignore_draft_until: Option<Instant> = None;
    // Answers of sends that run off the loop.
    let (frames_tx, mut frames_rx) = mpsc::unbounded_channel::<serde_json::Value>();

    // Immediately push any pending draft or staged attachment already present in the terminal
    // so fresh connects and reconnects never open with an empty composer.
    let view = pane.rx.borrow_and_update().clone();
    sent.draft = view.draft.clone();
    sent.attachments = view.attachments.clone();
    if sent.draft.is_some() || !sent.attachments.is_empty() {
        let draft_frame = serde_json::json!({
            "type": "draft",
            "text": sent.draft.as_deref().unwrap_or(""),
            "attachments": sent.attachments,
            "chips": draft_chips(&pane_id, sent.draft.as_deref().unwrap_or(""), &images),
        });
        if !send_frame(&mut socket, draft_frame).await {
            return;
        }
    }
    if !push_pane_view(
        &mut socket,
        &mut sent,
        &view,
        &structured,
        true,
        &pane_id,
        &images,
    )
    .await
    {
        return;
    }

    // Low-frequency tick that finds the transcript of a brand-new pane that had
    // none when the connection opened.
    let mut discovery_tick = tokio::time::interval(Duration::from_secs(5));
    discovery_tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
    let mut ping_tick = tokio::time::interval(Duration::from_secs(20));
    ping_tick.set_missed_tick_behavior(MissedTickBehavior::Skip);

    loop {
        let suppression_end = ignore_draft_until;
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
                                    // Spaces at the end of the draft are the user's: the
                                    // pane's draft reports them back (see `PaneCursor`).
                                    let text = val
                                        .get("text")
                                        .and_then(|v| v.as_str())
                                        .unwrap_or("")
                                        .trim_start()
                                        .trim_end_matches(['\n', '\r'])
                                        .to_string();
                                    let text = if text.trim().is_empty() { String::new() } else { text };
                                    let clear_first = val
                                        .get("clearFirst")
                                        .and_then(|v| v.as_bool())
                                        .unwrap_or(false);
                                    sent.draft = (!text.is_empty()).then_some(text.clone());
                                    ignore_draft_until = Some(Instant::now() + Duration::from_millis(450));
                                    let replaces = val
                                        .get("replaces")
                                        .and_then(|v| v.as_str())
                                        .map(str::to_string);
                                    let place = order::queue(&pane_id);
                                    let (st, target) = (state.clone(), Target::shown(session.clone()));
                                    let typed = order::complete(async move {
                                        crate::sending::deliver(
                                            &st, place, &target, &text, false,
                                            crate::sending::Wishes { clear_first, replaces, ..Default::default() },
                                        )
                                        .await
                                    })
                                    .await;
                                    if let Some(Err(e)) = typed {
                                        log_failed_send(&session, &e);
                                        let _ = send_frame(&mut socket, crate::sending::error_frame(&e)).await;
                                    }
                                }
                                "send" => {
                                    let text = val.get("text").and_then(|v| v.as_str()).unwrap_or("").trim();
                                    let clear_first = val
                                        .get("clearFirst")
                                        .and_then(|v| v.as_bool())
                                        .unwrap_or(false);
                                    let replaces = val
                                        .get("replaces")
                                        .and_then(|v| v.as_str())
                                        .map(str::to_string);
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
                                        sent.draft = None;
                                        sent.attachments.clear();
                                        ignore_draft_until = Some(Instant::now() + Duration::from_millis(500));
                                        // Off the loop: the answer waits for the agent to take
                                        // the prompt, and the connection keeps serving meanwhile.
                                        let id = val
                                            .get("operationId")
                                            .and_then(|v| v.as_str())
                                            .map(str::to_string);
                                        let sent = crate::sending::submit(
                                            state.clone(),
                                            order::queue(&pane_id),
                                            Target::shown(session.clone()),
                                            combined,
                                            crate::sending::Wishes {
                                                clear_first,
                                                replaces,
                                                force: val.get("force").and_then(|v| v.as_bool()).unwrap_or(false),
                                                when_ready: false,
                                                now: val.get("now").and_then(|v| v.as_bool()).unwrap_or(false),
                                            },
                                            id.clone(),
                                        );
                                        let tx = frames_tx.clone();
                                        tokio::spawn(async move {
                                            let mut frame = match sent.await {
                                                Ok(d) => crate::sending::sent_frame(&d),
                                                Err(e) => crate::sending::error_frame(&e),
                                            };
                                            if let Some(id) = id {
                                                frame["operationId"] = id.into();
                                            }
                                            let _ = tx.send(frame);
                                        });
                                    }
                                }
                                "respond" => {
                                    // Off the loop: agy's form is answered key by key.
                                    let (st, tx) = (state.clone(), frames_tx.clone());
                                    let place = order::queue(&pane_id);
                                    let target = Target::shown(session.clone()).answering();
                                    tokio::spawn(order::complete(async move {
                                        let outcome = match serde_json::from_value::<RespondRequest>(val) {
                                            Ok(req) if req.action.is_empty() => return,
                                            Ok(req) => answer(&st.hub, place, &target, &req).await,
                                            Err(e) => respond_error(crate::permissions::Respond::Refused(
                                                format!("bad answer: {e}"),
                                            )),
                                        };
                                        if let Some((code, _, message)) = outcome {
                                            let _ = tx.send(serde_json::json!({
                                                "type": "error",
                                                "code": code,
                                                "message": message,
                                            }));
                                        }
                                    }));
                                }
                                _ => {}
                            }
                        }
                    }
                    WsMessage::Close(_) => break,
                    _ => {}
                }
            }
            Some(frame) = frames_rx.recv() => {
                if !send_frame(&mut socket, frame).await {
                    break;
                }
            }
            update = feed.recv() => {
                if !send_items(&mut socket, &update.items, update.offset, max_body, &mut item_tracker).await {
                    return;
                }
                if structured.observe(&update.items) {
                    let view = pane.rx.borrow().clone();
                    if !push_pane_view(&mut socket, &mut sent, &view, &structured, true, &pane_id, &images).await {
                        return;
                    }
                }
            }
            changed = pane.rx.changed() => {
                if changed.is_err() {
                    break;
                }
                let view = pane.rx.borrow_and_update().clone();
                let include_draft = ignore_draft_until.is_none_or(|t| Instant::now() >= t);
                if include_draft {
                    ignore_draft_until = None;
                }
                if !push_pane_view(&mut socket, &mut sent, &view, &structured, include_draft, &pane_id, &images).await {
                    return;
                }
            }
            _ = async {
                match suppression_end {
                    Some(t) => tokio::time::sleep_until(t.into()).await,
                    None => std::future::pending().await,
                }
            } => {
                // The client's own draft has had time to show up in the pane.
                ignore_draft_until = None;
                let view = pane.rx.borrow().clone();
                if !push_pane_view(&mut socket, &mut sent, &view, &structured, true, &pane_id, &images).await {
                    return;
                }
            }
            event = hub_events.recv() => {
                // The session's transcript changed (a new session in the pane).
                if let Ok(HubEvent::SessionAdded { session: s } | HubEvent::SessionUpdated { session: s }) = event
                    && s.pane_id == pane_id
                    && {
                        // What the client sees from now on is what its actions mean
                        if s.agent == session.agent {
                            session = s.clone();
                        }
                        true
                    }
                    && let Some((items, offset)) =
                        feed.retarget(PathBuf::from(&s.transcript_path), s.id.clone()).await
                    && !{
                        structured = StructuredError::default();
                        structured.observe(&items);
                        item_tracker.clear();
                        send_items(&mut socket, &items, offset, max_body, &mut item_tracker).await
                    }
                {
                    return;
                }
            }
            _ = discovery_tick.tick() => {
                if feed.needs_discovery() {
                    // Hub events (above) cover this once the registry publishes
                    // transcript paths; until then ask discovery, as before.
                    let found = find_session(&pane_id).await.ok().filter(|s| !s.transcript_path.is_empty());
                    if let Some(found) = found
                        && let Some((items, offset)) =
                            feed.retarget(PathBuf::from(found.transcript_path), found.id).await
                        && !{
                        structured = StructuredError::default();
                        structured.observe(&items);
                        item_tracker.clear();
                        send_items(&mut socket, &items, offset, max_body, &mut item_tracker).await
                    }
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

/// A failed send as the HTTP answer: the status and `{"code","message","phase","duplicateRisk"}`.
fn send_error_response(e: &tmux_harness_core::send::SendError) -> Response {
    let status = StatusCode::from_u16(e.http_status()).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    (status, Json(e.to_json())).into_response()
}

async fn send_message(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    Json(req): Json<SendRequest>,
) -> Response {
    use tmux_harness_core::send::SendError;
    let session = match find_session(&id).await {
        Ok(session) => session,
        Err(status) => {
            let (_, message) = session_lookup_error(status);
            let code = if status == StatusCode::NOT_FOUND {
                "session_not_found"
            } else {
                "registry_unavailable"
            };
            return (
                status,
                Json(SendError::before_write(code, message).to_json()),
            )
                .into_response();
        }
    };
    let mut parts = Vec::new();
    for img_id in &req.images {
        if let Some(path) = state.images.file_path(img_id) {
            parts.push(path.to_string_lossy().into_owned());
        }
    }
    // A draft keeps the spaces its last line ends with; a prompt that is sent does not need them.
    let text = if req.submit {
        req.text.trim()
    } else {
        req.text.trim_start().trim_end_matches(['\n', '\r'])
    };
    if !text.trim().is_empty() {
        parts.push(text.to_string());
    }
    if parts.is_empty() && !(req.clear_first && !req.submit) {
        let e = SendError::before_write("empty_message", "empty message");
        return (StatusCode::BAD_REQUEST, Json(e.to_json())).into_response();
    }
    let combined = parts.join("\n");
    let place = order::queue(&session.pane_id);
    let target = Target::named(session, &id);
    let wishes = crate::sending::Wishes {
        clear_first: req.clear_first,
        replaces: req.replaces,
        force: req.force,
        when_ready: req.when_ready,
        now: req.now,
    };
    if req.submit {
        let id = req.operation_id;
        return match crate::sending::submit(state, place, target, combined, wishes, id).await {
            Ok(delivery) => Json(delivery).into_response(),
            Err(e) => send_error_response(&e),
        };
    }
    let typed = order::complete(async move {
        crate::sending::deliver(&state, place, &target, &combined, false, wishes)
            .await
            .inspect_err(|e| log_failed_send(&target.session, e))
    });
    match typed.await {
        // A draft has nothing to report.
        Some(Ok(_)) => StatusCode::NO_CONTENT.into_response(),
        Some(Err(e)) => send_error_response(&e),
        None => send_error_response(&SendError::after_enter("send_failed", "worker join error")),
    }
}

/// The phone only shows the message; the log keeps which pane it was, to find the cause. Never
/// the text of the prompt.
pub(crate) fn log_failed_send(session: &SessionInfo, e: &SendError) {
    // The client asks again until the agent has started
    if e.code == "not_ready" {
        return;
    }
    tracing::warn!(
        session = %session.id,
        pane = %session.pane_id,
        code = %e.code,
        phase = ?e.phase,
        "send failed: {}",
        e.message
    );
}

#[derive(Deserialize, Default)]
struct QueueSendRequest {
    /// The one prompt that is meant, where the agent can choose.
    #[serde(default)]
    id: Option<String>,
}

/// Hands queued prompts to the running turn (see "Sending now" in `docs/design.md`).
async fn send_queued(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    req: Option<Json<QueueSendRequest>>,
) -> Response {
    let session = match lookup_session(&state.hub, &id).await {
        Ok(session) => session,
        Err(e) => return session_lookup_error(e).into_response(),
    };
    let place = order::queue(&session.pane_id);
    let target = Target::named(session, &id);
    let only = req.and_then(|r| r.0.id);
    let done = order::complete(async move {
        crate::sending::send_queued(&state, place, &target, only)
            .await
            .inspect_err(|e| log_failed_send(&target.session, e))
    });
    match done.await {
        Some(Ok(())) => StatusCode::NO_CONTENT.into_response(),
        Some(Err(e)) => send_error_response(&e),
        None => send_error_response(&SendError::after_enter("send_failed", "worker join error")),
    }
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct QueueTakeRequest {
    /// The one prompt that is meant, where the agent can choose.
    id: Option<String>,
    /// The client's name for this request: asked again with it (the answer got lost), the same
    /// prompts are the answer.
    operation_id: Option<String>,
}

/// Takes queued prompts back to edit them (see "Taking back" in `docs/design.md`).
async fn take_queued(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    req: Option<Json<QueueTakeRequest>>,
) -> Response {
    let session = match lookup_session(&state.hub, &id).await {
        Ok(session) => session,
        Err(e) => return session_lookup_error(e).into_response(),
    };
    let place = order::queue(&session.pane_id);
    let target = Target::named(session, &id);
    let req = req.map(|r| r.0).unwrap_or_default();
    let done = order::complete(async move {
        crate::sending::take_queued(&state, place, &target, req.id, req.operation_id)
            .await
            .inspect_err(|e| log_failed_send(&target.session, e))
    });
    match done.await {
        Some(Ok(prompts)) => Json(serde_json::json!({ "prompts": prompts })).into_response(),
        Some(Err(e)) => send_error_response(&e),
        None => send_error_response(&SendError::after_enter("send_failed", "worker join error")),
    }
}

#[derive(Deserialize)]
struct ModelRequest {
    model: String,
}

/// Switches the model of a running session (see `docs/design.md`).
async fn set_model(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    Json(req): Json<ModelRequest>,
) -> Result<StatusCode, (StatusCode, String)> {
    let model = req.model.trim().to_string();
    if !tmux::valid_model(&model) {
        return Err((StatusCode::BAD_REQUEST, "invalid model id".into()));
    }
    let session = lookup_session(&state.hub, &id)
        .await
        .map_err(session_lookup_error)?;
    let place = order::queue(&session.pane_id);
    let target = Target::named(session, &id);
    order::complete(switch_model(state, place, target, model))
        .await
        .unwrap_or_else(|| {
            let message = "worker join error".to_string();
            Err((StatusCode::INTERNAL_SERVER_ERROR, message))
        })
}

async fn switch_model(
    state: AppState,
    place: Place,
    target: Target,
    model: String,
) -> Result<StatusCode, (StatusCode, String)> {
    let (_turn, session) = order::admit(&state.hub, place, &target).await?;
    match session.agent {
        AgentKind::Claude | AgentKind::Agy => {
            type_command(&state, &session, format!("/model {model}")).await
        }
        AgentKind::Codex => backend_answer(
            crate::codex::set_model(&session.pane_id, &model).await,
            "not supported without the Codex app-server; start Codex with --model",
        ),
        AgentKind::Opencode => backend_answer(
            crate::opencode::set_model(&session.pane_id, &model).await,
            "not supported without the OpenCode server; start OpenCode with a model",
        ),
    }
}

#[derive(Deserialize)]
struct EffortRequest {
    effort: String,
}

/// Switches the reasoning effort of a running session (see `docs/design.md`).
async fn set_effort(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    Json(req): Json<EffortRequest>,
) -> Result<StatusCode, (StatusCode, String)> {
    let effort = req.effort.trim().to_string();
    if !tmux::valid_effort(&effort) {
        return Err((StatusCode::BAD_REQUEST, "invalid effort".into()));
    }
    let session = lookup_session(&state.hub, &id)
        .await
        .map_err(session_lookup_error)?;
    let place = order::queue(&session.pane_id);
    let target = Target::named(session, &id);
    order::complete(switch_effort(state, place, target, effort))
        .await
        .unwrap_or_else(|| {
            let message = "worker join error".to_string();
            Err((StatusCode::INTERNAL_SERVER_ERROR, message))
        })
}

async fn switch_effort(
    state: AppState,
    place: Place,
    target: Target,
    effort: String,
) -> Result<StatusCode, (StatusCode, String)> {
    let (_turn, session) = order::admit(&state.hub, place, &target).await?;
    match session.agent {
        AgentKind::Claude => {
            let refused = match type_command(&state, &session, format!("/effort {effort}")).await {
                Err((StatusCode::BAD_GATEWAY, why)) if effort::has_level(&effort) => why,
                done => return done,
            };
            // It could not save the level as the default: for this session it needs no file
            slide_effort(&state, &session, effort)
                .await
                .map_err(|_| (StatusCode::BAD_GATEWAY, refused))
        }
        AgentKind::Agy => type_command(&state, &session, format!("/effort {effort}")).await,
        AgentKind::Codex => backend_answer(
            crate::codex::set_effort(&session.pane_id, &effort).await,
            "not supported without the Codex app-server",
        ),
        AgentKind::Opencode => backend_answer(
            crate::opencode::set_effort(&session.pane_id, &effort).await,
            "not supported without the OpenCode server",
        ),
    }
}

/// Sets the level in Claude's effort slider, for this session only.
async fn slide_effort(
    state: &AppState,
    session: &SessionInfo,
    level: String,
) -> Result<StatusCode, (StatusCode, String)> {
    type_command(state, session, "/effort".into()).await?;
    let pane = session.pane_id.clone();
    state.hub.note_own_write(&pane);
    let slid =
        tokio::task::spawn_blocking(move || effort::slide(&mut tmux::PaneModePort(&pane), &level))
            .await;
    state.hub.note_own_write(&session.pane_id);
    match slid {
        Ok(Ok(())) => Ok(StatusCode::NO_CONTENT),
        Ok(Err(why)) => Err((StatusCode::BAD_GATEWAY, why)),
        Err(_) => Err((
            StatusCode::INTERNAL_SERVER_ERROR,
            "worker join error".into(),
        )),
    }
}

/// How long Claude may take to answer a typed command. Without an answer (it asks something
/// first, say) the command counts as taken.
const ANSWER_WITHIN: Duration = Duration::from_millis(1500);

/// Why Claude refused the command that was just typed. `seen` is the length of the transcript
/// before that, `before` the notice that was on the screen.
fn refusal(
    pane: &str,
    transcript: &std::path::Path,
    seen: u64,
    before: Option<&Outcome>,
) -> Option<String> {
    let deadline = std::time::Instant::now() + ANSWER_WITHIN;
    let mut last = None;
    loop {
        let (now, open) = match effort::recorded(transcript, seen) {
            Some(answer) => (Some(answer), false),
            None => {
                let screen = tmux::capture_plain(pane, 60).unwrap_or_default();
                let open = effort::slider(&screen).is_some() || detect_dialog(&screen).is_some();
                let shown = effort::notice(&screen);
                // The same one again may be the old one, unless nothing else comes
                let fresh = shown.as_ref() != before;
                last.clone_from(&shown);
                (shown.filter(|_| fresh), open)
            }
        };
        match now {
            Some(Outcome::Refused(why)) => return Some(why),
            Some(Outcome::Set) => return None,
            None if open => return None,
            None => {}
        }
        if std::time::Instant::now() >= deadline {
            return match last {
                Some(Outcome::Refused(why)) => Some(why),
                _ => None,
            };
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// What a structured backend answered; `None` when it does not have the pane.
fn backend_answer(
    answer: Option<Result<(), String>>,
    without: &str,
) -> Result<StatusCode, (StatusCode, String)> {
    match answer {
        Some(Ok(())) => Ok(StatusCode::NO_CONTENT),
        Some(Err(why)) => Err((StatusCode::BAD_GATEWAY, why)),
        None => Err((StatusCode::NOT_IMPLEMENTED, without.into())),
    }
}

/// Types a slash command into the composer and submits it, for an agent with no
/// call for it, without trampling a draft or answering a question. Both take one
/// while they work too. `202` when Claude put it into its queue instead: then it
/// runs when the turn ends. `502` with Claude's words when it refuses.
async fn type_command(
    state: &AppState,
    session: &SessionInfo,
    line: String,
) -> Result<StatusCode, (StatusCode, String)> {
    let busy = |why: &str| (StatusCode::CONFLICT, why.to_string());
    let agent = session.agent;
    if session.dialog.is_some() {
        return Err(busy("a dialog is open in the terminal"));
    }
    match session.state.as_deref() {
        Some("waiting") => return Err(busy("the agent is waiting for an answer")),
        Some("error") if agent == AgentKind::Claude => {
            return Err(busy("the agent is waiting for an answer"));
        }
        _ => {}
    }
    let pane_id = session.pane_id.clone();
    if let Some(view) = state.panes.peek(&pane_id)
        && view.draft.as_deref().is_some_and(|d| !d.trim().is_empty())
    {
        return Err(busy("the composer holds a draft"));
    }
    let p = pane_id.clone();
    if let Ok(Some(label)) = tokio::task::spawn_blocking(move || tmux::detect_open_modal(&p)).await
    {
        return Err(busy(&format!(
            "interactive menu open in terminal ({label})"
        )));
    }
    state.hub.nudge();
    let waiting = |line: &str| match agent {
        AgentKind::Claude => crate::sending::queued_like(
            &state.hub,
            &session.pane_id,
            &session.transcript_path,
            line,
        ),
        _ => 0,
    };
    let before = waiting(&line);
    let typed = line.clone();
    let opts = SendOptions::new(agent, true, false);
    let transcript = std::path::PathBuf::from(&session.transcript_path);
    let seen = std::fs::metadata(&transcript).map_or(0, |m| m.len());
    let pane = pane_id.clone();
    let shown = (agent == AgentKind::Claude)
        .then(|| tmux::capture_plain(&pane, 60))
        .flatten()
        .and_then(|screen| effort::notice(&screen));
    tokio::task::spawn_blocking(move || send_prompt(&pane_id, &typed, &opts))
        .await
        .map_err(|_| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                "worker join error".into(),
            )
        })?
        .map_err(|e| {
            let status = StatusCode::from_u16(e.http_status());
            (
                status.unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
                e.message,
            )
        })?;
    if waiting(&line) > before {
        return Ok(StatusCode::ACCEPTED);
    }
    if agent == AgentKind::Claude {
        let refused =
            tokio::task::spawn_blocking(move || refusal(&pane, &transcript, seen, shown.as_ref()));
        if let Ok(Some(why)) = refused.await {
            return Err((StatusCode::BAD_GATEWAY, why));
        }
    }
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct TaskItemsResponse {
    items: Vec<ChatItem>,
    #[serde(skip_serializing_if = "Option::is_none")]
    next_cursor: Option<usize>,
    total: usize,
}

/// How long a subagent's transcript stays followed after a page of it: its
/// stream and the pages before are asked for next, and need not read it again.
const TASK_KEPT: Duration = Duration::from_secs(60);

/// The transcript of a subagent, read-only, paged like `/messages`. Where it
/// lives is [`crate::tasks::conversation`]'s business.
async fn get_task_items(
    State(state): State<AppState>,
    AxumPath((id, task)): AxumPath<(String, String)>,
    Query(query): Query<MessagesQuery>,
) -> Result<Json<TaskItemsResponse>, StatusCode> {
    let session = lookup_session(&state.hub, &id).await?;
    let max_body = resolve_max_body(query.max_body, query.compact.as_deref())
        .unwrap_or(crate::tasks::MAX_BODY);
    let found = tokio::task::spawn_blocking(move || crate::tasks::conversation(&session, &task));
    let from = found.await.ok().flatten().ok_or(StatusCode::NOT_FOUND)?;
    let nothing = crate::followers::Replay::Nothing;
    let followed = state
        .followers
        .follow(from.agent, &from.path, &from.session, nothing);
    let followed = followed.await.ok_or(StatusCode::INTERNAL_SERVER_ERROR)?;
    let response = state
        .followers
        .snapshot(from.agent, &from.path, &from.session, move |all, _| {
            let range = query.range(all)?;
            let mut items = all[range.clone()].to_vec();
            for item in &mut items {
                item.compact(max_body);
            }
            Some(TaskItemsResponse {
                next_cursor: (range.start > 0).then_some(range.start),
                total: all.len(),
                items,
            })
        })
        .await;
    tokio::spawn(async move {
        tokio::time::sleep(TASK_KEPT).await;
        drop(followed);
    });
    response
        .ok_or(StatusCode::INTERNAL_SERVER_ERROR)?
        .map(Json)
        .ok_or(StatusCode::GONE)
}

/// The most a client may upload to a session, in bytes (axum's default of 2 MB
/// refused photos).
pub(crate) const MAX_UPLOAD: usize = crate::images::MAX_UPLOAD_BYTES;

/// `POST /v1/sessions/{id}/upload` with its explicit body limit.
fn upload_route() -> axum::routing::MethodRouter<AppState> {
    post(upload_image)
        .layer(axum::extract::DefaultBodyLimit::max(MAX_UPLOAD))
        .layer(axum::middleware::from_fn(upload_turn))
}

/// An upload is in memory as a whole: a few at a time, the others wait before their
/// bodies are read. One that stalls (a phone without network) gives its turn back.
async fn upload_turn(
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> Result<Response, (StatusCode, &'static str)> {
    const AT_A_TIME: usize = 4;
    const LONGEST: Duration = Duration::from_secs(600);
    static TURNS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(AT_A_TIME);
    let work = async {
        let _turn = TURNS.acquire().await;
        next.run(request).await
    };
    let late = (StatusCode::REQUEST_TIMEOUT, "the upload took too long");
    tokio::time::timeout(LONGEST, work).await.map_err(|_| late)
}

/// The body is read once into one `Bytes`, which goes to the blocking thread
/// by move and is hashed and written from there: a single copy in memory.
async fn upload_image(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    headers: HeaderMap,
    body: Result<Bytes, axum::extract::rejection::BytesRejection>,
) -> Result<Json<UploadResponse>, (StatusCode, String)> {
    let _session = lookup_session(&state.hub, &id)
        .await
        .map_err(session_lookup_error)?;
    let body = body.map_err(|e| match e.status() {
        StatusCode::PAYLOAD_TOO_LARGE => (
            StatusCode::PAYLOAD_TOO_LARGE,
            format!(
                "upload exceeds the {} MiB limit",
                MAX_UPLOAD / (1024 * 1024)
            ),
        ),
        status => (status, e.body_text()),
    })?;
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

/// Answers the pane's open request, wherever it lives: a Claude hook request, agy's shared
/// server or its question form, the Codex app-server, OpenCode's server, or the dialog on the screen. An answer that
/// names a dialog (`dialogId`) goes to that dialog or nowhere, and none is typed into a pane
/// that shows no dialog.
async fn respond_any(
    hub: &crate::hub::Hub,
    pane_id: &str,
    agent: AgentKind,
    req: &RespondRequest,
) -> crate::permissions::Respond {
    use crate::codex::AnswerError;
    use crate::permissions::Respond;
    use tmux_harness_core::tmux::ResponseError;

    let seen = req.dialog_id.as_deref();
    let (action, text) = (req.action.as_str(), req.text.as_deref());
    let answers = match (action, req.answers.as_deref()) {
        ("answers", None) => return Respond::Refused("answers needs an answers list".into()),
        ("answers", given) => given,
        _ => None,
    };

    let first = match answers {
        Some(a) => crate::permissions::respond_answers(hub, pane_id, a, seen),
        None => crate::permissions::respond(hub, pane_id, action, text, seen),
    };
    if first != Respond::NoRequest {
        return first;
    }
    let agy = crate::agy_server::respond(pane_id, action, text, answers, seen).await;
    if agy != Respond::NoRequest {
        return agy;
    }
    let agy = match answers {
        Some(a) => crate::agy::respond_answers(hub, pane_id, a, seen).await,
        None => crate::agy::respond(hub, pane_id, action, text, seen)
            .await
            .unwrap_or(Respond::NoRequest),
    };
    if agy != Respond::NoRequest {
        return agy;
    }
    let codex = match answers {
        Some(a) => crate::codex::respond_answers(pane_id, a, seen).await,
        None => crate::codex::respond(pane_id, action, seen).await,
    };
    match codex {
        Some(Ok(())) => return Respond::Done,
        Some(Err(AnswerError::Stale)) => return Respond::Stale,
        Some(Err(AnswerError::Refused(e))) => return Respond::Refused(e),
        None => {}
    }
    let about_dialog =
        answers.is_some() || matches!(action, "approve" | "deny") || action.starts_with("option:");
    if about_dialog
        && seen.is_some()
        && let Some(open) = crate::opencode::dialog_id(pane_id)
        && seen != Some(open.as_str())
    {
        return Respond::Stale;
    }
    let opencode = match answers {
        Some(a) => crate::opencode::respond_answers(pane_id, a).await,
        None => crate::opencode::respond(pane_id, action).await,
    };
    if let Some(r) = opencode {
        return r.map_or_else(Respond::Refused, |()| Respond::Done);
    }

    if action == "background"
        && agent == AgentKind::Claude
        && let Some(running) = hub.claude.foreground(pane_id)
    {
        return to_background(hub, pane_id, running).await;
    }

    // The screen's dialog, with its keys
    let action = match answers {
        None => action.to_string(),
        Some(a) => {
            let Some(dialog) = hub
                .find(pane_id)
                .and_then(|s| s.dialog)
                .filter(|d| !d.questions.is_empty())
            else {
                return Respond::NoRequest;
            };
            match tmux_harness_core::questions::screen_action(&dialog, a) {
                Ok(action) => action,
                Err(e) => return Respond::Refused(e),
            }
        }
    };
    hub.nudge();
    let (pane, text) = (pane_id.to_string(), req.text.clone());
    let seen = req.dialog_id.clone();
    match tokio::task::spawn_blocking(move || {
        tmux::send_response(&pane, agent, &action, text.as_deref(), seen.as_deref())
    })
    .await
    {
        Ok(Ok(())) => Respond::Done,
        Ok(Err(ResponseError::NoDialog)) => Respond::NoRequest,
        Ok(Err(ResponseError::Stale)) => Respond::Stale,
        Ok(Err(ResponseError::Failed(e))) => Respond::Refused(e),
        Err(_) => Respond::Refused("worker join error".into()),
    }
}

/// Moves Claude's foreground commands (`running`, their `tool_use_id`s) to the background: Ctrl+B,
/// a second time when it asks for that, until the hooks tell that one of them returned.
async fn to_background(
    hub: &crate::hub::Hub,
    pane_id: &str,
    running: Vec<String>,
) -> crate::permissions::Respond {
    use crate::permissions::Respond;
    if running.is_empty() {
        return Respond::Refused("no command is running in the foreground".into());
    }
    hub.nudge();
    for _ in 0..2 {
        let pane = pane_id.to_string();
        let pressed = tokio::task::spawn_blocking(move || tmux::press_background(&pane)).await;
        match pressed {
            Ok(Ok(())) => {}
            Ok(Err(e)) => return Respond::Refused(e),
            Err(_) => return Respond::Refused("worker join error".into()),
        }
        for _ in 0..10 {
            tokio::time::sleep(std::time::Duration::from_millis(150)).await;
            let now = hub.claude.foreground(pane_id).unwrap_or_default();
            if running.iter().any(|id| !now.contains(id)) {
                return Respond::Done;
            }
        }
    }
    Respond::Refused("the command is still in the foreground".into())
}

/// Why an answer was not given: the code of the WebSocket's error frame, the HTTP status and the
/// message. `None` when it was.
fn respond_error(
    outcome: crate::permissions::Respond,
) -> Option<(&'static str, StatusCode, String)> {
    use crate::permissions::Respond;
    match outcome {
        Respond::Done => None,
        Respond::Refused(e) => Some(("respond_refused", StatusCode::BAD_REQUEST, e)),
        Respond::Stale => Some((
            "dialog_changed",
            StatusCode::CONFLICT,
            "the dialog has changed. Check it before you answer".into(),
        )),
        Respond::NoRequest => Some((
            "no_dialog",
            StatusCode::CONFLICT,
            "no dialog or question is open".into(),
        )),
    }
}

/// Answers when it is this answer's turn. `None` when it was given.
async fn answer(
    hub: &crate::hub::Hub,
    place: Place,
    target: &Target,
    req: &RespondRequest,
) -> Option<(&'static str, StatusCode, String)> {
    match order::admit(hub, place, target).await {
        Ok((_turn, session)) => {
            respond_error(respond_any(hub, &session.pane_id, session.agent, req).await)
        }
        Err(why) => Some((why.code(), why.status(), why.message().into())),
    }
}

async fn respond_session(
    AxumPath(id): AxumPath<String>,
    Json(req): Json<RespondRequest>,
) -> Result<StatusCode, (StatusCode, String)> {
    let session = find_session(&id).await.map_err(session_lookup_error)?;
    let hub = HUB
        .get()
        .ok_or((StatusCode::SERVICE_UNAVAILABLE, "daemon not ready".into()))?;
    let place = order::queue(&session.pane_id);
    let target = Target::named(session, &id).answering();
    match order::complete(async move { answer(hub, place, &target, &req).await }).await {
        Some(None) => Ok(StatusCode::NO_CONTENT),
        Some(Some((_, status, message))) => Err((status, message)),
        None => Err((
            StatusCode::INTERNAL_SERVER_ERROR,
            "worker join error".into(),
        )),
    }
}

async fn focus_session(AxumPath(id): AxumPath<String>) -> Result<StatusCode, (StatusCode, String)> {
    let session = find_session(&id).await.map_err(session_lookup_error)?;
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
pub(crate) struct FileQuery {
    pub(crate) path: String,
    #[serde(default)]
    pub(crate) raw: bool,
    /// `dark` or `light`: ask for syntax highlighting of text files.
    pub(crate) highlight: Option<String>,
}

#[derive(Deserialize)]
struct CompleteQuery {
    /// `file` (the composer's `@`) or `command` (`/`).
    kind: String,
    #[serde(default)]
    q: String,
    limit: Option<usize>,
}

/// Completions for the composer: the files of the session's working
/// directory, or the agent's slash commands and skills.
async fn complete_session(
    AxumPath(id): AxumPath<String>,
    Query(query): Query<CompleteQuery>,
) -> Result<Response, (StatusCode, String)> {
    let session = find_session(&id).await.map_err(session_lookup_error)?;
    let limit = query.limit.unwrap_or(30).clamp(1, 200);
    let q = query.q;
    let body = match query.kind.as_str() {
        "file" => {
            let cwd = PathBuf::from(&session.cwd);
            tokio::task::spawn_blocking(move || {
                serde_json::to_value(crate::complete_files::complete(&cwd, &q, limit))
            })
            .await
        }
        "command" => {
            let env = crate::complete_commands::Env::for_session(
                session.agent,
                &session.cwd,
                &session.transcript_path,
            );
            let agent = session.agent;
            tokio::task::spawn_blocking(move || {
                serde_json::to_value(crate::complete_commands::complete(agent, &env, &q, limit))
            })
            .await
        }
        _ => {
            return Err((
                StatusCode::BAD_REQUEST,
                "kind must be file or command".into(),
            ));
        }
    };
    let value = body
        .map_err(|_| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                "worker join error".into(),
            )
        })?
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(Json(value).into_response())
}

async fn get_session_file(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    Query(query): Query<FileQuery>,
    headers: HeaderMap,
) -> Result<Response, (StatusCode, String)> {
    let session = find_session(&id).await.map_err(session_lookup_error)?;
    serve_file(&state, &session.cwd, query, &headers)
}

/// The same as [`get_session_file`] for any tmux pane, agent or not; relative
/// paths resolve against the pane's current directory.
async fn get_pane_file(
    State(state): State<AppState>,
    AxumPath(pane): AxumPath<String>,
    Query(query): Query<FileQuery>,
    headers: HeaderMap,
) -> Result<Response, (StatusCode, String)> {
    if !is_pane_id(&pane) {
        return Err((StatusCode::BAD_REQUEST, "invalid pane id".into()));
    }
    let rows = tokio::task::spawn_blocking(move || tmux::list_pane_rows(Some(&pane)))
        .await
        .map_err(|_| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                "worker join error".into(),
            )
        })?
        .map_err(|e| (StatusCode::SERVICE_UNAVAILABLE, e.to_string()))?;
    let row = rows
        .first()
        .ok_or((StatusCode::NOT_FOUND, "pane not found".into()))?;
    serve_file(&state, &row.cwd, query, &headers)
}

/// A tmux pane id: `%` and digits.
pub(crate) fn is_pane_id(id: &str) -> bool {
    id.strip_prefix('%')
        .is_some_and(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()))
}

/// The file a client named: `file://` and `#L1-L2` or `:12:3` suffixes
/// removed, `~/` expanded, relative paths joined to `base`.
fn resolve_file_path(raw: &str, base: &str) -> PathBuf {
    let mut cleaned = raw.trim().to_string();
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
    if let Some(rest) = cleaned.strip_prefix("~/")
        && let Ok(home) = std::env::var("HOME")
    {
        cleaned = format!("{home}/{rest}");
    }
    let p = PathBuf::from(&cleaned);
    if p.is_absolute() {
        p
    } else {
        PathBuf::from(base).join(p)
    }
}

/// Read a file for the preview (or the raw download), with the limits and
/// the response shape shared by the session and pane endpoints.
pub(crate) fn serve_file(
    state: &AppState,
    base: &str,
    query: FileQuery,
    headers: &HeaderMap,
) -> Result<Response, (StatusCode, String)> {
    let resolved = resolve_file_path(&query.path, base);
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
    let mtime_nanos = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_nanos());
    let etag_key = format!(
        "{}\0{size}\0{mtime_nanos}\0{}\0{}",
        resolved.display(),
        query.raw,
        query.highlight.as_deref().unwrap_or("")
    );
    let etag = format!("\"{}\"", crate::images::content_hash(etag_key.as_bytes()));
    if etag_matches(headers, &etag) {
        return Ok((StatusCode::NOT_MODIFIED, [(header::ETAG, etag)]).into_response());
    }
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
        if let Ok(v) = header::HeaderValue::from_str(&etag) {
            resp.headers_mut().insert(header::ETAG, v);
        }
        if let Ok(cd) = header::HeaderValue::from_str(&format!("attachment; filename=\"{name}\"")) {
            resp.headers_mut().insert(header::CONTENT_DISPOSITION, cd);
        }
        return Ok(resp);
    }

    if mime.starts_with("image/")
        && let Some(img_ref) = state.images.register_file(&resolved, None)
    {
        return Ok((
            [(header::ETAG, etag)],
            Json(serde_json::json!({
                "path": resolved.to_string_lossy(),
                "name": name,
                "size": size,
                "mimeType": mime,
                "isText": false,
                "imageUrl": img_ref.url,
            })),
        )
            .into_response());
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
    if !looks_binary && let Ok(text) = std::str::from_utf8(slice) {
        let mut body = serde_json::json!({
            "path": resolved.to_string_lossy(),
            "name": name,
            "size": size,
            "mimeType": mime,
            "isText": true,
            "truncated": truncated,
            "content": text,
        });
        if let Some(theme) = query.highlight.as_deref().and_then(highlight::Theme::parse)
            && let Some(hl) = highlight::highlight(text, &name, theme)
        {
            body["highlight"] = hl;
        }
        return Ok(([(header::ETAG, etag)], Json(body)).into_response());
    }

    Ok((
        [(header::ETAG, etag)],
        Json(serde_json::json!({
            "path": resolved.to_string_lossy(),
            "name": name,
            "size": size,
            "mimeType": mime,
            "isText": false,
        })),
    )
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
    headers: HeaderMap,
) -> Result<Response, StatusCode> {
    let w = query.w.filter(|&w| (64..=4096).contains(&w));
    let etag = match w {
        Some(w) => format!("\"{id}-w{w}\""),
        None => format!("\"{id}\""),
    };
    let cache_control = "public, max-age=31536000, immutable".to_string();
    if etag_matches(&headers, &etag) {
        if state.images.exists(&id) {
            return Ok((
                StatusCode::NOT_MODIFIED,
                [(header::CACHE_CONTROL, cache_control), (header::ETAG, etag)],
            )
                .into_response());
        }
        return Err(StatusCode::NOT_FOUND);
    }
    let images = state.images.clone();
    let id_clone = id.clone();
    let (bytes, mime) = tokio::task::spawn_blocking(move || images.get(&id_clone, w))
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?
        .ok_or(StatusCode::NOT_FOUND)?;
    Ok((
        [
            (header::CONTENT_TYPE, mime),
            (header::CACHE_CONTROL, cache_control),
            (header::ETAG, etag),
        ],
        bytes,
    )
        .into_response())
}

/// A session by id, window id or pane id from the registry; one rescan when
/// it is not there, so a session created a moment ago is still found.
pub(crate) async fn lookup_session(
    hub: &crate::hub::Hub,
    id: &str,
) -> Result<SessionInfo, StatusCode> {
    if let Some(session) = hub.find(id) {
        return Ok(session);
    }
    if !hub.rescan().await {
        return Err(StatusCode::SERVICE_UNAVAILABLE);
    }
    hub.find(id).ok_or(StatusCode::NOT_FOUND)
}

pub(crate) fn session_lookup_error(status: StatusCode) -> (StatusCode, String) {
    let message = if status == StatusCode::NOT_FOUND {
        "session not found"
    } else {
        "session registry unavailable"
    };
    (status, message.into())
}

/// The action already happened. Preserve its successful response while telling
/// the client the registry may not yet reflect the change.
pub(crate) fn rescan_headers(complete: bool) -> HeaderMap {
    let mut headers = HeaderMap::new();
    if !complete {
        headers.insert(
            "x-tmux-harness-registry-pending",
            header::HeaderValue::from_static("true"),
        );
    }
    headers
}

/// The daemon's hub, for [`find_session`], which has no `AppState`.
static HUB: std::sync::OnceLock<Arc<crate::hub::Hub>> = std::sync::OnceLock::new();

/// [`lookup_session`] for handlers that do not take the `AppState` (yet).
async fn find_session(id: &str) -> Result<SessionInfo, StatusCode> {
    lookup_session(HUB.get().ok_or(StatusCode::SERVICE_UNAVAILABLE)?, id).await
}

#[cfg(test)]
mod session_path_tests {
    use super::session_id_in_path;

    #[tokio::test]
    async fn lookup_distinguishes_unavailable_registry_from_missing_session() {
        let hub = crate::hub::Hub::new();
        let requests = hub.take_rescan_requests().unwrap();
        drop(requests);
        assert_eq!(
            super::lookup_session(&hub, "missing").await.unwrap_err(),
            super::StatusCode::SERVICE_UNAVAILABLE
        );
        let without_registry = crate::hub::Hub::new();
        assert_eq!(
            super::lookup_session(&without_registry, "missing")
                .await
                .unwrap_err(),
            super::StatusCode::NOT_FOUND
        );
        assert_eq!(
            super::rescan_headers(false)["x-tmux-harness-registry-pending"],
            "true"
        );
        assert!(super::rescan_headers(true).is_empty());
    }

    #[test]
    fn pushed_usage_beats_older_fetched_numbers_and_loses_to_newer_ones() {
        use super::*;
        let at = |agent: &str, p: u32| AgentUsage {
            agent_id: agent.into(),
            primary_percent: Some(p),
            ..AgentUsage::default()
        };
        let mut items = vec![at("test-push-a", 1), at("test-push-b", 1)];
        let before = Instant::now();
        std::thread::sleep(Duration::from_millis(5));
        push_usage(at("test-push-a", 50));
        push_usage(at("test-push-c", 7));
        std::thread::sleep(Duration::from_millis(5));
        let after = Instant::now();
        // Fetched before the push: the push wins, and an agent only the push knows is added
        let mut merged = items.clone();
        merge_pushed(&mut merged, Some(before));
        let pct = |v: &[AgentUsage], id: &str| {
            v.iter()
                .find(|u| u.agent_id == id)
                .and_then(|u| u.primary_percent)
        };
        assert_eq!(pct(&merged, "test-push-a"), Some(50));
        assert_eq!(pct(&merged, "test-push-b"), Some(1));
        assert_eq!(pct(&merged, "test-push-c"), Some(7));
        // Fetched after the push: the fetched numbers stand
        merge_pushed(&mut items, Some(after));
        assert_eq!(pct(&items, "test-push-a"), Some(1));
    }

    #[test]
    fn the_session_id_of_a_path_is_decoded() {
        let id = |p| session_id_in_path(p);
        assert_eq!(
            id("/v1/sessions/opencode:ses_1/messages").as_deref(),
            Some("opencode:ses_1")
        );
        assert_eq!(
            id("/v1/sessions/opencode%3Apane-5/ws").as_deref(),
            Some("opencode:pane-5")
        );
        assert_eq!(id("/v1/sessions/%2512/close").as_deref(), Some("%12"));
        assert_eq!(id("/v1/sessions/x").as_deref(), Some("x"));
        assert_eq!(id("/v1/sessions/"), None);
        assert_eq!(id("/v1/sessions"), None);
        assert_eq!(id("/v1/panes/%1/file"), None);
    }
}

#[cfg(test)]
mod file_path_tests {
    use super::*;

    #[test]
    fn resolves_absolute_relative_and_suffixes() {
        assert_eq!(
            resolve_file_path("/etc/hosts:12:3", "/w"),
            PathBuf::from("/etc/hosts")
        );
        assert_eq!(
            resolve_file_path("src/a.rs#L10-L20", "/w"),
            PathBuf::from("/w/src/a.rs")
        );
        assert_eq!(
            resolve_file_path("file:///tmp/x.txt", "/w"),
            PathBuf::from("/tmp/x.txt")
        );
        assert_eq!(
            resolve_file_path("  a.rs:7-9 ", "/w"),
            PathBuf::from("/w/a.rs")
        );
    }

    #[test]
    fn a_structured_error_hides_the_screens_pane_error_until_something_follows() {
        let system = |status: Option<&str>| ChatItem::System {
            id: "s".into(),
            timestamp: None,
            text: "API Error: 500".into(),
            status: status.map(str::to_string),
            code: None,
            http_status: None,
        };
        let view = PaneView {
            pane_error: Some("API Error: 500".into()),
            ..PaneView::default()
        };
        let mut structured = StructuredError::default();
        assert_eq!(structured.apply(&view).pane_error, view.pane_error);
        assert!(structured.observe(&[system(Some("error"))]));
        assert_eq!(structured.apply(&view).pane_error, None);
        // A notice says nothing about the turn
        assert!(!structured.observe(&[system(Some("ok")), system(None)]));
        assert_eq!(structured.apply(&view).pane_error, None);
        // The next prompt (or any other item) ends it
        assert!(structured.observe(&[ChatItem::User {
            id: "u".into(),
            timestamp: None,
            text: "again".into(),
            images: Vec::new(),
            chips: Vec::new(),
        }]));
        assert_eq!(structured.apply(&view).pane_error, view.pane_error);
        assert!(structured.observe(&[system(Some("retrying"))]));
    }

    #[test]
    fn checks_pane_ids() {
        assert!(is_pane_id("%12"));
        assert!(!is_pane_id("12"));
        assert!(!is_pane_id("%"));
        assert!(!is_pane_id("%1;x"));
        assert!(!is_pane_id("main:0.1"));
    }
}

#[cfg(test)]
mod draft_frame_tests {
    use super::*;

    #[test]
    fn the_state_frame_says_when_a_command_can_go_to_the_background() {
        let mut sent = PaneSent::default();
        let state = |sent: &mut PaneSent, can_background: bool| {
            let view = PaneView {
                can_background,
                ..Default::default()
            };
            sent.frames(&view, false, |_| Vec::new())
                .into_iter()
                .find(|f| f["type"] == "state")
        };
        // Nothing to say at first: false is the default and the key is omitted
        let first = state(&mut sent, false);
        assert!(first.is_none_or(|f| f.get("canBackground").is_none()));
        let frame = state(&mut sent, true).expect("a state frame");
        assert_eq!(frame["canBackground"], true);
        assert!(state(&mut sent, true).is_none());
        let frame = state(&mut sent, false).expect("a state frame");
        assert!(frame.get("canBackground").is_none());
    }

    #[test]
    fn the_state_frame_carries_the_queued_prompts() {
        let mut sent = PaneSent::default();
        let state = |sent: &mut PaneSent, queue: &[&str]| {
            let view = PaneView {
                queue: queue.iter().map(|q| q.to_string()).collect(),
                queue_size: 1,
                take_back: (!queue.is_empty()).then_some(TakeBack::All),
                ..Default::default()
            };
            sent.frames(&view, false, |_| Vec::new()).pop()
        };
        let frame = state(&mut sent, &["one"]).expect("a state frame");
        assert_eq!(frame["queue"], serde_json::json!(["one"]));
        assert_eq!(frame["takeBack"], serde_json::json!({"scope": "all"}));
        assert!(state(&mut sent, &["one"]).is_none());
        // As many as before, yet another one
        let frame = state(&mut sent, &["two"]).expect("a state frame");
        assert_eq!(frame["queue"], serde_json::json!(["two"]));
        let frame = state(&mut sent, &[]).expect("a state frame");
        assert!(frame.get("queue").is_none());
        assert!(frame.get("takeBack").is_none());
    }

    #[test]
    fn the_state_frame_says_when_the_agent_compacts() {
        let mut sent = PaneSent::default();
        let state = |sent: &mut PaneSent, compacting: bool| {
            let view = PaneView {
                compacting,
                ..Default::default()
            };
            sent.frames(&view, false, |_| Vec::new())
                .into_iter()
                .find(|f| f["type"] == "state")
        };
        let first = state(&mut sent, false);
        assert!(first.is_none_or(|f| f.get("compacting").is_none()));
        let frame = state(&mut sent, true).expect("a state frame");
        assert_eq!(frame["compacting"], true);
        assert!(state(&mut sent, true).is_none());
        let frame = state(&mut sent, false).expect("a state frame");
        assert!(frame.get("compacting").is_none());
    }

    #[test]
    fn the_draft_frame_carries_the_chips_of_the_draft() {
        let chip = |t: &str| {
            assert_eq!(t, "see [Image #1]");
            vec![ImageChip {
                marker: "[Image #1]".into(),
                image: Some("abc".into()),
            }]
        };
        let view = PaneView {
            draft: Some("see [Image #1]".into()),
            ..Default::default()
        };
        let mut sent = PaneSent::default();
        let frames = sent.frames(&view, true, chip);
        let draft = frames.iter().find(|f| f["type"] == "draft").unwrap();
        assert_eq!(
            draft["chips"],
            serde_json::json!([{ "marker": "[Image #1]", "image": "abc" }])
        );
        // Unchanged draft: no frame, and the chips are not worked out again
        let frames = sent.frames(&view, true, |_| panic!("chips computed without a change"));
        assert!(frames.iter().all(|f| f["type"] != "draft"));
        // A draft without chips says so
        let view = PaneView {
            draft: Some("plain".into()),
            ..Default::default()
        };
        let frames = sent.frames(&view, true, |t| {
            draft_chips(
                "%none",
                t,
                &ImageStore::new(std::env::temp_dir().join("th-chips-none")),
            )
        });
        let draft = frames.iter().find(|f| f["type"] == "draft").unwrap();
        assert_eq!(draft["chips"], serde_json::json!([]));
    }
}

#[cfg(test)]
mod start_tests {
    use super::*;
    use tmux_harness_core::model::Process;

    #[test]
    fn a_pane_id_that_came_back_is_not_the_agent_that_was_started() {
        let started = |pane_pid| Started {
            session: serde_json::json!({"id": "claude:pane-1"}),
            pane_id: "%1".into(),
            pane_pid,
        };
        let there = |pane_pid| {
            move |pane: &str| {
                let mut s = SessionInfo::bare(AgentKind::Claude, "claude:abc", pane);
                s.process = Some(Process {
                    pane_pid,
                    pid: 9,
                    started: 1,
                });
                Some(s)
            }
        };
        assert_eq!(
            current(started(Some(7)), there(7)).unwrap()["id"],
            "claude:abc"
        );
        assert_eq!(
            current(started(None), there(7)).unwrap()["id"],
            "claude:abc"
        );
        assert_eq!(current(started(Some(7)), there(8)), None);
        let unseen = current(started(Some(7)), |_| None).unwrap();
        assert_eq!(unseen["id"], "claude:pane-1");
    }
}

#[cfg(test)]
mod agents_tests {
    use super::*;

    #[tokio::test]
    async fn lists_the_configured_agents_and_follows_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(
            &path,
            "[[agents]]\nid = \"team\"\nkind = \"codex\"\nlabel = \"Team\"\ncommand = \"codex-team\"\n\
             color = \"#102030\"\nicon = \"T\"\n\
             models = [{ id = \"gpt-x\", label = \"GPT X\" }, { id = \"gpt-y\" }]\n\n[[agents]]\nid = \"other\"\nprocesses = [\"aider\"]\n",
        )
        .unwrap();
        // SAFETY: the only test of this binary that touches the environment.
        unsafe { std::env::set_var("TMUX_HARNESS_CONFIG", &path) };

        let listed = agents_response().await;
        let json = serde_json::to_value(&listed).unwrap();
        let agents = json["agents"].as_array().unwrap();
        let ids: Vec<&str> = agents.iter().map(|a| a["id"].as_str().unwrap()).collect();
        // built-ins that can start without a command, then the file's; an
        // entry without a kind is no launchable agent
        assert_eq!(ids, ["claude", "codex", "agy", "opencode", "team"]);
        let team = &agents[4];
        assert_eq!(team["kind"], "codex");
        assert_eq!(team["label"], "Team");
        assert_eq!(team["icon"], "T");
        assert_eq!(team["color"], "#102030");
        assert_eq!(team["command"], "codex-team");
        assert!(
            agents[3].get("color").is_none(),
            "unknown colours are left out"
        );
        // models: the entry's own (the id labels itself), else what the
        // agent's CLI lists (it depends on the machine), else Claude's aliases
        assert_eq!(
            team["models"],
            serde_json::json!([
                {"id": "gpt-x", "label": "GPT X"},
                {"id": "gpt-y", "label": "gpt-y"}
            ])
        );
        let claude_models: Vec<&str> = agents[0]["models"]
            .as_array()
            .unwrap()
            .iter()
            .map(|m| m["id"].as_str().unwrap())
            .collect();
        assert!(claude_models.contains(&"opus"), "{claude_models:?}");

        // a rewritten file is picked up without a restart
        std::fs::write(&path, "[[agents]]\nid = \"claude\"\nlabel = \"Renamed\"\n").unwrap();
        let listed = agents_response().await;
        assert_eq!(listed.agents[0].label, "Renamed");
        assert_eq!(listed.agents.len(), 4);
        unsafe { std::env::remove_var("TMUX_HARNESS_CONFIG") };
    }
}

#[cfg(test)]
mod upload_tests {
    use super::*;
    use crate::followers::PaneWatchers;
    use crate::hub::Hub;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::{UnixListener, UnixStream};

    /// Posts `len` bytes (sent in 1 MiB pieces, so the test holds one piece).
    async fn post_body(sock: &std::path::Path, len: usize) -> String {
        let mut stream = UnixStream::connect(sock).await.unwrap();
        let head = format!(
            "POST /v1/sessions/claude:s1/upload HTTP/1.1\r\nHost: x\r\nContent-Type: image/jpeg\r\nContent-Length: {len}\r\nConnection: close\r\n\r\n"
        );
        stream.write_all(head.as_bytes()).await.unwrap();
        let piece = vec![7u8; 1024 * 1024];
        let mut left = len;
        while left > 0 {
            let n = left.min(piece.len());
            // The server may answer 413 and hang up before it has read everything
            if stream.write_all(&piece[..n]).await.is_err() {
                break;
            }
            left -= n;
        }
        // Read what comes until the server closes or says no more: it may keep
        // waiting for the rest of a body it refused
        let mut out = Vec::new();
        let mut buf = [0u8; 4096];
        while let Ok(Ok(n)) =
            tokio::time::timeout(Duration::from_secs(2), stream.read(&mut buf)).await
        {
            if n == 0 {
                break;
            }
            out.extend_from_slice(&buf[..n]);
        }
        String::from_utf8_lossy(&out).into_owned()
    }

    #[tokio::test]
    async fn uploads_over_the_default_limit_pass_and_over_the_set_one_get_413() {
        let dir = tempfile::tempdir().unwrap();
        let images = ImageStore::new(dir.path().join("images"));
        let hub = Arc::new(Hub::new());
        let state = AppState {
            host: "test".into(),
            images: images.clone(),
            usage_cache: Arc::new(Mutex::new(UsageCache::default())),
            followers: Followers::new(images.clone()),
            panes: PaneWatchers::new(images, hub.clone()),
            hub: hub.clone(),
        };
        let mut s = SessionInfo {
            id: "claude:s1".into(),
            agent: AgentKind::Claude,
            tmux_session: "t".into(),
            tmux_session_name: "t".into(),
            window_id: "@0".into(),
            window_index: 0,
            window_name: "w".into(),
            pane_id: "%0".into(),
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
        s.id = "claude:s1".into();
        hub.upsert_session(s);
        let sock = dir.path().join("u.sock");
        let listener = UnixListener::bind(&sock).unwrap();
        let app = Router::new()
            .route("/v1/sessions/{id}/upload", upload_route())
            .with_state(state);
        tokio::spawn(async move { axum::serve(listener, app).await });

        // 3 MB: refused by axum's default of 2 MB, accepted now
        let out = post_body(&sock, 3 * 1024 * 1024).await;
        assert!(
            out.starts_with("HTTP/1.1 200"),
            "{}",
            &out[..out.len().min(300)]
        );

        // Past the limit: 413 with a message
        let out = post_body(&sock, MAX_UPLOAD + 1024 * 1024).await;
        assert!(out.starts_with("HTTP/1.1 413"), "{out}");
        assert!(out.contains("upload exceeds the 250 MiB limit"), "{out}");
    }
}

#[cfg(test)]
pub(crate) mod activity_tests {
    use std::io::Write;

    use super::*;
    use crate::followers::{PaneWatchers, isolate_tmux};
    use crate::hub::Hub;

    pub(crate) fn state(dir: &std::path::Path) -> AppState {
        let images = ImageStore::new(dir.join("images"));
        let hub = Arc::new(Hub::new());
        AppState {
            host: "test".into(),
            images: images.clone(),
            usage_cache: Arc::new(std::sync::Mutex::new(UsageCache::default())),
            followers: Followers::new(images.clone()),
            panes: PaneWatchers::new(images, hub.clone()),
            hub,
        }
    }

    pub(crate) fn session(agent: AgentKind, pane: &str, transcript: &str) -> SessionInfo {
        SessionInfo {
            id: format!("{}:s-{pane}", agent.as_str()),
            agent,
            tmux_session: "$1".into(),
            tmux_session_name: "$1".into(),
            window_id: "@1".into(),
            window_index: 0,
            window_name: "w".into(),
            pane_id: pane.into(),
            cwd: "/tmp".into(),
            state: Some("idle".into()),
            since: None,
            prompt: None,
            transcript_path: transcript.into(),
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

    async fn switch(
        state: &AppState,
        id: &str,
        model: &str,
    ) -> Result<StatusCode, (StatusCode, String)> {
        set_model(
            State(state.clone()),
            AxumPath(id.to_string()),
            Json(ModelRequest {
                model: model.into(),
            }),
        )
        .await
    }

    #[tokio::test]
    async fn the_model_switch_is_refused_or_typed() {
        isolate_tmux();
        let dir = tempfile::tempdir().unwrap();
        let state = state(dir.path());
        assert_eq!(
            switch(&state, "claude:x", "bad model; rm")
                .await
                .unwrap_err()
                .0,
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            switch(&state, "claude:x", "--help").await.unwrap_err().0,
            StatusCode::BAD_REQUEST
        );

        // A pane that only echoes what is typed into it.
        let tmux = |args: &[&str]| {
            std::process::Command::new("tmux")
                .args(args)
                .output()
                .unwrap()
        };
        // The server inherits the pipes of `output()` and would keep them open.
        std::process::Command::new("tmux")
            .args([
                "new-session",
                "-d",
                "-s",
                "t",
                "-x",
                "100",
                "-y",
                "20",
                "cat",
            ])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .unwrap();
        let pane = String::from_utf8(tmux(&["list-panes", "-t", "t", "-F", "#{pane_id}"]).stdout)
            .unwrap()
            .trim()
            .to_string();

        let mut asking = session(AgentKind::Claude, &pane, "");
        asking.id = "claude:asking".into();
        asking.state = Some("waiting".into());
        state.hub.upsert_session(asking);
        assert_eq!(
            switch(&state, "claude:asking", "opus").await.unwrap_err().0,
            StatusCode::CONFLICT
        );

        let mut idle = session(AgentKind::Claude, &pane, "");
        idle.id = "claude:idle".into();
        state.hub.upsert_session(idle);
        assert_eq!(
            switch(&state, "claude:idle", "claude-opus-4-7")
                .await
                .unwrap(),
            StatusCode::NO_CONTENT
        );
        let mut typed = String::new();
        for _ in 0..40 {
            typed = String::from_utf8(tmux(&["capture-pane", "-p", "-t", &pane]).stdout).unwrap();
            if typed.contains("/model claude-opus-4-7") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(typed.contains("/model claude-opus-4-7"), "{typed}");
        // (Not kill-server: the other tests share this private server.)
        tmux(&["kill-session", "-t", "t"]);

        // Agents that cannot switch from here say so.
        for (agent, pane) in [(AgentKind::Codex, "%90"), (AgentKind::Opencode, "%91")] {
            let s = session(agent, pane, "");
            let id = s.id.clone();
            state.hub.upsert_session(s);
            assert_eq!(
                switch(&state, &id, "m").await.unwrap_err().0,
                StatusCode::NOT_IMPLEMENTED,
                "{id}"
            );
            assert_eq!(
                effort(&state, &id, "high").await.unwrap_err().0,
                StatusCode::NOT_IMPLEMENTED,
                "{id}"
            );
        }
    }

    async fn effort(
        state: &AppState,
        id: &str,
        effort: &str,
    ) -> Result<StatusCode, (StatusCode, String)> {
        set_effort(
            State(state.clone()),
            AxumPath(id.to_string()),
            Json(EffortRequest {
                effort: effort.into(),
            }),
        )
        .await
    }

    #[tokio::test]
    async fn claude_and_agy_switch_while_they_work() {
        isolate_tmux();
        let dir = tempfile::tempdir().unwrap();
        let state = state(dir.path());
        for bad in ["", "High", "low; rm", "--help"] {
            let status = effort(&state, "claude:x", bad).await.unwrap_err().0;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{bad}");
        }
        let tmux = |args: &[&str]| {
            std::process::Command::new("tmux")
                .args(args)
                .output()
                .unwrap()
        };
        std::process::Command::new("tmux")
            .args([
                "new-session",
                "-d",
                "-s",
                "e",
                "-x",
                "100",
                "-y",
                "20",
                "cat",
            ])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .unwrap();
        let out = tmux(&["list-panes", "-t", "e", "-F", "#{pane_id}"]).stdout;
        let pane = String::from_utf8(out).unwrap().trim().to_string();

        let with = |agent, name: &str, now: &str| {
            let mut s = session(agent, &pane, "");
            s.id = format!("s:{name}");
            s.state = Some(now.into());
            state.hub.upsert_session(s);
            format!("s:{name}")
        };
        for (agent, name, now) in [
            (AgentKind::Agy, "asking", "waiting"),
            (AgentKind::Claude, "asked", "waiting"),
            (AgentKind::Claude, "failed", "error"),
        ] {
            let id = with(agent, name, now);
            let status = effort(&state, &id, "low").await.unwrap_err().0;
            assert_eq!(status, StatusCode::CONFLICT, "{name}");
        }
        let id = with(AgentKind::Claude, "working", "working");
        for done in [
            effort(&state, &id, "xhigh").await,
            switch(&state, &id, "opus").await,
        ] {
            assert_eq!(done, Ok(StatusCode::NO_CONTENT));
        }

        let id = with(AgentKind::Agy, "busy", "working");
        assert_eq!(
            effort(&state, &id, "high").await,
            Ok(StatusCode::NO_CONTENT)
        );
        assert_eq!(
            switch(&state, &id, "gemini-neon-low").await,
            Ok(StatusCode::NO_CONTENT)
        );
        let mut typed = String::new();
        for _ in 0..40 {
            typed = String::from_utf8(tmux(&["capture-pane", "-p", "-t", &pane]).stdout).unwrap();
            if typed.contains("/model gemini-neon-low") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(typed.contains("/effort high"), "{typed}");
        assert!(typed.contains("/model gemini-neon-low"), "{typed}");
        tmux(&["kill-session", "-t", "e"]);
    }

    fn write_lines(path: &std::path::Path, lines: &[&str]) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mut f = std::fs::File::create(path).unwrap();
        for l in lines {
            writeln!(f, "{l}").unwrap();
        }
    }

    /// `u` a prompt, `t` anything else; the id is the letter and the position.
    fn items(kinds: &str) -> Vec<ChatItem> {
        kinds
            .chars()
            .enumerate()
            .map(|(n, k)| {
                let id = format!("{k}{n}");
                match k {
                    'u' => ChatItem::User {
                        id,
                        timestamp: None,
                        text: String::new(),
                        images: Vec::new(),
                        chips: Vec::new(),
                    },
                    _ => ChatItem::Thinking {
                        id,
                        timestamp: None,
                        text: String::new(),
                    },
                }
            })
            .collect()
    }

    #[test]
    fn a_page_reaches_back_to_the_prompts_asked_for() {
        let all = items("uttutttttutt");
        let page = |limit, turns, before| {
            MessagesQuery {
                limit: Some(limit),
                before,
                turns,
                before_id: None,
                ..Default::default()
            }
            .range(&all)
            .unwrap()
        };
        assert_eq!(page(2, None, None), 10..12);
        assert_eq!(page(2, Some(1), None), 9..12);
        assert_eq!(page(2, Some(2), None), 3..12);
        // The limit still counts when it reaches further
        assert_eq!(page(10, Some(1), None), 2..12);
        // An older page counts the prompts before it; fewer than asked: from the start
        assert_eq!(page(2, Some(1), Some(9)), 3..9);
        assert_eq!(page(2, Some(9), Some(9)), 0..9);
        assert_eq!(page(2, Some(0), None), 10..12);
        assert_eq!(page(2, Some(1), Some(0)), 0..0);

        // One endless turn does not make an endless page
        let long = items(&format!("u{}", "t".repeat(900)));
        let query = MessagesQuery {
            turns: Some(1),
            ..Default::default()
        };
        assert_eq!(query.range(&long).unwrap(), 401..901);
    }

    #[test]
    fn a_cursor_of_another_transcript_is_noticed() {
        let all = items("uttutt");
        let page = |before, id: &str| {
            MessagesQuery {
                limit: Some(2),
                before: Some(before),
                before_id: Some(id.into()),
                turns: None,
                ..Default::default()
            }
            .range(&all)
        };
        assert_eq!(page(4, "t4"), Some(2..4));
        // The item moved: go by the item, not by the position
        assert_eq!(page(5, "u3"), Some(1..3));
        assert_eq!(page(99, "u3"), Some(1..3));
        // It is gone: the client has to start over
        assert_eq!(page(4, "x"), None);
    }

    #[tokio::test]
    async fn subagent_transcripts_are_served_read_only_and_paged() {
        let dir = tempfile::tempdir().unwrap();
        let state = state(dir.path());
        let main = dir.path().join("proj/sess.jsonl");
        write_lines(
            &main,
            &[r#"{"type":"user","message":{"role":"user","content":"hi"}}"#],
        );
        let sub = dir.path().join("proj/sess/subagents/agent-ag1.jsonl");
        write_lines(
            &sub,
            &[
                r#"{"type":"user","isSidechain":true,"message":{"role":"user","content":"Do the task"}}"#,
                r#"{"type":"assistant","isSidechain":true,"message":{"role":"assistant","model":"m","content":[{"type":"text","text":"First."}]}}"#,
                r#"{"type":"assistant","isSidechain":true,"message":{"role":"assistant","model":"m","content":[{"type":"text","text":"Second."}]}}"#,
            ],
        );
        let meta = dir.path().join("proj/sess/subagents/agent-ag1.meta.json");
        std::fs::write(meta, r#"{"toolUseId":"call1"}"#).unwrap();
        let s = session(AgentKind::Claude, "%80", &main.to_string_lossy());
        let id = s.id.clone();
        state.hub.upsert_session(s);

        let get = |tid: &str, limit: Option<usize>, before: Option<usize>| {
            get_task_items(
                State(state.clone()),
                AxumPath((id.clone(), tid.to_string())),
                Query(MessagesQuery {
                    limit,
                    before,
                    ..Default::default()
                }),
            )
        };
        let Json(all) = get("ag1", None, None).await.unwrap();
        assert_eq!(all.total, 3);
        assert_eq!(all.items.len(), 3);
        assert_eq!(all.next_cursor, None);
        // The tail, then the page before it.
        let Json(tail) = get("ag1", Some(2), None).await.unwrap();
        assert_eq!((tail.items.len(), tail.next_cursor), (2, Some(1)));
        let Json(head) = get("ag1", Some(2), Some(1)).await.unwrap();
        assert_eq!((head.items.len(), head.next_cursor), (1, None));
        assert!(matches!(&head.items[0], ChatItem::User { text, .. } if text == "Do the task"));
        // By the call that started it as well, and what was added since is there
        // although the transcript is still followed from the page before.
        use std::io::Write;
        let mut file = std::fs::OpenOptions::new().append(true).open(&sub).unwrap();
        writeln!(file, r#"{{"type":"assistant","isSidechain":true,"message":{{"role":"assistant","model":"m","content":[{{"type":"text","text":"Third."}}]}}}}"#).unwrap();
        let Json(news) = get("call1", Some(1), None).await.unwrap();
        assert_eq!((news.total, news.next_cursor), (4, Some(3)));
        // Unknown agents and path tricks are not found.
        assert_eq!(
            get("nope", None, None).await.unwrap_err(),
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            get("../sess", None, None).await.unwrap_err(),
            StatusCode::NOT_FOUND
        );
    }

    #[tokio::test]
    async fn etag_304_and_compact_items_with_single_item_fetch() {
        let dir = tempfile::tempdir().unwrap();
        let state = state(dir.path());
        let transcript = dir.path().join("sess.jsonl");
        let big_out = "x".repeat(1000);
        write_lines(
            &transcript,
            &[
                r#"{"type":"user","message":{"role":"user","content":"run it"}}"#,
                r#"{"type":"assistant","message":{"role":"assistant","content":[{"type":"tool_use","id":"tu1","name":"Bash","input":{"command":"cat big"}}]}}"#,
                &format!(
                    r#"{{"type":"user","message":{{"role":"user","content":[{{"type":"tool_result","tool_use_id":"tu1","content":"{big_out}"}}]}}}}"#
                ),
            ],
        );
        let s = session(AgentKind::Claude, "%81", &transcript.to_string_lossy());
        let id = s.id.clone();
        state.hub.upsert_session(s);
        state.hub.set_pane_summary(
            "%81",
            Some(crate::transcript::TranscriptSummary {
                title: Some("Topic Title".into()),
                snippet: Some("Last snippet".into()),
                ..Default::default()
            }),
        );

        // /v1/sessions ETag + 304, and keeps `title` even without `?summary=1`
        let resp = list_sessions(
            State(state.clone()),
            Query(SessionsQuery::default()),
            HeaderMap::new(),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::OK);
        let etag = resp.headers().get(header::ETAG).unwrap().clone();
        let sess_body = axum::body::to_bytes(resp.into_body(), usize::MAX)
            .await
            .unwrap();
        let sess_json: serde_json::Value = serde_json::from_slice(&sess_body).unwrap();
        assert_eq!(sess_json["sessions"][0]["title"], "Topic Title");
        assert!(sess_json["sessions"][0].get("lastSnippet").is_none());
        let mut req_headers = HeaderMap::new();
        req_headers.insert(header::IF_NONE_MATCH, etag);
        let resp304 = list_sessions(
            State(state.clone()),
            Query(SessionsQuery::default()),
            req_headers,
        )
        .await;
        assert_eq!(resp304.status(), StatusCode::NOT_MODIFIED);

        // /v1/sessions/{id}/messages?maxBody=20 truncates output and returns ETag
        let resp = get_messages(
            State(state.clone()),
            AxumPath(id.clone()),
            Query(MessagesQuery {
                max_body: Some(20),
                ..Default::default()
            }),
            HeaderMap::new(),
        )
        .await
        .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let msg_etag = resp.headers().get(header::ETAG).unwrap().clone();
        let body = axum::body::to_bytes(resp.into_body(), usize::MAX)
            .await
            .unwrap();
        let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
        let tool = json["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|i| i["kind"] == "tool_call")
            .unwrap();
        assert_eq!(tool["outputTruncated"], true);
        assert_eq!(tool["output"], format!("{}…", "x".repeat(20)));
        let item_id = tool["id"].as_str().unwrap().to_string();

        // Same request with If-None-Match returns 304
        let mut h = HeaderMap::new();
        h.insert(header::IF_NONE_MATCH, msg_etag);
        let resp304 = get_messages(
            State(state.clone()),
            AxumPath(id.clone()),
            Query(MessagesQuery {
                max_body: Some(20),
                ..Default::default()
            }),
            h,
        )
        .await
        .unwrap();
        assert_eq!(resp304.status(), StatusCode::NOT_MODIFIED);

        // Fetch full item by id
        let full_resp = get_session_item(
            State(state.clone()),
            AxumPath((id.clone(), item_id.clone())),
            HeaderMap::new(),
        )
        .await
        .unwrap();
        assert_eq!(full_resp.status(), StatusCode::OK);
        let item_etag = full_resp.headers().get(header::ETAG).unwrap().clone();
        let full_body = axum::body::to_bytes(full_resp.into_body(), usize::MAX)
            .await
            .unwrap();
        let full_json: serde_json::Value = serde_json::from_slice(&full_body).unwrap();
        assert_eq!(full_json["output"], big_out);
        assert!(full_json.get("outputTruncated").is_none());

        // Single-item 304
        let mut h = HeaderMap::new();
        h.insert(header::IF_NONE_MATCH, item_etag);
        let item_304 = get_session_item(State(state.clone()), AxumPath((id.clone(), item_id)), h)
            .await
            .unwrap();
        assert_eq!(item_304.status(), StatusCode::NOT_MODIFIED);

        // File preview ETag + 304
        let file = dir.path().join("hello.txt");
        std::fs::write(&file, "hello world\n").unwrap();
        let f_resp = serve_file(
            &state,
            "/",
            FileQuery {
                path: file.to_string_lossy().into_owned(),
                raw: false,
                highlight: None,
            },
            &HeaderMap::new(),
        )
        .unwrap();
        assert_eq!(f_resp.status(), StatusCode::OK);
        let f_etag = f_resp.headers().get(header::ETAG).unwrap().clone();
        let mut h = HeaderMap::new();
        h.insert(header::IF_NONE_MATCH, f_etag);
        let f_304 = serve_file(
            &state,
            "/",
            FileQuery {
                path: file.to_string_lossy().into_owned(),
                raw: false,
                highlight: None,
            },
            &h,
        )
        .unwrap();
        assert_eq!(f_304.status(), StatusCode::NOT_MODIFIED);

        // Image ETag + 304 + width differentiation
        let (img_ref, _) = state
            .images
            .save_upload("image/jpeg", Some("a.jpg"), b"\xff\xd8\xff\xd9")
            .unwrap();
        let i_resp = get_image(
            State(state.clone()),
            AxumPath(img_ref.id.clone()),
            Query(ImageQuery { w: Some(400) }),
            HeaderMap::new(),
        )
        .await
        .unwrap();
        assert_eq!(i_resp.status(), StatusCode::OK);
        let i_etag = i_resp.headers().get(header::ETAG).unwrap().clone();
        assert_eq!(i_etag, format!("\"{}-w400\"", img_ref.id));
        let mut h = HeaderMap::new();
        h.insert(header::IF_NONE_MATCH, i_etag);
        let i_304 = get_image(
            State(state.clone()),
            AxumPath(img_ref.id.clone()),
            Query(ImageQuery { w: Some(400) }),
            h,
        )
        .await
        .unwrap();
        assert_eq!(i_304.status(), StatusCode::NOT_MODIFIED);
    }

    #[test]
    fn item_delta_tracker_emits_append_patch_and_elides_identical() {
        let mut tracker = ItemDeltaTracker::new(true);

        // Assistant streaming growth -> item.append
        let a1 = ChatItem::Assistant {
            id: "a-1".into(),
            timestamp: Some("2026-01-01T00:00:00Z".into()),
            markdown: "Hello".into(),
            images: Vec::new(),
        };
        let f1 = tracker.frame_for(&a1, 10).unwrap();
        assert_eq!(f1["type"], "item");
        assert!(tracker.frame_for(&a1, 10).is_none());

        let a2 = ChatItem::Assistant {
            id: "a-1".into(),
            timestamp: Some("2026-01-01T00:00:00Z".into()),
            markdown: "Hello, world!".into(),
            images: Vec::new(),
        };
        let f2 = tracker.frame_for(&a2, 20).unwrap();
        assert_eq!(f2["type"], "item.append");
        assert_eq!(f2["id"], "a-1");
        assert_eq!(f2["field"], "markdown");
        assert_eq!(f2["from"], 5);
        assert_eq!(f2["delta"], ", world!");
        assert_eq!(f2["byteOffset"], 20);

        // Diff status flip -> item.patch without resending diff body
        let d1 = ChatItem::Diff {
            id: "d-1".into(),
            timestamp: None,
            path: "src/lib.rs".into(),
            diff: "+line\n".repeat(200),
            status: crate::model::ToolStatus::Running,
            diff_truncated: false,
            added: 200,
            removed: 0,
        };
        assert_eq!(tracker.frame_for(&d1, 30).unwrap()["type"], "item");
        let mut d2 = d1;
        if let ChatItem::Diff { status, .. } = &mut d2 {
            *status = crate::model::ToolStatus::Ok;
        }
        let fd = tracker.frame_for(&d2, 40).unwrap();
        assert_eq!(fd["type"], "item.patch");
        assert_eq!(fd["id"], "d-1");
        assert_eq!(fd["patch"], serde_json::json!({"status": "ok"}));

        // ToolCall completion -> item.patch without resending input
        let tc1 = ChatItem::ToolCall {
            id: "tc-1".into(),
            timestamp: None,
            name: "Bash".into(),
            summary: "cargo test".into(),
            input: Some("{\"command\":\"cargo test\"}".into()),
            output: None,
            status: crate::model::ToolStatus::Running,
            images: Vec::new(),
            input_truncated: false,
            output_truncated: false,
        };
        assert_eq!(tracker.frame_for(&tc1, 50).unwrap()["type"], "item");
        let mut tc2 = tc1;
        if let ChatItem::ToolCall { status, output, .. } = &mut tc2 {
            *status = crate::model::ToolStatus::Ok;
            *output = Some("ok".into());
        }
        let ft = tracker.frame_for(&tc2, 60).unwrap();
        assert_eq!(ft["type"], "item.patch");
        assert_eq!(
            ft["patch"],
            serde_json::json!({"status": "ok", "output": "ok"})
        );
    }

    #[tokio::test]
    async fn a_label_shows_at_once_and_stays() {
        let dir = tempfile::tempdir().unwrap();
        let state = state(dir.path());
        let mut known = session(AgentKind::Codex, "%1", "");
        known.id = "codex:abc".into();
        state.hub.upsert_session(known);
        let mut fresh = session(AgentKind::Codex, "%2", "");
        fresh.id = "codex:pane-2".into();
        state.hub.upsert_session(fresh);
        let mut events = state.hub.subscribe();
        let label = |id: &str, change: serde_json::Value| {
            label_session(
                State(state.clone()),
                AxumPath(id.to_string()),
                Json(serde_json::from_value(change).unwrap()),
            )
        };

        let change = serde_json::json!({"title": "Mine", "pinned": true});
        let shown = label("codex:abc", change).await.unwrap().0;
        assert_eq!(shown.title.as_deref(), Some("Mine"));
        assert!(shown.live.pinned && shown.live.renamed);
        assert!(matches!(
            events.try_recv().unwrap(),
            crate::hub::HubEvent::SessionUpdated { .. }
        ));

        // What the registry learns from the pane does not know the label
        state.hub.set_pane_live("%1", Default::default());
        assert!(events.try_recv().is_err(), "nothing changed");
        assert!(state.hub.find("%1").unwrap().live.pinned);

        let refused = label("codex:pane-2", serde_json::json!({"pinned": true})).await;
        assert_eq!(refused.unwrap_err().0, StatusCode::CONFLICT);
        let back = label("codex:abc", serde_json::json!({"title": ""}));
        let back = back.await.unwrap().0;
        assert_eq!(back.title, None);
        assert!(back.live.pinned && !back.live.renamed);

        let topic = |id| label(id, serde_json::json!({"topic": "Early words"}));
        let early = topic("codex:pane-2").await.unwrap().0;
        assert_eq!(early.title.as_deref(), Some("Early words"));
        assert_eq!(early.live.topic.as_deref(), Some("Early words"));
        // By its pane too
        let known = topic("%1").await.unwrap().0;
        assert_eq!(known.live.topic.as_deref(), Some("Early words"));
        // It stays when the conversation of the pane is known
        let mut fresh = session(AgentKind::Codex, "%2", "");
        fresh.id = "codex:def".into();
        state.hub.upsert_session(fresh);
        assert_eq!(
            state.hub.labels.name("codex:def").as_deref(),
            Some("Early words")
        );
        let shown = state.hub.find("codex:def").unwrap();
        assert_eq!(shown.title.as_deref(), Some("Early words"));
    }

    #[tokio::test]
    async fn gzip_compresses_large_json_and_preserves_304_with_weak_etag() {
        use std::io::Read;
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::{UnixListener, UnixStream};

        let dir = tempfile::tempdir().unwrap();
        let state = state(dir.path());
        for i in 0..8 {
            let mut s = session(AgentKind::Claude, &format!("%{i}"), "");
            s.title = Some(format!("Conversation topic number {i} with padding text"));
            state.hub.upsert_session(s);
        }
        let sock = dir.path().join("gz.sock");
        let listener = UnixListener::bind(&sock).unwrap();
        let app = Router::new()
            .route("/v1/sessions", get(list_sessions))
            .layer(axum::middleware::from_fn(compress_response))
            .with_state(state);
        tokio::spawn(async move { axum::serve(listener, app).await });

        async fn req(sock: &std::path::Path, extra_headers: &str) -> (String, Vec<u8>) {
            let mut s = UnixStream::connect(sock).await.unwrap();
            let raw = format!(
                "GET /v1/sessions HTTP/1.1\r\nHost: x\r\n{extra_headers}Connection: close\r\n\r\n"
            );
            s.write_all(raw.as_bytes()).await.unwrap();
            let mut buf = Vec::new();
            s.read_to_end(&mut buf).await.unwrap();
            let split = buf.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
            (
                String::from_utf8_lossy(&buf[..split]).into_owned(),
                buf[split + 4..].to_vec(),
            )
        }

        // With Accept-Encoding: gzip -> compressed, weak ETag, valid gzip JSON
        let (head, body) = req(&sock, "Accept-Encoding: gzip\r\n").await;
        assert!(head.starts_with("HTTP/1.1 200"), "{head}");
        assert!(head.to_ascii_lowercase().contains("content-encoding: gzip"));
        let etag = head
            .lines()
            .find_map(|l| {
                l.strip_prefix("etag: ")
                    .or_else(|| l.strip_prefix("ETag: "))
            })
            .unwrap()
            .trim()
            .to_string();
        assert!(etag.starts_with("W/\""), "{etag}");
        let mut decoded = String::new();
        flate2::read::GzDecoder::new(&body[..])
            .read_to_string(&mut decoded)
            .unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&decoded).unwrap();
        assert_eq!(parsed["sessions"].as_array().unwrap().len(), 8);

        // Weak ETag sent back in If-None-Match -> 304 Not Modified
        let (head304, body304) = req(
            &sock,
            &format!("Accept-Encoding: gzip\r\nIf-None-Match: {etag}\r\n"),
        )
        .await;
        assert!(head304.starts_with("HTTP/1.1 304"), "{head304}");
        assert!(body304.is_empty());

        // gzip;q=0 -> uncompressed
        let (head_plain, body_plain) = req(&sock, "Accept-Encoding: gzip;q=0\r\n").await;
        assert!(head_plain.starts_with("HTTP/1.1 200"), "{head_plain}");
        assert!(
            !head_plain
                .to_ascii_lowercase()
                .contains("content-encoding: gzip")
        );
        assert!(body_plain.len() > body.len());
    }
}
