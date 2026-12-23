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
            tmux: Some(dir.path().join("tmux.sock")),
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

struct Tmux(PathBuf);

impl Tmux {
    fn run(&self, args: &[&str]) -> String {
        let output = std::process::Command::new("tmux")
            .env_remove("TMUX")
            .arg("-S")
            .arg(&self.0)
            .args(["-f", "/dev/null"])
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "{args:?}: {output:?}");
        String::from_utf8(output.stdout).unwrap()
    }
}

impl Drop for Tmux {
    fn drop(&mut self) {
        let _ = std::process::Command::new("tmux")
            .arg("-S")
            .arg(&self.0)
            .arg("kill-server")
            .output();
    }
}

/// Reads terminal output until `text` shows up in it.
async fn until<S>(ws: &mut S, text: &str) -> String
where
    S: StreamExt<Item = Result<tungstenite::Message, tungstenite::Error>> + Unpin,
{
    let mut seen = String::new();
    let read = async {
        while !seen.contains(text) {
            if let tungstenite::Message::Binary(bytes) = ws.next().await.unwrap().unwrap() {
                seen.push_str(&String::from_utf8_lossy(&bytes));
            }
        }
    };
    let ended = tokio::time::timeout(std::time::Duration::from_secs(10), read).await;
    assert!(ended.is_ok(), "no {text:?} in {seen:?}");
    seen
}

#[tokio::test]
async fn a_terminal_leaves_the_other_clients_alone() {
    let g = Gateway::start(false);
    let list = format!("GET /term/windows HTTP/1.1{ALICE}");
    let answer = g.ask(&list, "").await;
    assert!(answer.ends_with("[]"), "without a server: {answer}");

    let tmux = Tmux(g.dir.path().join("tmux.sock"));
    tmux.run(&[
        "new-session",
        "-d",
        "-s",
        "main",
        "-x",
        "100",
        "-y",
        "30",
        "sh",
    ]);
    tmux.run(&["new-window", "-d", "-n", "second", "PS1='$ ' sh"]);
    let answer = g.ask(&list, "").await;
    assert!(answer.contains(r#""id":"@1","index":1"#), "{answer}");

    let connect = |path: &str| {
        let url = format!("ws://agents.example.org/term/{path}");
        let request = tungstenite::ClientRequestBuilder::new(url.parse().unwrap())
            .with_header("Origin", "https://agents.example.org")
            .with_header("Remote-User", "alice");
        let socket = g.socket();
        async move {
            let stream = UnixStream::connect(socket).await.unwrap();
            tokio_tungstenite::client_async(request, stream).await
        }
    };
    assert!(connect("7/ws?cols=80&rows=24").await.is_err());
    let (mut ws, _) = connect("1/ws?cols=60&rows=20").await.unwrap();
    until(&mut ws, "second").await;
    let keys = tungstenite::Message::binary(b"echo in-$((40+2))\r".to_vec());
    ws.send(keys).await.unwrap();
    until(&mut ws, "in-42").await;

    let sessions = "#{session_name} #{window_id} #{session_attached} #{@harness_viewer}";
    let seen = tmux.run(&["list-sessions", "-F", sessions]);
    assert!(seen.contains("main @0 0 \n"), "{seen}");
    assert!(seen.contains(" @1 1 1\n"), "{seen}");
    // The viewer's session is no session of the user's
    let answer = g.ask(&list, "").await;
    assert_eq!(
        answer.matches(r#""sessionName":"main""#).count(),
        2,
        "{answer}"
    );
    assert!(!answer.contains("web-"), "{answer}");

    let flags = || {
        tmux.run(&[
            "list-clients",
            "-F",
            "#{client_flags} #{client_width}x#{client_height}",
        ])
    };
    assert!(flags().contains("ignore-size"), "{}", flags());
    for message in [r#"{"fit":true}"#, r#"{"resize":{"cols":50,"rows":15}}"#] {
        ws.send(tungstenite::Message::text(message)).await.unwrap();
    }
    let wait = async |done: &dyn Fn() -> bool| {
        for _ in 0..100 {
            if done() {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        panic!("{} {}", flags(), tmux.run(&["list-sessions"]));
    };
    wait(&|| !flags().contains("ignore-size") && flags().contains("50x15")).await;

    drop(ws);
    wait(&|| !tmux.run(&["list-sessions"]).contains("web-")).await;
    assert!(tmux.run(&["list-windows", "-t", "main"]).contains("second"));

    let answer = g
        .ask(
            &format!("POST /term/windows HTTP/1.1{ALICE}{OURS}\r\nContent-Type: application/json"),
            r#"{"session":"$0"}"#,
        )
        .await;
    assert!(answer.contains(r#"{"id":"@"#), "{answer}");
    assert_eq!(tmux.run(&["list-windows", "-t", "main"]).lines().count(), 3);
    for (origin, session) in [("", "$0"), (OURS, "main; kill-server")] {
        let head =
            format!("POST /term/windows HTTP/1.1{ALICE}{origin}\r\nContent-Type: application/json");
        let answer = g.ask(&head, &format!(r#"{{"session":"{session}"}}"#)).await;
        assert!(answer.starts_with("HTTP/1.1 4"), "{answer}");
    }
}
