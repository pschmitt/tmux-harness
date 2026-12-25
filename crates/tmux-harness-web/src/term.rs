//! Terminals: a tmux client in a PTY for each open one, its bytes over a
//! WebSocket. See `docs/web.md`, "Terminals".
//!
//! It is a plain client of the user's own session, as in any other terminal:
//! no session is made for it, and none may ever be ended with it. What window
//! it shows can change from elsewhere, so the page is told.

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
use tokio::sync::{Notify, mpsc};
use tokio::time::{interval, sleep, timeout};

use crate::Config;
use crate::remote::{At, quote};

const PING: Duration = Duration::from_secs(30);
/// A browser that is gone without a word must not stay attached.
const SILENCE: Duration = Duration::from_secs(90);
const MAX_INPUT: usize = 1 << 20;
/// Between the end of its terminal and that of a client, and for the page's goodbye.
const REAP: Duration = Duration::from_secs(2);
/// What xterm.js can do and `xterm-256color` does not say.
const FEATURES: &str = "256,RGB,clipboard,focus,hyperlinks,sixel,strikethrough,sync,usstyle";
/// How long after new output to look whether another window is shown.
const FOLLOW: Duration = Duration::from_secs(2);
/// Not those of the viewers that older versions made.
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
}

const FORMAT: &str = "#{window_id}\t#{window_index}\t#{session_id}\t#{session_name}\t#{pane_current_command}\t#{pane_current_path}\t#{window_name}";

fn parse_windows(out: &str) -> Vec<Window> {
    let mut windows: Vec<Window> = Vec::new();
    for line in out.lines() {
        let fields: Vec<&str> = line.splitn(7, '\t').collect();
        let [id, index, session, session_name, command, cwd, name] = fields[..] else {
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
    /// Of all cells, in pixels: without, tmux cannot place Sixel images.
    #[serde(default)]
    width: u16,
    #[serde(default)]
    height: u16,
}

#[derive(Deserialize)]
pub struct Attach {
    cols: u16,
    rows: u16,
    #[serde(default)]
    width: u16,
    #[serde(default)]
    height: u16,
    /// Whether this terminal's size counts from the start.
    #[serde(default)]
    fit: bool,
    /// Back after a lost connection: whatever the session shows by now stays.
    #[serde(default)]
    again: bool,
}

/// What the page says besides keystrokes, which are binary messages.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
enum Control {
    Resize(Size),
    /// Whether this terminal's size counts for the size of the window.
    Fit(bool),
    /// Back from the history, which is a mode of the pane.
    Bottom(bool),
    /// On to the next window of the session, or back to the one before.
    Next(bool),
}

pub async fn attach(
    State(config): State<Arc<Config>>,
    Extension(at): Extension<At>,
    Path(window): Path<u32>,
    Query(asked): Query<Attach>,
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
            let mark = mark();
            if let Err(error) = serve(&config, &at, &window, &mark, &asked, socket).await {
                tracing::warn!(%error, "terminal");
            }
            // A mosh-server would keep its client attached
            if at.0.as_ref().is_some_and(|remote| remote.mosh)
                && let Ok(Some(client)) = client(&config, &at, &mark).await
            {
                let _ = run(tmux(
                    &config,
                    &at,
                    false,
                    &["detach-client", "-t", &client.name],
                ))
                .await;
            }
            let _ = run(tmux(&config, &at, false, &["set-option", "-su", &mark])).await;
        })
}

/// A server option in which a new client says who it is.
fn mark() -> String {
    static COUNT: AtomicU32 = AtomicU32::new(0);
    let count = COUNT.fetch_add(1, Ordering::Relaxed);
    format!("@harness_web_{}_{count}", std::process::id())
}

fn viewer(
    config: &Config,
    at: &At,
    window: &Window,
    mark: &str,
    asked: &Attach,
    pty: &mut Pty,
) -> io::Result<Child> {
    let target = if asked.again {
        window.session.clone()
    } else {
        format!("{}:{}", window.session, window.id)
    };
    #[rustfmt::skip]
    let args = [
        "-T", FEATURES,
        // -E: our environment is none for the windows it may open
        "attach-session", "-E", "-f", if asked.fit { "!ignore-size" } else { "ignore-size" },
        "-t", &target,
        ";", "set-option", "-sF", mark, "#{client_name} #{client_pid}",
    ];
    let mut command = tmux(config, at, true, &args);
    // ssh passes TERM on
    command
        .env("TERM", "xterm-256color")
        .env("COLORTERM", "truecolor");
    pty.spawn(command)
}

#[derive(Debug, PartialEq, Eq)]
struct Client {
    name: String,
    window: String,
    view: View,
}

