//! The other gateway under the same address: a load balancer sends everybody
//! to one of the two, and to the other while that one is away. So both know
//! the same apps and subscriptions, and who follows a move on the one hears of
//! it on the other. See "Two gateways" in `docs/web.md`.
//!
//! They talk over one connection, in lines of JSON. The gateway of the unnamed
//! host is the preferred one: it listens on a socket for its user alone, and
//! the other one opens it through its SSH connection to that host. Each says
//! all it has whenever that changes, and merges what it hears; nothing is asked
//! for again and again.

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio::net::unix::OwnedWriteHalf;
use tokio::sync::{mpsc, oneshot, watch};
use tokio::time::{Instant, sleep, timeout};

use crate::remote::Remote;
use crate::transfer::{Move, Moves};
use crate::{Config, apps, listen, push};

/// In the runtime directory of the gateway, where the other one looks for it:
/// `/run/tmux-harness-web`, or in `$XDG_RUNTIME_DIR`.
pub const SOCKET: &str = "web-peer.sock";
/// The other one sends a notification; after this long without a word that it
/// did, this one does.
const HOLD: Duration = Duration::from_secs(20);
/// For an answer of the other one, while somebody waits for ours.
const ANSWER: Duration = Duration::from_secs(3);
/// What it has just confirmed is taken as known.
const FRESH: Duration = Duration::from_secs(5);
/// A line that does not leave means that nobody reads.
const STALLED: Duration = Duration::from_secs(30);
const LONGEST: Duration = Duration::from_secs(30);
/// All that both have, by far.
const MAX_LINE: u64 = 8 << 20;
/// Notifications the other one sent, to compare with ours.
const HEARD: usize = 200;

#[derive(Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
enum Say {
    /// Something that is the same on both when they sign with the same key.
    Hello {
        key: Option<String>,
    },
    Apps {
        all: apps::List,
    },
    Push {
        all: push::Kept,
    },
    Moves {
        all: Vec<Move>,
    },
    /// "Do you know what I said, and is there something I do not?"
    Sure {
        n: u64,
    },
    /// Said after all that there was to say.
    Yes {
        n: u64,
    },
    /// A notification went out.
    Rang {
        what: String,
    },
    Cancel {
        n: u64,
        id: u64,
    },
    Dismiss {
        id: u64,
    },
    /// Of a cancel: why not.
    Refused {
        n: u64,
        why: Option<String>,
    },
}

#[derive(Default)]
struct State {
    /// To the other one, while there is a connection.
    out: Option<mpsc::UnboundedSender<Say>>,
    /// It has told all it has over this connection.
    told: bool,
    confirmed: Option<Instant>,
    /// Since when it is away.
    away: Option<Instant>,
    sure: HashMap<u64, oneshot::Sender<()>>,
    cancels: HashMap<u64, oneshot::Sender<Option<String>>>,
    rang: VecDeque<String>,
    /// It was said that the keys differ.
    warned: bool,
}

pub struct Peer {
    /// Everybody is sent to this gateway while it is there.
    preferred: bool,
    /// Where the preferred one listens.
    socket: PathBuf,
    remote: Arc<Remote>,
    state: Mutex<State>,
    /// Changes with each notification the other one sent.
    heard: watch::Sender<u64>,
    next: AtomicU64,
}

impl Peer {
    pub fn new(preferred: bool, socket: PathBuf, remote: Arc<Remote>) -> Arc<Self> {
        Arc::new(Self {
            preferred,
            socket,
            remote,
            state: Mutex::new(State {
                away: Some(Instant::now()),
                ..State::default()
            }),
            heard: watch::channel(0).0,
            next: AtomicU64::new(1),
        })
    }

    pub fn preferred(&self) -> bool {
        self.preferred
    }

