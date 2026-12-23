//! Terminals: a tmux client in a PTY for each open one, its bytes over a
//! WebSocket. See `docs/web.md`, "Terminals".
//!
//! The client gets a session of its own, grouped with the one that holds the
//! window: it can show another window than the user's other clients do, and
//! goes away with the connection. `@harness_viewer` marks it, so that the
//! daemon does not see every pane twice.

use std::ffi::CStr;
use std::fs::{File, OpenOptions};
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::fs::OpenOptionsExt;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use axum::extract::ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::{Extension, Json};
use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use tokio::io::unix::AsyncFd;
use tokio::process::{Child, Command};
use tokio::time::{interval, timeout};

use crate::Config;
use crate::remote::{At, quote};

const PING: Duration = Duration::from_secs(30);
/// A browser that is gone without a word must not stay attached.
const SILENCE: Duration = Duration::from_secs(90);
const MAX_INPUT: usize = 1 << 20;
/// What xterm.js can do and `xterm-256color` does not say.
const FEATURES: &str = "256,RGB,clipboard,focus,hyperlinks,strikethrough,sync,usstyle";
const NOT_VIEWERS: &str = "#{?@harness_viewer,0,1}";

/// tmux gives a window the `PATH` of the client that opens it, even over `-e`,
/// and this service's (or that of a bare ssh command) lacks the user's
/// programs. From a client without one, the window gets the server's.
const WITHOUT_PATH: &str = r#"tmux=$(command -v tmux) && unset PATH && exec "$tmux" "$@""#;

fn tmux(config: &Config, at: &At, tty: bool, args: &[&str]) -> Command {
    // -N: never starts a server, which would live in this service's sandbox.
    // -u: without a UTF-8 locale tmux turns the tabs of our formats into "_"
    let Some(remote) = &at.0 else {
        let mut command = Command::new("tmux");
        command
            .env_remove("TMUX")
            .env_remove("TMUX_PANE")
            .args(["-N", "-u"]);
        if let Some(socket) = &config.tmux {
            command.arg("-S").arg(socket);
        }
        command.args(args).kill_on_drop(true);
        return command;
    };
    if tty && remote.mosh {
        return remote.mosh(&[&["env", "COLORTERM=truecolor", "tmux", "-N", "-u"], args].concat());
    }
    let mut line = String::from("exec env COLORTERM=truecolor tmux -N -u");
    for arg in args {
        line.push(' ');
        line.push_str(&quote(arg));
    }
    remote.command(tty, &line)
}

/// `tmux`, for a command that opens a window.
fn opener(config: &Config, at: &At, args: &[&str]) -> Command {
    let mut line = vec!["-c", WITHOUT_PATH, "tmux", "-N", "-u"];
    let Some(remote) = &at.0 else {
        let mut command = Command::new("/bin/sh");
        command
            .env_remove("TMUX")
            .env_remove("TMUX_PANE")
            .args(line);
        if let Some(socket) = &config.tmux {
            command.arg("-S").arg(socket);
        }
        command.args(args).kill_on_drop(true);
        return command;
    };
    line.extend(args);
    let line: Vec<String> = line.into_iter().map(quote).collect();
    remote.command(false, &format!("exec /bin/sh {}", line.join(" ")))
}

