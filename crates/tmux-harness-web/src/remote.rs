//! Other hosts, over `ssh`: their daemon's socket through a forwarding, and
//! their tmux by running it there. See `docs/web.md`, "Other hosts".
//!
//! A host has one connection, made when somebody looks at it and dropped
//! once nobody did for a while. All else (requests, tmux, terminals) shares it.

use std::io;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::{Arc, Weak};
use std::time::Duration;

use axum::Json;
use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use tokio::io::{AsyncBufReadExt, AsyncRead, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::Mutex;
use tokio::time::{Instant, sleep, timeout};

use crate::Config;
use crate::looks::Look;

const CONNECT: Duration = Duration::from_secs(20);
/// How long a WebSocket waits for that.
const SOON: Duration = Duration::from_millis(1500);
/// Requests that come together fail together, not one timeout after the other.
const RETRY: Duration = Duration::from_secs(3);
/// Long enough to put the phone away and come back to a host that is there.
const IDLE: Duration = Duration::from_secs(3600);
/// For a host that is there to say so.
const DOUBT: Duration = Duration::from_secs(5);
const LOOK: Duration = Duration::from_secs(60);
/// Tells our line from what a login shell may print.
const HELLO: &str = "tmux-harness-web ";

/// Sockets over there that are wanted besides the daemon's.
#[derive(Clone, Default)]
pub struct Wants {
    /// A gateway like this one runs there too.
    pub peer: bool,
    /// Where it turns speech into text.
    pub speech: Option<PathBuf>,
}

pub struct Remote {
    pub name: String,
    destination: String,
    ssh: Vec<String>,
    /// Its terminals come through mosh, which bears a bad line better.
    pub mosh: bool,
    dir: PathBuf,
    wants: Wants,
    state: Mutex<Link>,
}

#[derive(Default)]
struct Link {
    open: Option<Open>,
    failed: Option<(Instant, String)>,
}

struct Open {
    /// Killed when dropped, and all that shares the connection with it.
    master: Child,
    used: Instant,
    lease: Lease,
}

/// Keeps the connection open for as long as it is held.
pub type Lease = Arc<()>;

/// The host a request is for; `None`: this one.
#[derive(Clone)]
pub struct At(pub Option<Arc<Remote>>);

impl At {
    /// For the log.
    pub fn name(&self) -> &str {
        self.0.as_ref().map_or("this one", |remote| &remote.name)
    }

    pub fn daemon(&self, config: &Config) -> PathBuf {
        match &self.0 {
            Some(remote) => remote.socket(),
            None => config.daemon.clone(),
        }
    }

    pub async fn ready(&self) -> Result<Option<Lease>, Response> {
        self.ready_within(None).await
    }

    /// For a WebSocket, which must not wait long: a browser opens the next one
    /// to this server only when this one is answered, so a host that is off
    /// would hold up those for all the others.
    pub async fn ready_soon(&self) -> Result<Option<Lease>, Response> {
        self.ready_within(Some(SOON)).await
    }

    async fn ready_within(&self, longest: Option<Duration>) -> Result<Option<Lease>, Response> {
        let Some(remote) = &self.0 else {
            return Ok(None);
        };
        let ready = match longest {
            None => remote.ready().await,
            Some(longest) => {
                let remote = remote.clone();
                // Goes on by itself, so that the next attempt finds it open
                let connecting = tokio::spawn(async move { remote.ready().await });
                match timeout(longest, connecting).await {
                    Ok(done) => done.unwrap_or_else(|e| Err(e.to_string())),
                    Err(_) => Err("still connecting".into()),
                }
            }
        };
        ready.map(Some).map_err(|why| {
            let message = format!("{} is not responding: {why}", remote.name);
            let body = serde_json::json!({ "code": "host_unreachable", "message": message });
            (StatusCode::BAD_GATEWAY, Json(body)).into_response()
        })
    }
}

/// A host as the page and the apps know it.
pub struct Known {
    /// Empty for the one whose ids are bare.
    pub name: String,
    /// What to call it; empty while only its daemon knows.
    pub label: String,
    pub look: Look,
}

impl Config {
    /// What the ids of this host begin with.
    pub fn own(&self) -> &str {
        match (&self.name, &self.unnamed) {
            (Some(name), Some(unnamed)) if name != unnamed => name,
            _ => "",
        }
    }

    fn known(&self, name: &str) -> Known {
        let bare = self.unnamed.as_deref() == Some(name) && !name.is_empty();
        Known {
            name: if bare { String::new() } else { name.into() },
            label: name.into(),
            look: self.looks.get(name).cloned().unwrap_or_default(),
        }
    }

    /// This host, then the remotes in their order.
    pub fn everywhere(&self) -> Vec<Known> {
        let own = Known {
            name: self.own().into(),
            label: self.name.clone().unwrap_or_default(),
            look: (self.name.as_ref().and_then(|name| self.looks.get(name)))
                .cloned()
                .unwrap_or_default(),
        };
        let remotes = self.remotes.iter().map(|r| self.known(&r.name));
        std::iter::once(own).chain(remotes).collect()
    }

    /// The one name of a host that goes by two: the unnamed one has a name as well.
    pub fn named(&self, name: &str) -> String {
        let bare = [&self.unnamed, &self.name].map(Option::as_deref);
        match name {
            _ if bare[0] == Some(name) => String::new(),
            _ if bare[1] == Some(name) => self.own().into(),
            name => name.into(),
        }
    }

    /// The host with this name, `None` when there is none.
    pub fn at(&self, name: &str) -> Option<At> {
        let name = self.named(name);
        if name == self.own() {
            return Some(At(None));
        }
        let mut remotes = self.remotes.iter();
        let remote = remotes.find(|r| self.known(&r.name).name == name)?;
        Some(At(Some(remote.clone())))
    }
}

/// Takes `/h/HOST` off the path. An unknown host is left for the routes to
/// refuse, after the checks: strangers do not learn which ones there are.
pub async fn route(State(config): State<Arc<Config>>, mut req: Request, next: Next) -> Response {
    // Without a name in front it is the host that has none, which may be a remote
    let mut at = config.at("").unwrap_or(At(None));
    let path = req.uri().path_and_query().map_or("", |p| p.as_str());
    if let Some((name, rest)) = path.strip_prefix("/h/").and_then(|p| p.split_once('/'))
        && (rest.starts_with("v1/") || rest.starts_with("term/"))
        && let Some(named) = (!name.is_empty()).then(|| config.at(name)).flatten()
        && let Ok(uri) = format!("/{rest}").parse()
    {
        at = named;
        *req.uri_mut() = uri;
    }
    req.extensions_mut().insert(at);
    next.run(req).await
}

/// `GET /hosts`: all of them, which one this gateway runs on, and whether it
/// takes dictation.
pub async fn list(State(config): State<Arc<Config>>) -> Response {
    let hosts: Vec<_> = config
        .everywhere()
        .into_iter()
        .map(|h| {
            let mut host = serde_json::json!({ "name": h.name, "label": h.label });
            for (key, value) in [("color", h.look.color), ("icon", h.look.icon)] {
                if let Some(value) = value {
                    host[key] = value.into();
                }
            }
            host
        })
        .collect();
    let mut all = serde_json::json!({ "here": config.own(), "hosts": hosts });
    if config.speech.is_some() {
        all["speech"] = true.into();
    }
    Json(all).into_response()
}

impl Remote {
    /// `spec`: `NAME` or `NAME=DESTINATION`. `ssh`: the program and its first
    /// arguments. `dir`: where the sockets go, ours alone.
    pub fn new(spec: &str, ssh: &[String], mosh: bool, dir: PathBuf) -> Result<Arc<Self>, String> {
        Self::with(spec, ssh, mosh, dir, Wants::default())
    }

    pub fn with(
        spec: &str,
        ssh: &[String],
        mosh: bool,
        dir: PathBuf,
        wants: Wants,
    ) -> Result<Arc<Self>, String> {
        let (name, destination) = spec.split_once('=').unwrap_or((spec, spec));
        let plain = |c: char| c.is_ascii_alphanumeric() || "._-".contains(c);
        if name.is_empty() || !name.chars().all(plain) || name.starts_with('.') {
            return Err(format!(
                "{spec}: a host's name is made of letters, digits, . _ -"
            ));
        }
        if destination.is_empty() || destination.starts_with('-') || ssh.is_empty() {
            return Err(format!("{spec}: no ssh destination"));
        }
        Ok(Arc::new(Self {
            name: name.into(),
            destination: destination.into(),
            ssh: ssh.to_vec(),
            mosh,
            dir,
            wants,
            state: Mutex::default(),
        }))
    }

    /// The daemon's socket over there, once `ready`.
    pub fn socket(&self) -> PathBuf {
        self.dir.join(format!("{}.sock", self.name))
    }

    /// The socket of the gateway over there, once `ready`: where it is as a
    /// system service, and where when its user runs it.
    pub fn peer_sockets(&self) -> [PathBuf; 2] {
        ["peer", "peer-user"].map(|end| self.dir.join(format!("{}.{end}", self.name)))
    }

    /// The socket for speech over there, once `ready`.
    pub fn speech_socket(&self) -> PathBuf {
        self.dir.join(format!("{}.speech", self.name))
    }

    fn control(&self) -> PathBuf {
        self.dir.join(format!("{}.ctl", self.name))
    }

    fn ssh_line(&self) -> Vec<String> {
        let mut line = self.ssh.clone();
        let control = format!("ControlPath={}", self.control().display());
        line.extend(["-o".into(), control]);
        for option in [
            "BatchMode=yes",
            "ConnectTimeout=10",
            "ServerAliveInterval=15",
            "ForwardAgent=no",
            "ForwardX11=no",
            "RemoteCommand=none",
            // Else "~." typed into a terminal ends it
            "EscapeChar=none",
        ] {
            line.extend(["-o".into(), option.into()]);
        }
        line
    }

    fn ssh(&self) -> Command {
        let line = self.ssh_line();
        let mut command = Command::new(&line[0]);
        command.args(&line[1..]).kill_on_drop(true);
        command
    }

    /// Runs `args` in a terminal over there through mosh. The connection that
    /// is open only starts it; then it speaks UDP. Its server outlives a
    /// client that is killed, so what runs in it has to be ended as well.
    pub fn mosh(&self, args: &[&str]) -> Command {
        let ssh: Vec<String> = self.ssh_line().iter().map(|word| quote(word)).collect();
        let mut command = Command::new("mosh");
        command
            .arg(format!("--ssh={}", ssh.join(" ")))
            .arg("--server=env MOSH_SERVER_NETWORK_TMOUT=600 mosh-server")
            // Its usual way to the address is a ProxyCommand, which a shared
            // connection has no use for
            .args(["--experimental-remote-ip=remote", "--"])
            .arg(&self.destination)
            .args(args)
            .env("LC_ALL", "C.UTF-8")
            // Ctrl-^ is tmux's and the programs'
            .env("MOSH_ESCAPE_KEY", "")
            .kill_on_drop(true);
        command
    }

    /// `line` for the shell over there, over the connection that is open.
    pub fn command(&self, tty: bool, line: &str) -> Command {
        let mut command = self.ssh();
        command.args(["-q", "-o", "ControlMaster=no"]);
        command.args([if tty { "-tt" } else { "-T" }, "--"]);
        command.args([&self.destination, line]);
        if !tty {
            command.stdin(Stdio::null());
        }
        command
    }

    pub async fn ready(self: &Arc<Self>) -> Result<Lease, String> {
        let mut state = self.state.lock().await;
        if let Some(open) = &mut state.open
            && matches!(open.master.try_wait(), Ok(None))
        {
            open.used = Instant::now();
            return Ok(open.lease.clone());
        }
        state.open = None;
        if let Some((when, why)) = &state.failed
            && when.elapsed() < RETRY
        {
            return Err(why.clone());
        }
        let connected = timeout(CONNECT, self.connect())
            .await
            .unwrap_or_else(|_| Err("ssh took too long".into()));
        match connected {
            Ok(master) => {
                let lease = Lease::default();
                tokio::spawn(idle(Arc::downgrade(self), Arc::downgrade(&lease)));
                state.failed = None;
                state.open = Some(Open {
                    master,
                    used: Instant::now(),
                    lease: lease.clone(),
                });
                tracing::info!(host = self.name, "connected");
                Ok(lease)
            }
            Err(why) => {
                tracing::debug!(host = self.name, why, "not connected");
                state.failed = Some((Instant::now(), why.clone()));
                Err(why)
            }
        }
    }

    /// Something over there did not answer. A connection to a host that left
    /// the network stays open until ssh notices, for 45 seconds: ask over it,
    /// and give it up if nothing comes back.
    pub async fn doubt(self: Arc<Self>) {
        let Some(lease) = self.lease().await else {
            return;
        };
        let answer = timeout(DOUBT, self.command(false, "exit 0").output()).await;
        if answer.is_ok() {
            return;
        }
        let mut state = self.state.lock().await;
        // Not one that was made meanwhile
        if state
            .open
            .as_ref()
            .is_some_and(|open| Arc::ptr_eq(&open.lease, &lease))
        {
            tracing::warn!(host = self.name, "the connection is dead");
            state.open = None;
        }
    }

    async fn lease(&self) -> Option<Lease> {
        let state = self.state.lock().await;
        state.open.as_ref().map(|open| open.lease.clone())
    }

    async fn connect(&self) -> Result<Child, String> {
        let [by_service, by_user] = self.peer_sockets();
        for old in [
            self.control(),
            self.socket(),
            by_service.clone(),
            by_user.clone(),
            self.speech_socket(),
        ] {
            match std::fs::remove_file(&old) {
                Err(e) if e.kind() != io::ErrorKind::NotFound => {
                    return Err(format!("{}: {e}", old.display()));
                }
                _ => {}
            }
        }
        // Tells where the daemon's socket is, then stays until our end closes
        let hello = format!(
            "exec sh -c {}",
            quote(&format!(
                r#"echo "{HELLO}${{XDG_RUNTIME_DIR:-/run/user/$(id -u)}}"; exec cat >/dev/null"#
            ))
        );
        let mut master = self
            .ssh()
            .args(["-T", "-o", "LogLevel=ERROR", "-o", "ControlMaster=yes"])
            .args(["-o", "ControlPersist=no", "--", &self.destination, &hello])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("{}: {e}", self.ssh[0]))?;
        let complaint = tokio::spawn(last_line(master.stderr.take().expect("piped")));
        let mut lines = BufReader::new(master.stdout.take().expect("piped")).lines();
        let runtime = loop {
            match lines.next_line().await {
                Ok(Some(line)) => {
                    if let Some(dir) = line.strip_prefix(HELLO) {
                        break dir.to_string();
                    }
                }
                _ => {
                    let why = complaint.await.unwrap_or_default();
                    return Err(if why.is_empty() {
                        "ssh ended".into()
                    } else {
                        why
                    });
                }
            }
        };
        let mut forwards = vec![(
            self.socket(),
            format!("{runtime}/tmux-harness/default.sock"),
        )];
        if let Some(speech) = &self.wants.speech {
            forwards.push((self.speech_socket(), speech.display().to_string()));
        }
        if self.wants.peer {
            // As a system service it has a directory of its own, else one of its user's
            let there = |run: &str| format!("{run}/tmux-harness-web/{}", crate::peer::SOCKET);
            forwards.push((by_service, there("/run")));
            forwards.push((by_user, there(&runtime)));
        }
        for (here, there) in forwards {
            let forward = format!("{}:{there}", here.display());
            let output = self
                .ssh()
                .args(["-O", "forward", "-L", &forward, "--", &self.destination])
                .stdin(Stdio::null())
                .output()
                .await
                .map_err(|e| format!("{}: {e}", self.ssh[0]))?;
            if !output.status.success() {
                return Err(tidy(&String::from_utf8_lossy(&output.stderr)));
            }
        }
        Ok(master)
    }
}

