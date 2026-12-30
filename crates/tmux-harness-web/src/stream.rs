//! `GET /app/v1/stream`: the one connection of an app. What the hosts show,
//! and what of a conversation is open, go over it in one compressed stream.
//! See `docs/app-api.md`.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use axum::body::Bytes;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Extension, Query, State};
use axum::http::{Method, Uri};
use axum::response::Response;
use flate2::{Compress, Compression, FlushCompress};
use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio::time::{Instant, sleep_until, timeout};
use tokio_tungstenite::tungstenite;

use crate::Config;
use crate::apps::App;
use crate::feed::{Feed, connect};
use crate::proxy;
use crate::transfer::Moves;
use crate::world::World;

/// A bad line may stall; one that is gone does not come back.
const STALLED: Duration = Duration::from_secs(30);
const MAX_CHANNELS: usize = 8;
/// What an app may say at once. A prompt is far shorter.
const MAX_MESSAGE: usize = 1 << 20;
/// Changes that come together go together, also those that cannot wait.
const TOGETHER: Duration = Duration::from_millis(100);

#[derive(Deserialize)]
pub struct Ask {
    /// The last `at` the app has; it gets what is new since then.
    #[serde(default)]
    since: String,
    /// `1`: binary messages, together one raw deflate stream.
    #[serde(default)]
    deflate: String,
    /// Hosts the app reaches another way, with commas between them.
    skip: Option<String>,
    #[serde(flatten)]
    rhythm: Rhythm,
}

/// How often the app wants to be woken.
#[derive(Deserialize, Clone, Copy)]
struct Rhythm {
    /// Changes nobody waits for come at most this often, in seconds.
    #[serde(default = "pace", deserialize_with = "seconds")]
    pace: u64,
    /// A line without traffic is tried this often.
    #[serde(default = "ping", deserialize_with = "seconds")]
    ping: u64,
    /// Sessions with `step` and `lastWords`, which change with every tool call.
    #[serde(default, deserialize_with = "wanted")]
    steps: bool,
}

fn pace() -> u64 {
    1
}
fn ping() -> u64 {
    45
}

/// From a query, where all is text, or from JSON.
fn seconds<'de, D: serde::Deserializer<'de>>(from: D) -> Result<u64, D::Error> {
    let value = Value::deserialize(from)?;
    value
        .as_u64()
        .or_else(|| value.as_str()?.parse().ok())
        .ok_or_else(|| serde::de::Error::custom("not a number of seconds"))
}

/// `1` from a query, or true.
fn wanted<'de, D: serde::Deserializer<'de>>(from: D) -> Result<bool, D::Error> {
    let value = Value::deserialize(from)?;
    Ok(value == true || value == 1 || value == "1")
}

impl Rhythm {
    fn pace(&self) -> Duration {
        Duration::from_secs(self.pace.min(3600))
    }
    fn ping(&self) -> Duration {
        Duration::from_secs(self.ping.clamp(15, 1500))
    }
}

/// What an app says.
#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
enum Said {
    Rhythm(Rhythm),
    /// The hosts it reaches another way now; those no longer here come anew.
    Skip {
        hosts: Vec<String>,
    },
    /// Follows a conversation, a background task or a panel.
    Open {
        ch: u32,
        path: String,
    },
    Send {
        ch: u32,
        data: Value,
    },
    Close {
        ch: u32,
    },
}

struct Channel {
    to_daemon: mpsc::Sender<String>,
    task: JoinHandle<()>,
}

impl Drop for Channel {
    fn drop(&mut self) {
        self.task.abort();
    }
}

struct Line {
    socket: WebSocket,
    deflate: Option<Compress>,
    /// Something went out or came in.
    used: Instant,
}

impl Line {
    async fn put(&mut self, message: Message) -> Result<(), ()> {
        self.used = Instant::now();
        match timeout(STALLED, self.socket.send(message)).await {
            Ok(Ok(())) => Ok(()),
            _ => Err(()),
        }
    }

    async fn say(&mut self, text: String) -> Result<(), ()> {
        let message = match &mut self.deflate {
            Some(deflate) => Message::Binary(squeeze(deflate, text.as_bytes()).into()),
            None => Message::Text(text.into()),
        };
        self.put(message).await
    }
}

