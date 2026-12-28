//! OpenCode as a structured backend: the daemon follows OpenCode's background
//! server as a second client, next to the TUI.
//!
//! - **Discovery.** Every TUI that was not started with `--standalone` talks
//!   to one per-user background server, described by
//!   `$XDG_STATE_HOME/opencode/service.json` (URL, pid, password). While the
//!   daemon knows of a pane running OpenCode and the descriptor names a live
//!   server, it connects; otherwise it retries every few seconds and
//!   everything works from the screen and the database as before.
//! - **State.** The server-sent events of `GET /api/event` (turn started and
//!   ended, permission asked and replied) are folded by a
//!   [`Tracker`](tmux_harness_core::opencode::Tracker) and applied to the
//!   registry with the semantics of the hooks. The stream is lossy by
//!   contract, so `GET /api/session/active` and
//!   `GET /api/permission/request` are asked on connect and every 20 s, and
//!   the derived state is re-applied every second.
//! - **Precedence.** A pane whose session the tracker knows is *attached*:
//!   its state and dialog come from the server only, and the registry stops
//!   scanning its screen and ignores its hooks (see [`Hub::is_backend`]).
//!   When the connection drops the pane returns to the lower sources.
//! - **Questions.** OpenCode 2.6 asks questions (its `question` tool) as
//!   *forms*: `form.created`, `form.replied` and `form.cancelled` events,
//!   `GET /api/session/{id}/form` for the open ones (asked every 20 s for the
//!   sessions that run a turn), and
//!   `POST /api/session/{id}/form/{form}/reply` with `{"answer": {key:
//!   value}}`. A form is the pane's dialog with `questions`.
//! - **Input.** A permission request is the pane's [`Dialog`]; `approve`,
//!   `deny` and `option:N` answer it with
//!   `POST /api/session/{id}/permission/{id}/reply`, prompts go to
//!   `POST /api/session/{id}/prompt`, `escape` to `.../interrupt` while a
//!   turn runs. Whatever is not answered here (the function returns `None`)
//!   falls back to the keys.
//!
//! There is no pid-to-session mapping in OpenCode. A pane's session is the
//! id the registry resolved from the database (see
//! `tmux_harness_core::tmux::pick_opencode_session`). A pane without one is a
//! new, empty conversation: it follows nothing, however busy the other
//! sessions of its directory are.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

use tmux_harness_core::model::{AgentKind, QuestionAnswer, SessionInfo};
use tmux_harness_core::model_lists;
use tmux_harness_core::opencode::{
    ChunkDecoder, Event, FormRequest, PermissionRequest, Service, SessionTrack, SseParser, Tracker,
    decision_for_key, parse_event, parse_inbox, parse_response_head, parse_session_info,
};
use tmux_harness_core::state::{Action, State};
use tmux_harness_core::tmux;

use crate::followers::raw_session_id;
use crate::hub::Hub;
use crate::registry::{apply_backend_state, release_backend};
use crate::sending::{ApiFailure, QueueError};

/// How often the derived state is applied again, which also repairs races
/// with the registry's own syncs.
const APPLY_EVERY: Duration = Duration::from_secs(1);
/// How often the server is asked for what the lossy stream may have dropped.
const RECONCILE_EVERY: Duration = Duration::from_secs(20);
/// A connection without any bytes (the server sends heartbeats) is dead.
const STALL: Duration = Duration::from_secs(90);
/// Time limit of one request/response exchange.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(5);

type Discover = Box<dyn Fn() -> Option<Service> + Send + Sync>;

static BACKEND: OnceLock<Arc<Backend>> = OnceLock::new();

/// How many panes the agent's server tells about.
pub fn attached() -> usize {
    BACKEND.get().map_or(0, |b| b.lock().attached.len())
}

/// Starts the backend, or its manager again after that ended. Call it from
/// within the runtime.
pub fn spawn(hub: Arc<Hub>) -> tokio::task::JoinHandle<()> {
    let backend = BACKEND.get_or_init(|| Arc::new(Backend::new(hub, Box::new(Service::discover))));
    tokio::spawn(backend.clone().run())
}

/// Sends a prompt through the API. `None` when the pane is not attached (the
/// caller pastes it into the pane); `clear_first` also clears the composer,
/// which may hold the draft the prompt replaces.
pub async fn send(pane_id: &str, text: &str, clear_first: bool) -> Option<Result<(), ApiFailure>> {
    BACKEND.get()?.send(pane_id, text, clear_first).await
}

/// Changes the queued prompts of the pane's session to `steer` (`only` that one): the server
/// then delivers them before the agent's next model call. `None` when the pane is not attached.
pub async fn send_queued(pane_id: &str, only: Option<&str>) -> Option<Result<(), QueueError>> {
    BACKEND.get()?.send_queued(pane_id, only).await
}

/// Takes prompts back out of the inbox of the pane's session to edit them (`only` that one): what
/// they say. `None` when the pane is not attached.
pub async fn take_queued(
    pane_id: &str,
    only: Option<&str>,
) -> Option<Result<Vec<String>, QueueError>> {
    BACKEND.get()?.take_queued(pane_id, only).await
}

/// Answers a permission request (`approve`, `deny`, `option:N`) or interrupts
/// a running turn (`escape`) through the API. `None` when the API does not
/// apply (the caller sends keys).
pub async fn respond(pane_id: &str, action: &str) -> Option<Result<(), String>> {
    BACKEND.get()?.respond(pane_id, action).await
}

/// The id of the dialog that is open in the pane's session right now.
pub fn dialog_id(pane_id: &str) -> Option<String> {
    let (_, _, track) = BACKEND.get()?.target(pane_id)?;
    track.dialog()?.id
}

/// Answers all questions of the open form of the pane's session (OpenCode's
/// `question` tool) through the API. `None` when no form is open.
pub async fn respond_answers(
    pane_id: &str,
    answers: &[QuestionAnswer],
) -> Option<Result<(), String>> {
    BACKEND.get()?.respond_answers(pane_id, answers).await
}

/// Switches the model of the pane's session from its next model call on
/// (`provider/model`, optionally `#variant`). `None` when the pane is not
/// attached to the server.
pub async fn set_model(pane_id: &str, model: &str) -> Option<Result<(), String>> {
    BACKEND.get()?.set_model(pane_id, model).await
}

/// Switches the variant (the reasoning effort) of the pane's model; `default`
/// is none. `None` when the pane is not attached to the server.
pub async fn set_effort(pane_id: &str, effort: &str) -> Option<Result<(), String>> {
    let backend = BACKEND.get()?;
    let (_, session, _) = backend.target(pane_id)?;
    let Some(model) = session_model(&session).await else {
        return Some(Err(
            "OpenCode has not said which model this session uses".into()
        ));
    };
    backend
        .set_model(pane_id, &with_variant(&model, effort))
        .await
}

/// `provider/model[#variant]` with another variant.
fn with_variant(model: &str, variant: &str) -> String {
    let base = model.rsplit_once('#').map_or(model, |(base, _)| base);
    if variant == "default" {
        base.to_string()
    } else {
        format!("{base}#{variant}")
    }
}

type Variants = Arc<HashMap<String, Vec<String>>>;

