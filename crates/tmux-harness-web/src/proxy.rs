//! Passes the page's requests on to the daemon, WebSockets included.

use std::path::Path;
use std::sync::Arc;

use axum::Extension;
use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::{HeaderMap, HeaderName, Method, StatusCode, header};
use axum::response::{IntoResponse, Response};
use http_body_util::{LengthLimitError, Limited};
use hyper::client::conn::http1;
use hyper_util::rt::TokioIo;
use tokio::io::copy_bidirectional;
use tokio::net::UnixStream;

use crate::Config;
use crate::apps::App;
use crate::remote::{At, Lease};

/// What the page needs, and nothing else: the daemon also takes agent hooks
/// and tmux client commands, which are none of a browser's business. `*` is one
/// path segment.
const ROUTES: &[(Method, &str)] = &[
    (Method::GET, "health"),
    (Method::GET, "events"),
    (Method::GET, "agents"),
    (Method::GET, "dirs"),
    // Reading only: agents report usage with a POST
    (Method::GET, "usage"),
    (Method::POST, "usage/*/reset"),
    (Method::GET, "images/*"),
    (Method::GET, "operations/*"),
    (Method::GET, "history"),
    (Method::GET, "history/*/*"),
    (Method::POST, "history/resume"),
    (Method::POST, "sessions/new"),
    (Method::POST, "sessions/resume"),
    (Method::GET, "sessions/*/messages"),
    (Method::GET, "sessions/*/items/*"),
    (Method::GET, "sessions/*/ws"),
    (Method::GET, "sessions/*/complete"),
    (Method::POST, "sessions/*/upload"),
    (Method::POST, "sessions/*/send"),
    (Method::POST, "sessions/*/respond"),
    (Method::POST, "sessions/*/queue/send"),
    (Method::POST, "sessions/*/queue/take"),
    (Method::POST, "sessions/*/close"),
    (Method::POST, "sessions/*/shelve"),
    (Method::POST, "sessions/*/keep"),
    (Method::GET, "shelf"),
    (Method::DELETE, "shelf/*"),
    (Method::POST, "shelf/*/resume"),
    (Method::POST, "sessions/*/model"),
    (Method::POST, "sessions/*/effort"),
    (Method::POST, "sessions/*/mode"),
    (Method::POST, "sessions/*/move"),
    (Method::POST, "sessions/*/branch"),
    (Method::POST, "sessions/*/label"),
    (Method::GET, "sessions/*/tasks/*/items"),
    (Method::GET, "sessions/*/tasks/*/stream"),
    (Method::GET, "panels/*/content"),
    (Method::GET, "panels/*/stream"),
    (Method::POST, "panels/*/stop"),
    (Method::POST, "panels/*/close"),
];

/// What an app needs besides. It gets its events, and what else streams, from
/// `/app/v1/stream`.
const APP_ROUTES: &[(Method, &str)] = &[
    (Method::GET, "sessions"),
    (Method::GET, "sessions/*/file"),
    (Method::GET, "panes/*/file"),
    (Method::POST, "windows/new"),
];

/// The request headers the daemon has a use for. Cookies of the login proxy
/// and the like stay here.
const PASS: &[HeaderName] = &[
    header::ACCEPT,
    header::ACCEPT_ENCODING,
    header::CONTENT_LENGTH,
    header::CONTENT_TYPE,
    header::IF_NONE_MATCH,
    header::TRANSFER_ENCODING,
];
/// What an upload is called.
const FILENAME: &str = "x-filename";
/// The daemon's limit for an upload.
const MAX_UPLOAD: usize = 250 * 1024 * 1024;
const PASS_UPGRADE: &[HeaderName] = &[
    header::CONNECTION,
    header::UPGRADE,
    header::SEC_WEBSOCKET_KEY,
    header::SEC_WEBSOCKET_VERSION,
];

pub fn allowed(method: &Method, path: &str, app: bool) -> bool {
    let Some(path) = path.strip_prefix("/v1/") else {
        return false;
    };
    let more = if app { APP_ROUTES } else { &[] };
    ROUTES.iter().chain(more).any(|(m, pattern)| {
        let mut want = pattern.split('/');
        let mut have = path.split('/');
        m == method
            && loop {
                match (want.next(), have.next()) {
                    (None, None) => break true,
                    (Some("*"), Some(part)) if !matches!(part, "" | "." | "..") => {}
                    (Some(a), Some(b)) if a == b => {}
                    _ => break false,
                }
            }
    })
}

