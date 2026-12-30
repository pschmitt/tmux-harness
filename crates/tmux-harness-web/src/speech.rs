//! Dictation: audio from the page goes to a program that turns it into text,
//! `tmux-harness-speech` or another one, over its Unix socket here or on a
//! remote. See `docs/speech.md`, also for what goes over both.
//!
//! What is said goes through and is kept nowhere, the log included.

use std::path::PathBuf;
use std::str::FromStr;
use std::sync::Arc;
use std::time::Duration;

use axum::extract::State;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use futures_util::{SinkExt, StreamExt};
use serde_json::json;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio::sync::Semaphore;
use tokio::time::timeout;

use crate::Config;
use crate::remote::Remote;

/// Dictations at the same time.
const MOST: usize = 4;
/// Half a second of audio is 16 KiB.
const MAX_MESSAGE: usize = 64 << 10;
/// Ten minutes of 16-bit samples, 16,000 a second.
const MAX_AUDIO: usize = 10 * 60 * 16_000 * 2;
/// A line of the program's: a sentence.
const MAX_LINE: u64 = 64 << 10;
/// For the program to say that it is there.
const READY: Duration = Duration::from_secs(5);
/// Without a word from the page, which sends silence too.
const SILENCE: Duration = Duration::from_secs(20);
/// After the last sound, for the last words.
const LAST: Duration = Duration::from_secs(30);

/// Where the program listens: `PATH`, or `NAME:PATH` on a remote.
#[derive(Clone, Debug, PartialEq)]
pub struct Source {
    pub host: Option<String>,
    pub path: PathBuf,
}

impl FromStr for Source {
    type Err = String;

    fn from_str(spec: &str) -> Result<Self, String> {
        let (host, path) = match spec.split_once(':') {
            Some((host, path)) if !host.contains('/') => (Some(host.to_string()), path),
            _ => (None, spec),
        };
        // ssh takes the path of a remote as it is, and splits at colons
        if !path.starts_with('/') || host.is_some() && path.contains(':') {
            return Err("not [NAME:]/PATH".into());
        }
        Ok(Self {
            host,
            path: path.into(),
        })
    }
}

pub struct Speech {
    /// Where to reach it from here.
    socket: PathBuf,
    /// Whose connection leads there.
    remote: Option<Arc<Remote>>,
    free: Semaphore,
}

impl Speech {
    pub fn new(socket: PathBuf, remote: Option<Arc<Remote>>) -> Arc<Self> {
        Arc::new(Self {
            socket,
            remote,
            free: Semaphore::new(MOST),
        })
    }
}

/// `/speech/ws`: a first text message with what is asked for, then audio, then
/// `stop`. Answers are the program's lines, one a message.
pub async fn open(State(config): State<Arc<Config>>, ws: WebSocketUpgrade) -> Response {
    let Some(speech) = config.speech.clone() else {
        return StatusCode::NOT_FOUND.into_response();
    };
    ws.max_message_size(MAX_MESSAGE)
        .on_upgrade(move |mut socket| async move {
            if let Err(code) = dictate(&speech, &mut socket).await {
                tracing::info!(code, "dictation ended");
                let error = json!({ "type": "error", "code": code });
                let _ = socket.send(Message::Text(error.to_string().into())).await;
            }
            let _ = timeout(READY, socket.close()).await;
        })
}

/// The error is a code for the page.
async fn dictate(speech: &Speech, socket: &mut WebSocket) -> Result<(), &'static str> {
    let Ok(_place) = speech.free.try_acquire() else {
        return Err("busy");
    };
    let ask = match timeout(READY, socket.recv()).await {
        Ok(Some(Ok(Message::Text(ask)))) => ask,
        _ => return Err("bad_request"),
    };
    // One line, whatever the page has sent
    let ask: serde_json::Value = serde_json::from_str(&ask).map_err(|_| "bad_request")?;

    let _lease = match &speech.remote {
        Some(remote) => Some(remote.ready().await.map_err(|_| "unavailable")?),
        None => None,
    };
    let stream = UnixStream::connect(&speech.socket).await;
    let (from, mut to) = stream.map_err(|_| "unavailable")?.into_split();
    let line = format!("{ask}\n");
    to.write_all(line.as_bytes())
        .await
        .map_err(|_| "unavailable")?;
    let mut from = BufReader::new(from);
    // Through ssh the connection opens also when nobody listens over there
    let first = timeout(READY, answer(&mut from)).await;
    let first = first.ok().flatten().ok_or("unavailable")?;

    let (mut page, mut said) = socket.split();
    page.send(Message::Text(first.into()))
        .await
        .map_err(|_| "gone")?;

    let up = async {
        let mut left = MAX_AUDIO;
        loop {
            match timeout(SILENCE, said.next()).await {
                Ok(Some(Ok(Message::Binary(audio)))) => {
                    let Some(rest) = left.checked_sub(audio.len()) else {
                        break;
                    };
                    left = rest;
                    if to.write_all(&audio).await.is_err() {
                        // Why, the other half hears
                        return std::future::pending().await;
                    }
                }
                Ok(Some(Ok(Message::Text(_)))) => break,
                Ok(Some(Ok(Message::Ping(_) | Message::Pong(_)))) => {}
                // Gone: nobody waits for the last words
                Ok(Some(Ok(Message::Close(_)) | Err(_)) | None) => return Err("gone"),
                Err(_) => return Err("silent"),
            }
        }
        // The end of the audio; what was said last is still to come
        let _ = to.shutdown().await;
        tokio::time::sleep(LAST).await;
        Err("unavailable")
    };
    let down = async {
        while let Some(line) = answer(&mut from).await {
            let said: serde_json::Value = serde_json::from_str(&line).unwrap_or_default();
            let done = said["type"] == "end";
            if page.send(Message::Text(line.into())).await.is_err() {
                return Err("gone");
            }
            if done {
                return Ok(());
            }
        }
        Err("unavailable")
    };
    tokio::select! {
        end = down => end,
        end = up => end,
    }
}

async fn answer(from: &mut (impl AsyncBufReadExt + Unpin)) -> Option<String> {
    let mut line = String::new();
    let read = from.take(MAX_LINE).read_line(&mut line).await;
    (read.is_ok() && line.ends_with('\n')).then(|| line.trim_end().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sources() {
        let source = |spec: &str| Source::from_str(spec).ok();
        let at = |host: Option<&str>, path: &str| {
            Some(Source {
                host: host.map(Into::into),
                path: path.into(),
            })
        };
        assert_eq!(source("/run/s.sock"), at(None, "/run/s.sock"));
        assert_eq!(source("/run/a:b"), at(None, "/run/a:b"));
        assert_eq!(source("big:/run/s.sock"), at(Some("big"), "/run/s.sock"));
        for bad in ["", "s.sock", "big:s.sock", "big:/run/a:b"] {
            assert_eq!(source(bad), None, "{bad}");
        }
    }
}
