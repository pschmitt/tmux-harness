//! The chat WebSocket over a real Unix socket, two clients on one session.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::extract::ws::WebSocketUpgrade;
use axum::extract::{Query, State};
use axum::response::Response;
use axum::routing::get;
use futures_util::StreamExt;
use serde::Deserialize;
use serde_json::Value;
use tokio::net::{UnixListener, UnixStream};
use tokio_tungstenite::tungstenite::Message;

use crate::followers::{Followers, PaneWatchers, isolate_tmux};
use crate::hub::Hub;
use crate::images::ImageStore;
use crate::model::{AgentKind, SessionInfo};
use crate::server::{AppState, UsageCache, serve_ws};

#[derive(Deserialize)]
struct Offset {
    offset: Option<u64>,
    #[serde(default)]
    deflate: bool,
}

async fn ws_route(
    ws: WebSocketUpgrade,
    State((state, session)): State<(AppState, SessionInfo)>,
    Query(q): Query<Offset>,
) -> Response {
    serve_ws(ws, state, session, q.offset.unwrap_or(0), q.deflate)
}

fn user_line(text: &str) -> String {
    format!("{{\"type\":\"user\",\"message\":{{\"content\":\"{text}\"}}}}\n")
}

fn append(path: &Path, text: &str) {
    use std::io::Write;
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .unwrap();
    f.write_all(text.as_bytes()).unwrap();
}

type Client = tokio_tungstenite::WebSocketStream<UnixStream>;

async fn connect(sock: &Path, query: &str) -> Client {
    let stream = UnixStream::connect(sock).await.unwrap();
    let url = format!("ws://localhost/v1/sessions/s1/ws{query}");
    tokio_tungstenite::client_async(url, stream)
        .await
        .unwrap()
        .0
}

/// The next JSON text frame, skipping pings.
async fn frame(client: &mut Client, within: Duration) -> Option<Value> {
    tokio::time::timeout(within, async {
        loop {
            match client.next().await? {
                Ok(Message::Text(t)) => return serde_json::from_str(&t).ok(),
                Ok(_) => continue,
                Err(_) => return None,
            }
        }
    })
    .await
    .ok()
    .flatten()
}

async fn until_ready(client: &mut Client) -> Vec<Value> {
    let mut items = Vec::new();
    loop {
        let f = frame(client, Duration::from_secs(5)).await.expect("ready");
        match f["type"].as_str() {
            Some("ready") => return items,
            Some("item") => items.push(f),
            _ => {}
        }
    }
}

async fn next_item(client: &mut Client) -> Value {
    loop {
        let f = frame(client, Duration::from_secs(5)).await.expect("item");
        if f["type"] == "item" {
            return f;
        }
    }
}

#[tokio::test]
async fn two_clients_get_each_appended_item_once() {
    isolate_tmux();
    let dir = tempfile::tempdir().unwrap();
    let transcript = dir.path().join("t.jsonl");
    append(&transcript, &user_line("one"));

    let images = ImageStore::new(dir.path().join("images"));
    let hub = Arc::new(Hub::new());
    let state = AppState {
        host: "test".into(),
        images: images.clone(),
        usage_cache: Arc::new(std::sync::Mutex::new(UsageCache::default())),
        followers: Followers::new(images.clone()),
        panes: PaneWatchers::new(images, hub.clone()),
        hub,
    };
    let session = SessionInfo {
        id: "claude:s1".into(),
        agent: AgentKind::Claude,
        tmux_session: "test".into(),
        tmux_session_name: "test".into(),
        window_id: "@0".into(),
        window_index: 0,
        window_name: "claude".into(),
        pane_id: "%0".into(),
        cwd: "/".into(),
        state: None,
        since: None,
        prompt: None,
        transcript_path: transcript.to_string_lossy().into_owned(),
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
    let sock = dir.path().join("h.sock");
    let listener = UnixListener::bind(&sock).unwrap();
    let app = Router::new()
        .route("/v1/sessions/{id}/ws", get(ws_route))
        .with_state((state, session));
    tokio::spawn(async move { axum::serve(listener, app).await });

    let mut a = connect(&sock, "").await;
    let mut b = connect(&sock, "").await;
    for client in [&mut a, &mut b] {
        let replay = until_ready(client).await;
        assert_eq!(replay.len(), 1);
        assert_eq!(replay[0]["item"]["text"], "one");
    }

    append(&transcript, &user_line("two"));
    let (fa, fb) = (next_item(&mut a).await, next_item(&mut b).await);
    for f in [&fa, &fb] {
        assert_eq!(f["item"]["text"], "two");
        assert_eq!(
            f["byteOffset"],
            (user_line("one").len() + user_line("two").len()) as u64
        );
    }

    // Exactly once: nothing more arrives for either of them.
    for client in [&mut a, &mut b] {
        while let Some(f) = frame(client, Duration::from_millis(600)).await {
            assert_ne!(f["type"], "item", "duplicate item: {f}");
        }
    }

    // A reconnect with the last offset gets nothing replayed, one with an
    // older offset gets exactly what came after it.
    let end = fa["byteOffset"].as_u64().unwrap();
    let mut c = connect(&sock, &format!("?offset={end}")).await;
    assert!(until_ready(&mut c).await.is_empty());
    let mut d = connect(&sock, &format!("?offset={}", user_line("one").len())).await;
    let replay = until_ready(&mut d).await;
    assert_eq!(replay.len(), 1);
    assert_eq!(replay[0]["item"]["text"], "two");

    // Compressed: the same frames, each message readable once it is there
    let mut e = connect(&sock, "?deflate=true").await;
    let mut inflate = flate2::Decompress::new(false);
    let (mut texts, mut ready) = (Vec::new(), false);
    while !ready || texts.len() < 3 {
        let message = tokio::time::timeout(Duration::from_secs(5), e.next()).await;
        let data = match message.expect("a frame").unwrap().unwrap() {
            Message::Binary(data) => data,
            Message::Text(text) => panic!("not compressed: {text}"),
            _ => continue,
        };
        let mut out = Vec::with_capacity(64 << 10);
        inflate
            .decompress_vec(&data, &mut out, flate2::FlushDecompress::Sync)
            .unwrap();
        assert_eq!(out.pop(), Some(b'\n'));
        let f: Value = serde_json::from_slice(&out).unwrap();
        if f["type"] == "item" {
            texts.push(f["item"]["text"].as_str().unwrap().to_string());
        }
        if f["type"] == "ready" {
            ready = true;
            append(&transcript, &user_line("three"));
        }
    }
    assert_eq!(texts, ["one", "two", "three"]);
}