/// The variants of each model (`provider/model`, `default` first), from the
/// server's `GET /api/model`. Kept like the model lists and asked again only
/// when a client wants `/v1/agents` and the answer is old.
pub async fn variants() -> Variants {
    static CACHE: tokio::sync::Mutex<Option<(Instant, Variants)>> =
        tokio::sync::Mutex::const_new(None);
    let mut cache = CACHE.lock().await;
    if let Some((until, variants)) = cache.as_ref()
        && Instant::now() < *until
    {
        return variants.clone();
    }
    let fetched = match Service::discover() {
        Some(service) => match http(&service, "GET", "/api/model", None).await {
            Ok((200, body)) => parse_variants(&body),
            _ => HashMap::new(),
        },
        None => HashMap::new(),
    };
    // A failure keeps what was known
    let (ttl, variants) = match cache.take() {
        Some((_, old)) if fetched.is_empty() => (model_lists::RETRY, old),
        _ if fetched.is_empty() => (model_lists::RETRY, Variants::default()),
        _ => (model_lists::TTL, Arc::new(fetched)),
    };
    *cache = Some((Instant::now() + ttl, variants.clone()));
    variants
}

/// Reads `providerID`, `id` and the variants' ids, and nothing else: the
/// settings and headers next to them can hold keys.
fn parse_variants(body: &[u8]) -> HashMap<String, Vec<String>> {
    #[derive(serde::Deserialize)]
    struct List {
        data: Vec<Row>,
    }
    #[derive(serde::Deserialize)]
    struct Row {
        #[serde(rename = "providerID")]
        provider: String,
        id: String,
        #[serde(default)]
        variants: Vec<Variant>,
    }
    #[derive(serde::Deserialize)]
    struct Variant {
        id: String,
    }
    let Ok(list) = serde_json::from_slice::<List>(body) else {
        return HashMap::new();
    };
    list.data
        .into_iter()
        .filter_map(|row| {
            let mut levels: Vec<String> = row
                .variants
                .into_iter()
                .map(|v| v.id)
                .filter(|v| v != "default" && tmux::valid_effort(v))
                .collect();
            if levels.is_empty() {
                return None;
            }
            levels.sort_by_key(|v| model_lists::effort_rank(v));
            levels.insert(0, "default".into());
            Some((format!("{}/{}", row.provider, row.id), levels))
        })
        .collect()
}

/// The model of OpenCode session `session` as `provider/model[#variant]`
/// (the form [`set_model`] takes), from the server's `GET /api/session/{id}`.
/// `None` when no server runs or it does not know the session. Works for any
/// session, attached or not.
pub async fn session_model(session: &str) -> Option<String> {
    let service = tmux_harness_core::opencode::Service::discover()?;
    let (status, body) = http(&service, "GET", &format!("/api/session/{session}"), None)
        .await
        .ok()?;
    if status != 200 {
        return None;
    }
    let v: serde_json::Value = serde_json::from_slice(&body).ok()?;
    model_string(v.get("data")?.get("model")?)
}

/// A new session with the history of `session` before `message`
/// (`POST /api/session/{id}/fork`); its id.
pub async fn fork(session: &str, message: &str) -> Result<String, String> {
    let service = Service::discover().ok_or("OpenCode's server is not running")?;
    let body = serde_json::json!({ "before": message }).to_string();
    let path = format!("/api/session/{session}/fork");
    let (status, answer) = http(&service, "POST", &path, Some(&body)).await?;
    let answer: serde_json::Value = serde_json::from_slice(&answer).unwrap_or_default();
    match answer.pointer("/data/id").and_then(|id| id.as_str()) {
        Some(id) if (200..300).contains(&status) => Ok(id.to_string()),
        _ => Err(format!("OpenCode could not fork the session ({status})")),
    }
}

/// The OpenCode Go allowance (5 h, weekly and monthly meters) of the
/// workspace the server is signed in to, as usage of the agent `opencode`
/// (`GET /api/experimental/usage/limits`, which the console answers: asked
/// only when a client wants usage). `None` without a server, a sign-in or a
/// Go allowance.
pub async fn usage_limits() -> Option<tmux_harness_core::model::AgentUsage> {
    let service = Service::discover()?;
    let (status, body) = http(&service, "GET", "/api/experimental/usage/limits", None)
        .await
        .ok()?;
    if status != 200 {
        return None;
    }
    let v: serde_json::Value = serde_json::from_slice(&body).ok()?;
    tmux_harness_core::facts::opencode_usage(v.get("data").unwrap_or(&v))
}

/// `provider/model[#variant]` of a server `Model.Ref` (the inverse of
/// [`model_ref`]); the variant `default` is no variant.
pub fn model_string(model: &serde_json::Value) -> Option<String> {
    let provider = model.get("providerID")?.as_str()?;
    let id = model.get("id")?.as_str()?;
    if provider.is_empty() || id.is_empty() {
        return None;
    }
    match model.get("variant").and_then(|v| v.as_str()) {
        Some(variant) if !variant.is_empty() && variant != "default" => {
            Some(format!("{provider}/{id}#{variant}"))
        }
        _ => Some(format!("{provider}/{id}")),
    }
}

/// Sets the model of a resumed session through the server, once the TUI is
/// up: OpenCode's TUI takes no `--model`. Tries for about 20 s (the server
/// may be starting), in the background; failures are only logged, the
/// session keeps the model it has.
pub fn restore_model(session: String, model: String) {
    tokio::spawn(async move {
        let Some(body) = model_ref(&model).map(|m| serde_json::json!({ "model": m }).to_string())
        else {
            tracing::warn!(%model, "opencode: not a provider/model, left as it is");
            return;
        };
        let path = format!("/api/session/{session}/model");
        for _ in 0..10 {
            tokio::time::sleep(Duration::from_secs(2)).await;
            let Some(service) = tmux_harness_core::opencode::Service::discover() else {
                continue;
            };
            if let Ok((200..=299, _)) = http(&service, "POST", &path, Some(&body)).await {
                tracing::debug!(%session, %model, "opencode: model restored");
                return;
            }
        }
        tracing::warn!(%session, %model, "opencode: could not restore the model");
    });
}

/// `provider/model#variant` as the server's `Model.Ref`: the provider is
/// what precedes the first `/`, the rest (it may hold slashes) the model id.
pub fn model_ref(model: &str) -> Option<serde_json::Value> {
    let (provider, rest) = model.split_once('/')?;
    let (id, variant) = match rest.rsplit_once('#') {
        Some((id, variant)) if !variant.is_empty() => (id, Some(variant)),
        _ => (rest.trim_end_matches('#'), None),
    };
    if provider.is_empty() || id.is_empty() {
        return None;
    }
    let mut model = serde_json::json!({"providerID": provider, "id": id});
    if let Some(variant) = variant {
        model["variant"] = variant.into();
    }
    Some(model)
}

#[derive(Default)]
struct Inner {
    /// Set while the event stream is connected.
    service: Option<Service>,
    tracker: Tracker,
    /// The panes whose state the server owns.
    attached: HashSet<String>,
    /// Sessions whose agent and model were asked of the server this
    /// connection.
    info_tried: HashSet<String>,
    /// Sessions whose subagents were listed this connection.
    children_tried: HashSet<String>,
}

pub struct Backend {
    hub: Arc<Hub>,
    discover: Discover,
    inner: Mutex<Inner>,
}

