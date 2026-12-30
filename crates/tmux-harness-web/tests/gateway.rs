//! The gateway in front of a stand-in for the daemon, over real sockets.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::Bytes;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path as AxumPath, RawQuery};
use axum::http::HeaderMap;
use axum::routing::{any, get, post};
use futures_util::{SinkExt, StreamExt};
use tmux_harness_web::apps::Apps;
use tmux_harness_web::auth::Login;
use tmux_harness_web::push::Push;
use tmux_harness_web::remote::{Remote, Wants};
use tmux_harness_web::speech::Speech;
use tmux_harness_web::{Config, listen, looks, router};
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

/// A session that gets another title a bit later.
async fn events(mut socket: WebSocket) {
    for (wait, frame) in [
        (
            0,
            r#"{"type":"snapshot","host":"box","sessions":[{"id":"claude:a","paneId":"%1","state":"working","title":"One"}]}"#,
        ),
        (
            400,
            r#"{"type":"session.patched","id":"claude:a","paneId":"%1","patch":{"title":"Two"}}"#,
        ),
    ] {
        tokio::time::sleep(std::time::Duration::from_millis(wait)).await;
        let _ = socket.send(Message::Text(frame.into())).await;
    }
    while let Some(Ok(_)) = socket.recv().await {}
}

fn daemon() -> Router {
    daemon_with(|ws: WebSocketUpgrade| async { ws.on_upgrade(events) })
}

/// `events` answers those that follow what changes.
fn daemon_with<F, R>(events: F) -> Router
where
    F: Fn(WebSocketUpgrade) -> R + Clone + Send + Sync + 'static,
    R: Future<Output = axum::response::Response> + Send,
{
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
            any(
                move |RawQuery(query): RawQuery, ws: WebSocketUpgrade| async move {
                    match query {
                        Some(_) => events(ws).await,
                        None => ws.on_upgrade(echo),
                    }
                },
            ),
        )
        .route(
            "/v1/usage",
            get(|| async { r#"{"usage":[{"agentId":"claude","weeklyPercent":16}]}"# }),
        )
        .route(
            "/v1/sessions/{id}/ws",
            any(|ws: WebSocketUpgrade| async { ws.on_upgrade(echo) }),
        )
        .route("/v1/sessions", get(|| async { "sessions" }))
        .route("/v1/hook", post(|| async { "hooked" }))
}

struct Gateway {
    dir: PathBuf,
    /// Removed at the end, unless others need it too.
    _keep: Option<tempfile::TempDir>,
    /// Where it runs, when it can end before the test does.
    runs: Option<tokio::runtime::Runtime>,
}

impl Drop for Gateway {
    fn drop(&mut self) {
        self.stop();
    }
}

/// `other` answers through a stand-in for ssh, `asleep` does not.
fn remotes(dir: &Path) -> Vec<Arc<Remote>> {
    let script = dir.join("ssh");
    let text = format!(
        r#"case "$*" in *asleep*) [ ! -e {0}/hang ] || exec sleep 30; echo "No route to host" >&2; exit 255;; esac
while [ $# -gt 1 ]; do
  case "$1 $2" in
    "-L "*.speech:*) ln -s "${{2#*:}}" "${{2%%:*}}"; exit;;
    "-L "*) ln -s {0}/daemon.sock "${{2%%:*}}"; exit;;
  esac
  shift
done
echo "Welcome!"
exec sh -c "$1"
"#,
        dir.display()
    );
    std::fs::write(&script, text).unwrap();
    let ssh = ["sh".to_string(), script.display().to_string()];
    let wants = Wants {
        speech: Some(dir.join("speech.sock")),
        ..Wants::default()
    };
    ["other", "asleep"]
        .map(|name| Remote::with(name, &ssh, false, dir.into(), wants.clone()).unwrap())
        .into()
}

fn font(dir: &Path) -> PathBuf {
    let path = dir.join("mine.woff2");
    std::fs::write(&path, "a font").unwrap();
    path
}