    /// Where it runs.
    pub fn name(&self) -> &str {
        &self.remote.name
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn say(&self, what: Say) -> bool {
        let state = self.state();
        state.out.as_ref().is_some_and(|out| out.send(what).is_ok())
    }

    /// Whether the other one is there, knows all that changed here until now,
    /// and has told all that changed there.
    pub async fn agrees(&self) -> bool {
        let n = self.next.fetch_add(1, Relaxed);
        let (tell, told) = oneshot::channel();
        self.state().sure.insert(n, tell);
        let agrees = self.say(Say::Sure { n }) && matches!(timeout(ANSWER, told).await, Ok(Ok(())));
        self.state().sure.remove(&n);
        agrees
    }

    /// The same for those who ask often: anybody can send tokens that nobody knows.
    pub async fn agreed(&self) -> bool {
        let known = self.state().confirmed;
        known.is_some_and(|at| at.elapsed() < FRESH) || self.agrees().await
    }

    /// Calls off a move of the other one; the reason when it does not.
    pub async fn cancel(&self, id: u64) -> Result<(), String> {
        let n = self.next.fetch_add(1, Relaxed);
        let (tell, told) = oneshot::channel();
        self.state().cancels.insert(n, tell);
        let said = self.say(Say::Cancel { n, id });
        let answer = match said {
            true => timeout(ANSWER, told).await.ok().and_then(Result::ok),
            false => None,
        };
        self.state().cancels.remove(&n);
        match answer {
            Some(None) => Ok(()),
            Some(Some(why)) => Err(why),
            None => Err(format!(
                "{} is handling this move but not responding. Try again later.",
                self.name()
            )),
        }
    }

    pub fn dismiss(&self, id: u64) {
        self.say(Say::Dismiss { id });
    }

    /// A notification went out, so the other one need not send it.
    pub fn rang(&self, what: String) {
        self.say(Say::Rang { what });
    }

    /// Waits until the other one has sent this notification; `false`: it has not.
    pub async fn rings(&self, what: &str) -> bool {
        // Away for longer than that, it is not waited for
        let gone = self.state().away.is_some_and(|at| at.elapsed() > HOLD);
        if gone {
            return false;
        }
        let mut heard = self.heard.subscribe();
        let rang = async {
            while !self.state().rang.iter().any(|r| r == what) {
                if heard.changed().await.is_err() {
                    std::future::pending::<()>().await;
                }
            }
        };
        timeout(HOLD, rang).await.is_ok()
    }

    /// Whether it is there, or was a moment ago.
    pub fn around(&self) -> bool {
        self.state().away.is_none_or(|at| at.elapsed() <= HOLD)
    }
}

/// Keeps the connection for as long as the gateway runs.
pub async fn run(config: Arc<Config>, moves: Moves) {
    let Some(peer) = config.peer.clone() else {
        return;
    };
    if peer.preferred {
        return serve(config, moves, peer).await;
    }
    let mut failures = 0;
    loop {
        if let Ok(_lease) = peer.remote.ready().await {
            for socket in peer.remote.peer_sockets() {
                // SSH takes the connection also when nobody listens over there
                if let Ok(stream) = UnixStream::connect(socket).await
                    && talk(&config, &moves, &peer, stream).await
                {
                    failures = 0;
                    break;
                }
            }
        }
        sleep((Duration::from_millis(500) * 2_u32.pow(failures)).min(LONGEST)).await;
        failures = (failures + 1).min(6);
    }
}

async fn serve(config: Arc<Config>, moves: Moves, peer: Arc<Peer>) {
    let mut warned = false;
    let listener = loop {
        match listen::bind(&peer.socket) {
            Ok(listener) => break listener,
            Err(error) if !warned => {
                warned = true;
                tracing::warn!(%error, socket = %peer.socket.display(), "the other gateway cannot reach this one yet");
            }
            Err(_) => {}
        }
        sleep(LONGEST).await;
    };
    // A new connection takes the place of one that nobody noticed was dead
    let mut last: Option<tokio::task::JoinHandle<()>> = None;
    loop {
        let Ok((stream, _)) = listener.accept().await else {
            sleep(Duration::from_secs(1)).await;
            continue;
        };
        if let Some(last) = last.take() {
            last.abort();
            let _ = last.await;
        }
        let (config, moves, peer) = (config.clone(), moves.clone(), peer.clone());
        last = Some(tokio::spawn(async move {
            talk(&config, &moves, &peer, stream).await;
        }));
    }
}

/// Marks the connection as gone, however it ends.
struct Open<'a>(&'a Peer);

impl Drop for Open<'_> {
    fn drop(&mut self) {
        let mut state = self.0.state();
        if state.told {
            tracing::info!(host = self.0.name(), "the other gateway is away");
        }
        *state = State {
            away: Some(state.away.unwrap_or_else(Instant::now)),
            rang: std::mem::take(&mut state.rang),
            warned: state.warned,
            ..State::default()
        };
    }
}