pub async fn forward(
    State(config): State<Arc<Config>>,
    Extension(at): Extension<At>,
    req: Request,
) -> Response {
    let app = req.extensions().get::<App>().is_some();
    if !allowed(req.method(), req.uri().path(), app) {
        return StatusCode::NOT_FOUND.into_response();
    }
    let req = match limited(req) {
        Ok(req) => req,
        Err(answer) => return answer,
    };
    let ready = if req.headers().contains_key(header::UPGRADE) {
        at.ready_soon().await
    } else {
        at.ready().await
    };
    let lease = match ready {
        Ok(lease) => lease,
        Err(answer) => return answer,
    };
    let socket = at.daemon(&config);
    match pass_on(&socket, lease, req).await {
        Ok(response) => response,
        Err(error) if over_limit(error.as_ref()) => too_large(),
        Err(error) => {
            tracing::warn!(%error, "the daemon did not answer");
            // The page tells this one from the daemon's own errors by the code
            let body =
                r#"{"code":"daemon_unreachable","message":"tmux-harnessd is not responding"}"#;
            (
                StatusCode::BAD_GATEWAY,
                [(header::CONTENT_TYPE, "application/json")],
                body,
            )
                .into_response()
        }
    }
}

fn too_large() -> Response {
    let body = r#"{"code":"upload_too_large","message":"upload exceeds the 250 MiB limit"}"#;
    (
        StatusCode::PAYLOAD_TOO_LARGE,
        [(header::CONTENT_TYPE, "application/json")],
        body,
    )
        .into_response()
}

/// Holds an upload to the daemon's limit: one that says it is larger is refused
/// at once, one that does not say is cut off there. It is streamed either way.
fn limited(req: Request) -> Result<Request, Response> {
    if req.method() != Method::POST || !req.uri().path().ends_with("/upload") {
        return Ok(req);
    }
    let length = req.headers().get(header::CONTENT_LENGTH);
    let length = length.and_then(|v| v.to_str().ok()?.parse::<u64>().ok());
    if length.is_some_and(|length| length > MAX_UPLOAD as u64) {
        return Err(too_large());
    }
    Ok(req.map(|body| Body::new(Limited::new(body, MAX_UPLOAD))))
}