async fn idle(remote: Weak<Remote>, lease: Weak<()>) {
    loop {
        sleep(LOOK).await;
        let Some(remote) = remote.upgrade() else {
            return;
        };
        let mut state = remote.state.lock().await;
        let Some(open) = &mut state.open else { return };
        if !Weak::ptr_eq(&lease, &Arc::downgrade(&open.lease)) {
            return;
        }
        let unused = Arc::strong_count(&open.lease) == 1 && open.used.elapsed() > IDLE;
        if unused || !matches!(open.master.try_wait(), Ok(None)) {
            tracing::info!(host = remote.name, unused, "disconnected");
            state.open = None;
            return;
        }
    }
}

/// Reads all of it, so that the writer never blocks.
async fn last_line(from: impl AsyncRead + Unpin) -> String {
    let mut lines = BufReader::new(from).lines();
    let mut last = String::new();
    while let Ok(Some(line)) = lines.next_line().await {
        let line = tidy(&line);
        if !line.is_empty() {
            last = line;
        }
    }
    last
}

fn tidy(text: &str) -> String {
    let text = text.trim().replace(|c: char| c.is_control(), " ");
    text.chars().take(200).collect()
}

/// One word for a POSIX shell.
pub fn quote(word: &str) -> String {
    format!("'{}'", word.replace('\'', r"'\''"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hosts_from_the_command_line() {
        let remote = |spec: &str| Remote::new(spec, &["ssh".into()], false, "/run/x".into());
        let plain = remote("build").unwrap();
        assert_eq!((&*plain.name, &*plain.destination), ("build", "build"));
        let other = remote("nas=me@nas.example.org").unwrap();
        assert_eq!(
            (&*other.name, &*other.destination),
            ("nas", "me@nas.example.org")
        );
        for bad in ["", "a/b", "..", "a=", "a=-oProxyCommand=x", "a b"] {
            assert!(remote(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn words_stay_words() {
        assert_eq!(quote("a b"), "'a b'");
        assert_eq!(quote("it's $(x)"), r"'it'\''s $(x)'");
    }
}
