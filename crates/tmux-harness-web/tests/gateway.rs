//! The gateway in front of a stand-in for the daemon, over real sockets.

use std::path::{Path, PathBuf};

use axum::Router;
use axum::body::Bytes;
use axum::extract::Path as AxumPath;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::http::HeaderMap;
use axum::routing::{any, get, post};
use futures_util::{SinkExt, StreamExt};
use tmux_harness_web::{Config, listen, router};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixStream;
use tokio_tungstenite::tungstenite;

async fn echo(mut socket: WebSocket) {
    while let Some(Ok(message)) = socket.recv().await {
        if let Message::Text(text) = message {
            let _ = socket
                .send(Message::Text(format!("got {text}").into()))
                .await;
        }
    }
}

fn daemon() -> Router {
    Router::new()
        .route(
            "/v1/health",
            get(|headers: HeaderMap| async move { format!("{headers:?}") }),
        )
        .route(
            "/v1/sessions/{id}/send",
            post(|AxumPath(id): AxumPath<String>, body: Bytes| async move {
                format!("{id} {}", String::from_utf8_lossy(&body))
            }),
        )
        .route(
            "/v1/events",
            any(|ws: WebSocketUpgrade| async { ws.on_upgrade(echo) }),
        )
        .route("/v1/hook", post(|| async { "hooked" }))
}

struct Gateway {
    dir: tempfile::TempDir,
}

impl Gateway {
    fn start(with_daemon: bool) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("daemon.sock");
        if with_daemon {
            let listener = listen::bind(&socket).unwrap();
            tokio::spawn(async { axum::serve(listener, daemon()).await });
        }
        let config = Config {
            daemon: socket,
            hosts: vec!["agents.example.org".into()],
            users: vec!["alice".into()],
        };
        let listener = listen::bind(&dir.path().join("web.sock")).unwrap();
        tokio::spawn(async { axum::serve(listener, router(config)).await });
        Self { dir }
    }

    fn socket(&self) -> PathBuf {
        self.dir.path().join("web.sock")
    }

    async fn ask(&self, head: &str, body: &str) -> String {
        ask(&self.socket(), head, body).await
    }
}

async fn ask(socket: &Path, head: &str, body: &str) -> String {
    let mut stream = UnixStream::connect(socket).await.unwrap();
    let request = format!(
        "{head}\r\nHost: agents.example.org\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut answer = String::new();
    stream.read_to_string(&mut answer).await.unwrap();
    answer
}

const ALICE: &str = "\r\nRemote-User: alice";
const OURS: &str = "\r\nOrigin: https://agents.example.org";

#[tokio::test]
async fn serves_the_page_with_a_strict_policy() {
    let g = Gateway::start(false);
    let answer = g.ask(&format!("GET / HTTP/1.1{ALICE}"), "").await;
    assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
    assert!(answer.contains("script-src 'self'"), "{answer}");
    let answer = g.ask("GET / HTTP/1.1", "").await;
    assert!(answer.starts_with("HTTP/1.1 403"), "{answer}");
}

#[tokio::test]
async fn passes_requests_on_without_credentials() {
    let g = Gateway::start(true);
    let head = format!("GET /v1/health HTTP/1.1{ALICE}\r\nCookie: login=secret");
    let answer = g.ask(&head, "").await;
    assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
    assert!(answer.contains("sandbox"), "{answer}");
    assert!(
        !answer.contains("secret") && !answer.contains("alice"),
        "{answer}"
    );

    let head = format!("POST /v1/sessions/%2512/send HTTP/1.1{ALICE}{OURS}");
    let answer = g.ask(&head, "hello").await;
    assert!(answer.ends_with("%12 hello"), "{answer}");
}

#[tokio::test]
async fn refuses_foreign_pages_and_other_routes() {
    let g = Gateway::start(true);
    let head = format!("POST /v1/sessions/1/send HTTP/1.1{ALICE}\r\nOrigin: https://evil.example");
    assert!(g.ask(&head, "x").await.starts_with("HTTP/1.1 403"));
    let head = format!("POST /v1/hook HTTP/1.1{ALICE}{OURS}");
    assert!(g.ask(&head, "x").await.starts_with("HTTP/1.1 404"));
}

#[tokio::test]
async fn says_when_the_daemon_is_away() {
    let g = Gateway::start(false);
    let answer = g.ask(&format!("GET /v1/health HTTP/1.1{ALICE}"), "").await;
    assert!(answer.starts_with("HTTP/1.1 502"), "{answer}");
    assert!(answer.contains("daemon_unreachable"), "{answer}");
}

#[tokio::test]
async fn websockets_go_through_for_our_page_only() {
    let g = Gateway::start(true);
    let connect = async |origin: &str| {
        let request = tungstenite::ClientRequestBuilder::new(
            "ws://agents.example.org/v1/events".parse().unwrap(),
        )
        .with_header("Origin", origin)
        .with_header("Remote-User", "alice");
        let stream = UnixStream::connect(g.socket()).await.unwrap();
        tokio_tungstenite::client_async(request, stream).await
    };
    assert!(connect("https://evil.example").await.is_err());
    let (mut ws, _) = connect("https://agents.example.org").await.unwrap();
    ws.send(tungstenite::Message::text("one")).await.unwrap();
    let answer = ws.next().await.unwrap().unwrap();
    assert_eq!(answer.into_text().unwrap().as_str(), "got one");
}