async fn run(mut command: Command) -> Result<String, String> {
    let output = timeout(Duration::from_secs(5), command.output())
        .await
        .map_err(|_| "tmux does not answer".to_string())?
        .map_err(|error| format!("tmux: {error}"))?;
    if !output.status.success() {
        let error = String::from_utf8_lossy(&output.stderr);
        let error = error.trim();
        return Err(if error.is_empty() {
            "tmux failed"
        } else {
            error
        }
        .into());
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

fn failed(message: String) -> Response {
    tracing::warn!(message, "tmux");
    let body = serde_json::json!({ "message": message });
    (StatusCode::BAD_GATEWAY, Json(body)).into_response()
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Window {
    id: String,
    index: u32,
    session: String,
    session_name: String,
    command: String,
    cwd: String,
    name: String,
    #[serde(skip)]
    session_path: String,
}

const FORMAT: &str = "#{window_id}\t#{window_index}\t#{session_id}\t#{session_name}\t#{pane_current_command}\t#{pane_current_path}\t#{session_path}\t#{window_name}";

fn parse_windows(out: &str) -> Vec<Window> {
    let mut windows: Vec<Window> = Vec::new();
    for line in out.lines() {
        let fields: Vec<&str> = line.splitn(8, '\t').collect();
        let [id, index, session, session_name, command, cwd, path, name] = fields[..] else {
            continue;
        };
        let Ok(index) = index.parse() else { continue };
        // A window can be linked into several sessions
        if windows.iter().any(|w| w.id == id) {
            continue;
        }
        windows.push(Window {
            id: id.into(),
            index,
            session: session.into(),
            session_name: session_name.into(),
            command: command.into(),
            cwd: cwd.into(),
            name: name.into(),
            session_path: path.into(),
        });
    }
    windows
}

async fn windows(config: &Config, at: &At) -> Result<Vec<Window>, String> {
    let args = ["list-windows", "-a", "-f", NOT_VIEWERS, "-F", FORMAT];
    match run(tmux(config, at, false, &args)).await {
        Ok(out) => Ok(parse_windows(&out)),
        Err(error)
            if error.starts_with("no server running") || error.starts_with("error connecting") =>
        {
            Ok(Vec::new())
        }
        Err(error) => Err(error),
    }
}

pub async fn list(State(config): State<Arc<Config>>, Extension(at): Extension<At>) -> Response {
    let _lease = match at.ready().await {
        Ok(lease) => lease,
        Err(answer) => return answer,
    };
    match windows(&config, &at).await {
        Ok(windows) => Json(windows).into_response(),
        Err(error) => failed(error),
    }
}

#[derive(Deserialize)]
pub struct New {
    session: String,
}

/// Opens a shell in a new window; the user's clients stay where they are.
pub async fn create(
    State(config): State<Arc<Config>>,
    Extension(at): Extension<At>,
    Json(new): Json<New>,
) -> Response {
    let number = new.session.strip_prefix('$').unwrap_or_default();
    if number.is_empty() || !number.bytes().all(|b| b.is_ascii_digit()) {
        return StatusCode::BAD_REQUEST.into_response();
    }
    let _lease = match at.ready().await {
        Ok(lease) => lease,
        Err(answer) => return answer,
    };
    let target = format!("{}:", new.session);
    let args = [
        "new-window",
        "-d",
        // Else it is where this service runs, "/". tmux knows the home on any host
        "-c",
        "#{HOME}",
        "-P",
        "-F",
        "#{window_id}",
        "-t",
        &target,
    ];
    match run(opener(&config, &at, &args)).await {
        Ok(id) => Json(serde_json::json!({ "id": id.trim() })).into_response(),
        Err(error) => failed(error),
    }
}

#[derive(Clone, Copy, Deserialize)]
pub struct Size {
    cols: u16,
    rows: u16,
}

#[derive(Deserialize)]
pub struct Attach {
    cols: u16,
    rows: u16,
    /// Whether this terminal's size counts from the start.
    #[serde(default)]
    fit: bool,
}

/// What the page says besides keystrokes, which are binary messages.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
enum Control {
    Resize(Size),
    /// Whether this terminal's size counts for the size of the window.
    Fit(bool),
}

pub async fn attach(
    State(config): State<Arc<Config>>,
    Extension(at): Extension<At>,
    Path(window): Path<u32>,
    Query(Attach { cols, rows, fit }): Query<Attach>,
    upgrade: WebSocketUpgrade,
) -> Response {
    let id = format!("@{window}");
    let lease = match at.ready().await {
        Ok(lease) => lease,
        Err(answer) => return answer,
    };
    let window = match windows(&config, &at).await {
        Ok(windows) => windows.into_iter().find(|w| w.id == id),
        Err(error) => return failed(error),
    };
    let Some(window) = window else {
        return StatusCode::NOT_FOUND.into_response();
    };
    upgrade
        .max_message_size(MAX_INPUT)
        .on_upgrade(move |socket| async move {
            let _lease = lease;
            let name = viewer_name();
            if let Err(error) = serve(
                &config,
                &at,
                &window,
                &name,
                (Size { cols, rows }, fit),
                socket,
            )
            .await
            {
                tracing::warn!(%error, "terminal");
            }
            if at.0.as_ref().is_some_and(|remote| remote.mosh) {
                // Fails when it has ended by itself
                let session = format!("={name}");
                let _ = run(tmux(&config, &at, false, &["kill-session", "-t", &session])).await;
            }
        })
}

/// A name for the session of a new viewer.
fn viewer_name() -> String {
    static COUNT: AtomicU32 = AtomicU32::new(0);
    let count = COUNT.fetch_add(1, Ordering::Relaxed);
    format!("web-{}-{count}", std::process::id())
}

fn viewer(
    config: &Config,
    at: &At,
    window: &Window,
    name: &str,
    fit: bool,
    pty: &Pty,
) -> io::Result<Child> {
    let target = format!("={name}:{}", window.id);
    #[rustfmt::skip]
    let args = [
        "-T", FEATURES,
        // -E: our environment is none for the windows it may open
        "new-session", "-E", "-f", if fit { "!ignore-size" } else { "ignore-size" },
        "-t", &window.session, "-s", name, "-c", &window.session_path,
        // Only now that it is attached: tmux ends unattached ones at once
        ";", "set-option", "destroy-unattached", "on",
        ";", "set-option", "@harness_viewer", "1",
        ";", "select-window", "-t", &target,
    ];
    let mut command = tmux(config, at, true, &args);
    // ssh passes TERM on
    command
        .env("TERM", "xterm-256color")
        .env("COLORTERM", "truecolor");
    pty.spawn(command)
}

/// Whether the viewer's size counts for the size of the window.
async fn set_fit(config: &Config, at: &At, name: &str, fit: bool) -> Result<(), String> {
    let session = format!("={name}");
    let args = ["list-clients", "-t", &session, "-F", "#{client_name}"];
    let client = run(tmux(config, at, false, &args)).await?;
    let flag = if fit { "!ignore-size" } else { "ignore-size" };
    let args = ["refresh-client", "-t", client.trim(), "-f", flag];
    run(tmux(config, at, false, &args)).await.map(drop)
}

async fn serve(
    config: &Config,
    at: &At,
    window: &Window,
    name: &str,
    (size, fit): (Size, bool),
    socket: WebSocket,
) -> io::Result<()> {
    let pty = Pty::open(size)?;
    // Killed when this returns; tmux then drops the viewer's session
    let _client = viewer(config, at, window, name, fit, &pty)?;
    let (mut to_page, mut from_page) = socket.split();

    let output = async {
        let mut buffer = vec![0; 32 * 1024];
        let mut ping = interval(PING);
        loop {
            let message = tokio::select! {
                read = pty.read(&mut buffer) => match read {
                    Ok(n) if n > 0 => Message::Binary(buffer[..n].to_vec().into()),
                    // EIO: the client has ended, by a detach for instance
                    _ => {
                        let ended = CloseFrame { code: 1000, reason: "ended".into() };
                        let _ = to_page.send(Message::Close(Some(ended))).await;
                        return;
                    }
                },
                _ = ping.tick() => Message::Ping(Vec::new().into()),
            };
            if to_page.send(message).await.is_err() {
                return;
            }
        }
    };
    let input = async {
        while let Ok(Some(Ok(message))) = timeout(SILENCE, from_page.next()).await {
            match message {
                Message::Binary(keys) => pty.write_all(&keys).await?,
                Message::Text(text) => match serde_json::from_str(&text) {
                    Ok(Control::Resize(size)) => pty.resize(size)?,
                    Ok(Control::Fit(fit)) => {
                        if let Err(error) = set_fit(config, at, name, fit).await {
                            tracing::warn!(error, "refresh-client");
                        }
                    }
                    Err(error) => tracing::debug!(%error, "control message"),
                },
                Message::Close(_) => break,
                Message::Ping(_) | Message::Pong(_) => {}
            }
        }
        Ok(())
    };
    tokio::select! {
        () = output => Ok(()),
        result = input => result,
    }
}

/// The near side of a pseudo-terminal. Dropping it hangs up on the client.
struct Pty {
    master: AsyncFd<OwnedFd>,
    slave: File,
}

fn check(result: libc::c_int) -> io::Result<libc::c_int> {
    if result < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(result)
}

impl Pty {
    fn open(size: Size) -> io::Result<Self> {
        // Close-on-exec from the start: a client that inherited the near side
        // of another terminal would keep that one from hanging up
        let flags = libc::O_RDWR | libc::O_NOCTTY | libc::O_CLOEXEC | libc::O_NONBLOCK;
        // SAFETY: plain calls; the descriptor is new and owned from here on.
        let master = unsafe { OwnedFd::from_raw_fd(check(libc::posix_openpt(flags))?) };
        let mut name = [0; 128];
        // SAFETY: the descriptor is open, and the buffer as long as we say.
        unsafe {
            check(libc::grantpt(master.as_raw_fd()))?;
            check(libc::unlockpt(master.as_raw_fd()))?;
            let error = libc::ptsname_r(master.as_raw_fd(), name.as_mut_ptr(), name.len());
            if error != 0 {
                return Err(io::Error::from_raw_os_error(error));
            }
        }
        // SAFETY: ptsname_r ended the name with a NUL.
        let name = unsafe { CStr::from_ptr(name.as_ptr()) };
        let name = PathBuf::from(name.to_string_lossy().into_owned());
        let slave = OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(libc::O_NOCTTY)
            .open(name)?;
        // SAFETY: an OwnedFd stays the same open descriptor until it is dropped,
        // and the AsyncFd owns it from here on.
        let master = unsafe { AsyncFd::register(master) }?;
        let pty = Self { master, slave };
        pty.resize(size)?;
        Ok(pty)
    }

    fn spawn(&self, mut command: Command) -> io::Result<Child> {
        command
            .stdin(Stdio::from(self.slave.try_clone()?))
            .stdout(Stdio::from(self.slave.try_clone()?))
            .stderr(Stdio::from(self.slave.try_clone()?));
        // SAFETY: only async-signal-safe calls between fork and exec.
        unsafe {
            command.pre_exec(|| {
                check(libc::setsid())?;
                check(libc::ioctl(0, libc::TIOCSCTTY as _, 0))?;
                Ok(())
            });
        }
        command.spawn()
    }

    fn resize(&self, size: Size) -> io::Result<()> {
        let size = libc::winsize {
            ws_row: size.rows.clamp(2, 400),
            ws_col: size.cols.clamp(2, 1000),
            ws_xpixel: 0,
            ws_ypixel: 0,
        };
        // SAFETY: the descriptor is open and `size` outlives the call.
        check(unsafe { libc::ioctl(self.master.as_raw_fd(), libc::TIOCSWINSZ as _, &size) })?;
        Ok(())
    }

    async fn read(&self, buffer: &mut [u8]) -> io::Result<usize> {
        loop {
            let mut ready = self.master.readable().await?;
            let read = ready.try_io(|fd| {
                // SAFETY: the buffer is as long as we say.
                let n =
                    unsafe { libc::read(fd.as_raw_fd(), buffer.as_mut_ptr().cast(), buffer.len()) };
                usize::try_from(n).map_err(|_| io::Error::last_os_error())
            });
            if let Ok(result) = read {
                return result;
            }
        }
    }

    async fn write_all(&self, mut bytes: &[u8]) -> io::Result<()> {
        while !bytes.is_empty() {
            let mut ready = self.master.writable().await?;
            let written = ready.try_io(|fd| {
                // SAFETY: the buffer is as long as we say.
                let n = unsafe { libc::write(fd.as_raw_fd(), bytes.as_ptr().cast(), bytes.len()) };
                usize::try_from(n).map_err(|_| io::Error::last_os_error())
            });
            if let Ok(result) = written {
                bytes = &bytes[result?..];
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_once_each() {
        let out =
            "@1\t0\t$0\tmain\tzsh\t/tmp\t/home/me\ta\tb\n@1\t3\t$1\tother\tzsh\t/tmp\t/\ta\nbad\n";
        let windows = parse_windows(out);
        assert_eq!(windows.len(), 1);
        assert_eq!(windows[0].name, "a\tb");
        assert_eq!(windows[0].session, "$0");
        assert_eq!(windows[0].session_path, "/home/me");
    }

    #[test]
    fn control_messages() {
        let resize = serde_json::from_str(r#"{"resize":{"cols":80,"rows":24}}"#);
        assert!(matches!(
            resize,
            Ok(Control::Resize(Size { cols: 80, rows: 24 }))
        ));
        assert!(matches!(
            serde_json::from_str(r#"{"fit":true}"#),
            Ok(Control::Fit(true))
        ));
    }
}