/// Up to a point from which the other side can read all of it.
fn squeeze(deflate: &mut Compress, mut from: &[u8]) -> Vec<u8> {
    let mut to = Vec::with_capacity(from.len() / 3 + 64);
    loop {
        let before = deflate.total_in();
        // Only a state it cannot get into is an error
        let _ = deflate.compress_vec(from, &mut to, FlushCompress::Sync);
        from = &from[(deflate.total_in() - before) as usize..];
        if from.is_empty() && to.len() < to.capacity() {
            return to;
        }
        to.reserve(to.len().max(64));
    }
}

pub async fn open(
    State(config): State<Arc<Config>>,
    Extension(feed): Extension<Arc<Feed>>,
    Extension(moves): Extension<Moves>,
    Extension(app): Extension<App>,
    Query(ask): Query<Ask>,
    ws: WebSocketUpgrade,
) -> Response {
    ws.max_message_size(MAX_MESSAGE)
        .on_upgrade(move |socket| async move {
            let _ = serve(config, feed, moves, app, ask, socket).await;
        })
}

async fn serve(
    config: Arc<Config>,
    feed: Arc<Feed>,
    moves: Moves,
    app: App,
    ask: Ask,
    socket: WebSocket,
) -> Result<(), ()> {
    let apps = config.apps.clone().ok_or(())?;
    let mut revoked = apps.revoked.subscribe();
    // It may have been while this connection was made
    if !apps.knows(&app.id) {
        return Err(());
    }
    let _listening = feed.listen();
    let mut changes = feed.changes();
    let mut steps = moves.news();
    let mut stepped = feed.steps();
    // All of them first: what an app was told once may be long over
    let mut seen_steps = 0;
    let mut rhythm = ask.rhythm;
    if rhythm.steps {
        feed.want_steps();
    }
    let mut line = Line {
        socket,
        deflate: (ask.deflate == "1").then(|| Compress::new(Compression::default(), false)),
        used: Instant::now(),
    };
    let mut told = Instant::now();
    let mut channels: HashMap<u32, Channel> = HashMap::new();
    // Few: what an app cannot take waits in the daemon, which knows how to skip
    let (from_daemons, mut frames) = mpsc::channel::<(u32, Option<String>, String)>(16);
    let mut unanswered = false;

    let (mut seen, first) = {
        let world = feed.world();
        let mut seen = world.since(&ask.since);
        if let Some(hosts) = &ask.skip {
            skip(&world, &mut seen, hosts.split(','));
        }
        let first = world.news(&seen);
        caught_up(&mut seen, world.last());
        (seen, first)
    };
    // Also when nothing is new: then the app knows that it is up to date
    let mut first =
        first.unwrap_or_else(|| json!({ "type": "news", "at": ask.since, "hosts": [] }));
    // Always, also when there are none: so an app knows that it can ask for one
    let mut moving = moves.for_apps();
    first["moves"] = json!(moving);
    line.say(first.to_string()).await?;

    loop {
        let now_moving = moves.for_apps();
        let waiting = {
            let world = feed.world();
            let steps = rhythm.steps && world.stepped() > seen_steps;
            let others = step(&moving, &now_moving).max(steps.then_some(false));
            world.waiting(&seen).max(others)
        };
        let due = waiting.map(|urgent| told + if urgent { TOGETHER } else { rhythm.pace() });
        let quiet = line.used + rhythm.ping();
        tokio::select! {
            _ = sleep_until(due.unwrap_or_else(Instant::now)), if due.is_some() => {
                let news = {
                    let world = feed.world();
                    let mut news = world.news(&seen);
                    if rhythm.steps {
                        world.add_steps(&mut news, &seen, seen_steps);
                        seen_steps = world.stepped();
                    }
                    if moving != now_moving {
                        let none = || json!({ "type": "news", "at": world.at(), "hosts": [] });
                        news.get_or_insert_with(none)["moves"] = json!(now_moving);
                        moving = now_moving;
                    }
                    caught_up(&mut seen, world.last());
                    news
                };
                told = Instant::now();
                if let Some(news) = news {
                    line.say(news.to_string()).await?;
                }
            }
            changed = changes.changed() => changed.map_err(|_| ())?,
            changed = steps.changed() => changed.map_err(|_| ())?,
            changed = stepped.changed(), if rhythm.steps => changed.map_err(|_| ())?,
            Some((ch, frame, why)) = frames.recv() => match frame {
                // It is JSON already
                Some(frame) => line.say(format!(r#"{{"ch":{ch},"data":{frame}}}"#)).await?,
                None if channels.remove(&ch).is_some() => {
                    line.say(json!({ "ch": ch, "closed": why }).to_string()).await?;
                }
                None => {}
            },
            _ = sleep_until(quiet) => {
                if std::mem::replace(&mut unanswered, true) {
                    return Err(());
                }
                line.put(Message::Ping(Bytes::new())).await?;
            }
            gone = revoked.recv() => {
                // Missed some: look again
                if gone.is_err() && apps.knows(&app.id) || gone.is_ok_and(|id| id != app.id) {
                    continue;
                }
                tracing::info!(app = app.name, "disconnected, as it was revoked");
                return Err(());
            }
            said = line.socket.recv() => {
                unanswered = false;
                line.used = Instant::now();
                let text = match said {
                    Some(Ok(Message::Text(text))) => text,
                    Some(Ok(Message::Close(_)) | Err(_)) | None => return Ok(()),
                    Some(Ok(_)) => continue,
                };
                let said = match serde_json::from_str(&text) {
                    Ok(said) => said,
                    Err(error) => {
                        line.say(json!({ "type": "error", "message": error.to_string() }).to_string()).await?;
                        continue;
                    }
                };
                match said {
                    Said::Rhythm(new) => {
                        if new.steps && !rhythm.steps {
                            seen_steps = 0;
                            feed.want_steps();
                        }
                        rhythm = new;
                    }
                    Said::Skip { hosts } => skip(&feed.world(), &mut seen, hosts.iter().map(String::as_str)),
                    Said::Open { ch, path } => {
                        channels.remove(&ch);
                        let refused = if channels.len() >= MAX_CHANNELS {
                            Some("too many channels")
                        } else {
                            let target = target(&config, &path);
                            if let Some((remote, path)) = target {
                                let (to_daemon, said) = mpsc::channel(32);
                                let task = tokio::spawn(relay(config.clone(), remote, path, ch, said, from_daemons.clone()));
                                channels.insert(ch, Channel { to_daemon, task });
                                None
                            } else {
                                Some("there is nothing to follow")
                            }
                        };
                        if let Some(why) = refused {
                            line.say(json!({ "ch": ch, "closed": why }).to_string()).await?;
                        }
                    }
                    Said::Send { ch, data } => {
                        let sent = channels.get(&ch).is_some_and(|c| c.to_daemon.try_send(data.to_string()).is_ok());
                        if !sent {
                            channels.remove(&ch);
                            line.say(json!({ "ch": ch, "closed": "not sent" }).to_string()).await?;
                        }
                    }
                    Said::Close { ch } => drop(channels.remove(&ch)),
                }
            }
        }
    }
}

/// Whether the moves are others than an app was told, and whether somebody waits
/// for that: how much is copied by now can come a bit later.
fn step(old: &[Value], new: &[Value]) -> Option<bool> {
    let steps = |all: &[Value]| -> Vec<Value> {
        let one = |m: &Value| json!([m["id"], m["phase"], m["arrived"]]);
        all.iter().map(one).collect()
    };
    (old != new).then(|| steps(old) != steps(new))
}

/// A host that is not told of has seen everything there will ever be.
const SKIPPED: u64 = u64::MAX;

fn skip<'a>(world: &World, seen: &mut [u64], hosts: impl Iterator<Item = &'a str>) {
    let hosts: Vec<usize> = hosts.filter_map(|name| world.host(name)).collect();
    for (n, seen) in seen.iter_mut().enumerate() {
        match hosts.contains(&n) {
            true => *seen = SKIPPED,
            false if *seen == SKIPPED => *seen = 0,
            false => {}
        }
    }
}

fn caught_up(seen: &mut [u64], last: u64) {
    for seen in seen.iter_mut().filter(|seen| **seen != SKIPPED) {
        *seen = last;
    }
}

/// The remote host, if it is one, and the daemon's path of what can be followed.
fn target(config: &Config, path: &str) -> Option<(Option<usize>, String)> {
    let (name, path) = match path.strip_prefix("/h/") {
        Some(rest) => {
            let (name, _) = rest.split_once('/').filter(|(name, _)| !name.is_empty())?;
            (name, &rest[name.len()..])
        }
        None => ("", path),
    };
    let remote = config.at(name)?.0;
    let remote = remote.and_then(|r| config.remotes.iter().position(|o| Arc::ptr_eq(o, &r)));
    let uri: Uri = path.parse().ok()?;
    let own = uri.scheme().is_none() && uri.authority().is_none();
    let streams = uri.path().ends_with("/ws") || uri.path().ends_with("/stream");
    (own && streams && proxy::allowed(&Method::GET, uri.path(), false))
        .then(|| (remote, path.into()))
}

async fn relay(
    config: Arc<Config>,
    remote: Option<usize>,
    path: String,
    ch: u32,
    mut said: mpsc::Receiver<String>,
    to_app: mpsc::Sender<(u32, Option<String>, String)>,
) {
    let ended: Result<(), proxy::Error> = async {
        let (socket, _lease) = config.reach(remote).await?;
        let mut daemon = connect(&socket, &path).await?;
        loop {
            tokio::select! {
                frame = daemon.next() => match frame {
                    Some(Ok(tungstenite::Message::Text(text))) => {
                        to_app.send((ch, Some(text.to_string()), String::new())).await?;
                    }
                    Some(Ok(_)) => {}
                    Some(Err(error)) => return Err(error.into()),
                    None => return Ok(()),
                },
                text = said.recv() => match text {
                    Some(text) => daemon.send(tungstenite::Message::Text(text.into())).await?,
                    None => return Ok(()),
                },
            }
        }
    }
    .await;
    let why = ended.map_or_else(|e| e.to_string(), |()| "ended".into());
    let _ = to_app.send((ch, None, why)).await;
}

#[cfg(test)]
mod tests {
    use flate2::{Decompress, FlushDecompress};

    use super::*;

    #[test]
    fn each_message_can_be_read_when_it_is_there() {
        let mut deflate = Compress::new(Compression::default(), false);
        let mut inflate = Decompress::new(false);
        let long: String = (0..40_000)
            .map(|n| format!("{} ", n * 7919 % 10_007))
            .collect();
        let again = r#"{"type":"news","at":"e.12","hosts":[{"host":"","sessions":[]}]}"#;
        let mut sizes = Vec::new();
        for text in ["x", &long, again, again, ""] {
            let squeezed = squeeze(&mut deflate, text.as_bytes());
            let mut out = Vec::with_capacity(text.len() + 1024);
            inflate
                .decompress_vec(&squeezed, &mut out, FlushDecompress::Sync)
                .unwrap();
            assert_eq!(String::from_utf8(out).unwrap(), text);
            sizes.push(squeezed.len());
        }
        assert!(sizes[3] < 20, "knows what it said before: {sizes:?}");
    }

    #[test]
    fn a_rhythm_from_a_query_or_a_message() {
        let of = |v: Value| serde_json::from_value::<Rhythm>(v).unwrap();
        let slow = of(json!({ "pace": "30", "ping": 240 }));
        assert_eq!((slow.pace, slow.ping), (30, 240));
        let usual = of(json!({}));
        assert_eq!((usual.pace, usual.ping), (1, 45));
        assert_eq!(of(json!({ "ping": 1 })).ping(), Duration::from_secs(15));
        assert!(serde_json::from_value::<Rhythm>(json!({ "pace": "x" })).is_err());
        assert!(!usual.steps && !of(json!({ "steps": "0" })).steps);
        assert!(of(json!({ "steps": "1" })).steps && of(json!({ "steps": true })).steps);
    }
}
