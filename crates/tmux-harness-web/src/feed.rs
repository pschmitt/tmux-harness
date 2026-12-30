//! Follows the events of every daemon while an app listens, and keeps the
//! [`World`] they add up to. The links to the hosts are this side's to mend:
//! an app has one connection, and a host that sleeps costs it nothing.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use axum::body::to_bytes;
use axum::extract::Request;
use futures_util::StreamExt;
use serde_json::Value;
use tokio::net::UnixStream;
use tokio::sync::watch;
use tokio::task::JoinSet;
use tokio::time::{Instant, sleep, sleep_until, timeout};
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;

use crate::Config;
use crate::apps::random;
use crate::proxy::{Error, pass_on};
use crate::remote::Lease;
use crate::world::{Link, World};

/// An app in a tunnel is back soon; then nothing has to start again.
const LINGER: Duration = Duration::from_secs(120);
/// A link that is mended this fast was never lost.
const GRACE: Duration = Duration::from_secs(10);
const LONGEST: Duration = Duration::from_secs(60);
/// Daemons ping every 20 s.
const SILENT: Duration = Duration::from_secs(50);
const MAX_USAGE: usize = 1 << 20;

pub struct Feed {
    config: Arc<Config>,
    world: Mutex<World>,
    /// The number of the last change.
    changed: watch::Sender<u64>,
    /// The number of the last change of a step.
    stepped: watch::Sender<u64>,
    /// Whether somebody wanted to know the steps since the hosts are followed.
    /// It stays so: to ask the daemons anew each time would cost more.
    steps: watch::Sender<bool>,
    /// Apps that listen, and whether the hosts are followed.
    listening: Mutex<(usize, bool)>,
}

/// Keeps the hosts followed for as long as it is held.
pub struct Listener(Arc<Feed>);

impl Drop for Listener {
    fn drop(&mut self) {
        self.0.listening().0 -= 1;
    }
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

impl Feed {
    pub fn new(config: Arc<Config>) -> Arc<Self> {
        let hosts = config.everywhere();
        // Without a random number every client starts over, which is right as well
        let epoch = random::<6>().unwrap_or_else(|_| "0".into());
        Arc::new(Self {
            config,
            world: Mutex::new(World::new(epoch, hosts)),
            changed: watch::channel(0).0,
            stepped: watch::channel(0).0,
            steps: watch::channel(false).0,
            listening: Mutex::default(),
        })
    }

    pub fn world(&self) -> MutexGuard<'_, World> {
        locked(&self.world)
    }

    fn listening(&self) -> MutexGuard<'_, (usize, bool)> {
        locked(&self.listening)
    }

    pub fn changes(&self) -> watch::Receiver<u64> {
        self.changed.subscribe()
    }

    /// The changes of steps, which do not count as others.
    pub fn steps(&self) -> watch::Receiver<u64> {
        self.stepped.subscribe()
    }

    pub fn want_steps(&self) {
        self.steps
            .send_if_modified(|wanted| !std::mem::replace(wanted, true));
    }

    fn update(&self, change: impl FnOnce(&mut World)) {
        let (last, stepped) = {
            let mut world = self.world();
            change(&mut world);
            (world.last(), world.stepped())
        };
        for (sender, now) in [(&self.changed, last), (&self.stepped, stepped)] {
            sender.send_if_modified(|known| std::mem::replace(known, now) != now);
        }
    }

    pub fn listen(self: &Arc<Self>) -> Listener {
        let mut listening = self.listening();
        listening.0 += 1;
        if !listening.1 {
            listening.1 = true;
            tokio::spawn(self.clone().run());
        }
        Listener(self.clone())
    }

    async fn run(self: Arc<Self>) {
        let mut hosts = JoinSet::new();
        for host in 0..=self.config.remotes.len() {
            hosts.spawn(self.clone().follow(host));
        }
        let mut quiet = Instant::now();
        loop {
            sleep(Duration::from_secs(5)).await;
            let mut listening = self.listening();
            if listening.0 > 0 {
                quiet = Instant::now();
            } else if quiet.elapsed() > LINGER {
                listening.1 = false;
                self.steps.send_replace(false);
                return;
            }
        }
    }

    async fn follow(self: Arc<Self>, host: usize) {
        let mut failures = 0;
        // One that was never there is not missed for long
        let mut ever = false;
        let mut lost_at = Instant::now() + GRACE;
        loop {
            let lives = AtomicBool::new(false);
            let ended = {
                let attempt = self.events(host, &lives);
                tokio::pin!(attempt);
                tokio::select! {
                    ended = &mut attempt => ended,
                    _ = sleep_until(lost_at) => {
                        // Long gone, and this attempt hangs as well
                        if !lives.load(Relaxed) {
                            self.lose(host, None);
                        }
                        attempt.await
                    }
                }
            };
            if lives.load(Relaxed) {
                ever = true;
                failures = 0;
                lost_at = Instant::now() + GRACE;
            }
            if !ever || Instant::now() >= lost_at {
                let why = ended.map_or_else(|e| e.to_string(), |()| "The connection ended".into());
                self.lose(host, Some(why));
            }
            sleep((Duration::from_millis(500) * 2_u32.pow(failures)).min(LONGEST)).await;
            failures = (failures + 1).min(7);
        }
    }

    fn lose(&self, host: usize, why: Option<String>) {
        self.update(|world| {
            let why = why.or(world.problem(host));
            world.link(host, Link::Lost, why);
        });
    }

    /// `lives` tells whether it works.
    async fn events(&self, host: usize, lives: &AtomicBool) -> Result<(), Error> {
        let (socket, lease) = self.config.reach(host.checked_sub(1)).await?;
        let mut wanted = self.steps.subscribe();
        let path = match *wanted.borrow_and_update() {
            true => "/v1/events?deltas=1&steps=1",
            false => "/v1/events?deltas=1",
        };
        let mut events = connect(&socket, path).await?;
        let ask = Request::get("/v1/usage").body(axum::body::Body::empty())?;
        let usage = pass_on(&socket, lease.clone(), ask).await?;
        let usage: Value = serde_json::from_slice(&to_bytes(usage.into_body(), MAX_USAGE).await?)
            .unwrap_or_default();
        loop {
            let message = tokio::select! {
                message = timeout(SILENT, events.next()) => message?,
                // Asked anew, before anybody takes the host for lost
                _ = wanted.changed() => return Ok(()),
            };
            let Some(message) = message else {
                return Ok(());
            };
            let Message::Text(text) = message? else {
                continue;
            };
            let frame: Value = serde_json::from_str(&text)?;
            let first = !lives.swap(true, Relaxed);
            self.update(|world| {
                if first {
                    world.link(host, Link::Live, None);
                    if !usage["usage"].is_null() {
                        world.usage(host, usage["usage"].clone());
                    }
                }
                world.take(host, frame);
            });
        }
    }
}

impl Config {
    /// The daemon's socket of a remote host, or of this one.
    pub async fn reach(
        &self,
        remote: Option<usize>,
    ) -> Result<(std::path::PathBuf, Option<Lease>), Error> {
        let Some(remote) = remote.map(|n| &self.remotes[n]) else {
            return Ok((self.daemon.clone(), None));
        };
        let lease = remote.ready().await?;
        Ok((remote.socket(), Some(lease)))
    }
}

/// A WebSocket of a daemon.
pub async fn connect(socket: &Path, path: &str) -> Result<WebSocketStream<UnixStream>, Error> {
    let stream = UnixStream::connect(socket).await?;
    let url = format!("ws://localhost{path}");
    Ok(tokio_tungstenite::client_async(url, stream).await?.0)
}