#[tokio::test]
async fn serves_the_font_given_and_no_other_file() {
    let g = Gateway::start(false);
    let get = |path: &str| format!("GET {path} HTTP/1.1{ALICE}");
    let keys = g.ask(&get("/keys"), "").await;
    assert!(keys.contains(r#"[["ESC"]]"#), "{keys}");
    let list = g.ask(&get("/fonts"), "").await;
    let url = list.split('"').find(|s| s.starts_with("/fonts/")).unwrap();
    assert!(url.starts_with("/fonts/bold?v="), "{list}");
    assert!(list.contains(r#""weight":"700""#), "{list}");
    let file = g.ask(&get(url), "").await;
    assert!(
        file.contains("font/woff2") && file.ends_with("a font"),
        "{file}"
    );
    assert!(file.contains("private, max-age"), "{file}");
    for path in [
        "/fonts/regular",
        "/fonts/mine.woff2",
        "/fonts/..%2Fmine.woff2",
    ] {
        let answer = g.ask(&get(path), "").await;
        assert!(answer.starts_with("HTTP/1.1 404"), "{path}: {answer}");
    }
    for wrong in ["bold", "heavy=/x.otf", "bold=/etc/passwd", "bold=/none.otf"] {
        assert!(
            wrong.parse::<tmux_harness_web::font::Face>().is_err(),
            "{wrong}"
        );
    }
}

impl Gateway {
    fn start(with_daemon: bool) -> Self {
        Self::start_with(with_daemon, None)
    }

    fn start_with(with_daemon: bool, login: Option<Arc<Login>>) -> Self {
        Self::build(with_daemon.then(daemon), login, None)
    }

    /// `push`: where a push service of the test listens.
    fn build(daemon: Option<Router>, login: Option<Arc<Login>>, push: Option<String>) -> Self {
        Self::build_with(daemon, login, push, true)
    }

    fn build_with(
        daemon: Option<Router>,
        login: Option<Arc<Login>>,
        push: Option<String>,
        app_sign_in: bool,
    ) -> Self {
        Self::build_with_speech(daemon, login, push, app_sign_in, None)
    }

    /// With dictation on this host (empty) or a remote.
    fn speaking(host: &str) -> Self {
        Self::build_with_speech(None, None, None, true, Some(host))
    }

    fn build_with_speech(
        daemon: Option<Router>,
        login: Option<Arc<Login>>,
        push: Option<String>,
        app_sign_in: bool,
        speech: Option<&str>,
    ) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("daemon.sock");
        if let Some(daemon) = daemon {
            let listener = listen::bind(&socket).unwrap();
            tokio::spawn(async { axum::serve(listener, daemon).await });
        }
        let remotes = remotes(dir.path());
        let speech = speech.map(|host| {
            let remote = remotes.iter().find(|r| r.name == host).cloned();
            let own = dir.path().join("speech.sock");
            let socket = remote.as_ref().map_or(own, |r| r.speech_socket());
            Speech::new(socket, remote)
        });
        let config = Config {
            daemon: socket,
            speech,
            tmux: Some(dir.path().join("tmux.sock")),
            hosts: vec!["agents.example.org".into()],
            users: vec!["alice".into()],
            apps: login
                .is_some()
                .then(|| Apps::new(dir.path().join("apps.json")).unwrap()),
            app_sign_in,
            login,
            push: push
                .is_some()
                .then(|| Push::new(dir.path().join("push.json"), push).unwrap()),
            remotes,
            keys: Some(serde_json::json!([["ESC"]])),
            moves: None,
            name: None,
            unnamed: None,
            looks: Default::default(),
            peer: None,
            font: vec![
                format!("bold={}", font(dir.path()).display())
                    .parse()
                    .unwrap(),
            ],
        };
        let listener = listen::bind(&dir.path().join("web.sock")).unwrap();
        tokio::spawn(async { axum::serve(listener, router(config)).await });
        Self {
            dir: dir.path().into(),
            _keep: Some(dir),
            runs: None,
        }
    }

    /// As when it is killed.
    fn stop(&mut self) {
        if let Some(runs) = self.runs.take() {
            runs.shutdown_background();
        }
    }

    fn socket(&self) -> PathBuf {
        self.dir.join("web.sock")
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
    assert!(
        answer.contains("script-src 'self' 'wasm-unsafe-eval';"),
        "{answer}"
    );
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
            // The build sandbox names a shell that does not exist
            .env("SHELL", "/bin/sh")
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

/// A stand-in for tmux-harness-speech: says what it was asked and how much it got.
fn recognizer(dir: &Path) {
    let listener = tokio::net::UnixListener::bind(dir.join("speech.sock")).unwrap();
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            tokio::spawn(async move {
                let (from, mut to) = stream.split();
                let mut from = tokio::io::BufReader::new(from);
                let mut ask = String::new();
                tokio::io::AsyncBufReadExt::read_line(&mut from, &mut ask)
                    .await
                    .unwrap();
                to.write_all(b"{\"type\":\"ready\"}\n").await.unwrap();
                let mut audio = Vec::new();
                from.read_to_end(&mut audio).await.unwrap();
                let said = serde_json::json!({ "type": "final", "text": format!("{} {}", ask.trim(), audio.len()) });
                to.write_all(format!("{said}\n{{\"type\": \"end\"}}\n").as_bytes())
                    .await
                    .unwrap();
            });
        }
    });
}

async fn dictate(
    g: &Gateway,
    origin: &str,
) -> Result<tokio_tungstenite::WebSocketStream<UnixStream>, tungstenite::Error> {
    let stream = UnixStream::connect(g.socket()).await.unwrap();
    let request = tungstenite::ClientRequestBuilder::new(
        "ws://agents.example.org/speech/ws".parse().unwrap(),
    )
    .with_header("Origin", origin)
    .with_header("Remote-User", "alice");
    let (ws, _) = tokio_tungstenite::client_async(request, stream).await?;
    Ok(ws)
}

/// All it says until it ends.
async fn heard(mut ws: tokio_tungstenite::WebSocketStream<UnixStream>) -> Vec<String> {
    let mut all = Vec::new();
    while let Some(Ok(message)) = ws.next().await {
        if let tungstenite::Message::Text(text) = message {
            all.push(text.to_string());
        }
    }
    all
}

#[tokio::test]
async fn audio_becomes_text_here_and_on_a_remote() {
    for host in ["", "other"] {
        let g = Gateway::speaking(host);
        recognizer(&g.dir);
        let hosts = g.ask(&format!("GET /hosts HTTP/1.1{ALICE}"), "").await;
        assert!(hosts.contains(r#""speech":true"#), "{hosts}");
        let mut ws = dictate(&g, "https://agents.example.org").await.unwrap();
        for message in [
            tungstenite::Message::text("{\"terms\":\n[\"tmux\"]}"),
            tungstenite::Message::binary(vec![1; 3200]),
            tungstenite::Message::binary(vec![1; 3200]),
            tungstenite::Message::text("stop"),
        ] {
            ws.send(message).await.unwrap();
        }
        let said = heard(ws).await;
        assert_eq!(
            said,
            [
                r#"{"type":"ready"}"#,
                r#"{"text":"{\"terms\":[\"tmux\"]} 6400","type":"final"}"#,
                r#"{"type": "end"}"#
            ],
            "{host}"
        );
        assert!(dictate(&g, "https://evil.example").await.is_err());
    }
}

#[tokio::test]
async fn dictation_says_when_it_cannot() {
    let one = |code: &str| [format!(r#"{{"code":"{code}","type":"error"}}"#)];
    // Nobody listens there, and a host that is off
    for host in ["", "other", "asleep"] {
        let g = Gateway::speaking(host);
        let mut ws = dictate(&g, "https://agents.example.org").await.unwrap();
        ws.send(tungstenite::Message::text("{}")).await.unwrap();
        assert_eq!(heard(ws).await, one("unavailable"), "{host}");
    }
    let g = Gateway::speaking("");
    recognizer(&g.dir);
    let mut ws = dictate(&g, "https://agents.example.org").await.unwrap();
    ws.send(tungstenite::Message::text("no JSON"))
        .await
        .unwrap();
    assert_eq!(heard(ws).await, one("bad_request"));

    let mut open = Vec::new();
    for _ in 0..4 {
        let mut ws = dictate(&g, "https://agents.example.org").await.unwrap();
        ws.send(tungstenite::Message::text("{}")).await.unwrap();
        ws.next().await.unwrap().unwrap();
        open.push(ws);
    }
    let ws = dictate(&g, "https://agents.example.org").await.unwrap();
    assert_eq!(heard(ws).await, one("busy"));

    // Not offered: nothing tells of it, and nothing answers
    let g = Gateway::start(false);
    recognizer(&g.dir);
    let hosts = g.ask(&format!("GET /hosts HTTP/1.1{ALICE}"), "").await;
    assert!(!hosts.contains("speech"), "{hosts}");
    assert!(dictate(&g, "https://agents.example.org").await.is_err());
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

/// The next thing the gateway says of that kind.
async fn said<S>(ws: &mut S, kind: &str) -> String
where
    S: StreamExt<Item = Result<tungstenite::Message, tungstenite::Error>> + Unpin,
{
    let start = format!(r#"{{"{kind}":"#);
    let read = async {
        loop {
            if let tungstenite::Message::Text(text) = ws.next().await.unwrap().unwrap()
                && text.starts_with(&start)
            {
                return text.to_string();
            }
        }
    };
    let text = tokio::time::timeout(std::time::Duration::from_secs(10), read).await;
    text.unwrap_or_else(|_| panic!("nothing about {kind}"))
}

#[tokio::test]
async fn a_terminal_is_a_client_of_the_users_session() {
    let g = Gateway::start(false);
    let list = format!("GET /term/windows HTTP/1.1{ALICE}");
    let answer = g.ask(&list, "").await;
    assert!(answer.ends_with("[]"), "without a server: {answer}");

    let tmux = Tmux(g.dir.join("tmux.sock"));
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
    let (mut ws, _) = connect("1/ws?cols=60&rows=20&width=540&height=400")
        .await
        .unwrap();
    let cell = || {
        let format = "#{client_cell_width}x#{client_cell_height}";
        tmux.run(&["list-clients", "-F", format])
    };
    assert_eq!(said(&mut ws, "prefix").await, r#"{"prefix":"C-b"}"#);
    until(&mut ws, "second").await;
    assert_eq!(cell().trim(), "9x20", "tmux scales images by it");
    let keys = tungstenite::Message::binary(b"echo in-$((40+2))\r".to_vec());
    ws.send(keys).await.unwrap();
    until(&mut ws, "in-42").await;

    let sessions = || {
        let format = "#{session_name} #{window_id} #{session_attached}";
        tmux.run(&["list-sessions", "-F", format])
    };
    assert_eq!(sessions(), "main @1 1\n");
    let answer = g.ask(&list, "").await;
    assert_eq!(
        answer.matches(r#""sessionName":"main""#).count(),
        2,
        "{answer}"
    );

    // Another client goes to another window, and the page learns of it
    tmux.run(&["select-window", "-t", "main:0"]);
    assert_eq!(said(&mut ws, "window").await, r#"{"window":"@0"}"#);

    let flags = || {
        tmux.run(&[
            "list-clients",
            "-F",
            "#{client_flags} #{client_width}x#{client_height}",
        ])
    };
    assert!(flags().contains("ignore-size"), "{}", flags());
    for message in [
        r#"{"fit":true}"#,
        r#"{"resize":{"cols":50,"rows":15,"width":500,"height":330}}"#,
    ] {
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
    wait(&|| cell().trim() == "10x22").await;

    // On to the next window and back, over the same connection
    for (next, shown) in [("true", "@1"), ("false", "@0")] {
        let message = format!(r#"{{"next":{next}}}"#);
        ws.send(tungstenite::Message::text(message)).await.unwrap();
        let told = said(&mut ws, "window").await;
        assert_eq!(told, format!(r#"{{"window":"{shown}"}}"#));
    }

    // In its history the pane says so, and the page can leave it
    let mode = || tmux.run(&["display-message", "-p", "-t", "@0", "#{pane_in_mode}"]);
    tmux.run(&["copy-mode", "-t", "@0"]);
    while !said(&mut ws, "view").await.contains(r#""mode":true"#) {}
    let bottom = tungstenite::Message::text(r#"{"bottom":true}"#);
    ws.send(bottom).await.unwrap();
    wait(&|| mode().trim() == "0").await;
    // Scrolled by lines, not by turns of the wheel, and out of it at the end
    tmux.run(&["send-keys", "-t", "@0", "seq 300", "Enter"]);
    let position = || {
        let format = "#{pane_in_mode} #{scroll_position}";
        tmux.run(&["display-message", "-p", "-t", "@0", format])
    };
    let screen = || tmux.run(&["capture-pane", "-p", "-t", "@0"]);
    wait(&|| screen().contains("300")).await;
    for (lines, at) in [(-3, "1 3"), (-4, "1 7"), (2, "1 5"), (9, "0")] {
        let message = format!(r#"{{"scroll":{{"lines":{lines},"x":2,"y":3,"start":true}}}}"#);
        ws.send(tungstenite::Message::text(message)).await.unwrap();
        wait(&|| position().trim() == at).await;
    }
    // A program that takes the wheel gets turns of it
    let wants = r"printf '\033[?1000h\033[?1006h'; cat -v";
    tmux.run(&["send-keys", "-t", "@0", wants, "Enter"]);
    let mouse = || {
        tmux.run(&[
            "display-message",
            "-p",
            "-t",
            "@0",
            "#{mouse_any_flag} #{pane_current_command}",
        ])
    };
    wait(&|| mouse().trim() == "1 cat").await;
    tmux.run(&["set-option", "-g", "mouse", "on"]);
    let message = r#"{"scroll":{"lines":-7,"x":2,"y":3,"start":true}}"#;
    ws.send(tungstenite::Message::text(message)).await.unwrap();
    tmux.run(&["send-keys", "-t", "@0", "Enter"]);
    wait(&|| screen().matches("^[[<64;3;4M").count() == 2).await;
    tmux.run(&["send-keys", "-t", "@0", "C-c"]);
    // A window wider than the client, whose rest is out of reach
    tmux.run(&["set-option", "-w", "-t", "@0", "window-size", "manual"]);
    tmux.run(&["resize-window", "-t", "@0", "-x", "160", "-y", "14"]);
    while !said(&mut ws, "view")
        .await
        .contains(r#""cols":160,"mode":false,"shown":50"#)
    {}

    drop(ws);
    wait(&|| flags().is_empty()).await;
    assert_eq!(sessions(), "main @0 0\n", "the session is the user's");
    assert!(tmux.run(&["list-windows", "-t", "main"]).contains("second"));
    wait(&|| !tmux.run(&["show-options", "-s"]).contains("@harness_web")).await;
    // Back after a lost connection it does not turn the page for the others
    let (ws, _) = connect("1/ws?cols=60&rows=20&again=true").await.unwrap();
    wait(&|| flags().contains("60x20")).await;
    assert_eq!(sessions(), "main @0 1\n");
    drop(ws);
    wait(&|| flags().is_empty()).await;
    // Made ahead it is no client of tmux until the page starts it, with its size
    let (mut ws, _) = connect("1/ws?cols=80&rows=24&wait=true").await.unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert_eq!(flags(), "");
    let start = r#"{"start":{"cols":70,"rows":21,"width":630,"height":420,"fit":true}}"#;
    ws.send(tungstenite::Message::text(start)).await.unwrap();
    assert_eq!(said(&mut ws, "prefix").await, r#"{"prefix":"C-b"}"#);
    wait(&|| flags().contains("70x21") && !flags().contains("ignore-size")).await;
    assert_eq!(sessions(), "main @1 1\n");
    drop(ws);
    wait(&|| flags().is_empty()).await;
    // A client that ends is not a terminal that hangs
    let (mut ws, _) = connect("1/ws?cols=60&rows=20").await.unwrap();
    wait(&|| flags().contains("60x20")).await;
    tmux.run(&["detach-client", "-s", "main"]);
    let closed = async {
        loop {
            if let tungstenite::Message::Close(frame) = ws.next().await.unwrap().unwrap() {
                return frame.unwrap().reason.to_string();
            }
        }
    };
    let closed = tokio::time::timeout(std::time::Duration::from_secs(10), closed).await;
    assert_eq!(closed.expect("told of the end"), "ended");
    tmux.run(&["select-window", "-t", "main:0"]);

    // As if the server had been started with more programs than the gateway has
    let path = format!("/the/user's/own:{}", std::env::var("PATH").unwrap());
    tmux.run(&["set-environment", "-g", "PATH", &path]);
    // Not a login shell: a profile of the machine that runs the test may put
    // its own directories first
    tmux.run(&["set-option", "-g", "default-command", "exec sh"]);
    let answer = g
        .ask(
            &format!("POST /term/windows HTTP/1.1{ALICE}{OURS}\r\nContent-Type: application/json"),
            r#"{"session":"$0"}"#,
        )
        .await;
    assert!(answer.contains(r#"{"id":"@"#), "{answer}");
    assert_eq!(tmux.run(&["list-windows", "-t", "main"]).lines().count(), 3);
    let newest = answer.split('"').find(|s| s.starts_with('@')).unwrap();
    tmux.run(&["send-keys", "-t", newest, "echo \"got=$PATH\"", "Enter"]);
    wait(&|| {
        let screen = tmux.run(&["capture-pane", "-p", "-J", "-t", newest]);
        screen.contains("got=/the/user's/own:")
    })
    .await;
    // Not where the gateway runs
    let paths = tmux.run(&["list-panes", "-s", "-t", "main", "-F", "#{pane_start_path}"]);
    let home = std::env::var("HOME").unwrap();
    assert_eq!(paths.lines().last(), Some(home.as_str()), "{paths}");

    // Closed only while what the user was told of runs there
    let close = async |origin: &str, command: &str| {
        let path = format!("/term/{}/close", &newest[1..]);
        let head = format!("POST {path} HTTP/1.1{ALICE}{origin}\r\nContent-Type: application/json");
        let body = format!(r#"{{"command":"{command}","panes":1}}"#);
        g.ask(&head, &body).await
    };
    let count = || tmux.run(&["list-windows", "-t", "main"]).lines().count();
    let command = tmux.run(&[
        "display-message",
        "-p",
        "-t",
        newest,
        "#{pane_current_command}",
    ]);
    let command = command.trim();
    let answer = close(OURS, "another").await;
    assert!(answer.starts_with("HTTP/1.1 409"), "{answer}");
    assert!(
        answer.contains(&format!("{command} runs in it now")),
        "{answer}"
    );
    assert!(close("", command).await.starts_with("HTTP/1.1 4"));
    assert_eq!(count(), 3);
    let answer = close(OURS, command).await;
    assert!(answer.starts_with("HTTP/1.1 204"), "{answer}");
    assert_eq!(count(), 2);
    assert!(close(OURS, command).await.starts_with("HTTP/1.1 404"));

    let (ws, _) = connect("1/ws?cols=70&rows=25&fit=true").await.unwrap();
    wait(&|| flags().contains("70x25")).await;
    assert!(!flags().contains("ignore-size"), "{}", flags());
    let size = || {
        tmux.run(&[
            "display-message",
            "-p",
            "-t",
            "@1",
            "#{window_width}x#{window_height}",
        ])
    };
    wait(&|| size().trim() == "70x24").await;
    drop(ws);

    for (origin, session) in [("", "$0"), (OURS, "main; kill-server")] {
        let head =
            format!("POST /term/windows HTTP/1.1{ALICE}{origin}\r\nContent-Type: application/json");
        let answer = g.ask(&head, &format!(r#"{{"session":"{session}"}}"#)).await;
        assert!(answer.starts_with("HTTP/1.1 4"), "{answer}");
    }
}

/// A stand-in for the identity provider. The code it is asked for says what is
/// wrong with the ID token it gives.
mod provider {
    use super::*;
    use axum::extract::{Form, State};
    use axum::{Json, http::StatusCode};
    use base64::Engine;
    use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
    use openidconnect::core::{CoreEdDsaPrivateSigningKey, CoreJwsSigningAlgorithm};
    use openidconnect::{JsonWebKeyId, PrivateSigningKey};
    use serde_json::{Value, json};
    use sha2::{Digest, Sha256};
    use std::collections::HashMap;

    pub struct Provider {
        pub url: String,
        /// What the browser was sent off with.
        pub asked: Mutex<HashMap<String, String>>,
    }

    fn key(seed: u8) -> CoreEdDsaPrivateSigningKey {
        let mut der = vec![48, 46, 2, 1, 0, 48, 5, 6, 3, 43, 101, 112, 4, 34, 4, 32];
        der.extend([seed; 32]);
        let kind = "PRIVATE KEY";
        let pem = format!(
            "-----BEGIN {kind}-----\n{}\n-----END {kind}-----\n",
            STANDARD.encode(der)
        );
        CoreEdDsaPrivateSigningKey::from_ed25519_pem(&pem, Some(JsonWebKeyId::new("k".into())))
            .unwrap()
    }

    async fn token(
        State(p): State<Arc<Provider>>,
        Form(form): Form<HashMap<String, String>>,
    ) -> Result<Json<Value>, StatusCode> {
        let asked = p.asked.lock().unwrap().clone();
        let verifier = Sha256::digest(form["code_verifier"].as_bytes());
        if URL_SAFE_NO_PAD.encode(verifier) != asked["code_challenge"]
            || form["redirect_uri"] != asked["redirect_uri"]
        {
            return Err(StatusCode::BAD_REQUEST);
        }
        let wrong = form["code"].as_str();
        let now = std::time::UNIX_EPOCH.elapsed().unwrap().as_secs();
        let or = |code, bad: &str, good: &str| if wrong == code { bad } else { good }.to_string();
        let claims = json!({
            "iss": or("issuer", "https://evil.example", &p.url),
            "aud": or("audience", "another-app", "agents"),
            "nonce": or("nonce", "another", &asked["nonce"]),
            "sub": "1",
            "iat": now - 120,
            "exp": if wrong == "expired" { now - 60 } else { now + 60 },
            "preferred_username": or("user", "bob", "alice"),
            "groups": [or("group", "guests", "agents-users@id.example.org")],
        });
        let part = |v: Value| URL_SAFE_NO_PAD.encode(v.to_string());
        let head = part(json!({ "alg": "EdDSA", "kid": "k" }));
        let text = format!("{head}.{}", part(claims));
        let signature = key(if wrong == "signature" { 2 } else { 1 })
            .sign(&CoreJwsSigningAlgorithm::EdDsa, text.as_bytes())
            .unwrap();
        let id_token = format!("{text}.{}", URL_SAFE_NO_PAD.encode(signature));
        Ok(Json(json!({
            "access_token": "a", "token_type": "Bearer", "id_token": id_token,
        })))
    }

    pub async fn start() -> Arc<Provider> {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let provider = Arc::new(Provider {
            url: url.clone(),
            asked: Mutex::default(),
        });
        let config = json!({
            "issuer": url,
            "authorization_endpoint": format!("{url}/authorize"),
            "token_endpoint": format!("{url}/token"),
            "jwks_uri": format!("{url}/keys"),
            "response_types_supported": ["code"],
            "subject_types_supported": ["public"],
            "id_token_signing_alg_values_supported": ["EdDSA"],
        });
        let keys = json!({ "keys": [key(1).as_verification_key()] });
        let app = Router::new()
            .route(
                "/.well-known/openid-configuration",
                get(|| async { Json(config) }),
            )
            .route("/keys", get(|| async { Json(keys) }))
            .route("/token", post(token))
            .with_state(provider.clone());
        tokio::spawn(async { axum::serve(listener, app).await });
        provider
    }
}

fn header<'a>(answer: &'a str, name: &str) -> Vec<&'a str> {
    answer
        .lines()
        .take_while(|line| !line.is_empty())
        .filter_map(|line| line.split_once(": "))
        .filter(|(n, _)| *n == name)
        .map(|(_, value)| value)
        .collect()
}

#[tokio::test]
async fn signs_in_with_openid_connect() {
    let provider = provider::start().await;
    let keys = tempfile::tempdir().unwrap();
    let text = |s: &str| s.to_string();
    let login = Login::new(
        &provider.url,
        text("agents"),
        text("agents-users"),
        text("groups"),
        &keys.path().join("key"),
        30,
    )
    .unwrap();
    let g = Gateway::start_with(true, Some(login));
    let get = async |path: &str, cookie: &str| {
        let head =
            format!("GET {path} HTTP/1.1\r\nX-Forwarded-Proto: https\r\nCookie: {cookie}{ALICE}");
        g.ask(&head, "").await
    };

    // Nothing without a session, whatever a client says it is
    let answer = get("/", "").await;
    assert_eq!(header(&answer, "location"), ["/auth/login"], "{answer}");
    for path in [
        "/v1/health",
        "/term/windows",
        "/index.html",
        "/auth/session",
        "/fonts",
        "/keys",
        "/fonts/bold",
    ] {
        let answer = get(path, "").await;
        assert!(answer.starts_with("HTTP/1.1 401"), "{path}: {answer}");
    }
    let head = format!("POST /v1/sessions/1/send HTTP/1.1{ALICE}{OURS}");
    assert!(g.ask(&head, "x").await.starts_with("HTTP/1.1 401"));
    let request = tungstenite::ClientRequestBuilder::new(
        "ws://agents.example.org/v1/events".parse().unwrap(),
    )
    .with_header("Origin", "https://agents.example.org")
    .with_header("Remote-User", "alice");
    let stream = UnixStream::connect(g.socket()).await.unwrap();
    assert!(
        tokio_tungstenite::client_async(request, stream)
            .await
            .is_err()
    );

    // Goes off to the provider, and comes back with a code
    let flow = async || {
        let answer = get("/auth/login", "").await;
        let to = header(&answer, "location")[0];
        let query = to
            .strip_prefix(&format!("{}/authorize?", provider.url))
            .unwrap();
        let asked: std::collections::HashMap<String, String> =
            openidconnect::url::form_urlencoded::parse(query.as_bytes())
                .into_owned()
                .collect();
        assert_eq!(
            asked["redirect_uri"],
            "https://agents.example.org/auth/callback"
        );
        assert_eq!(asked["code_challenge_method"], "S256");
        assert_eq!(asked["scope"], "openid profile groups");
        let state = asked["state"].clone();
        *provider.asked.lock().unwrap() = asked;
        let cookie = header(&answer, "set-cookie")[0];
        assert!(
            cookie.starts_with("__Host-") && cookie.contains("; HttpOnly"),
            "{cookie}"
        );
        assert!(cookie.ends_with("; Secure"), "{cookie}");
        (state, cookie.split_once(';').unwrap().0.to_string())
    };
    let signed_in = |answer: &str| {
        header(answer, "set-cookie")
            .iter()
            .any(|c| c.starts_with("__Host-tmux-harness-session="))
    };
    for wrong in [
        "issuer",
        "audience",
        "nonce",
        "expired",
        "signature",
        "user",
        "group",
    ] {
        let (state, cookie) = flow().await;
        let answer = get(
            &format!("/auth/callback?code={wrong}&state={state}"),
            &cookie,
        )
        .await;
        assert!(!signed_in(&answer), "{wrong}: {answer}");
        let status = if ["user", "group"].contains(&wrong) {
            "403"
        } else {
            "502"
        };
        assert!(
            answer.starts_with(&format!("HTTP/1.1 {status}")),
            "{wrong}: {answer}"
        );
    }
    let (state, cookie) = flow().await;
    for (state, cookie) in [("another", cookie.as_str()), (state.as_str(), "")] {
        let answer = get(&format!("/auth/callback?code=good&state={state}"), cookie).await;
        assert!(answer.starts_with("HTTP/1.1 400"), "{answer}");
    }
    let denied = format!("/auth/callback?error=access_denied&state={state}");
    assert!(get(&denied, &cookie).await.starts_with("HTTP/1.1 403"));

    let answer = get(&format!("/auth/callback?code=good&state={state}"), &cookie).await;
    assert!(signed_in(&answer), "{answer}");
    assert_eq!(header(&answer, "location"), ["/"]);
    let session = header(&answer, "set-cookie")[0].split_once(';').unwrap().0;
    assert!(get("/", session).await.starts_with("HTTP/1.1 200"));
    let answer = get("/v1/health", session).await;
    assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
    assert!(!answer.contains("tmux-harness-session"), "{answer}");
    assert!(
        get("/auth/session", session)
            .await
            .ends_with(r#"{"user":"alice"}"#)
    );
    // Signed in is not enough for a foreign page
    let head = format!(
        "POST /v1/sessions/1/send HTTP/1.1\r\nX-Forwarded-Proto: https\r\nCookie: {session}\r\nOrigin: https://evil.example"
    );
    assert!(g.ask(&head, "x").await.starts_with("HTTP/1.1 403"));

    let head = format!("POST /auth/logout HTTP/1.1\r\nX-Forwarded-Proto: https{OURS}");
    let answer = g.ask(&head, "").await;
    assert!(
        header(&answer, "set-cookie")[0].contains("=; Max-Age=0;"),
        "{answer}"
    );
}

#[tokio::test]
async fn reaches_other_hosts() {
    let g = Gateway::start(true);
    let get = async |path: &str| g.ask(&format!("GET {path} HTTP/1.1{ALICE}"), "").await;
    assert!(get("/hosts").await.ends_with(
        r#"{"here":"","hosts":[{"label":"","name":""},{"label":"other","name":"other"},{"label":"asleep","name":"asleep"}]}"#
    ));
    // Twice: the second one finds the connection open
    for _ in 0..2 {
        let answer = get("/h/other/v1/health").await;
        assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
    }
    let head = format!("POST /h/other/v1/sessions/%2512/send HTTP/1.1{ALICE}{OURS}");
    let answer = g.ask(&head, "hello").await;
    assert!(answer.ends_with("%12 hello"), "{answer}");

    let answer = get("/h/asleep/v1/health").await;
    assert!(answer.starts_with("HTTP/1.1 502"), "{answer}");
    assert!(answer.contains("host_unreachable"), "{answer}");
    assert!(answer.contains("No route to host"), "{answer}");

    // A WebSocket does not wait for it: the browser would hold back all others
    std::fs::write(g.dir.join("hang"), "").unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(3100)).await;
    let asked = std::time::Instant::now();
    let head = format!(
        "GET /h/asleep/v1/events HTTP/1.1{ALICE}{OURS}\r\nConnection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ=="
    );
    let answer = g.ask(&head, "").await;
    assert!(answer.starts_with("HTTP/1.1 502"), "{answer}");
    assert!(answer.contains("still connecting"), "{answer}");
    assert!(asked.elapsed().as_secs() < 5, "{:?}", asked.elapsed());

    // The same checks as here
    for path in [
        "/h/nowhere/v1/health",
        "/h/other/hosts",
        "/h/other/v1/panes/1/file",
    ] {
        let answer = get(path).await;
        assert!(answer.starts_with("HTTP/1.1 404"), "{path}: {answer}");
    }
    for path in ["/h/other/v1/health", "/h/nowhere/v1/health", "/hosts"] {
        let answer = g.ask(&format!("GET {path} HTTP/1.1"), "").await;
        assert!(answer.starts_with("HTTP/1.1 403"), "{path}: {answer}");
    }
    let head =
        format!("POST /h/other/v1/sessions/1/send HTTP/1.1{ALICE}\r\nOrigin: https://evil.example");
    assert!(g.ask(&head, "x").await.starts_with("HTTP/1.1 403"));

    let request = tungstenite::ClientRequestBuilder::new(
        "ws://agents.example.org/h/other/v1/events".parse().unwrap(),
    )
    .with_header("Origin", "https://agents.example.org")
    .with_header("Remote-User", "alice");
    let stream = UnixStream::connect(g.socket()).await.unwrap();
    let (mut socket, _) = tokio_tungstenite::client_async(request, stream)
        .await
        .unwrap();
    socket.send("hi".into()).await.unwrap();
    let answer = socket.next().await.unwrap().unwrap();
    assert_eq!(answer.into_text().unwrap().as_str(), "got hi");
}

/// Signed in through the provider, as a browser: the cookie of the session.
async fn session(g: &Gateway, provider: &provider::Provider) -> String {
    let get = async |path: &str, cookie: &str| {
        let head = format!("GET {path} HTTP/1.1\r\nX-Forwarded-Proto: https\r\nCookie: {cookie}");
        g.ask(&head, "").await
    };
    let (state, flow) = sent_off(provider, &get("/auth/login", "").await);
    let answer = get(&format!("/auth/callback?code=good&state={state}"), &flow).await;
    header(&answer, "set-cookie")[0]
        .split_once(';')
        .unwrap()
        .0
        .to_string()
}

/// What the provider was asked for, and the cookie of the sign-in.
fn sent_off(provider: &provider::Provider, answer: &str) -> (String, String) {
    let query = header(answer, "location")[0].split_once('?').unwrap().1;
    let asked: std::collections::HashMap<String, String> =
        openidconnect::url::form_urlencoded::parse(query.as_bytes())
            .into_owned()
            .collect();
    let state = asked["state"].clone();
    *provider.asked.lock().unwrap() = asked;
    let cookie = header(answer, "set-cookie")[0].split_once(';').unwrap().0;
    (state, cookie.into())
}

#[tokio::test]
async fn the_android_app_signs_in_through_the_browser() {
    use base64::Engine;
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;
    use sha2::{Digest, Sha256};

    let (g, provider, _keys) = with_login().await;
    let get = async |path: &str, cookie: &str| {
        let head = format!("GET {path} HTTP/1.1\r\nX-Forwarded-Proto: https\r\nCookie: {cookie}");
        g.ask(&head, "").await
    };
    let fetch = async |code: &str, verifier: &str, origin: &str| {
        let head = format!(
            "POST /auth/app/session HTTP/1.1\r\nX-Forwarded-Proto: https\r\nContent-Type: application/json{origin}"
        );
        let ask = serde_json::json!({ "code": code, "verifier": verifier });
        g.ask(&head, &ask.to_string()).await
    };
    let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest("secret"));
    let ask = format!("/auth/app?challenge={challenge}");
    for wrong in [
        "/auth/app",
        "/auth/app?challenge=x",
        &format!("{ask}x"),
        &format!("{ask}&app=evil"),
    ] {
        let answer = get(wrong, "").await;
        assert!(answer.starts_with("HTTP/1.1 400"), "{wrong}: {answer}");
    }

    // The same checks as in a browser
    for (wrong, status) in [("user", "403"), ("group", "403"), ("nonce", "502")] {
        let (state, cookie) = sent_off(&provider, &get(&ask, "").await);
        let answer = get(
            &format!("/auth/callback?code={wrong}&state={state}"),
            &cookie,
        )
        .await;
        assert!(
            answer.starts_with(&format!("HTTP/1.1 {status}")),
            "{answer}"
        );
        assert!(!answer.contains("tmuxharness:"), "{answer}");
    }

    // Also where the browser is signed in: a session makes no new one by itself
    let browser = session(&g, &provider).await;
    let (state, cookie) = sent_off(&provider, &get(&ask, &browser).await);
    let answer = get(&format!("/auth/callback?code=good&state={state}"), &cookie).await;
    assert!(answer.starts_with("HTTP/1.1 200"), "asks first: {answer}");
    let cookies = header(&answer, "set-cookie");
    assert!(
        cookies.iter().all(|c| c.contains("=; Max-Age=0;")),
        "the browser gets no session: {answer}"
    );
    let link = answer
        .split_once("dev.pschmitt.tmuxharness:/signed-in?code=")
        .unwrap();
    let code = link.1.split_once('"').unwrap().0;

    assert!(fetch(code, "secret", "").await.starts_with("HTTP/1.1 403"));
    let evil = "\r\nOrigin: https://evil.example";
    assert!(
        fetch(code, "secret", evil)
            .await
            .starts_with("HTTP/1.1 403")
    );
    for (code, verifier) in [(code, "guess"), (code, &challenge), ("x.y", "secret")] {
        let answer = fetch(code, verifier, OURS).await;
        assert!(answer.starts_with("HTTP/1.1 403"), "{answer}");
        assert!(header(&answer, "set-cookie").is_empty(), "{answer}");
    }
    // It is no session itself
    let as_session = format!("__Host-tmux-harness-session={code}");
    assert!(
        get("/v1/health", &as_session)
            .await
            .starts_with("HTTP/1.1 401")
    );

    let answer = fetch(code, "secret", OURS).await;
    assert!(answer.starts_with("HTTP/1.1 204"), "{answer}");
    let cookie = header(&answer, "set-cookie")[0];
    assert!(
        cookie.ends_with("; HttpOnly; SameSite=Lax; Secure"),
        "{cookie}"
    );
    let own = cookie.split_once(';').unwrap().0;
    assert_ne!(own, browser);
    assert!(get("/v1/health", own).await.starts_with("HTTP/1.1 200"));
    let again = fetch(code, "secret", OURS).await;
    assert!(again.starts_with("HTTP/1.1 403"), "works once: {again}");

    // TermuxPP shows the page too: its sign-in goes to its own address, and nowhere else
    let (state, cookie) = sent_off(&provider, &get(&format!("{ask}&app=termuxpp"), "").await);
    let answer = get(&format!("/auth/callback?code=good&state={state}"), &cookie).await;
    assert!(answer.contains("started this in TermuxPP."), "{answer}");
    assert!(!answer.contains("tmuxharness:"), "{answer}");
    let link = answer
        .split_once("\"dev.pschmitt.termux:/signed-in?code=")
        .unwrap();
    let code = link.1.split_once('"').unwrap().0;
    let answer = fetch(code, "secret", OURS).await;
    assert!(answer.starts_with("HTTP/1.1 204"), "{answer}");
}

#[tokio::test]
async fn the_android_app_signs_in_only_where_that_is_allowed() {
    let (login, _provider, _keys) = login().await;
    let g = Gateway::build_with(Some(daemon()), Some(login), None, false);
    let ask = format!("GET /auth/app?challenge={} HTTP/1.1", "A".repeat(43));
    let answer = g.ask(&ask, "").await;
    assert!(answer.starts_with("HTTP/1.1 404"), "{answer}");
    let head = format!("POST /auth/app/session HTTP/1.1\r\nContent-Type: application/json{OURS}");
    let answer = g.ask(&head, r#"{"code":"a.b","verifier":"c"}"#).await;
    assert!(answer.starts_with("HTTP/1.1 404"), "{answer}");
}

async fn with_login() -> (Gateway, Arc<provider::Provider>, tempfile::TempDir) {
    let (login, provider, keys) = login().await;
    (Gateway::start_with(true, Some(login)), provider, keys)
}

async fn login() -> (Arc<Login>, Arc<provider::Provider>, tempfile::TempDir) {
    let provider = provider::start().await;
    let keys = tempfile::tempdir().unwrap();
    let text = |s: &str| s.to_string();
    let key = keys.path().join("key");
    let login = Login::new(
        &provider.url,
        text("agents"),
        text("agents-users"),
        text("groups"),
        &key,
        30,
    );
    (login.unwrap(), provider, keys)
}

fn body(answer: &str) -> serde_json::Value {
    serde_json::from_str(answer.split_once("\r\n\r\n").unwrap().1).unwrap_or_default()
}

/// The token of an app that was let in, and its id.
async fn paired(g: &Gateway, cookie: &str) -> (String, String) {
    let head = format!(
        "POST /auth/apps/code HTTP/1.1\r\nX-Forwarded-Proto: https\r\nCookie: {cookie}{OURS}"
    );
    let code = body(&g.ask(&head, "").await)["code"]
        .as_str()
        .unwrap()
        .to_string();
    let ask = format!(r#"{{"code":"{code}","name":"my phone"}}"#);
    let head = "POST /app/v1/pair HTTP/1.1\r\nContent-Type: application/json";
    let answer = body(&g.ask(head, &ask).await);
    let again = g.ask(head, &ask).await;
    assert!(
        again.starts_with("HTTP/1.1 403"),
        "a code works once: {again}"
    );
    let text = |key: &str| answer[key].as_str().unwrap().to_string();
    (text("token"), text("id"))
}

#[tokio::test]
async fn an_app_signs_in_with_a_code_and_gets_the_api_only() {
    let (g, provider, _keys) = with_login().await;
    let head = format!("POST /auth/apps/code HTTP/1.1{OURS}");
    assert!(
        g.ask(&head, "").await.starts_with("HTTP/1.1 401"),
        "nobody is signed in"
    );
    let cookie = session(&g, &provider).await;
    let foreign = format!(
        "POST /auth/apps/code HTTP/1.1\r\nX-Forwarded-Proto: https\r\nCookie: {cookie}\r\nOrigin: https://evil.example"
    );
    assert!(g.ask(&foreign, "").await.starts_with("HTTP/1.1 403"));
    let (token, id) = paired(&g, &cookie).await;

    let ask = async |method: &str, path: &str, more: &str| {
        let head = format!("{method} {path} HTTP/1.1\r\nAuthorization: Bearer {token}{more}");
        g.ask(&head, "x").await
    };
    let about = body(&ask("GET", "/app/v1", "").await);
    assert_eq!(
        about["hosts"],
        serde_json::json!(["other", "asleep"]),
        "{about}"
    );
    assert_eq!(
        (&about["version"], &about["app"]),
        (&1.into(), &"my phone".into())
    );
    for (method, path) in [
        ("GET", "/v1/sessions"),
        ("GET", "/v1/health"),
        ("GET", "/h/other/v1/health"),
        ("POST", "/v1/sessions/1/send"),
    ] {
        let answer = ask(method, path, "").await;
        assert!(answer.starts_with("HTTP/1.1 200"), "{path}: {answer}");
        assert!(!answer.contains(&token), "{path}: the daemon gets no token");
    }
    let answer = ask("GET", "/v1/health", "\r\nAccept-Encoding: gzip").await;
    assert!(answer.contains("gzip"), "the daemon hears of it: {answer}");
    for (method, path) in [
        ("GET", "/"),
        ("GET", "/hosts"),
        ("GET", "/term/windows"),
        ("GET", "/auth/apps"),
        ("POST", "/auth/apps/code"),
        ("POST", "/v1/hook"),
        ("GET", "/h/unknown/v1/health"),
    ] {
        let answer = ask(method, path, "").await;
        assert!(answer.starts_with("HTTP/1.1 404"), "{path}: {answer}");
    }
    let upgrade = "\r\nUpgrade: websocket\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==";
    let answer = ask("GET", "/v1/events", upgrade).await;
    assert!(
        answer.starts_with("HTTP/1.1 404"),
        "not past the stream that ends with the token: {answer}"
    );

    // Neither a wrong token nor the lack of one falls back to the session
    for more in [
        "\r\nAuthorization: Bearer thw_wrong",
        "\r\nAuthorization: Basic x",
    ] {
        let head = format!(
            "GET /v1/health HTTP/1.1\r\nX-Forwarded-Proto: https\r\nCookie: {cookie}{more}"
        );
        assert!(g.ask(&head, "").await.starts_with("HTTP/1.1 401"), "{more}");
    }
    let head = format!("GET /app/v1 HTTP/1.1\r\nX-Forwarded-Proto: https\r\nCookie: {cookie}");
    assert!(g.ask(&head, "").await.starts_with("HTTP/1.1 401"));

    let head = format!("GET /auth/apps HTTP/1.1\r\nX-Forwarded-Proto: https\r\nCookie: {cookie}");
    let list = g.ask(&head, "").await;
    assert_eq!(body(&list)[0]["name"], "my phone");
    assert!(!list.contains("hash") && !list.contains(&token), "{list}");
    let head = format!(
        "POST /auth/apps/{id}/revoke HTTP/1.1\r\nX-Forwarded-Proto: https\r\nCookie: {cookie}{OURS}"
    );
    assert!(g.ask(&head, "").await.starts_with("HTTP/1.1 204"));
    assert!(
        ask("GET", "/v1/health", "")
            .await
            .starts_with("HTTP/1.1 401")
    );

    // An app can also end its own token
    let head = format!(
        "POST /auth/apps/code HTTP/1.1\r\nX-Forwarded-Proto: https\r\nCookie: {cookie}{OURS}"
    );
    let code = body(&g.ask(&head, "").await)["code"].clone();
    let pair = serde_json::json!({ "code": code, "name": "my phone" }).to_string();
    let head = "POST /app/v1/pair HTTP/1.1\r\nContent-Type: application/json";
    let token = body(&g.ask(head, &pair).await)["token"]
        .as_str()
        .unwrap()
        .to_string();
    for status in ["204", "401"] {
        let head = format!("POST /app/v1/unpair HTTP/1.1\r\nAuthorization: Bearer {token}");
        let answer = g.ask(&head, "").await;
        assert!(
            answer.starts_with(&format!("HTTP/1.1 {status}")),
            "{answer}"
        );
    }
}

/// The stream of an app, unpacked.
struct Listening {
    ws: tokio_tungstenite::WebSocketStream<UnixStream>,
    inflate: flate2::Decompress,
    bytes: usize,
}

impl Listening {
    async fn start(g: &Gateway, token: &str, query: &str) -> Self {
        let url = format!("ws://agents.example.org/app/v1/stream?deflate=1&{query}");
        let request = tungstenite::ClientRequestBuilder::new(url.parse().unwrap())
            .with_header("Authorization", format!("Bearer {token}"));
        let stream = UnixStream::connect(g.socket()).await.unwrap();
        let (ws, _) = tokio_tungstenite::client_async(request, stream)
            .await
            .unwrap();
        Self {
            ws,
            inflate: flate2::Decompress::new(false),
            bytes: 0,
        }
    }

    /// `None` once it has ended.
    async fn next(&mut self) -> Option<serde_json::Value> {
        let wait = std::time::Duration::from_secs(20);
        loop {
            match tokio::time::timeout(wait, self.ws.next())
                .await
                .expect("something is said")
            {
                Some(Ok(tungstenite::Message::Binary(data))) => {
                    self.bytes += data.len();
                    let mut out = Vec::with_capacity(1 << 16);
                    self.inflate
                        .decompress_vec(&data, &mut out, flate2::FlushDecompress::Sync)
                        .unwrap();
                    return Some(serde_json::from_slice(&out).unwrap());
                }
                Some(Ok(tungstenite::Message::Close(_)) | Err(_)) | None => return None,
                Some(Ok(_)) => {}
            }
        }
    }

    async fn until(&mut self, wanted: impl Fn(&serde_json::Value) -> bool) -> serde_json::Value {
        loop {
            let said = self.next().await.expect("the stream goes on");
            if wanted(&said) {
                return said;
            }
        }
    }

    async fn say(&mut self, what: serde_json::Value) {
        self.ws
            .send(tungstenite::Message::Text(what.to_string().into()))
            .await
            .unwrap();
    }
}

fn host<'a>(news: &'a serde_json::Value, name: &str) -> &'a serde_json::Value {
    let none = &serde_json::Value::Null;
    let hosts = news["hosts"].as_array();
    hosts
        .and_then(|all| all.iter().find(|h| h["host"] == name))
        .unwrap_or(none)
}

#[tokio::test]
async fn one_stream_carries_all_hosts_and_goes_on_where_it_was() {
    let (g, provider, _keys) = with_login().await;
    let cookie = session(&g, &provider).await;
    let (token, id) = paired(&g, &cookie).await;

    let mut app = Listening::start(&g, &token, "pace=0").await;
    let first = app.next().await.unwrap();
    assert!((0..3).all(|n| first["hosts"][n]["full"] == true), "{first}");
    assert_eq!(first["hosts"].as_array().unwrap().len(), 3, "{first}");
    let mut here = false;
    let mut there = false;
    let mut away = false;
    let mut last = first;
    while !(here && there && away) {
        last = app.next().await.unwrap();
        let two = |h: &serde_json::Value| h["sessions"][0]["set"]["title"] == "Two";
        here |= two(host(&last, ""));
        there |= two(host(&last, "other"));
        away |= host(&last, "asleep")["problem"] == "No route to host";
    }

    // Back from a tunnel: what it knows is not sent again
    drop(app);
    let at = last["at"].as_str().unwrap().to_string();
    let mut app = Listening::start(&g, &token, &format!("since={at}")).await;
    let back = app.next().await.unwrap();
    assert!(host(&back, "")["sessions"].is_null(), "{back}");
    assert!(app.bytes < 120, "{} bytes to come back", app.bytes);

    // One that is reached another way is left out until it is wanted again
    app.say(serde_json::json!({ "type": "skip", "hosts": ["other"] }))
        .await;
    app.say(serde_json::json!({ "type": "skip", "hosts": [""] }))
        .await;
    let again = app.until(|v| host(v, "other")["full"] == true).await;
    assert_eq!(
        host(&again, "other")["sessions"][0]["set"]["title"],
        "Two",
        "{again}"
    );
    let mut without = Listening::start(&g, &token, "skip=other,asleep").await;
    let some = without.next().await.unwrap();
    assert!(
        host(&some, "").is_object() && host(&some, "other").is_null(),
        "{some}"
    );
    drop(without);

    // An open conversation goes over the same line
    app.say(serde_json::json!({ "type": "open", "ch": 7, "path": "/h/other/v1/sessions/x/ws?deltas=1" })).await;
    app.say(serde_json::json!({ "type": "send", "ch": 7, "data": { "a": 1 } }))
        .await;
    // The stand-in answers with no JSON, so it is seen as it is
    let raw = loop {
        match app.ws.next().await.unwrap().unwrap() {
            tungstenite::Message::Binary(data) => {
                let mut out = Vec::with_capacity(1 << 16);
                app.inflate
                    .decompress_vec(&data, &mut out, flate2::FlushDecompress::Sync)
                    .unwrap();
                let text = String::from_utf8(out).unwrap();
                if text.starts_with(r#"{"ch":"#) {
                    break text;
                }
            }
            _ => continue,
        }
    };
    assert_eq!(raw, r#"{"ch":7,"data":got {"a":1}}"#);
    app.say(serde_json::json!({ "type": "close", "ch": 7 }))
        .await;
    for path in [
        "/v1/hook",
        "/v1/events",
        "/h/unknown/v1/sessions/x/ws",
        "/v1/sessions/x/messages",
        "http://evil.example/v1/sessions/x/ws",
    ] {
        app.say(serde_json::json!({ "type": "open", "ch": 1, "path": path }))
            .await;
        let answer = app.until(|v| v["ch"] == 1).await;
        assert_eq!(answer["closed"], "there is nothing to follow", "{path}");
    }
    app.say(serde_json::json!("what?")).await;
    app.until(|v| v["type"] == "error").await;

    let head = format!(
        "POST /auth/apps/{id}/revoke HTTP/1.1\r\nX-Forwarded-Proto: https\r\nCookie: {cookie}{OURS}"
    );
    assert!(g.ask(&head, "").await.starts_with("HTTP/1.1 204"));
    while app.next().await.is_some() {}
}

/// A daemon whose agent is at work, so that a move waits. The one named `ends`
/// is gone by the time it is asked again.
fn movable() -> Router {
    let ends = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let source = move |AxumPath(id): AxumPath<String>| {
        let ends = ends.clone();
        async move {
            let times = ends.fetch_add(
                usize::from(id == "claude:ends"),
                std::sync::atomic::Ordering::Relaxed,
            );
            if times > 0 {
                let body = r#"{"code":"broken","message":"it is not readable"}"#;
                return (axum::http::StatusCode::CONFLICT, body);
            }
            (
                axum::http::StatusCode::OK,
                r#"{"protocol":3,"host":"box","title":"Fix it","busy":"working","tasks":["cargo test"],"kind":"claude","agent":"claude","conversation":"a","cwd":"/w","bytes":5,"folders":[],"repo":null}"#,
            )
        }
    };
    daemon()
        .route("/v1/sessions/{id}/transfer", get(source))
        .route(
            "/v1/sessions/{id}/transfer/state",
            post(|| async { "null" }),
        )
        .route(
            "/v1/transfers/check",
            post(|| async {
                r#"{"protocol":3,"host":"far","agent":true,"open":false,"directory":true,"vacant":false,"commit":"same"}"#
            }),
        )
}

#[tokio::test]
async fn an_app_moves_a_conversation_and_hears_how_it_goes() {
    use serde_json::json;
    let (login, provider, _keys) = login().await;
    let g = Gateway::build(Some(movable()), Some(login), None);
    let cookie = session(&g, &provider).await;
    let (token, _) = paired(&g, &cookie).await;
    let ask = async |method: &str, path: &str, what: serde_json::Value| {
        let head = format!(
            "{method} {path} HTTP/1.1\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json"
        );
        g.ask(&head, &what.to_string()).await
    };

    // Without its token, or with another, there is nothing; also not for a page
    let signed = format!("\r\nX-Forwarded-Proto: https\r\nCookie: {cookie}{OURS}");
    for path in [
        "/app/v1/moves",
        "/app/v1/moves/plan",
        "/app/v1/moves/1/cancel",
        "/app/v1/moves/1/again",
        "/app/v1/moves/1/dismiss",
    ] {
        for who in [
            OURS,
            "\r\nAuthorization: Bearer thw_wrong",
            &signed,
            &format!("{signed}\r\nAuthorization: Bearer thw_wrong"),
        ] {
            let head = format!("POST {path} HTTP/1.1{who}\r\nContent-Type: application/json");
            let answer = g.ask(&head, "{}").await;
            assert!(answer.starts_with("HTTP/1.1 401"), "{path}{who}: {answer}");
        }
    }
    // And the page's own are not for an app
    for path in [
        "/moves",
        "/moves/plan",
        "/moves/1/cancel",
        "/moves/1/again",
        "/moves/1/dismiss",
        "/h/other/app/v1/moves",
    ] {
        let answer = ask("POST", path, json!({})).await;
        assert!(answer.starts_with("HTTP/1.1 404"), "{path}: {answer}");
    }

    let mut app = Listening::start(&g, &token, "pace=0").await;
    assert_eq!(app.next().await.unwrap()["moves"], json!([]));

    let mut wanted = json!({ "from": "", "to": "other", "session": "claude:a" });
    let plan = body(&ask("POST", "/app/v1/moves/plan", wanted.clone()).await);
    assert_eq!(
        (&plan["busy"], &plan["notes"][0]["code"]),
        (&json!("working"), &json!("tasks")),
        "{plan}"
    );
    let answer = ask("POST", "/app/v1/moves", wanted.clone()).await;
    assert!(answer.starts_with("HTTP/1.1 409"), "not agreed: {answer}");
    wanted["accepted"] = json!(["tasks"]);
    let it = body(&ask("POST", "/app/v1/moves", wanted.clone()).await);
    let id = it["id"].as_u64().unwrap();
    let news = app.until(|v| v["moves"][0].is_object()).await;
    let told = &news["moves"][0];
    assert_eq!(
        (&told["phase"], &told["to"], &told["title"]),
        (&json!("waiting"), &json!("other"), &json!("Fix it")),
        "{news}"
    );
    assert!(told.get("own").is_none(), "{news}");
    let answer = ask("POST", &format!("/app/v1/moves/{id}/dismiss"), json!({})).await;
    assert!(answer.starts_with("HTTP/1.1 409"), "it goes on: {answer}");
    let answer = ask("POST", &format!("/app/v1/moves/{id}/cancel"), json!({})).await;
    assert!(answer.starts_with("HTTP/1.1 204"), "{answer}");
    app.until(|v| v["moves"][0]["phase"] == "cancelled").await;

    // One that fails says why, until somebody has read it
    wanted["session"] = json!("claude:ends");
    let answer = ask("POST", "/app/v1/moves", wanted).await;
    assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
    let failed = |v: &serde_json::Value| {
        let all = v["moves"].as_array().into_iter().flatten();
        all.clone().find(|m| m["phase"] == "failed").cloned()
    };
    let news = app.until(|v| failed(v).is_some()).await;
    let it = failed(&news).unwrap();
    assert_eq!(it["message"], "It is not readable.");
    let mut later = Listening::start(&g, &token, "").await;
    assert!(failed(&later.next().await.unwrap()).is_some());
    let answer = ask(
        "POST",
        &format!("/app/v1/moves/{}/again", it["id"]),
        json!({}),
    )
    .await;
    assert!(
        answer.starts_with("HTTP/1.1 409") && answer.contains("not readable"),
        "{answer}"
    );
    let answer = ask(
        "POST",
        &format!("/app/v1/moves/{}/dismiss", it["id"]),
        json!({}),
    )
    .await;
    assert!(answer.starts_with("HTTP/1.1 204"), "{answer}");
    app.until(|v| v["moves"].is_array() && failed(v).is_none())
        .await;
}

/// A push service and the browser behind it.
mod browser {
    use super::*;
    use aes_gcm::aead::Aead;
    use aes_gcm::{Aes128Gcm, KeyInit, Nonce};
    use axum::extract::State;
    use axum::http::StatusCode;
    use base64::Engine;
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;
    use hkdf::Hkdf;
    use p256::elliptic_curve::sec1::ToSec1Point;
    use p256::{PublicKey, SecretKey};
    use sha2::Sha256;
    use tokio::sync::mpsc;

    const SECRET: [u8; 16] = [7; 16];

    pub struct Browser {
        pub url: String,
        key: SecretKey,
        arrived: mpsc::UnboundedReceiver<(HeaderMap, Bytes)>,
    }

    pub async fn start() -> Browser {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        let (tell, arrived) = mpsc::unbounded_channel();
        let take = |State(tell): State<mpsc::UnboundedSender<_>>,
                    headers: HeaderMap,
                    body: Bytes| async move {
            tell.send((headers, body)).unwrap();
            StatusCode::CREATED
        };
        let service = Router::new()
            .route("/ours", post(take))
            .route("/given-up", post(|| async { StatusCode::GONE }))
            .with_state(tell);
        tokio::spawn(async { axum::serve(listener, service).await });
        let key = SecretKey::from_slice(&[9; 32]).unwrap();
        Browser { url, key, arrived }
    }

    impl Browser {
        fn public(&self) -> Vec<u8> {
            self.key
                .public_key()
                .to_sec1_point(false)
                .as_bytes()
                .to_vec()
        }

        /// As a browser writes its subscription.
        pub fn subscription(&self, endpoint: &str) -> String {
            let keys = serde_json::json!({
                "p256dh": URL_SAFE_NO_PAD.encode(self.public()),
                "auth": URL_SAFE_NO_PAD.encode(SECRET),
            });
            serde_json::json!({ "endpoint": endpoint, "expirationTime": null, "keys": keys })
                .to_string()
        }

        /// The next message, and what it was sent with.
        pub async fn next(&mut self) -> Option<(HeaderMap, serde_json::Value)> {
            let wait = std::time::Duration::from_secs(3);
            let (headers, body) = tokio::time::timeout(wait, self.arrived.recv())
                .await
                .ok()??;
            let (salt, rest) = body.split_at(16);
            assert_eq!(rest[..5], [0, 0, 16, 0, 65]);
            let (sender, sealed) = rest[5..].split_at(65);
            let shared = self
                .key
                .diffie_hellman(&PublicKey::from_sec1_bytes(sender).unwrap());
            let (mut both, mut key, mut nonce) = ([0; 32], [0; 16], [0; 12]);
            let info = [b"WebPush: info\0".as_slice(), &self.public(), sender].concat();
            Hkdf::<Sha256>::new(Some(&SECRET), shared.raw_secret_bytes())
                .expand(&info, &mut both)
                .unwrap();
            let hkdf = Hkdf::<Sha256>::new(Some(salt), &both);
            hkdf.expand(b"Content-Encoding: aes128gcm\0", &mut key)
                .unwrap();
            hkdf.expand(b"Content-Encoding: nonce\0", &mut nonce)
                .unwrap();
            let open = Aes128Gcm::new_from_slice(&key)
                .unwrap()
                .decrypt(&Nonce::from(nonce), sealed)
                .unwrap();
            assert_eq!(open.len() % 256, 0, "its length says little");
            let end = open.iter().rposition(|byte| *byte == 2).unwrap();
            Some((headers, serde_json::from_slice(&open[..end]).unwrap()))
        }
    }
}

/// A daemon whose agent asks when `ask` says so.
fn asking(ask: tokio::sync::watch::Receiver<&'static str>) -> Router {
    daemon_with(move |ws: WebSocketUpgrade| {
        let mut ask = ask.clone();
        async move {
            ws.on_upgrade(|mut socket| async move {
                let session = |state: &str| {
                    let since = std::time::UNIX_EPOCH.elapsed().unwrap().as_secs();
                    serde_json::json!({
                        "id": "claude:a", "paneId": "%1", "state": state, "title": "Fix it", "since": since,
                        "dialog": (state == "waiting").then(|| serde_json::json!({
                            "id": "d1", "title": "Bash command", "question": "Do you want to proceed?", "detail": ["git push"],
                            "options": [{ "key": "1", "label": "Yes" }, { "key": "2", "label": "No" }],
                        })),
                    })
                };
                let first = session(*ask.borrow_and_update());
                let mut frame = serde_json::json!({ "type": "snapshot", "host": "box", "sessions": [first] });
                loop {
                    let sent = socket.send(Message::Text(frame.to_string().into())).await;
                    if sent.is_err() || ask.changed().await.is_err() {
                        return;
                    }
                    frame = serde_json::json!({ "type": "session.updated", "session": session(*ask.borrow_and_update()) });
                }
            })
        }
    })
}

#[tokio::test]
async fn a_browser_that_is_closed_is_told() {
    let (login, provider, _keys) = login().await;
    let mut browser = browser::start().await;
    let (state, states) = tokio::sync::watch::channel("waiting");
    let g = Gateway::build(Some(asking(states)), Some(login), Some(browser.url.clone()));
    let cookie = session(&g, &provider).await;
    let post = async |path: &str, body: &str| {
        let head = format!(
            "POST {path} HTTP/1.1\r\nX-Forwarded-Proto: https\r\nCookie: {cookie}{OURS}\r\nContent-Type: application/json"
        );
        g.ask(&head, body).await
    };
    let ours = browser.subscription(&format!("{}ours", browser.url));

    // Signed in and from our page only
    let head = format!("POST /push/subscribe HTTP/1.1{OURS}\r\nContent-Type: application/json");
    assert!(g.ask(&head, &ours).await.starts_with("HTTP/1.1 401"));
    assert!(
        g.ask("GET /push HTTP/1.1", "")
            .await
            .starts_with("HTTP/1.1 401")
    );
    let foreign = format!(
        "POST /push/subscribe HTTP/1.1\r\nX-Forwarded-Proto: https\r\nCookie: {cookie}\r\nOrigin: https://evil.example\r\nContent-Type: application/json"
    );
    assert!(g.ask(&foreign, &ours).await.starts_with("HTTP/1.1 403"));
    for elsewhere in ["http://127.0.0.1:1/x", "https://intranet.example/x"] {
        let answer = post("/push/subscribe", &browser.subscription(elsewhere)).await;
        assert!(answer.starts_with("HTTP/1.1 400"), "{answer}");
    }

    let head = format!("GET /push HTTP/1.1\r\nX-Forwarded-Proto: https\r\nCookie: {cookie}");
    let key = body(&g.ask(&head, "").await)["key"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(key.len(), 87, "an uncompressed point: {key}");
    let answer = post("/push/subscribe", &ours).await;
    assert!(answer.starts_with("HTTP/1.1 204"), "{answer}");
    let on_disk = || std::fs::read_to_string(g.dir.join("push.json")).unwrap();
    assert!(on_disk().contains("/ours"));

    // What asked before is no news
    tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
    let which = serde_json::json!({ "endpoint": format!("{}ours", browser.url) }).to_string();
    let answer = post("/push/test", &which).await;
    assert!(answer.starts_with("HTTP/1.1 204"), "{answer}");
    let (headers, said) = browser.next().await.unwrap();
    assert_eq!(said["test"], true, "{said}");
    assert_eq!(headers["content-encoding"], "aes128gcm");
    let signed = headers["authorization"].to_str().unwrap();
    assert!(signed.starts_with("vapid t=") && signed.ends_with(&format!("k={key}")));

    state.send_replace("working");
    tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
    state.send_replace("waiting");
    // The other host is this very daemon, so its agent asks too
    let mut both = [browser.next().await.unwrap(), browser.next().await.unwrap()];
    both.sort_by_key(|(_, said)| said["id"].to_string());
    let [(headers, said), (_, there)] = both;
    assert_eq!(there["id"], "other/claude:a", "{there}");
    assert_eq!(there["title"], "Fix it on other");
    assert_eq!(said["id"], "claude:a", "{said}");
    assert_eq!(said["title"], "Fix it");
    assert_eq!(said["dialog"], "d1");
    assert_eq!(said["verdicts"][0]["action"], "option:1");
    assert_eq!(
        (&headers["urgency"], &headers["ttl"]),
        (&"high".parse().unwrap(), &"86400".parse().unwrap())
    );
    assert_eq!(headers["topic"].len(), 32);

    // One the browser has given up is forgotten
    let gone = format!("{}given-up", browser.url);
    post("/push/subscribe", &browser.subscription(&gone)).await;
    let which = serde_json::json!({ "endpoint": gone }).to_string();
    let answer = post("/push/test", &which).await;
    assert!(answer.starts_with("HTTP/1.1 409"), "{answer}");
    assert!(!on_disk().contains("given-up"));

    // And all of a sign-in end with it
    post("/auth/logout", "").await;
    assert!(!on_disk().contains("/ours"));
    state.send_replace("working");
    tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
    state.send_replace("done");
    assert!(browser.next().await.is_none(), "signed out");
}

/// Two gateways under one address: `desk`, whose host has no name in the ids,
/// is the preferred one, and `build` the other. The daemons run on when a
/// gateway ends.
mod mesh {
    use super::*;
    use axum::http::StatusCode;
    use serde_json::{Value, json};
    use std::time::{Duration, Instant};
    use tmux_harness_web::peer::{Peer, SOCKET};

    struct Mesh {
        root: tempfile::TempDir,
        provider: Arc<provider::Provider>,
        keys: tempfile::TempDir,
        push: Option<String>,
    }

    impl Mesh {
        async fn new(push: Option<String>, daemon: impl Fn(&'static str) -> Router) -> Self {
            // The key is there before both, for reading alone
            let (_, provider, keys) = login().await;
            let key = keys.path().join("key");
            let only = std::os::unix::fs::PermissionsExt::from_mode(0o400);
            std::fs::set_permissions(&key, only).unwrap();
            let mesh = Self {
                root: tempfile::tempdir().unwrap(),
                provider,
                keys,
                push,
            };
            for name in ["desk", "build"] {
                std::fs::create_dir_all(mesh.at(name).join("tmux-harness")).unwrap();
                let socket = mesh.at(name).join("tmux-harness/default.sock");
                let listener = listen::bind(&socket).unwrap();
                let shelf = get(move || async move { name });
                let daemon = daemon(name).route("/v1/shelf", shelf);
                tokio::spawn(async { axum::serve(listener, daemon).await });
            }
            let script = format!(
                r#"case "$*" in *" -- desk"*) host=desk;; *" -- build"*) host=build;; *) host=asleep;; esac
export XDG_RUNTIME_DIR={}/$host
if [ $host = asleep ] || [ -e "$XDG_RUNTIME_DIR/off" ]; then echo "No route to host" >&2; exit 255; fi
while [ $# -gt 1 ]; do
  [ "$1" = -L ] && {{ case $2 in *:/run/*) ;; *) ln -s "${{2#*:}}" "${{2%%:*}}";; esac; exit; }}
  shift
done
exec sh -c "$1"
"#,
                mesh.root.path().display()
            );
            std::fs::write(mesh.root.path().join("ssh"), script).unwrap();
            mesh
        }

        fn at(&self, name: &str) -> PathBuf {
            self.root.path().join(name)
        }

        /// With the key of both, unless it has one of its own.
        fn login(&self, name: &str) -> Arc<Login> {
            let own = self.at(name).join("key");
            let key = if own.exists() {
                own
            } else {
                self.keys.path().join("key")
            };
            let text = |s: &str| s.to_string();
            Login::new(
                &self.provider.url,
                text("agents"),
                text("agents-users"),
                text("groups"),
                &key,
                30,
            )
            .unwrap()
        }

        fn start(&self, name: &'static str) -> Gateway {
            let dir = self.at(name);
            let daemon = dir.join("tmux-harness/default.sock");
            let script = self.root.path().join("ssh").display().to_string();
            let ssh = ["sh".to_string(), script];
            let (other, preferred) = match name {
                "desk" => ("build", true),
                _ => ("desk", false),
            };
            let remote = |name, peer| {
                Remote::with(name, &ssh, false, dir.clone(), Wants { peer, speech: None }).unwrap()
            };
            let runs = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
                .unwrap();
            let _in = runs.enter();
            let remotes = vec![remote(other, true), remote("asleep", false)];
            let run = dir.join("tmux-harness-web");
            std::fs::create_dir_all(&run).unwrap();
            let peer = Peer::new(preferred, run.join(SOCKET), remotes[0].clone());
            let push = self.push.clone();
            let config = Config {
                daemon,
                tmux: None,
                hosts: vec!["agents.example.org".into()],
                users: vec!["alice".into()],
                apps: Some(Apps::new(dir.join("apps.json")).unwrap()),
                login: Some(self.login(name)),
                app_sign_in: true,
                push: push
                    .is_some()
                    .then(|| Push::new(dir.join("push.json"), push).unwrap()),
                remotes,
                keys: None,
                moves: Some(dir.join("moves.json")),
                speech: None,
                name: Some(name.into()),
                unnamed: Some("desk".into()),
                looks: [("desk", "home"), ("asleep", "laptop")]
                    .map(|(host, icon)| {
                        let color = Some("#ff00af".into());
                        let icon = Some(icon.into());
                        (host.into(), looks::Look { color, icon })
                    })
                    .into(),
                peer: Some(peer),
                font: Vec::new(),
            };
            let listener = listen::bind(&dir.join("web.sock")).unwrap();
            runs.spawn(async { axum::serve(listener, router(config)).await });
            drop(_in);
            Gateway {
                dir,
                _keep: None,
                runs: Some(runs),
            }
        }
    }

    async fn with(g: &Gateway, token: &str, method: &str, path: &str, what: Value) -> String {
        let head = format!(
            "{method} {path} HTTP/1.1\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json"
        );
        g.ask(&head, &what.to_string()).await
    }

    async fn status(g: &Gateway, token: &str) -> u16 {
        let answer = with(g, token, "GET", "/app/v1", Value::Null).await;
        answer.split(' ').nth(1).unwrap().parse().unwrap()
    }

    /// Waits until the two know each other: only then an unknown token is refused.
    async fn joined(gateways: &[&Gateway]) {
        let end = Instant::now() + Duration::from_secs(30);
        for g in gateways {
            while status(g, "thw_unknown").await != 401 {
                assert!(Instant::now() < end, "they do not find each other");
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_host_has_one_name_on_both() {
        let mesh = Mesh::new(None, |_| daemon()).await;
        let (desk, build) = (mesh.start("desk"), mesh.start("build"));
        let cookie = session(&desk, &mesh.provider).await;
        let get = async |g: &Gateway, path: &str| {
            let head =
                format!("GET {path} HTTP/1.1\r\nX-Forwarded-Proto: https\r\nCookie: {cookie}");
            g.ask(&head, "").await
        };
        // Signed in on the one, and so on the other
        let hosts = body(&get(&build, "/hosts").await);
        assert_eq!(hosts["here"], "build", "{hosts}");
        assert_eq!(
            hosts["hosts"],
            json!([
                { "name": "build", "label": "build" },
                { "name": "", "label": "desk", "color": "#ff00af", "icon": "home" },
                { "name": "asleep", "label": "asleep", "color": "#ff00af", "icon": "laptop" },
            ]),
        );
        let hosts = body(&get(&desk, "/hosts").await);
        assert_eq!(
            (&hosts["here"], &hosts["hosts"][0]),
            (
                &json!(""),
                &json!({ "name": "", "label": "desk", "color": "#ff00af", "icon": "home" })
            ),
        );
        for g in [&desk, &build] {
            for (path, whose) in [
                ("/v1/shelf", "desk"),
                ("/h/desk/v1/shelf", "desk"),
                ("/h/build/v1/shelf", "build"),
            ] {
                let answer = get(g, path).await;
                assert!(
                    answer.ends_with(&format!("\r\n\r\n{whose}")),
                    "{path}: {answer}"
                );
            }
            let answer = get(g, "/h/nobody/v1/shelf").await;
            assert!(answer.starts_with("HTTP/1.1 404"), "{answer}");
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn an_app_can_go_to_the_other_one() {
        let mesh = Mesh::new(None, |_| daemon()).await;
        // Nothing is known of the other one yet: no answer that ends an app
        let build = mesh.start("build");
        assert_eq!(status(&build, "thw_unknown").await, 503);
        let answer = with(&build, "thw_unknown", "GET", "/app/v1", Value::Null).await;
        assert!(
            answer.contains("not_known_yet") && answer.contains("retry-after: 5"),
            "{answer}"
        );
        assert_eq!(status(&build, "no token of ours").await, 401);

        let mut desk = mesh.start("desk");
        joined(&[&desk, &build]).await;
        let cookie = session(&desk, &mesh.provider).await;
        let (token, id) = paired(&desk, &cookie).await;
        // At once: the first one may be gone now
        assert_eq!(status(&build, &token).await, 200);
        let (second, _) = paired(&build, &cookie).await;
        assert_eq!(status(&desk, &second).await, 200);

        let mut app = Listening::start(&desk, &token, "pace=0").await;
        let two = |v: &Value| host(v, "")["sessions"][0]["set"]["title"] == "Two";
        let last = app.until(two).await;
        assert_eq!(host(&last, "")["label"].as_str().unwrap_or("desk"), "desk");
        desk.stop();
        while app.next().await.is_some() {}

        // What it knows from the one counts for nothing on the other
        let at = last["at"].as_str().unwrap();
        let mut app = Listening::start(&build, &token, &format!("pace=0&since={at}")).await;
        let first = app.next().await.unwrap();
        for name in ["", "build", "asleep"] {
            assert_eq!(host(&first, name)["full"], true, "{first}");
            let label = if name.is_empty() { "desk" } else { name };
            assert_eq!(host(&first, name)["label"], label, "{first}");
        }
        app.until(two).await;

        assert_eq!(
            status(&build, "thw_unknown").await,
            503,
            "let in there, perhaps"
        );
        let head = format!(
            "POST /auth/apps/{id}/revoke HTTP/1.1\r\nX-Forwarded-Proto: https\r\nCookie: {cookie}{OURS}"
        );
        assert!(build.ask(&head, "").await.starts_with("HTTP/1.1 204"));
        assert_eq!(status(&build, &token).await, 401);
        while app.next().await.is_some() {}

        // The one that was away hears of it, and does not bring the app back
        let desk = mesh.start("desk");
        joined(&[&desk, &build]).await;
        for g in [&desk, &build] {
            assert_eq!(status(g, &token).await, 401);
            assert_eq!(status(g, &second).await, 200);
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn one_with_another_key_is_told_nothing() {
        let mesh = Mesh::new(None, |_| daemon()).await;
        std::fs::write(mesh.at("build").join("key"), [7; 32]).unwrap();
        let (desk, build) = (mesh.start("desk"), mesh.start("build"));
        let cookie = session(&desk, &mesh.provider).await;
        let (token, _) = paired(&desk, &cookie).await;
        // They have found each other by then
        tokio::time::sleep(Duration::from_secs(3)).await;
        assert_eq!(status(&desk, &token).await, 200);
        assert_eq!(status(&build, &token).await, 503);
        assert!(!mesh.at("build").join("apps.json").exists());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_host_that_was_never_reached_has_its_name() {
        let mesh = Mesh::new(None, |_| daemon()).await;
        std::fs::write(mesh.at("desk").join("off"), "").unwrap();
        // It was let in before
        let build = mesh.start("build");
        let cookie = session(&build, &mesh.provider).await;
        let (token, _) = paired(&build, &cookie).await;
        let mut app = Listening::start(&build, &token, "pace=0").await;
        let first = app.next().await.unwrap();
        assert_eq!(host(&first, "")["label"], "desk", "{first}");
        let off = |v: &Value| host(v, "")["problem"] == "No route to host";
        if !off(&first) {
            app.until(off).await;
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_move_is_known_to_both() {
        let mesh = Mesh::new(None, |_| movable()).await;
        let (mut desk, build) = (mesh.start("desk"), mesh.start("build"));
        joined(&[&desk, &build]).await;
        let cookie = session(&desk, &mesh.provider).await;
        let (token, _) = paired(&desk, &cookie).await;
        let begin = async |g: &Gateway, from: &str, to: &str, session: &str| {
            let wanted =
                json!({ "from": from, "to": to, "session": session, "accepted": ["tasks"] });
            with(g, &token, "POST", "/app/v1/moves", wanted).await
        };
        let act = async |g: &Gateway, id: &Value, what: &str| {
            let path = format!("/app/v1/moves/{id}/{what}");
            with(g, &token, "POST", &path, json!({})).await
        };
        let phase = |id: &Value, phase: &'static str| {
            let id = id.clone();
            move |v: &Value| {
                let mut all = v["moves"].as_array().into_iter().flatten();
                all.any(|m| m["id"] == id && m["phase"] == phase)
            }
        };
        let mut app = Listening::start(&build, &token, "pace=0").await;
        let one = body(&begin(&desk, "", "build", "claude:a").await)["id"].clone();
        app.until(phase(&one, "waiting")).await;
        let answer = begin(&build, "desk", "build", "claude:a").await;
        assert!(answer.contains("lready being moved"), "{answer}");
        let two = body(&begin(&build, "build", "", "claude:b").await)["id"].clone();
        let parity = |id: &Value| id.as_u64().unwrap() % 2;
        assert_eq!((parity(&one), parity(&two)), (0, 1));
        assert!(two.as_u64().unwrap() < 1 << 53);

        // Called off on the one that does not run it
        let answer = act(&build, &json!(12345), "cancel").await;
        assert!(answer.starts_with("HTTP/1.1 409"), "{answer}");
        let answer = act(&build, &one, "cancel").await;
        assert!(answer.starts_with("HTTP/1.1 204"), "{answer}");
        app.until(phase(&one, "cancelled")).await;
        assert!(
            act(&build, &one, "dismiss")
                .await
                .starts_with("HTTP/1.1 204")
        );
        let answer = act(&desk, &two, "cancel").await;
        assert!(answer.starts_with("HTTP/1.1 204"), "{answer}");

        // It is still told of while that one is away, which goes on once it is back
        let three = body(&begin(&desk, "", "build", "claude:a").await)["id"].clone();
        app.until(phase(&three, "waiting")).await;
        desk.stop();
        while status(&build, "thw_unknown").await != 503 {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let mut late = Listening::start(&build, &token, "").await;
        assert!(phase(&three, "waiting")(&late.next().await.unwrap()));
        let answer = act(&build, &three, "cancel").await;
        assert!(
            answer.starts_with("HTTP/1.1 409") && answer.contains("desk is handling this move"),
            "{answer}"
        );
        let desk = mesh.start("desk");
        joined(&[&desk, &build]).await;
        let answer = act(&build, &three, "cancel").await;
        assert!(answer.starts_with("HTTP/1.1 204"), "{answer}");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn one_of_them_sends_a_notification() {
        let mut browser = browser::start().await;
        let (state, states) = tokio::sync::watch::channel("working");
        let mesh = Mesh::new(Some(browser.url.clone()), |name| match name {
            "desk" => asking(states.clone()),
            _ => daemon_with(|_: WebSocketUpgrade| async {
                axum::response::IntoResponse::into_response(StatusCode::NOT_FOUND)
            }),
        })
        .await;
        let mut desk = mesh.start("desk");
        let cookie = session(&desk, &mesh.provider).await;
        let signed = format!("X-Forwarded-Proto: https\r\nCookie: {cookie}{OURS}");
        let key = async |g: &Gateway| {
            let answer = g.ask(&format!("GET /push HTTP/1.1\r\n{signed}"), "").await;
            body(&answer)["key"].clone()
        };
        let head =
            format!("POST /push/subscribe HTTP/1.1\r\n{signed}\r\nContent-Type: application/json");
        let ours = browser.subscription(&format!("{}ours", browser.url));
        assert!(desk.ask(&head, &ours).await.starts_with("HTTP/1.1 204"));

        let build = mesh.start("build");
        joined(&[&desk, &build]).await;
        assert_eq!(key(&desk).await, key(&build).await, "the browser knows it");
        let there = std::fs::read_to_string(mesh.at("build").join("push.json")).unwrap();
        assert!(there.contains("/ours"));
        let second = Duration::from_millis(1500);
        tokio::time::sleep(second).await;
        state.send_replace("waiting");
        let (_, said) = browser.next().await.expect("the preferred one rings");
        assert_eq!(said["id"], "claude:a");

        // The other one would have by now
        let end = Instant::now() + Duration::from_secs(23);
        while Instant::now() < end {
            assert!(browser.next().await.is_none(), "it rings twice");
        }

        state.send_replace("working");
        tokio::time::sleep(second).await;
        desk.stop();
        state.send_replace("waiting");
        let end = Instant::now() + Duration::from_secs(30);
        let said = loop {
            if let Some((_, said)) = browser.next().await {
                break said;
            }
            assert!(Instant::now() < end, "the notification is lost");
        };
        assert_eq!(
            said["id"], "claude:a",
            "as before, so it replaces the first"
        );

        // Signed out here, and so there
        let answer = build
            .ask(&format!("POST /auth/logout HTTP/1.1\r\n{signed}"), "")
            .await;
        assert!(!answer.starts_with("HTTP/1.1 4"), "{answer}");
        let desk = mesh.start("desk");
        joined(&[&desk, &build]).await;
        for name in ["desk", "build"] {
            let kept = std::fs::read_to_string(mesh.at(name).join("push.json")).unwrap();
            assert!(!kept.contains("/ours"), "{name}");
        }
    }
}