fn over_limit(error: &(dyn std::error::Error + 'static)) -> bool {
    std::iter::successors(Some(error), |e| e.source()).any(|e| e.is::<LengthLimitError>())
}

pub type Error = Box<dyn std::error::Error + Send + Sync>;

pub async fn pass_on(
    socket: &Path,
    lease: Option<Lease>,
    mut req: Request,
) -> Result<Response, Error> {
    let stream = UnixStream::connect(socket).await?;
    let (mut daemon, connection) = http1::handshake(TokioIo::new(stream)).await?;
    tokio::spawn(connection.with_upgrades());

    let upgrade = req.headers().contains_key(header::UPGRADE);
    let mut headers = HeaderMap::new();
    let extra = if upgrade { PASS_UPGRADE } else { &[] };
    for name in PASS.iter().chain(extra) {
        if let Some(value) = req.headers().get(name) {
            headers.insert(name, value.clone());
        }
    }
    if let Some(value) = req.headers().get(FILENAME) {
        headers.insert(FILENAME, value.clone());
    }
    headers.insert(header::HOST, "localhost".parse()?);
    let path = req.uri().path_and_query().map_or("/", |p| p.as_str());
    let mut out = Request::builder()
        .method(req.method())
        .uri(path)
        .body(Body::empty())?;
    *out.headers_mut() = headers;

    let browser = upgrade.then(|| hyper::upgrade::on(&mut req));
    if !upgrade {
        *out.body_mut() = req.into_body();
    }
    let mut response = daemon.send_request(out).await?;

    if response.status() == StatusCode::SWITCHING_PROTOCOLS {
        let browser = browser.ok_or("the daemon switched protocols unasked")?;
        let daemon = hyper::upgrade::on(&mut response);
        tokio::spawn(async move {
            let _lease = lease;
            // Either side may be gone by now; then the other one is dropped too
            if let Ok((browser, daemon)) = tokio::try_join!(browser, daemon) {
                let (mut browser, mut daemon) = (TokioIo::new(browser), TokioIo::new(daemon));
                let _ = copy_bidirectional(&mut browser, &mut daemon).await;
            }
        });
    } else {
        response.headers_mut().remove(header::CONNECTION);
        response.headers_mut().remove(header::TRANSFER_ENCODING);
    }
    Ok(response.map(Body::new))
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use axum::body::Bytes;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::UnixListener;

    use super::*;

    #[test]
    fn only_what_the_page_uses() {
        let get = |path| allowed(&Method::GET, path, false);
        let post = |path| allowed(&Method::POST, path, false);
        assert!(get("/v1/events"));
        assert!(get("/v1/sessions/claude%3A1/messages"));
        assert!(get("/v1/sessions/%2512/items/tool-1"));
        assert!(post("/v1/sessions/claude%3A1/send"));
        assert!(!get("/v1/sessions/claude%3A1/send"));
        assert!(post("/v1/sessions/claude%3A1/queue/send"));
        assert!(!get("/v1/sessions/claude%3A1/queue/send"));
        assert!(post("/v1/sessions/claude%3A1/queue/take"));
        assert!(!get("/v1/sessions/claude%3A1/queue/take"));
        assert!(!post("/v1/sessions/claude%3A1/queue/delete"));
        assert!(get("/v1/usage"));
        assert!(get("/v1/shelf"));
        assert!(!post("/v1/shelf"));
        assert!(post("/v1/sessions/claude%3A1/shelve"));
        assert!(post("/v1/sessions/claude%3A1/keep"));
        assert!(post("/v1/shelf/claude%3A1/resume"));
        assert!(allowed(&Method::DELETE, "/v1/shelf/claude%3A1", false));
        assert!(!allowed(&Method::DELETE, "/v1/sessions/claude%3A1", false));
        assert!(!post("/v1/usage"));
        assert!(post("/v1/usage/codex/reset"));
        assert!(!get("/v1/usage/codex/reset"));
        assert!(post("/v1/sessions/claude%3A1/model"));
        assert!(post("/v1/sessions/claude%3A1/effort"));
        assert!(!get("/v1/sessions/claude%3A1/effort"));
        assert!(post("/v1/sessions/%2512/mode"));
        assert!(!get("/v1/sessions/claude%3A1/model"));
        assert!(!get("/v1/sessions/claude%3A1/mode"));
        assert!(!post("/v1/sessions/../model"));
        assert!(post("/v1/sessions/claude%3A1/branch"));
        assert!(!get("/v1/sessions/claude%3A1/branch"));
        assert!(!post("/v1/sessions/../branch"));
        assert!(!post("/v1/hook"));
        assert!(!post("/v1/statusline"));
        assert!(get("/v1/sessions/claude%3A1/complete"));
        assert!(post("/v1/sessions/claude%3A1/upload"));
        assert!(!post("/v1/sessions/claude%3A1/complete"));
        assert!(!get("/v1/sessions/claude%3A1/upload"));
        assert!(!post("/v1/sessions/../upload"));
        assert!(!post("/v1/upload"));
        assert!(!post("/v1/clients/suspend"));
        assert!(!get("/v1/panes/%251/file"));
        assert!(!get("/v1/sessions/../hook"));
        assert!(get("/v1/history/claude-work/0b6d4a52"));
        assert!(!get("/v1/history/claude-work"));
        assert!(!get("/v1/history/../hook"));
        assert!(!post("/v1/history/claude/1"));
        assert!(!get("/v1/sessions//messages"));
        assert!(!get("/v1/events/"));
        assert!(!get("/v2/events"));
    }

    #[test]
    fn a_conversation_can_be_moved() {
        assert!(allowed(
            &Method::POST,
            "/v1/sessions/claude%3A1/move",
            false
        ));
        assert!(allowed(&Method::POST, "/v1/sessions/%2512/move", false));
        assert!(!allowed(
            &Method::GET,
            "/v1/sessions/claude%3A1/move",
            false
        ));
        assert!(!allowed(&Method::POST, "/v1/sessions/../move", false));
        assert!(!allowed(
            &Method::POST,
            "/v1/sessions/claude%3A1/move/x",
            false
        ));
        assert!(!allowed(&Method::POST, "/v1/move", false));
    }

    #[test]
    fn panels_can_be_watched_stopped_and_closed() {
        let get = |path| allowed(&Method::GET, path, false);
        let post = |path| allowed(&Method::POST, path, false);
        assert!(get("/v1/sessions/claude%3A1/tasks/tu_1/stream"));
        assert!(get("/v1/sessions/claude%3A1/tasks/a1/items"));
        assert!(!post("/v1/sessions/claude%3A1/tasks/tu_1/stream"));
        assert!(!get("/v1/sessions/claude%3A1/tasks/../stream"));
        assert!(!get("/v1/sessions/claude%3A1/tasks/tu_1"));
        assert!(get("/v1/panels/%2531/content"));
        assert!(get("/v1/panels/%2531/stream"));
        assert!(post("/v1/panels/%2531/stop"));
        assert!(post("/v1/panels/%2531/close"));
        assert!(!get("/v1/panels/%2531/stop"));
        assert!(!get("/v1/panels/%2531/close"));
        assert!(!post("/v1/panels/%2531/stream"));
        assert!(!post("/v1/panels/%2531/content"));
        assert!(!get("/v1/panels/%2531"));
        assert!(!get("/v1/panels/../stream"));
        assert!(!post("/v1/panels/%2531/input"));
    }

    fn upload(length: Option<usize>, body: Body) -> Request {
        let mut req = Request::builder()
            .method(Method::POST)
            .uri("/v1/sessions/claude%3A1/upload")
            .header("x-filename", "a.png")
            .header("cookie", "secret=1");
        if let Some(length) = length {
            req = req.header(header::CONTENT_LENGTH, length);
        }
        req.body(body).unwrap()
    }

    fn config(daemon: &Path) -> State<Arc<Config>> {
        State(Arc::new(Config {
            daemon: daemon.into(),
            tmux: None,
            hosts: Vec::new(),
            users: Vec::new(),
            login: None,
            app_sign_in: false,
            apps: None,
            push: None,
            remotes: Vec::new(),
            font: Vec::new(),
            keys: None,
            moves: None,
            speech: None,
            name: None,
            unnamed: None,
            looks: Default::default(),
            peer: None,
        }))
    }

    async fn read_until(stream: &mut UnixStream, seen: &mut Vec<u8>, what: &str) {
        while !String::from_utf8_lossy(seen).contains(what) {
            let mut buffer = [0; 4096];
            let n = stream.read(&mut buffer).await.unwrap();
            assert!(n > 0, "closed before {what}");
            seen.extend_from_slice(&buffer[..n]);
        }
    }

    #[tokio::test]
    async fn an_upload_is_passed_on_while_it_arrives() {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("d.sock");
        let listener = UnixListener::bind(&socket).unwrap();
        let (more, rest) = tokio::sync::oneshot::channel::<()>();
        // The second half of the body is sent only once the daemon has the first
        let body = futures_util::stream::unfold((0, Some(rest)), |(n, mut rest)| async move {
            let part = match n {
                0 => "first",
                1 => {
                    rest.take()?.await.ok()?;
                    "second"
                }
                _ => return None,
            };
            Some((Ok::<_, std::io::Error>(part), (n + 1, rest)))
        });
        let daemon = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut seen = Vec::new();
            read_until(&mut stream, &mut seen, "first").await;
            more.send(()).unwrap();
            read_until(&mut stream, &mut seen, "second").await;
            let answer = b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok";
            stream.write_all(answer).await.unwrap();
            String::from_utf8(seen).unwrap().to_lowercase()
        });
        let response = tokio::time::timeout(
            Duration::from_secs(10),
            forward(
                config(&socket),
                Extension(At(None)),
                upload(None, Body::from_stream(body)),
            ),
        )
        .await
        .expect("the body was held back");
        assert_eq!(response.status(), StatusCode::OK);
        let seen = daemon.await.unwrap();
        assert!(seen.contains("x-filename: a.png"), "{seen}");
        assert!(!seen.contains("cookie"), "{seen}");
    }

    #[tokio::test]
    async fn an_upload_over_the_limit_is_refused() {
        // Said up front: the daemon is not even asked
        let response = forward(
            config(Path::new("/nonexistent")),
            Extension(At(None)),
            upload(Some(MAX_UPLOAD + 1), Body::empty()),
        )
        .await;
        assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE);

        // Not said: cut off on the way
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("d.sock");
        let listener = UnixListener::bind(&socket).unwrap();
        tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut buffer = vec![0; 1 << 16];
            while stream.read(&mut buffer).await.is_ok_and(|n| n > 0) {}
        });
        let chunk = Bytes::from(vec![0; 1 << 20]);
        let parts = std::iter::repeat_n(chunk, MAX_UPLOAD / (1 << 20) + 1);
        let body = futures_util::stream::iter(parts.map(Ok::<_, std::io::Error>));
        let response = forward(
            config(&socket),
            Extension(At(None)),
            upload(None, Body::from_stream(body)),
        )
        .await;
        assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE);
    }

    #[test]
    fn apps_get_the_routes_of_their_own() {
        for (method, path) in [
            (Method::GET, "/v1/sessions"),
            (Method::GET, "/v1/sessions/claude%3A1/file"),
            (Method::GET, "/v1/panes/%251/file"),
            (Method::POST, "/v1/windows/new"),
        ] {
            assert!(allowed(&method, path, true), "{path}");
            assert!(!allowed(&method, path, false), "{path}");
        }
        assert!(allowed(&Method::GET, "/v1/health", true));
        assert!(!allowed(&Method::POST, "/v1/hook", true));
        assert!(!allowed(&Method::POST, "/v1/clients/suspend", true));
    }
}