/// How what the client shows relates to the window.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
struct View {
    /// Columns of the window.
    cols: u32,
    /// Columns of this client: less than `cols`, and the rest is out of reach.
    shown: u32,
    /// The pane is in its history.
    mode: bool,
}

/// The first line is what the mark says; one line for each client follows. A
/// name alone may be another's by now, so the process has to be the same too.
fn parse_client(out: &str) -> Option<Client> {
    let (mark, clients) = out.split_once('\n')?;
    let (name, _) = mark.rsplit_once(' ')?;
    clients.lines().find_map(|line| {
        let mut fields = line.split('\t');
        if fields.next()? != mark {
            return None;
        }
        let window = fields.next()?;
        let shown = fields.next()?.parse().ok()?;
        let cols = fields.next()?.parse().ok()?;
        // Those that `send-keys -X cancel` leaves
        let mode = matches!(fields.next()?, "copy-mode" | "view-mode");
        Some(Client {
            name: name.into(),
            window: window.into(),
            view: View { cols, shown, mode },
        })
    })
}

/// Our client as tmux knows it, while it is attached.
async fn client(config: &Config, at: &At, mark: &str) -> Result<Option<Client>, String> {
    #[rustfmt::skip]
    let args = [
        "show-options", "-sqv", mark,
        ";", "list-clients", "-F",
        "#{client_name} #{client_pid}\t#{window_id}\t#{client_width}\t#{window_width}\t#{pane_mode}",
    ];
    let out = run(tmux(config, at, false, &args)).await?;
    Ok(parse_client(&out))
}

/// The key that starts tmux's own bindings in that session, as tmux names it.
async fn prefix(config: &Config, at: &At, session: &str) -> Result<String, String> {
    let args = ["show-options", "-Aqv", "-t", session, "prefix"];
    let out = run(tmux(config, at, false, &args)).await?;
    Ok(out.trim().into())
}

/// Leaves the history of the pane the client shows, if it is in it.
async fn to_bottom(config: &Config, at: &At, mark: &str) -> Result<(), String> {
    let window = client(config, at, mark)
        .await?
        .ok_or("no such client")?
        .window;
    let cancel = format!("send-keys -t {window} -X cancel");
    let args = ["if-shell", "-F", "-t", &window, "#{pane_in_mode}", &cancel];
    run(tmux(config, at, false, &args)).await.map(drop)
}

/// The next window, or the one before. Over the connection there is: a second
/// client would turn the session when it attaches, which can be too late.
async fn step(config: &Config, at: &At, session: &str, next: bool) -> Result<(), String> {
    let command = if next {
        "next-window"
    } else {
        "previous-window"
    };
    let args = [command, "-t", session];
    run(tmux(config, at, false, &args)).await.map(drop)
}

/// Whether the viewer's size counts for the size of the window.
async fn set_fit(config: &Config, at: &At, mark: &str, fit: bool) -> Result<(), String> {
    let client = client(config, at, mark).await?.ok_or("no such client")?;
    let flag = if fit { "!ignore-size" } else { "ignore-size" };
    let args = ["refresh-client", "-t", &client.name, "-f", flag];
    run(tmux(config, at, false, &args)).await.map(drop)
}

