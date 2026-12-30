//! The daemon connection: HTTP over the Unix socket for requests and a
//! WebSocket for `/v1/events`. Plain blocking I/O on threads; the picker has
//! no async runtime.

use std::io::{self, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::mpsc::Sender;
use std::time::Duration;

use serde_json::{Value, json};
use tungstenite::Message;

use super::state::{DaemonEvent, Session, parse_event};

const TIMEOUT: Duration = Duration::from_secs(5);

/// What the background threads tell the main loop.
pub enum Msg {
    Event(DaemonEvent),
    Connected,
    Disconnected,
    /// A `?summary=1` listing, for the snippets.
    Summary(Vec<Session>),
    /// The last reply of a session, by pane id.
    Preview {
        pane_id: String,
        text: String,
    },
    Status(String),
    /// The live screen of a pane (`capture-pane -e`), or why it failed.
    Screen {
        /// The session's `Session::key`.
        pane_id: String,
        screen: Result<String, String>,
    },
    /// The `@agent` option of the panes, by pane id.
    Variants(std::collections::HashMap<String, String>),
    /// What a remote host answered to the session listing.
    Host {
        name: String,
        result: Result<Vec<Session>, String>,
    },
}

#[derive(Clone)]
pub struct Client {
    pub socket: PathBuf,
}

/// Percent-encodes a path segment.
pub(crate) fn encode(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

fn decode_chunked(mut body: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    while let Some(nl) = body.windows(2).position(|w| w == b"\r\n") {
        let size = std::str::from_utf8(&body[..nl])
            .ok()
            .and_then(|s| usize::from_str_radix(s.split(';').next().unwrap_or("").trim(), 16).ok())
            .unwrap_or(0);
        body = &body[nl + 2..];
        if size == 0 || body.len() < size {
            break;
        }
        out.extend_from_slice(&body[..size]);
        body = body.get(size + 2..).unwrap_or(&[]);
    }
    out
}

/// Splits a raw HTTP/1.1 response into status and decoded body.
fn parse_response(raw: &[u8]) -> io::Result<(u16, Vec<u8>)> {
    let bad = || io::Error::new(io::ErrorKind::InvalidData, "bad HTTP response");
    let split = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or_else(bad)?;
    let head = String::from_utf8_lossy(&raw[..split]).to_lowercase();
    let status = head
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|s| s.parse().ok())
        .ok_or_else(bad)?;
    let body = &raw[split + 4..];
    let chunked = head.contains("transfer-encoding: chunked");
    Ok((
        status,
        if chunked {
            decode_chunked(body)
        } else {
            body.to_vec()
        },
    ))
}

impl Client {
    pub fn new(socket: PathBuf) -> Self {
        Self { socket }
    }

    fn connect(&self) -> io::Result<UnixStream> {
        let s = UnixStream::connect(&self.socket)?;
        s.set_read_timeout(Some(TIMEOUT))?;
        s.set_write_timeout(Some(TIMEOUT))?;
        Ok(s)
    }

    pub fn request(
        &self,
        method: &str,
        path: &str,
        body: Option<&Value>,
    ) -> io::Result<(u16, Vec<u8>)> {
        self.request_within(TIMEOUT, method, path, body)
    }

    /// For what takes the daemon a while.
    pub fn request_within(
        &self,
        limit: Duration,
        method: &str,
        path: &str,
        body: Option<&Value>,
    ) -> io::Result<(u16, Vec<u8>)> {
        let body = body.map(Value::to_string);
        let mut req = format!(
            "{method} {path} HTTP/1.1\r\nHost: tmux-harness\r\nConnection: close\r\nAccept: application/json\r\n"
        );
        if let Some(b) = &body {
            req.push_str(&format!(
                "Content-Type: application/json\r\nContent-Length: {}\r\n",
                b.len()
            ));
        }
        req.push_str("\r\n");
        req.push_str(body.as_deref().unwrap_or(""));
        let mut s = self.connect()?;
        s.set_read_timeout(Some(limit))?;
        s.write_all(req.as_bytes())?;
        let mut raw = Vec::new();
        s.read_to_end(&mut raw)?;
        parse_response(&raw)
    }

    pub(crate) fn get_json(&self, path: &str) -> Result<Value, String> {
        let (status, body) = self.request("GET", path, None).map_err(|e| e.to_string())?;
        if status != 200 {
            return Err(format!("daemon answered HTTP {status}"));
        }
        serde_json::from_slice(&body).map_err(|e| e.to_string())
    }

    pub fn health(&self) -> Result<(), String> {
        self.get_json("/v1/health").map(|_| ())
    }

    /// The sessions; with `summary` each carries its last reply snippet.
    pub fn status(&self) -> Result<Value, String> {
        self.get_json("/v1/status")
    }

    pub fn sessions(&self, summary: bool) -> Result<Vec<Session>, String> {
        let path = if summary {
            "/v1/sessions?summary=1"
        } else {
            "/v1/sessions"
        };
        let v = self.get_json(path)?;
        serde_json::from_value(v.get("sessions").cloned().unwrap_or(Value::Null))
            .map_err(|e| e.to_string())
    }

    /// The daemon's listing as it is, for `tmux-harness sessions --json`.
    pub fn sessions_raw(&self) -> Result<Value, String> {
        self.get_json("/v1/sessions?summary=1")
    }

    /// The text of the last assistant message, if any.
    pub fn last_reply(&self, id: &str) -> Result<Option<String>, String> {
        let v = self.get_json(&format!("/v1/sessions/{}/messages?limit=40", encode(id)))?;
        Ok(v.get("items")
            .and_then(Value::as_array)
            .and_then(|items| {
                items
                    .iter()
                    .rev()
                    .find(|i| i.get("kind").and_then(Value::as_str) == Some("assistant"))
            })
            .and_then(|i| i.get("markdown").and_then(Value::as_str))
            .map(str::to_string))
    }

    pub fn send(&self, id: &str, text: &str) -> Result<(), String> {
        let body = json!({ "text": text });
        let (status, resp) = self
            .request(
                "POST",
                &format!("/v1/sessions/{}/send", encode(id)),
                Some(&body),
            )
            .map_err(|e| e.to_string())?;
        match status {
            200..300 => Ok(()),
            _ => {
                let detail = String::from_utf8_lossy(&resp);
                Err(format!("send failed (HTTP {status}): {}", detail.trim()))
            }
        }
    }

    /// Answers an approval, dialog or quick option (`option:N`, `approve`, ...).
    pub fn respond(
        &self,
        id: &str,
        action: &str,
        text: Option<&str>,
        dialog: Option<&str>,
    ) -> Result<(), String> {
        let body = json!({ "action": action, "text": text, "dialogId": dialog });
        let (status, resp) = self
            .request(
                "POST",
                &format!("/v1/sessions/{}/respond", encode(id)),
                Some(&body),
            )
            .map_err(|e| e.to_string())?;
        match status {
            200..300 => Ok(()),
            _ => Err(format!(
                "respond failed (HTTP {status}): {}",
                String::from_utf8_lossy(&resp).trim()
            )),
        }
    }

    /// Follows `/v1/events` until the receiver is gone, reconnecting after
    /// errors. Reports [`Msg::Connected`] and [`Msg::Disconnected`].
    pub fn watch(&self, tx: &Sender<Msg>) {
        loop {
            if let Ok(stream) = UnixStream::connect(&self.socket)
                && let Ok((mut ws, _)) = tungstenite::client("ws://localhost/v1/events", stream)
            {
                if tx.send(Msg::Connected).is_err() {
                    return;
                }
                loop {
                    match ws.read() {
                        Ok(Message::Text(t)) => {
                            if let Some(ev) = parse_event(t.as_str())
                                && tx.send(Msg::Event(ev)).is_err()
                            {
                                return;
                            }
                        }
                        Ok(Message::Close(_)) | Err(_) => break,
                        Ok(_) => {}
                    }
                }
            }
            if tx.send(Msg::Disconnected).is_err() {
                return;
            }
            std::thread::sleep(Duration::from_secs(1));
        }
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use std::os::unix::net::UnixListener;
    use std::sync::mpsc;

    pub const SESSIONS: &str = r#"{"host":"h","sessions":[{"id":"s1","agent":"claude","tmuxSession":"main","windowId":"@1","windowIndex":1,"windowName":"w","paneId":"%1","cwd":"/x/y","state":"waiting","since":5,"transcriptPath":"","lastSnippet":"hello"}]}"#;

    fn read_request(s: &mut UnixStream) -> String {
        let mut buf = Vec::new();
        let mut chunk = [0u8; 4096];
        loop {
            let n = s.read(&mut chunk).unwrap();
            buf.extend_from_slice(&chunk[..n]);
            let text = String::from_utf8_lossy(&buf).into_owned();
            if let Some((head, body)) = text.split_once("\r\n\r\n") {
                let len: usize = head
                    .lines()
                    .find_map(|l| l.strip_prefix("Content-Length: "))
                    .map_or(0, |v| v.parse().unwrap());
                if body.len() >= len {
                    return text;
                }
            }
            if n == 0 {
                return text;
            }
        }
    }

    /// A stream that replays already-read bytes before reading the socket.
    struct Prefixed {
        head: io::Cursor<Vec<u8>>,
        stream: UnixStream,
    }

    impl Read for Prefixed {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            match self.head.read(buf)? {
                0 => self.stream.read(buf),
                n => Ok(n),
            }
        }
    }

    impl Write for Prefixed {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.stream.write(buf)
        }
        fn flush(&mut self) -> io::Result<()> {
            self.stream.flush()
        }
    }

    /// A fake daemon: HTTP routes by request line, the WebSocket on
    /// `/v1/events` with one snapshot and one removal.
    pub fn fake_daemon(dir: &std::path::Path) -> (PathBuf, std::thread::JoinHandle<Vec<String>>) {
        let sock = dir.join("fake.sock");
        let listener = UnixListener::bind(&sock).unwrap();
        let handle = std::thread::spawn(move || {
            let mut seen = Vec::new();
            for _ in 0..8 {
                let Ok((mut s, _)) = listener.accept() else {
                    break;
                };
                let req = read_request(&mut s);
                if req.starts_with("GET /v1/events") {
                    let stream = Prefixed {
                        head: io::Cursor::new(req.into_bytes()),
                        stream: s,
                    };
                    let mut ws = tungstenite::accept(stream).unwrap();
                    ws.send(Message::text(format!(
                        r#"{{"type":"snapshot","host":"h","sessions":{}}}"#,
                        serde_json::to_string(
                            &serde_json::from_str::<Value>(SESSIONS).unwrap()["sessions"]
                        )
                        .unwrap()
                    )))
                    .unwrap();
                    ws.send(Message::text(r#"{"type":"hook","paneId":"%1","event":{}}"#))
                        .unwrap();
                    ws.send(Message::text(
                        r#"{"type":"session.removed","id":"s1","paneId":"%1"}"#,
                    ))
                    .unwrap();
                    let _ = ws.read();
                    seen.push("events".into());
                    continue;
                }
                let line = req.lines().next().unwrap().to_string();
                let (status, body) = if line.starts_with("GET /v1/health") {
                    ("200 OK", r#"{"ok":true}"#.to_string())
                } else if line.starts_with("GET /v1/sessions?summary=1") {
                    ("200 OK", SESSIONS.to_string())
                } else if line.contains("/messages") {
                    (
                        "200 OK",
                        r#"{"items":[{"kind":"user","id":"1","text":"q"},{"kind":"assistant","id":"2","markdown":"first"},{"kind":"assistant","id":"3","markdown":"the last\nreply"},{"kind":"tool_call","id":"4"}]}"#.into(),
                    )
                } else if line.starts_with("POST /v1/sessions/s1/send") {
                    let b = req.split_once("\r\n\r\n").unwrap().1;
                    seen.push(format!("send {b}"));
                    ("204 No Content", String::new())
                } else {
                    ("404 Not Found", "nope".into())
                };
                let resp = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                s.write_all(resp.as_bytes()).unwrap();
            }
            seen
        });
        (sock, handle)
    }

    pub fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("tmuxh-pick-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn talks_to_the_daemon() {
        let dir = scratch("client");
        let (sock, daemon) = fake_daemon(&dir);
        let c = Client::new(sock);
        c.health().unwrap();
        let list = c.sessions(true).unwrap();
        assert_eq!(list[0].last_snippet.as_deref(), Some("hello"));
        assert_eq!(
            c.last_reply("s1").unwrap().as_deref(),
            Some("the last\nreply")
        );
        c.send("s1", "do it").unwrap();
        assert!(c.request("GET", "/nope", None).unwrap().0 == 404);

        let (tx, rx) = mpsc::channel();
        let c2 = c.clone();
        std::thread::spawn(move || c2.watch(&tx));
        let mut got = Vec::new();
        while got.len() < 3 {
            match rx.recv_timeout(Duration::from_secs(5)).unwrap() {
                Msg::Connected => got.push("connected".to_string()),
                Msg::Event(DaemonEvent::Snapshot(l)) => got.push(format!("snapshot {}", l.len())),
                Msg::Event(DaemonEvent::Removed { pane_id }) => {
                    got.push(format!("removed {pane_id}"))
                }
                _ => {}
            }
        }
        assert_eq!(got, ["connected", "snapshot 1", "removed %1"]);
        drop(rx);
        let _ = std::fs::remove_dir_all(&dir);
        drop(daemon);
    }

    #[test]
    fn decodes_chunked_and_encodes() {
        let raw = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhello\r\n3\r\n yo\r\n0\r\n\r\n";
        assert_eq!(parse_response(raw).unwrap(), (200, b"hello yo".to_vec()));
        assert_eq!(encode("a%1/b"), "a%251%2Fb");
    }

    #[test]
    fn missing_daemon_is_an_error() {
        let c = Client::new(scratch("none").join("x.sock"));
        assert!(c.health().is_err());
    }
}