impl Backend {
    pub fn new(hub: Arc<Hub>, discover: Discover) -> Self {
        Self {
            hub,
            discover,
            inner: Mutex::new(Inner::default()),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn opencode_sessions(&self) -> Vec<SessionInfo> {
        self.hub
            .sessions()
            .into_iter()
            .filter(|s| s.agent == AgentKind::Opencode)
            .collect()
    }

    // -----------------------------------------------------------------------
    // The connection

    pub async fn run(self: Arc<Self>) {
        let mut announced = false;
        loop {
            if self.opencode_sessions().is_empty() {
                tokio::time::sleep(Duration::from_secs(3)).await;
                continue;
            }
            let Some(service) = (self.discover)() else {
                tokio::time::sleep(Duration::from_secs(5)).await;
                continue;
            };
            let result = self.stream(&service, &mut announced).await;
            self.disconnect().await;
            match result {
                Ok(()) => tracing::debug!("opencode: event stream ended"),
                Err(e) => {
                    if std::mem::take(&mut announced) {
                        tracing::info!("opencode: server connection lost: {e}");
                    } else {
                        tracing::debug!("opencode: no server connection: {e}");
                    }
                }
            }
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
    }

    /// One connection: until the stream ends, stalls or the panes are gone.
    async fn stream(
        self: &Arc<Self>,
        service: &Service,
        announced: &mut bool,
    ) -> Result<(), String> {
        let mut conn = open_events(service).await?;
        {
            let mut inner = self.lock();
            inner.service = Some(service.clone());
            inner.tracker = Tracker::default();
            inner.info_tried.clear();
        }
        if !std::mem::replace(announced, true) {
            tracing::info!(url = %service.url, "opencode: following the background server");
        }
        self.reconcile(service).await;
        self.apply().await;

        let mut sse = SseParser::default();
        let mut buf = vec![0u8; 16 * 1024];
        let mut last_data = Instant::now();
        let mut apply_tick = tokio::time::interval(APPLY_EVERY);
        let mut reconcile_tick = tokio::time::interval(RECONCILE_EVERY);
        reconcile_tick.tick().await;
        // Events that came along with the response head.
        let first = conn.decode(&[])?;
        if self.ingest(&mut sse, &first) {
            self.apply().await;
        }
        loop {
            tokio::select! {
                read = conn.stream.read(&mut buf) => {
                    let n = read.map_err(|e| e.to_string())?;
                    if n == 0 {
                        return Ok(());
                    }
                    last_data = Instant::now();
                    let body = conn.decode(&buf[..n])?;
                    if self.ingest(&mut sse, &body) {
                        self.apply().await;
                    }
                    if conn.finished() {
                        return Ok(());
                    }
                }
                _ = apply_tick.tick() => {
                    if self.opencode_sessions().is_empty() {
                        return Ok(());
                    }
                    if last_data.elapsed() > STALL {
                        return Err("no data for 90 s".into());
                    }
                    self.apply().await;
                }
                _ = reconcile_tick.tick() => {
                    self.reconcile(service).await;
                    self.apply().await;
                }
            }
        }
    }

    /// Feeds stream bytes to the tracker; true when a session changed.
    fn ingest(&self, sse: &mut SseParser, body: &[u8]) -> bool {
        let mut changed = false;
        for data in sse.feed(body) {
            if let Some(event) = parse_event(&data) {
                changed |= self.lock().tracker.apply(&event).is_some();
            }
        }
        changed
    }

    /// The connection is gone: the panes return to the screen and the hooks.
    async fn disconnect(self: &Arc<Self>) {
        {
            let mut inner = self.lock();
            inner.service = None;
            inner.tracker = Tracker::default();
        }
        self.apply().await;
    }

    /// Asks the server what the stream may have dropped.
    async fn reconcile(&self, service: &Service) {
        if let Ok((200, body)) = http(service, "GET", "/api/session/active", None).await
            && let Ok(v) = serde_json::from_slice::<serde_json::Value>(&body)
        {
            let active: Vec<String> = v
                .get("data")
                .and_then(|d| d.as_object())
                .map(|o| o.keys().cloned().collect())
                .unwrap_or_default();
            self.lock().tracker.sync_active(&active);
        }
        // The forms of the sessions that run a turn: only they can ask
        let running: Vec<String> = self
            .lock()
            .tracker
            .sessions()
            .filter(|(_, t)| t.running)
            .map(|(id, _)| id.clone())
            .collect();
        for session in running {
            let path = format!("/api/session/{session}/form");
            let Ok((200, body)) = http(service, "GET", &path, None).await else {
                continue;
            };
            let Ok(v) = serde_json::from_slice::<serde_json::Value>(&body) else {
                continue;
            };
            let open: Vec<FormRequest> = v
                .get("data")
                .and_then(|d| d.as_array())
                .map(|a| {
                    a.iter()
                        .filter_map(|f| FormRequest::from_value(f, None))
                        .collect()
                })
                .unwrap_or_default();
            self.lock().tracker.sync_forms(&session, &open);
        }
        self.reconcile_sessions(service).await;
        let dirs: HashSet<String> = self
            .opencode_sessions()
            .into_iter()
            .map(|s| s.cwd)
            .collect();
        for dir in dirs {
            let path = format!(
                "/api/permission/request?location%5Bdirectory%5D={}",
                percent_encode(&dir)
            );
            let Ok((200, body)) = http(service, "GET", &path, None).await else {
                continue;
            };
            let Ok(v) = serde_json::from_slice::<serde_json::Value>(&body) else {
                continue;
            };
            let open: Vec<PermissionRequest> = v
                .get("data")
                .and_then(|d| d.as_array())
                .map(|a| {
                    a.iter()
                        .filter_map(|r| PermissionRequest::from_value(r, Some(&dir)))
                        .collect()
                })
                .unwrap_or_default();
            self.lock().tracker.sync_permissions(&dir, &open);
        }
    }

    /// The inbox (the queue) and the agent and model of the sessions of the
    /// panes: the inbox of those that run, hold prompts or were never read,
    /// the rest once per connection.
    async fn reconcile_sessions(&self, service: &Service) {
        let ids: Vec<String> = self
            .opencode_sessions()
            .iter()
            .filter_map(|s| raw_session_id(&s.id))
            .collect();
        for id in ids {
            if self.lock().children_tried.insert(id.clone())
                && let Ok((200, body)) = http(
                    service,
                    "GET",
                    &format!("/api/session?parentID={}&limit=20", percent_encode(&id)),
                    None,
                )
                .await
                && let Ok(v) = serde_json::from_slice::<serde_json::Value>(&body)
            {
                self.lock().tracker.sync_children(&id, &v);
            }
            let (want_inbox, want_info) = {
                let mut inner = self.lock();
                let track = inner.tracker.get(&id);
                let inbox =
                    track.is_none_or(|t| !t.inbox_synced || t.running || !t.inbox.is_empty());
                let info = track.is_none_or(|t| t.agent.is_none() || t.model.is_none())
                    && inner.info_tried.insert(id.clone());
                (inbox, info)
            };
            if want_inbox
                && let Ok((200, body)) =
                    http(service, "GET", &format!("/api/session/{id}/inbox"), None).await
                && let Ok(v) = serde_json::from_slice::<serde_json::Value>(&body)
            {
                self.lock().tracker.sync_inbox(&id, parse_inbox(&v));
            }
            if want_info
                && let Ok((200, body)) =
                    http(service, "GET", &format!("/api/session/{id}"), None).await
                && let Ok(v) = serde_json::from_slice::<serde_json::Value>(&body)
            {
                let (agent, model) = parse_session_info(&v);
                self.lock().tracker.sync_info(&id, agent, model);
            }
        }
    }

    // -----------------------------------------------------------------------
    // Applying the tracker to the registry

    async fn apply(self: &Arc<Self>) {
        let me = self.clone();
        let result = tokio::task::spawn_blocking(move || me.apply_all()).await;
        self.hub.note_pass_result("opencode", result);
    }

    /// Derives every OpenCode pane's state and dialog from the tracker.
    /// Blocking: it writes the pane options.
    fn apply_all(&self) {
        let sessions = self.opencode_sessions();
        let mut plan = Vec::new();
        let (gone, now) = {
            let mut inner = self.lock();
            let mut attached = HashSet::new();
            if inner.service.is_some() {
                for s in &sessions {
                    if let Some((_, track)) = pick_track(&inner.tracker, s) {
                        attached.insert(s.pane_id.clone());
                        plan.push((s.pane_id.clone(), track.clone()));
                    }
                }
            }
            let gone: Vec<String> = inner.attached.difference(&attached).cloned().collect();
            inner.attached = attached.clone();
            (gone, attached)
        };
        for pane in gone {
            self.hub.set_pane_facts(&pane, Default::default());
            release_backend(&self.hub, &pane);
        }
        for pane in now {
            self.hub.set_backend(&pane, true);
        }
        for (pane, track) in plan {
            apply_track(&self.hub, &pane, &track);
        }
    }

    // -----------------------------------------------------------------------
    // Input

    /// The server and the session id of an attached pane.
    fn target(&self, pane_id: &str) -> Option<(Service, String, SessionTrack)> {
        let sessions = self.opencode_sessions();
        let session = sessions.iter().find(|s| s.pane_id == pane_id)?;
        let inner = self.lock();
        let service = inner.service.clone()?;
        let (id, track) = pick_track(&inner.tracker, session)?;
        Some((service, id, track.clone()))
    }

    pub async fn send(
        &self,
        pane_id: &str,
        text: &str,
        clear_first: bool,
    ) -> Option<Result<(), ApiFailure>> {
        let (service, session, _) = self.target(pane_id)?;
        let body = serde_json::json!({ "text": text }).to_string();
        let path = format!("/api/session/{session}/prompt");
        match http_sent(&service, "POST", &path, Some(&body)).await {
            Ok((200..=299, _)) => {}
            // Gone or unreachable: nothing was sent, type it instead.
            Ok((404, _)) | Err(ApiFailure::Refused(_)) => return None,
            Ok((status @ 400..=499, _)) => {
                return Some(Err(ApiFailure::Refused(format!(
                    "opencode answered {status}"
                ))));
            }
            Ok((status, _)) => {
                return Some(Err(ApiFailure::Unknown(format!(
                    "opencode answered {status}"
                ))));
            }
            // The server may have it: typing it too would send it twice
            Err(unknown) => return Some(Err(unknown)),
        }
        if clear_first {
            let pane = pane_id.to_string();
            let result = tokio::task::spawn_blocking(move || {
                tmux::send_text_opts(&pane, AgentKind::Opencode, "", false, true)
            })
            .await;
            if let Ok(Err(ref error)) = result {
                tracing::warn!(%error, "OpenCode submitted prompt but could not clear draft");
            }
            self.hub
                .note_pass_result("opencode.clear_draft", result.map(|_| ()));
        }
        Some(Ok(()))
    }

    pub async fn send_queued(
        &self,
        pane_id: &str,
        only: Option<&str>,
    ) -> Option<Result<(), QueueError>> {
        let (service, session, track) = self.target(pane_id)?;
        if track.dialog().is_some() {
            return Some(Err(QueueError::Dialog(
                "a question is open in the terminal".into(),
            )));
        }
        let waiting: Vec<&str> = track
            .inbox
            .iter()
            .filter(|w| w.delivery == "queue" && only.is_none_or(|o| o == w.id))
            .map(|w| w.id.as_str())
            .collect();
        if waiting.is_empty() {
            return Some(Err(QueueError::Nothing));
        }
        for inbox in waiting {
            let path = format!("/api/session/{session}/inbox/{}", percent_encode(inbox));
            let body = r#"{"delivery":"steer"}"#;
            let failed = match http_sent(&service, "PATCH", &path, Some(body)).await {
                Ok((200..=299, _)) => None,
                Ok((status, _)) => Some(ApiFailure::Refused(format!("opencode answered {status}"))),
                Err(e) => Some(e),
            };
            if let Some(e) = failed {
                return Some(Err(QueueError::Api(e)));
            }
            // Show it at once; the stream says the same in a moment
            self.lock().tracker.apply(&Event::InboxDelivery {
                session: session.clone(),
                inbox: inbox.to_string(),
                delivery: "steer".into(),
            });
        }
        self.show_now(pane_id).await;
        Some(Ok(()))
    }

    pub async fn take_queued(
        &self,
        pane_id: &str,
        only: Option<&str>,
    ) -> Option<Result<Vec<String>, QueueError>> {
        let (service, session, track) = self.target(pane_id)?;
        if track.dialog().is_some() {
            return Some(Err(QueueError::Dialog(
                "a question is open in the terminal".into(),
            )));
        }
        let mut texts = Vec::new();
        for w in &track.inbox {
            if w.attached || only.is_some_and(|o| o != w.id) {
                continue;
            }
            let id = percent_encode(&w.id);
            let path = format!("/api/session/{session}/inbox/{id}");
            let failed = match http_sent(&service, "DELETE", &path, None).await {
                Ok((200..=299, _)) => None,
                Ok((status, _)) => Some(ApiFailure::Refused(format!("opencode answered {status}"))),
                Err(e) => Some(e),
            };
            if let Some(e) = failed {
                if texts.is_empty() {
                    return Some(Err(QueueError::Api(e)));
                }
                // Those before are out of the inbox: they have to get back to the user
                tracing::warn!(pane_id, "only some queued prompts were taken back: {e}");
                break;
            }
            self.lock().tracker.apply(&Event::InboxSettled {
                session: session.clone(),
                inbox: w.id.clone(),
            });
            // The server says the same when it was delivered already: then it is a message now
            let path = format!("/api/session/{session}/message/{id}");
            if !matches!(http(&service, "GET", &path, None).await, Ok((200, _))) {
                texts.push(w.text.clone());
            }
        }
        self.show_now(pane_id).await;
        Some(if texts.is_empty() {
            Err(QueueError::Nothing)
        } else {
            Ok(texts)
        })
    }

    pub async fn set_model(&self, pane_id: &str, model: &str) -> Option<Result<(), String>> {
        let (service, session, _) = self.target(pane_id)?;
        let Some(model) = model_ref(model) else {
            return Some(Err("OpenCode models are named provider/model".into()));
        };
        let body = serde_json::json!({ "model": model }).to_string();
        let path = format!("/api/session/{session}/model");
        match http(&service, "POST", &path, Some(&body)).await {
            Ok((200..=299, _)) => Some(Ok(())),
            Ok((404, _)) | Err(_) => None,
            Ok((status, _)) => Some(Err(format!("opencode answered {status}"))),
        }
    }

    /// What a form takes besides `answers`: `deny` dismisses it (the server
    /// has no cancel call: the turn is interrupted, which cancels it), and
    /// `option:N` answers a form of one question.
    async fn respond_form(
        &self,
        pane_id: &str,
        service: &Service,
        session: &str,
        track: &SessionTrack,
        action: &str,
    ) -> Option<Result<(), String>> {
        let form = track.forms.first()?;
        if action == "deny" {
            return Some(interrupt(service, session).await);
        }
        let key = action.strip_prefix("option:")?;
        if form.questions.len() != 1 {
            return Some(Err("answer all questions at once".into()));
        }
        let answer = QuestionAnswer {
            question: 0,
            options: vec![key.to_string()],
            text: None,
        };
        Some(
            self.reply_form(pane_id, service, session, form, &[answer])
                .await,
        )
    }

    pub async fn respond_answers(
        &self,
        pane_id: &str,
        answers: &[QuestionAnswer],
    ) -> Option<Result<(), String>> {
        let (service, session, track) = self.target(pane_id)?;
        let form = track.forms.first()?;
        Some(
            self.reply_form(pane_id, &service, &session, form, answers)
                .await,
        )
    }

    async fn reply_form(
        &self,
        pane_id: &str,
        service: &Service,
        session: &str,
        form: &FormRequest,
        answers: &[QuestionAnswer],
    ) -> Result<(), String> {
        let body = form.reply(answers)?.to_string();
        let path = format!("/api/session/{session}/form/{}/reply", form.id);
        match http(service, "POST", &path, Some(&body)).await {
            // 404: answered in the TUI first; the reply event follows.
            Ok((200..=299 | 404, _)) => {}
            Ok((status, _)) => return Err(format!("opencode answered {status}")),
            Err(e) => return Err(e),
        }
        let event = Event::FormSettled {
            session: session.to_string(),
            form: form.id.clone(),
        };
        self.lock().tracker.apply(&event);
        self.show_now(pane_id).await;
        Ok(())
    }

    /// Shows the tracker's current dialog at once instead of with the next
    /// event.
    async fn show_now(&self, pane_id: &str) {
        let track = self.target(pane_id).map(|(_, _, t)| t);
        let (hub, pane) = (self.hub.clone(), pane_id.to_string());
        let result = tokio::task::spawn_blocking(move || {
            if let Some(track) = track {
                apply_track(&hub, &pane, &track);
            }
        })
        .await;
        self.hub.note_pass_result("opencode.show_now", result);
    }

    pub async fn respond(&self, pane_id: &str, action: &str) -> Option<Result<(), String>> {
        let (service, session, track) = self.target(pane_id)?;
        // Moves the foreground command of the running turn to the background
        // (`POST /api/session/{id}/background`; the server does nothing when
        // none runs)
        if action == "background" {
            if !track.running {
                return Some(Err("no command is running".into()));
            }
            let path = format!("/api/session/{session}/background");
            return Some(match http(&service, "POST", &path, None).await {
                Ok((200..=299, _)) => Ok(()),
                Ok((status, _)) => Err(format!("opencode answered {status}")),
                Err(e) => Err(e),
            });
        }
        if action == "escape" {
            if !track.running {
                return None;
            }
            return Some(interrupt(&service, &session).await);
        }
        let Some(request) = track.pending.first() else {
            return self
                .respond_form(pane_id, &service, &session, &track, action)
                .await;
        };
        let decision = match action {
            "approve" => "once",
            "deny" => "reject",
            other => match other.strip_prefix("option:") {
                Some(key) => match decision_for_key(key) {
                    Some(decision) => decision,
                    None => return Some(Err(format!("invalid option: {key}"))),
                },
                None => return None,
            },
        };
        let path = format!("/api/session/{session}/permission/{}/reply", request.id);
        let body = serde_json::json!({ "decision": decision }).to_string();
        let result = match http(&service, "POST", &path, Some(&body)).await {
            // 404: answered in the TUI first; the reply event follows.
            Ok((200..=299 | 404, _)) => Ok(()),
            Ok((status, _)) => Err(format!("opencode answered {status}")),
            Err(e) => Err(e),
        };
        if result.is_ok() {
            let event = Event::PermissionReplied {
                session,
                request: request.id.clone(),
            };
            self.lock().tracker.apply(&event);
            // Show the answer at once instead of with the next event.
            self.show_now(pane_id).await;
        }
        Some(result)
    }
}

/// Interrupts the session's turn.
async fn interrupt(service: &Service, session: &str) -> Result<(), String> {
    let path = format!("/api/session/{session}/interrupt");
    match http(service, "POST", &path, None).await {
        Ok((200..=299, _)) => Ok(()),
        Ok((status, _)) => Err(format!("opencode answered {status}")),
        Err(e) => Err(e),
    }
}

// ---------------------------------------------------------------------------
// Mapping panes to sessions and sessions to states

/// The tracked session a pane shows: its resolved id, exactly. A pane without
/// one (a new TUI) follows nothing.
fn pick_track<'a>(tracker: &'a Tracker, pane: &SessionInfo) -> Option<(String, &'a SessionTrack)> {
    let id = raw_session_id(&pane.id)?;
    tracker.get(&id).map(|t| (id, t))
}

/// What the registry should hold for a session the server reports.
fn action_for_track(track: &SessionTrack, current: Option<&str>) -> Action {
    if track.dialog().is_some() {
        Action::Set(State::Waiting)
    } else if track.running {
        Action::Begin(track.prompt.clone().unwrap_or_default())
    } else if track.failed {
        Action::Set(State::Error)
    } else if matches!(current, Some("working" | "waiting")) {
        Action::Finished
    } else {
        Action::Ignore
    }
}

/// Writes the state and the dialog of `track` into the registry and the pane
/// options of `pane_id`. Blocking.
fn apply_track(hub: &Hub, pane_id: &str, track: &SessionTrack) {
    // The prompt is the last user message, however it was sent.
    let prompt = track.prompt.clone();
    if apply_backend_state(hub, pane_id, prompt, track.dialog(), |current| {
        action_for_track(track, current)
    }) {
        hub.set_pane_facts(pane_id, track.facts());
    }
}

// ---------------------------------------------------------------------------
// A small HTTP/1.1 client: the server is on loopback, so no TLS, no
// connection reuse and no dependency beyond tokio.

/// The open event stream: the socket, what of the body came with the head,
/// and the chunked decoding.
pub(crate) struct EventStream {
    pub(crate) stream: TcpStream,
    chunks: Option<ChunkDecoder>,
    first: Vec<u8>,
}

impl EventStream {
    /// The decoded body bytes of `bytes` read from the socket; the part that
    /// arrived together with the head comes first.
    pub(crate) fn decode(&mut self, bytes: &[u8]) -> Result<Vec<u8>, String> {
        let mut out = std::mem::take(&mut self.first);
        match &mut self.chunks {
            Some(decoder) => decoder.feed(bytes, &mut out)?,
            None => out.extend_from_slice(bytes),
        }
        Ok(out)
    }

    pub(crate) fn finished(&self) -> bool {
        self.chunks.as_ref().is_some_and(ChunkDecoder::finished)
    }
}

fn request_text(
    service: &Service,
    addr: &str,
    method: &str,
    path: &str,
    body: Option<&str>,
) -> String {
    let mut text = format!("{method} {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n");
    if let Some(auth) = service.authorization() {
        text.push_str(&format!("Authorization: {auth}\r\n"));
    }
    match body {
        Some(body) => text.push_str(&format!(
            "Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        )),
        None if method == "POST" => text.push_str("Content-Length: 0\r\n\r\n"),
        None => text.push_str("\r\n"),
    }
    text
}

fn address(service: &Service) -> Result<String, String> {
    service
        .address()
        .ok_or_else(|| "unsupported server URL".into())
}

async fn connect(addr: &str) -> Result<TcpStream, String> {
    tokio::time::timeout(REQUEST_TIMEOUT, TcpStream::connect(addr))
        .await
        .map_err(|_| "connect timed out".to_string())?
        .map_err(|e| e.to_string())
}

/// Reads until the response head is complete; returns it with whatever of the
/// body was read already.
async fn read_head(
    stream: &mut TcpStream,
) -> Result<(u16, std::collections::HashMap<String, String>, Vec<u8>), String> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        if let Some((status, headers, start)) = parse_response_head(&buf) {
            return Ok((status, headers, buf.split_off(start)));
        }
        let n = stream.read(&mut chunk).await.map_err(|e| e.to_string())?;
        if n == 0 {
            return Err("connection closed before the response".into());
        }
        buf.extend_from_slice(&chunk[..n]);
        if buf.len() > 64 * 1024 {
            return Err("response head too large".into());
        }
    }
}

fn is_chunked(headers: &std::collections::HashMap<String, String>) -> bool {
    headers
        .get("transfer-encoding")
        .is_some_and(|v| v.to_ascii_lowercase().contains("chunked"))
}

/// One request, answered completely: status and body.
async fn http(
    service: &Service,
    method: &str,
    path: &str,
    body: Option<&str>,
) -> Result<(u16, Vec<u8>), String> {
    http_sent(service, method, path, body)
        .await
        .map_err(|e| e.to_string())
}

/// The same, telling a request that was never sent (`Refused`) from one that got no answer.
async fn http_sent(
    service: &Service,
    method: &str,
    path: &str,
    body: Option<&str>,
) -> Result<(u16, Vec<u8>), ApiFailure> {
    let addr = address(service).map_err(ApiFailure::Refused)?;
    let text = request_text(service, &addr, method, path, body);
    exchange(&addr, text.as_bytes()).await
}

/// Sends `request` to `addr` and reads the whole answer: status and body.
pub(crate) async fn exchange(addr: &str, request: &[u8]) -> Result<(u16, Vec<u8>), ApiFailure> {
    let mut stream = connect(addr).await.map_err(ApiFailure::Refused)?;
    let exchange = async {
        stream.write_all(request).await.map_err(|e| e.to_string())?;
        let (status, headers, mut rest) = read_head(&mut stream).await?;
        let mut raw = Vec::new();
        stream
            .read_to_end(&mut raw)
            .await
            .map_err(|e| e.to_string())?;
        rest.extend(raw);
        if is_chunked(&headers) {
            let mut decoded = Vec::new();
            ChunkDecoder::default().feed(&rest, &mut decoded)?;
            rest = decoded;
        }
        Ok((status, rest))
    };
    tokio::time::timeout(REQUEST_TIMEOUT, exchange)
        .await
        .unwrap_or_else(|_| Err("request timed out".to_string()))
        .map_err(ApiFailure::Unknown)
}

/// Opens `GET /api/event`.
async fn open_events(service: &Service) -> Result<EventStream, String> {
    let addr = address(service)?;
    let text = request_text(service, &addr, "GET", "/api/event", None)
        .replace("\r\n\r\n", "\r\nAccept: text/event-stream\r\n\r\n");
    open_stream(&addr, text.as_bytes()).await
}

/// Sends `request` to `addr` and leaves the answer's body open for reading.
pub(crate) async fn open_stream(addr: &str, request: &[u8]) -> Result<EventStream, String> {
    let open = async {
        let mut stream = connect(addr).await?;
        stream.write_all(request).await.map_err(|e| e.to_string())?;
        let (status, headers, first) = read_head(&mut stream).await?;
        if status != 200 {
            return Err(format!("the event stream answered {status}"));
        }
        Ok(EventStream {
            chunks: is_chunked(&headers).then(ChunkDecoder::default),
            first,
            stream,
        })
    };
    let mut conn: EventStream = tokio::time::timeout(REQUEST_TIMEOUT, open)
        .await
        .map_err(|_| "request timed out".to_string())??;
    // The part of the body that came with the head is chunk-framed too.
    if let Some(decoder) = &mut conn.chunks {
        let raw = std::mem::take(&mut conn.first);
        let mut decoded = Vec::new();
        decoder.feed(&raw, &mut decoded)?;
        conn.first = decoded;
    }
    Ok(conn)
}

/// Percent-encodes everything but unreserved characters.
fn percent_encode(text: &str) -> String {
    let mut out = String::new();
    for b in text.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::AsyncBufReadExt;
    use tokio::net::TcpListener;
    use tokio::sync::broadcast;

    fn session(pane: &str, id: &str, cwd: &str) -> SessionInfo {
        SessionInfo {
            id: format!("opencode:{id}"),
            agent: AgentKind::Opencode,
            tmux_session: "$1".into(),
            tmux_session_name: "$1".into(),
            window_id: "@1".into(),
            window_index: 0,
            window_name: "oc".into(),
            pane_id: pane.into(),
            cwd: cwd.into(),
            state: Some("idle".into()),
            since: None,
            prompt: None,
            transcript_path: "/home/user/.local/share/opencode/opencode.db".into(),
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

    #[test]
    fn a_pane_follows_exactly_its_own_session() {
        let mut tracker = Tracker::default();
        let ev = |json: &str| parse_event(json).unwrap();
        for json in [
            r#"{"type":"session.created","location":{"directory":"/w"},"data":{"sessionID":"ses_new"}}"#,
            r#"{"type":"session.execution.started","data":{"sessionID":"ses_new"}}"#,
            r#"{"type":"session.created","location":{"directory":"/w"},"data":{"sessionID":"ses_old"}}"#,
        ] {
            tracker.apply(&ev(json));
        }
        // A lone pane keeps its own session, busy neighbour or not.
        let pane = session("%1", "ses_old", "/w");
        assert_eq!(pick_track(&tracker, &pane).unwrap().0, "ses_old");
        // A pane without a resolved session (a new TUI) follows nothing: the
        // busy session of its directory is somebody else's.
        let lost = session("%3", "pane-3", "/w");
        assert!(pick_track(&tracker, &lost).is_none());
    }

    #[test]
    fn tracks_map_to_hook_like_actions() {
        let mut track = SessionTrack::default();
        assert_eq!(action_for_track(&track, Some("idle")), Action::Ignore);
        assert_eq!(action_for_track(&track, Some("working")), Action::Finished);
        track.failed = true;
        assert_eq!(action_for_track(&track, None), Action::Set(State::Error));
        track.running = true;
        track.prompt = Some("hi".into());
        assert_eq!(action_for_track(&track, None), Action::Begin("hi".into()));
    }

    #[test]
    fn a_variant_is_exchanged_and_default_is_none() {
        assert_eq!(with_variant("p/a/b#low", "high"), "p/a/b#high");
        assert_eq!(with_variant("p/m", "high"), "p/m#high");
        assert_eq!(with_variant("p/m#high", "default"), "p/m");
    }

    #[test]
    fn variants_are_read_without_their_settings() {
        let body = br#"{"data":[
            {"providerID":"p","id":"m","settings":{"apiKey":"x"},
             "variants":[{"id":"max","settings":{}},{"id":"low"},{"id":"Odd one"}]},
            {"providerID":"p","id":"plain","variants":[]}]}"#;
        let found = parse_variants(body);
        assert_eq!(found.len(), 1);
        assert_eq!(found["p/m"], ["default", "low", "max"]);
        assert!(parse_variants(b"nonsense").is_empty());
    }

    #[test]
    fn model_refs() {
        assert_eq!(
            model_ref("opencode/big-pickle").unwrap(),
            serde_json::json!({"providerID": "opencode", "id": "big-pickle"})
        );
        assert_eq!(
            model_ref("a/b/c#max").unwrap(),
            serde_json::json!({"providerID": "a", "id": "b/c", "variant": "max"})
        );
        assert_eq!(model_ref("a/b#").unwrap()["id"], "b");
        for bad in ["gpt-5", "/b", "a/", "a/#v"] {
            assert!(model_ref(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn model_strings_round_trip_through_refs() {
        for (text, model) in [
            ("opencode/big-pickle", "opencode/big-pickle"),
            ("a/b/c#max", "a/b/c#max"),
        ] {
            let m = model_ref(text).unwrap();
            assert_eq!(model_string(&m).as_deref(), Some(model));
        }
        // The default variant is no variant; incomplete refs are none.
        let m = serde_json::json!({"providerID": "p", "id": "m", "variant": "default"});
        assert_eq!(model_string(&m).as_deref(), Some("p/m"));
        assert_eq!(model_string(&serde_json::json!({"id": "m"})), None);
        assert_eq!(
            model_string(&serde_json::json!({"providerID": "", "id": "m"})),
            None
        );
    }

    #[test]
    fn percent_encoding() {
        assert_eq!(percent_encode("/home/a b"), "%2Fhome%2Fa%20b");
    }

    // -- a fake OpenCode server -------------------------------------------

    /// What the fake server saw: `(method, path, body)`.
    type Seen = Arc<Mutex<Vec<(String, String, String)>>>;

    struct Fake {
        addr: String,
        seen: Seen,
        events: broadcast::Sender<String>,
    }

    fn sse_chunk(data: &str) -> String {
        // One line of JSON per event
        let payload = format!("data: {}\n\n", data.replace('\n', " "));
        format!("{:x}\r\n{payload}\r\n", payload.len())
    }

    async fn fake_server(initial: Vec<String>, open_requests: &'static str) -> Fake {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let seen: Seen = Arc::default();
        let (events, _) = broadcast::channel::<String>(64);
        let (tx, seen2) = (events.clone(), seen.clone());
        tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    return;
                };
                let (initial, seen, mut rx) = (initial.clone(), seen2.clone(), tx.subscribe());
                tokio::spawn(async move {
                    let (reader, mut writer) = socket.split();
                    let mut reader = tokio::io::BufReader::new(reader);
                    let mut request_line = String::new();
                    reader.read_line(&mut request_line).await.unwrap();
                    let mut length = 0usize;
                    loop {
                        let mut line = String::new();
                        reader.read_line(&mut line).await.unwrap();
                        if line.trim().is_empty() {
                            break;
                        }
                        if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                            length = v.trim().parse().unwrap();
                        }
                    }
                    let mut body = vec![0u8; length];
                    reader.read_exact(&mut body).await.unwrap();
                    let mut parts = request_line.split_whitespace();
                    let (method, path) = (parts.next().unwrap(), parts.next().unwrap());
                    seen.lock().unwrap().push((
                        method.into(),
                        path.into(),
                        String::from_utf8(body).unwrap(),
                    ));
                    if path == "/api/event" {
                        let head = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\n\r\n";
                        writer.write_all(head.as_bytes()).await.unwrap();
                        writer
                            .write_all(
                                sse_chunk("{\"type\":\"server.connected\",\"data\":{}}").as_bytes(),
                            )
                            .await
                            .unwrap();
                        for data in &initial {
                            writer.write_all(sse_chunk(data).as_bytes()).await.unwrap();
                        }
                        while let Ok(data) = rx.recv().await {
                            if writer.write_all(sse_chunk(&data).as_bytes()).await.is_err() {
                                return;
                            }
                        }
                    } else if path == "/api/session/active" {
                        let body = r#"{"data":{}}"#;
                        let _ = writer.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes()).await;
                    } else if path.starts_with("/api/permission/request") {
                        let body = open_requests;
                        let _ = writer.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes()).await;
                    } else if path == "/api/session/ses_1/form" {
                        let form: serde_json::Value = serde_json::from_str(FORM_EVENT).unwrap();
                        let body = serde_json::json!({"data": [form["data"]["form"]]}).to_string();
                        let _ = writer.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes()).await;
                    } else if path.ends_with("/reply")
                        || path.ends_with("/model")
                        || path.contains("/inbox/")
                    {
                        let _ = writer
                            .write_all(b"HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n")
                            .await;
                    } else if path.ends_with("/interrupt") {
                        let body = r#"{"data":{"interrupted":true}}"#;
                        let _ = writer.write_all(format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes()).await;
                    } else if path.ends_with("/prompt") {
                        let body = r#"{"data":{}}"#;
                        let _ = writer.write_all(format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes()).await;
                    } else {
                        let _ = writer.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await;
                    }
                });
            }
        });
        Fake { addr, seen, events }
    }

    async fn until(what: &str, mut ready: impl FnMut() -> bool) {
        for _ in 0..100 {
            if ready() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("timed out waiting for {what}");
    }

    const ASKED: &str = r#"{"type":"permission.asked","location":{"directory":"/home/user/project"},"data":{"id":"per_1","sessionID":"ses_1","action":"shell","resources":["echo hi > out.txt"],"save":["echo *"],"source":{"type":"tool","messageID":"msg_1","id":"call_1"}}}"#;

    /// The `question` tool of OpenCode 2.6 asking two questions.
    const FORM_EVENT: &str = r#"{"type":"form.created","location":{"directory":"/home/user/project"},"data":{"form":{"id":"frm_1","sessionID":"ses_1","title":"Questions","metadata":{"kind":"question"},"fields":[
        {"key":"q0","title":"Color","description":"Which color?","type":"string","custom":true,"options":[{"value":"Red","label":"Red","description":"warm"},{"value":"Blue","label":"Blue","description":"cold"}]},
        {"key":"q1","title":"Hosts","description":"Which hosts?","type":"multiselect","custom":true,"options":[{"value":"a","label":"a","description":""},{"value":"b","label":"b","description":""}]}]}}}"#;

    #[tokio::test]
    async fn answers_a_question_form_through_the_api() {
        crate::followers::isolate_tmux();
        let initial = vec![
            r#"{"type":"session.execution.started","data":{"sessionID":"ses_1"}}"#.to_string(),
            FORM_EVENT.to_string(),
        ];
        let fake = fake_server(initial, r#"{"location":{},"data":[]}"#).await;
        let hub = Arc::new(Hub::new());
        hub.upsert_session(session("%9", "ses_1", "/home/user/project"));
        let service = Service {
            url: format!("http://{}", fake.addr),
            password: None,
            pid: None,
        };
        let backend = Arc::new(Backend::new(
            hub.clone(),
            Box::new(move || Some(service.clone())),
        ));
        tokio::spawn(backend.clone().run());

        until("the questions", || {
            hub.find("%9")
                .is_some_and(|s| s.dialog.is_some_and(|d| d.questions.len() == 2))
        })
        .await;
        assert_eq!(hub.find("%9").unwrap().state.as_deref(), Some("waiting"));
        let answer = |question, keys: &[&str]| QuestionAnswer {
            question,
            options: keys.iter().map(|k| k.to_string()).collect(),
            text: None,
        };
        // A bad answer is refused and keeps the form
        assert!(
            backend
                .respond_answers("%9", &[answer(0, &["9"]), answer(1, &["1"])])
                .await
                .unwrap()
                .is_err()
        );
        backend
            .respond_answers("%9", &[answer(0, &["2"]), answer(1, &["1", "2"])])
            .await
            .unwrap()
            .unwrap();
        let reply = fake
            .seen
            .lock()
            .unwrap()
            .iter()
            .find(|(_, p, _)| p == "/api/session/ses_1/form/frm_1/reply")
            .cloned()
            .unwrap();
        assert_eq!(reply.0, "POST");
        let body: serde_json::Value = serde_json::from_str(&reply.2).unwrap();
        assert_eq!(
            body,
            serde_json::json!({"answer": {"q0": "Blue", "q1": ["a", "b"]}})
        );
        // Answered: the turn goes on, nothing left to answer
        let s = hub.find("%9").unwrap();
        assert_eq!(s.state.as_deref(), Some("working"));
        assert!(s.dialog.is_none());
        assert!(backend.respond_answers("%9", &[]).await.is_none());
        assert!(backend.respond("%9", "option:1").await.is_none());

        // The same form again (the list endpoint knows it): dismissed, which
        // interrupts the turn
        fake.events.send(FORM_EVENT.into()).unwrap();
        until("the questions again", || {
            hub.find("%9").is_some_and(|s| s.dialog.is_some())
        })
        .await;
        // Two questions: option:N is not enough
        assert!(backend.respond("%9", "option:1").await.unwrap().is_err());
        backend.respond("%9", "deny").await.unwrap().unwrap();
        assert!(
            fake.seen
                .lock()
                .unwrap()
                .iter()
                .any(|(m, p, _)| m == "POST" && p == "/api/session/ses_1/interrupt")
        );
        // Closed by the server
        fake.events
            .send(r#"{"type":"form.cancelled","data":{"id":"frm_1","sessionID":"ses_1"}}"#.into())
            .unwrap();
        until("the form to close", || {
            hub.find("%9").is_some_and(|s| s.dialog.is_none())
        })
        .await;
    }

    #[tokio::test]
    async fn follows_a_turn_and_answers_its_permission_through_the_api() {
        crate::followers::isolate_tmux();
        let initial = vec![
            r#"{"type":"session.inbox.enqueued","data":{"sessionID":"ses_1","item":{"type":"user","payload":{"text":"write the file"}}}}"#.to_string(),
            r#"{"type":"session.execution.started","data":{"sessionID":"ses_1"}}"#.to_string(),
            ASKED.to_string(),
        ];
        let fake = fake_server(initial, r#"{"location":{},"data":[]}"#).await;
        let hub = Arc::new(Hub::new());
        hub.upsert_session(session("%9", "ses_1", "/home/user/project"));
        let service = Service {
            url: format!("http://{}", fake.addr),
            password: Some("pw".into()),
            pid: None,
        };
        let backend = Arc::new(Backend::new(
            hub.clone(),
            Box::new(move || Some(service.clone())),
        ));
        tokio::spawn(backend.clone().run());

        // The request is the pane's dialog, and the server owns the state.
        until("the dialog", || {
            hub.find("%9").is_some_and(|s| s.dialog.is_some())
        })
        .await;
        let s = hub.find("%9").unwrap();
        assert_eq!(s.state.as_deref(), Some("waiting"));
        assert_eq!(s.prompt.as_deref(), Some("write the file"));
        let dialog = s.dialog.unwrap();
        assert_eq!(dialog.title.as_deref(), Some("Shell command"));
        assert_eq!(dialog.detail, ["echo hi > out.txt"]);
        assert!(hub.is_backend("%9"));

        // "Always" is option 2.
        backend.respond("%9", "option:2").await.unwrap().unwrap();
        let reply = fake
            .seen
            .lock()
            .unwrap()
            .iter()
            .find(|(_, p, _)| p == "/api/session/ses_1/permission/per_1/reply")
            .cloned()
            .unwrap();
        assert_eq!(reply.0, "POST");
        assert_eq!(reply.2, r#"{"decision":"always"}"#);
        // The TUI-less client sees the turn go on at once.
        let s = hub.find("%9").unwrap();
        assert_eq!(s.state.as_deref(), Some("working"));
        assert!(s.dialog.is_none());
        // Nothing is pending now: the keys answer whatever else is on screen.
        assert!(backend.respond("%9", "approve").await.is_none());

        // Prompts, and escape as an interrupt while the turn runs.
        backend
            .send("%9", "and then?", false)
            .await
            .unwrap()
            .unwrap();
        let prompt = fake
            .seen
            .lock()
            .unwrap()
            .iter()
            .find(|(_, p, _)| p == "/api/session/ses_1/prompt")
            .cloned()
            .unwrap();
        assert_eq!(prompt.2, r#"{"text":"and then?"}"#);
        // A queued prompt is made to steer the running turn; one that steers already is left
        assert_eq!(
            backend.send_queued("%9", None).await.unwrap(),
            Err(QueueError::Nothing)
        );
        fake.events
            .send(r#"{"type":"session.inbox.enqueued","data":{"sessionID":"ses_1","inboxID":"msg_1","item":{"type":"user","payload":{"text":"later"},"delivery":"queue"}}}"#.into())
            .unwrap();
        until("the queued prompt", || {
            backend
                .lock()
                .tracker
                .get("ses_1")
                .is_some_and(|t| t.inbox.iter().any(|w| w.id == "msg_1"))
        })
        .await;
        backend
            .send_queued("%9", Some("msg_1"))
            .await
            .unwrap()
            .unwrap();
        let steered = fake
            .seen
            .lock()
            .unwrap()
            .iter()
            .find(|(_, p, _)| p == "/api/session/ses_1/inbox/msg_1")
            .cloned()
            .unwrap();
        assert_eq!(
            (steered.0.as_str(), steered.2.as_str()),
            ("PATCH", r#"{"delivery":"steer"}"#)
        );
        assert_eq!(
            backend.send_queued("%9", Some("msg_1")).await.unwrap(),
            Err(QueueError::Nothing)
        );
        backend.respond("%9", "escape").await.unwrap().unwrap();

        // The model of the next call: provider/model#variant as a Model.Ref.
        backend
            .set_model("%9", "openrouter/anthropic/claude-sonnet-4.5#high")
            .await
            .unwrap()
            .unwrap();
        let switched = fake
            .seen
            .lock()
            .unwrap()
            .iter()
            .find(|(_, p, _)| p == "/api/session/ses_1/model")
            .cloned()
            .unwrap();
        assert_eq!(switched.0, "POST");
        let body: serde_json::Value = serde_json::from_str(&switched.2).unwrap();
        assert_eq!(
            body,
            serde_json::json!({"model": {"providerID": "openrouter", "id": "anthropic/claude-sonnet-4.5", "variant": "high"}})
        );
        // A name without a provider is refused, and an unknown pane is not ours.
        assert!(backend.set_model("%9", "gpt-5").await.unwrap().is_err());
        assert!(backend.set_model("%404", "a/b").await.is_none());
        assert!(
            fake.seen
                .lock()
                .unwrap()
                .iter()
                .any(|(m, p, _)| m == "POST" && p == "/api/session/ses_1/interrupt")
        );

        // The end of the turn, reported by the server.
        fake.events
            .send(r#"{"type":"session.execution.succeeded","data":{"sessionID":"ses_1"}}"#.into())
            .unwrap();
        until("the state to settle", || {
            hub.find("%9")
                .is_some_and(|s| matches!(s.state.as_deref(), Some("idle" | "done")))
        })
        .await;
        assert!(backend.respond("%9", "escape").await.is_none());
    }

    #[tokio::test]
    async fn a_permission_answered_in_the_tui_clears_the_dialog() {
        crate::followers::isolate_tmux();
        let initial = vec![
            r#"{"type":"session.execution.started","data":{"sessionID":"ses_1"}}"#.to_string(),
            ASKED.to_string(),
        ];
        let fake = fake_server(initial, r#"{"location":{},"data":[]}"#).await;
        let hub = Arc::new(Hub::new());
        hub.upsert_session(session("%9", "ses_1", "/home/user/project"));
        let url = format!("http://{}", fake.addr);
        let backend = Arc::new(Backend::new(
            hub.clone(),
            Box::new(move || {
                Some(Service {
                    url: url.clone(),
                    password: None,
                    pid: None,
                })
            }),
        ));
        tokio::spawn(backend.clone().run());
        until("the dialog", || {
            hub.find("%9").is_some_and(|s| s.dialog.is_some())
        })
        .await;
        fake.events
            .send(r#"{"type":"permission.replied","data":{"sessionID":"ses_1","requestID":"per_1","reply":"once"}}"#.into())
            .unwrap();
        until("the dialog to close", || {
            hub.find("%9").is_some_and(|s| s.dialog.is_none())
        })
        .await;
        assert_eq!(hub.find("%9").unwrap().state.as_deref(), Some("working"));
    }

    #[tokio::test]
    async fn without_a_server_nothing_is_attached() {
        crate::followers::isolate_tmux();
        let hub = Arc::new(Hub::new());
        hub.upsert_session(session("%9", "ses_1", "/w"));
        let backend = Arc::new(Backend::new(hub.clone(), Box::new(|| None)));
        tokio::spawn(backend.clone().run());
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(!hub.is_backend("%9"));
        assert!(backend.send("%9", "hi", false).await.is_none());
        assert!(backend.respond("%9", "approve").await.is_none());
    }
}