async fn serve(
    config: &Config,
    at: &At,
    window: &Window,
    mark: &str,
    asked: &Attach,
    socket: WebSocket,
) -> io::Result<()> {
    let mut pty = Pty::open(Size {
        cols: asked.cols,
        rows: asked.rows,
        width: asked.width,
        height: asked.height,
    })?;
    // Killed when this returns, which detaches it
    let mut attached = viewer(config, at, window, mark, asked, &mut pty)?;
    let drawn = Notify::new();
    let (follow, mut followed) = mpsc::channel(1);
    let (mut to_page, mut from_page) = socket.split();

    let output = async {
        let mut buffer = vec![0; 32 * 1024];
        let mut ping = interval(PING);
        loop {
            let message = tokio::select! {
                read = pty.read(&mut buffer) => match read {
                    Ok(n) if n > 0 => {
                        drawn.notify_one();
                        Message::Binary(buffer[..n].to_vec().into())
                    }
                    // EIO: the client has ended, by a detach for instance. ssh
                    // says 255 when it was the connection, and the page is to
                    // come back then
                    _ => {
                        let status = timeout(REAP, attached.wait()).await;
                        let status = status.ok().and_then(Result::ok).and_then(|s| s.code());
                        let (code, reason) = if at.0.is_some() && status == Some(255) {
                            (1001, "lost")
                        } else {
                            (1000, "ended")
                        };
                        let frame = CloseFrame { code, reason: reason.into() };
                        let _ = to_page.send(Message::Close(Some(frame))).await;
                        return;
                    }
                },
                Some(news) = followed.recv() => Message::Text(String::into(news)),
                _ = ping.tick() => Message::Ping(Vec::new().into()),
            };
            if to_page.send(message).await.is_err() {
                return;
            }
        }
    };
    // tmux tells nobody which window a client shows, but it draws the new one
    let watch = async {
        let say = async |news: serde_json::Value| {
            let _ = follow.send(news.to_string()).await;
        };
        if let Ok(key) = prefix(config, at, &window.session).await {
            say(serde_json::json!({ "prefix": key })).await;
        }
        let mut shown = window.id.clone();
        let mut view = View::default();
        loop {
            drawn.notified().await;
            sleep(FOLLOW).await;
            let Ok(Some(client)) = client(config, at, mark).await else {
                continue;
            };
            if client.window != shown {
                shown.clone_from(&client.window);
                say(serde_json::json!({ "window": client.window })).await;
            }
            if client.view != view {
                view = client.view;
                say(serde_json::json!({ "view": view })).await;
            }
        }
    };
    let input = async {
        while let Ok(Some(Ok(message))) = timeout(SILENCE, from_page.next()).await {
            match message {
                // Fails once the client has ended, which `output` tells the page
                Message::Binary(keys) => {
                    let _ = pty.write_all(&keys).await;
                }
                Message::Text(text) => match serde_json::from_str(&text) {
                    Ok(Control::Resize(size)) => pty.resize(size)?,
                    Ok(Control::Fit(fit)) => {
                        if let Err(error) = set_fit(config, at, mark, fit).await {
                            tracing::warn!(error, "refresh-client");
                        }
                    }
                    Ok(Control::Bottom(asked)) => {
                        if asked && let Err(error) = to_bottom(config, at, mark).await {
                            tracing::warn!(error, "send-keys");
                        }
                    }
                    // Also refused when there is no other window
                    Ok(Control::Next(next)) => {
                        if let Err(error) = step(config, at, &window.session, next).await {
                            tracing::debug!(error, "next-window");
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
        () = output => {}
        () = watch => {}
        result = input => return result,
    }
    // Hanging up on something unread can cost the page the reason it was just
    // told; it answers with a close of its own
    let answer = async { while let Some(Ok(_)) = from_page.next().await {} };
    let _ = timeout(REAP, answer).await;
    Ok(())
}

/// The near side of a pseudo-terminal. Dropping it hangs up on the client.
struct Pty {
    master: AsyncFd<OwnedFd>,
    /// The client's end, ours only until it runs: while anybody else has it
    /// open, nothing tells us that the client is gone, and what is typed is
    /// still echoed.
    slave: Option<File>,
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
        let pty = Self {
            master,
            slave: Some(slave),
        };
        pty.resize(size)?;
        Ok(pty)
    }

    fn spawn(&mut self, mut command: Command) -> io::Result<Child> {
        let slave = self.slave.take().ok_or(io::ErrorKind::NotConnected)?;
        command
            .stdin(Stdio::from(slave.try_clone()?))
            .stdout(Stdio::from(slave.try_clone()?))
            .stderr(Stdio::from(slave));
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
            ws_xpixel: size.width,
            ws_ypixel: size.height,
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
        let out = "@1\t0\t$0\tmain\tzsh\t/tmp\ta\tb\n@1\t3\t$1\tother\tzsh\t/tmp\ta\nbad\n";
        let windows = parse_windows(out);
        assert_eq!(windows.len(), 1);
        assert_eq!(windows[0].name, "a\tb");
        assert_eq!(windows[0].session, "$0");
    }

    #[test]
    fn our_client_among_others() {
        let others = "/dev/pts/1 11\t@1\t80\t80\t\n/dev/pts/2 22\t@5\t42\t160\tcopy-mode\n";
        let ours = Client {
            name: "/dev/pts/2".into(),
            window: "@5".into(),
            view: View {
                cols: 160,
                shown: 42,
                mode: true,
            },
        };
        let found = |mark| parse_client(&format!("{mark}\n{others}"));
        assert_eq!(found("/dev/pts/2 22"), Some(ours));
        assert_eq!(found("/dev/pts/2 33"), None, "another has the name now");
        assert_eq!(parse_client(others), None, "no mark");
    }

    #[test]
    fn control_messages() {
        let resize = serde_json::from_str(r#"{"resize":{"cols":80,"rows":24}}"#);
        assert!(matches!(
            resize,
            Ok(Control::Resize(Size {
                cols: 80,
                rows: 24,
                width: 0,
                height: 0
            }))
        ));
        assert!(matches!(
            serde_json::from_str(r#"{"bottom":true}"#),
            Ok(Control::Bottom(true))
        ));
        assert!(matches!(
            serde_json::from_str(r#"{"fit":true}"#),
            Ok(Control::Fit(true))
        ));
    }
}
