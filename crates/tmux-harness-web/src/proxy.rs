//! Passes the page's requests on to the daemon, WebSockets included.

use std::path::Path;
use std::sync::Arc;

use axum::Extension;
use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::{HeaderMap, HeaderName, Method, StatusCode, header};
use axum::response::{IntoResponse, Response};
use hyper::client::conn::http1;
use hyper_util::rt::TokioIo;
use tokio::io::copy_bidirectional;
use tokio::net::UnixStream;

use crate::Config;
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
    (Method::GET, "images/*"),
    (Method::GET, "operations/*"),
    (Method::GET, "history"),
    (Method::POST, "history/resume"),
    (Method::POST, "sessions/new"),
    (Method::POST, "sessions/resume"),
    (Method::GET, "sessions/*/messages"),
    (Method::GET, "sessions/*/items/*"),
    (Method::GET, "sessions/*/ws"),
    (Method::POST, "sessions/*/send"),
    (Method::POST, "sessions/*/respond"),
    (Method::POST, "sessions/*/close"),
    (Method::POST, "sessions/*/model"),
    (Method::POST, "sessions/*/mode"),
    (Method::GET, "panels/*/content"),
    (Method::GET, "panels/*/stream"),
    (Method::POST, "panels/*/stop"),
    (Method::POST, "panels/*/close"),
];

/// The request headers the daemon has a use for. Cookies of the login proxy
/// and the like stay here.
const PASS: &[HeaderName] = &[
    header::ACCEPT,
    header::CONTENT_LENGTH,
    header::CONTENT_TYPE,
    header::IF_NONE_MATCH,
    header::TRANSFER_ENCODING,
];
const PASS_UPGRADE: &[HeaderName] = &[
    header::CONNECTION,
    header::UPGRADE,
    header::SEC_WEBSOCKET_KEY,
    header::SEC_WEBSOCKET_VERSION,
];

fn allowed(method: &Method, path: &str) -> bool {
    let Some(path) = path.strip_prefix("/v1/") else {
        return false;
    };
    ROUTES.iter().any(|(m, pattern)| {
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
    if !allowed(req.method(), req.uri().path()) {
        return StatusCode::NOT_FOUND.into_response();
    }
    let lease = match at.ready().await {
        Ok(lease) => lease,
        Err(answer) => return answer,
    };
    let socket = match &at.0 {
        Some(remote) => remote.socket(),
        None => config.daemon.clone(),
    };
    match pass_on(&socket, lease, req).await {
        Ok(response) => response,
        Err(error) => {
            tracing::warn!(%error, "the daemon did not answer");
            // The page tells this one from the daemon's own errors by the code
            let body = r#"{"code":"daemon_unreachable","message":"tmux-harnessd does not answer"}"#;
            (
                StatusCode::BAD_GATEWAY,
                [(header::CONTENT_TYPE, "application/json")],
                body,
            )
                .into_response()
        }
    }
}

type Error = Box<dyn std::error::Error + Send + Sync>;

async fn pass_on(socket: &Path, lease: Option<Lease>, mut req: Request) -> Result<Response, Error> {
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
    use super::*;

    #[test]
    fn only_what_the_page_uses() {
        let get = |path| allowed(&Method::GET, path);
        let post = |path| allowed(&Method::POST, path);
        assert!(get("/v1/events"));
        assert!(get("/v1/sessions/claude%3A1/messages"));
        assert!(get("/v1/sessions/%2512/items/tool-1"));
        assert!(post("/v1/sessions/claude%3A1/send"));
        assert!(!get("/v1/sessions/claude%3A1/send"));
        assert!(get("/v1/usage"));
        assert!(!post("/v1/usage"));
        assert!(post("/v1/sessions/claude%3A1/model"));
        assert!(post("/v1/sessions/%2512/mode"));
        assert!(!get("/v1/sessions/claude%3A1/model"));
        assert!(!get("/v1/sessions/claude%3A1/mode"));
        assert!(!post("/v1/sessions/../model"));
        assert!(!post("/v1/hook"));
        assert!(!post("/v1/statusline"));
        assert!(!post("/v1/clients/suspend"));
        assert!(!get("/v1/panes/%251/file"));
        assert!(!get("/v1/sessions/../hook"));
        assert!(!get("/v1/sessions//messages"));
        assert!(!get("/v1/events/"));
        assert!(!get("/v2/events"));
    }

    #[test]
    fn panels_can_be_watched_stopped_and_closed() {
        let get = |path| allowed(&Method::GET, path);
        let post = |path| allowed(&Method::POST, path);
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
}