/// Until the connection ends. Returns whether the other one ever answered.
async fn talk(config: &Config, moves: &Moves, peer: &Arc<Peer>, stream: UnixStream) -> bool {
    let (from, mut to) = stream.into_split();
    let (out, mut said) = mpsc::unbounded_channel();

    // Lines are read in a task of their own: half a line must not get lost
    // when something is to be said meanwhile
    let (hear, mut lines) = mpsc::channel(16);
    let reading = tokio::spawn(async move {
        let mut from = BufReader::new(from);
        loop {
            let mut line = Vec::new();
            let mut some = (&mut from).take(MAX_LINE);
            let read = some.read_until(b'\n', &mut line).await;
            if !matches!(read, Ok(n) if n > 0) || line.pop() != Some(b'\n') {
                return;
            }
            if hear.send(line).await.is_err() {
                return;
            }
        }
    });
    let _stop = AbortOnDrop(reading.abort_handle());

    // Nothing is told to one that does not have our key: it is another pair
    let own = config.login.as_ref().map(|login| login.fingerprint());
    let hello = write(&mut to, &[Say::Hello { key: own.clone() }]).await;
    let first = timeout(STALLED, lines.recv()).await.ok().flatten();
    let first = first.and_then(|line| serde_json::from_slice(&line).ok());
    match first {
        Some(Say::Hello { key }) if hello && key == own => {}
        Some(Say::Hello { .. }) => {
            if !std::mem::replace(&mut peer.state().warned, true) {
                tracing::error!(
                    host = peer.name(),
                    "the other gateway has another --session-key, so the two share nothing"
                );
            }
            return false;
        }
        _ => return false,
    }

    peer.state().out = Some(out);
    let _open = Open(peer);
    let mut apps = config.apps.as_ref().map(|a| a.changes());
    let mut push = config.push.as_ref().map(|p| p.changes());
    let mut news = moves.news();
    let mut first = true;
    let mut answered = false;
    let mut waiting = Vec::new();
    loop {
        // What changed goes out before any answer, so an answer means that it is known
        let mut batch = Vec::new();
        if let (Some(changes), Some(apps)) = (&mut apps, &config.apps)
            && (first || changes.has_changed().unwrap_or(false))
        {
            changes.mark_unchanged();
            batch.push(Say::Apps { all: apps.all() });
        }
        if let (Some(changes), Some(push)) = (&mut push, &config.push)
            && (first || changes.has_changed().unwrap_or(false))
        {
            changes.mark_unchanged();
            batch.push(Say::Push { all: push.all() });
        }
        if first || news.has_changed().unwrap_or(false) {
            news.mark_unchanged();
            batch.push(Say::Moves { all: moves.own() });
        }
        if first {
            // The first answer: then the other one has said all it has
            batch.push(Say::Yes { n: 0 });
        }
        first = false;
        batch.append(&mut waiting);
        while let Ok(what) = said.try_recv() {
            batch.push(what);
        }
        if !batch.is_empty() && !write(&mut to, &batch).await {
            return answered;
        }
        tokio::select! {
            line = lines.recv() => {
                let Some(line) = line else { return answered };
                match serde_json::from_slice(&line) {
                    Ok(what) => hear_of(config, moves, peer, what),
                    // Without what it says: that can be a secret
                    Err(error) => tracing::warn!(at = error.column(), "the other gateway said something unknown; is it another version?"),
                }
                answered |= peer.state().told;
            }
            // Taken by the next round, with what came before it
            what = said.recv() => match what {
                Some(what) => waiting.push(what),
                None => return answered,
            },
            () = changed(&mut apps) => {}
            () = changed(&mut push) => {}
            _ = news.changed() => news.mark_changed(),
        }
    }
}

async fn write(to: &mut OwnedWriteHalf, all: &[Say]) -> bool {
    let mut text = Vec::new();
    for what in all {
        // Plain data
        if serde_json::to_writer(&mut text, what).is_ok() {
            text.push(b'\n');
        }
    }
    matches!(timeout(STALLED, to.write_all(&text)).await, Ok(Ok(())))
}

struct AbortOnDrop(tokio::task::AbortHandle);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Leaves it marked as changed.
async fn changed(changes: &mut Option<watch::Receiver<u64>>) {
    if let Some(changes) = changes
        && changes.changed().await.is_ok()
    {
        return changes.mark_changed();
    }
    std::future::pending().await
}

fn hear_of(config: &Config, moves: &Moves, peer: &Arc<Peer>, what: Say) {
    let failed = |error: std::io::Error| {
        tracing::warn!(%error, "what the other gateway knows is not saved");
    };
    match what {
        // Once, at the start
        Say::Hello { .. } => {}
        Say::Apps { all } => {
            if let Some(Err(error)) = config.apps.as_ref().map(|apps| apps.merge(all)) {
                failed(error);
            }
        }
        Say::Push { all } => {
            if let Some(Err(error)) = config.push.as_ref().map(|push| push.merge(all)) {
                failed(error);
            }
        }
        Say::Moves { all } => moves.heard(all),
        Say::Sure { n } => {
            peer.say(Say::Yes { n });
        }
        Say::Yes { n } => {
            let mut state = peer.state();
            if !state.told {
                state.told = true;
                state.away = None;
                tracing::info!(host = peer.name(), "the other gateway is there");
            }
            state.confirmed = Some(Instant::now());
            if let Some(tell) = state.sure.remove(&n) {
                let _ = tell.send(());
            }
        }
        Say::Rang { what } => {
            let mut state = peer.state();
            if state.rang.len() >= HEARD {
                state.rang.pop_front();
            }
            state.rang.push_back(what);
            drop(state);
            peer.heard.send_modify(|n| *n += 1);
        }
        Say::Cancel { n, id } => {
            let why = moves.call_off(id).err();
            peer.say(Say::Refused { n, why });
        }
        Say::Dismiss { id } => {
            let _ = moves.read(id);
        }
        Say::Refused { n, why } => {
            if let Some(tell) = peer.state().cancels.remove(&n) {
                let _ = tell.send(why);
            }
        }
    }
}
