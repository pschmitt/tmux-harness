//! `tmux-harness pick`: a full-screen picker of the agent sessions the daemon
//! knows, for `tmux display-popup` or any plain terminal. It is a client of
//! the daemon's socket (`/v1/sessions`, `/v1/events`, messages and send); it
//! discovers nothing itself.

mod ansi;
pub(crate) mod client;
mod config;
pub mod kitty;
mod remote;
mod state;
pub(crate) mod tmux;
mod ui;

use std::io::{IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use clap::Args as ClapArgs;
use ratatui::crossterm::event::{
    self, DisableMouseCapture, EnableMouseCapture, Event, KeyCode, KeyEventKind, KeyModifiers,
    MouseButton, MouseEvent, MouseEventKind,
};

use client::{Client, Msg};
use remote::{Host, Ssh};
pub(crate) use state::Session;
use state::{App, DaemonEvent, Key, Mouse, Outcome, row_cells, sort_sessions};
use tmux_harness_core::config::Enter;

#[derive(ClapArgs)]
pub struct Args {
    /// The daemon's Unix socket. Default: the socket named like the current
    /// tmux server under $XDG_RUNTIME_DIR/tmux-harness, else default.sock.
    #[arg(long, env = "TMUX_HARNESS_SOCKET")]
    socket: Option<PathBuf>,

    /// The tmux client to switch on Enter, as `#{client_name}`; tmux picks
    /// one when omitted. Use it in a popup binding.
    #[arg(long, env = "TMUX_HARNESS_CLIENT")]
    client: Option<String>,

    /// Print the sessions once, sorted, and exit. The sessions of the
    /// configured `[[hosts]]` follow, with the host name as a seventh column.
    #[arg(long)]
    list: bool,
}

/// `explicit`, else `<runtime>/tmux-harness/<name>.sock` with the tmux
/// server's socket basename from `$TMUX` as the name, else `default`.
pub(crate) fn socket_path(
    explicit: Option<&Path>,
    runtime: Option<&str>,
    tmux: Option<&str>,
) -> Option<PathBuf> {
    if let Some(p) = explicit.filter(|p| !p.as_os_str().is_empty()) {
        return Some(p.to_path_buf());
    }
    let runtime = runtime.filter(|r| !r.is_empty())?;
    let name = tmux
        .and_then(|t| t.split(',').next())
        .and_then(|t| Path::new(t).file_name())
        .and_then(|n| n.to_str())
        .filter(|n| !n.is_empty())
        .unwrap_or("default");
    Some(
        PathBuf::from(runtime)
            .join("tmux-harness")
            .join(format!("{name}.sock")),
    )
}

/// The user id, from the owner of `/proc/self` (Linux).
pub(crate) fn uid() -> u32 {
    use std::os::unix::fs::MetadataExt;
    std::fs::metadata("/proc/self").map_or(0, |m| m.uid())
}

/// `$XDG_RUNTIME_DIR`, else `/run/user/UID`: an ssh session without a login
/// manager may not set it.
pub(crate) fn runtime_dir() -> String {
    std::env::var("XDG_RUNTIME_DIR")
        .ok()
        .filter(|r| !r.is_empty())
        .unwrap_or_else(|| format!("/run/user/{}", uid()))
}

/// The configured remote hosts without this machine, and a warning for a
/// broken config file.
fn remote_hosts() -> (Vec<Host>, Option<String>) {
    let (pick, entries, warning) = tmux_harness_core::config::load_pick_and_hosts();
    let mut hosts = remote::hosts_from(&entries, &remote::local_hostname());
    // A host's own setting wins over the `[pick]` default
    for h in &mut hosts {
        h.enter = Some(h.enter.unwrap_or(pick.enter));
    }
    (hosts, warning)
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// Reports a fatal problem. In a popup the screen vanishes on exit, so wait
/// for Enter when a person is looking.
fn fail(message: &str) -> i32 {
    eprintln!("tmux-harness pick: {message}");
    if std::io::stdin().is_terminal() && std::env::var_os("TMUX").is_some() {
        eprint!("Press Enter to close.");
        let _ = std::io::stderr().flush();
        let _ = std::io::stdin().read_line(&mut String::new());
    }
    1
}

pub fn run(args: Args) -> i32 {
    let Some(socket) = socket_path(
        args.socket.as_deref(),
        std::env::var("XDG_RUNTIME_DIR").ok().as_deref(),
        std::env::var("TMUX").ok().as_deref(),
    ) else {
        return fail("XDG_RUNTIME_DIR is not set; pass --socket");
    };
    let client = Client::new(socket.clone());
    if client.health().is_err() {
        return fail(&format!(
            "cannot reach tmux-harnessd at {}.\nStart it with `tmux-harnessd` (or its user service), \
             or pass --socket.",
            socket.display()
        ));
    }
    let (hosts, warning) = remote_hosts();
    if let Some(w) = warning {
        eprintln!("tmux-harness pick: {w}; no remote hosts");
    }
    if args.list {
        return list(&client, &hosts);
    }
    match interactive(client, hosts, args.client) {
        Ok(code) => code,
        Err(e) => fail(&format!("terminal error: {e}")),
    }
}

/// Prints sessions as tab-separated rows, sorted.
pub(crate) fn print_rows(mut sessions: Vec<Session>) {
    sort_sessions(&mut sessions);
    let now = now();
    for s in &sessions {
        println!("{}", row_cells(s, now).join("\t"));
    }
}

fn list(client: &Client, hosts: &[Host]) -> i32 {
    let mut sessions = match client.sessions(true) {
        Ok(s) => s,
        Err(e) => return fail(&e),
    };
    sort_sessions(&mut sessions);
    let now = now();
    for s in &sessions {
        println!("{}", row_cells(s, now).join("\t"));
    }
    // All hosts at once, printed in config order
    let ssh = Ssh::from_env();
    let handles: Vec<_> = hosts
        .iter()
        .map(|h| {
            let (h, ssh) = (h.clone(), ssh.clone());
            std::thread::spawn(move || (h.fetch_sessions(&ssh), h))
        })
        .collect();
    for handle in handles {
        let Ok((result, host)) = handle.join() else {
            continue;
        };
        match result {
            Ok(mut list) => {
                sort_sessions(&mut list);
                for s in &list {
                    println!("{}\t{}", row_cells(s, now).join("\t"), host.name);
                }
            }
            Err(e) => eprintln!("tmux-harness pick: {}: {e}", host.name),
        }
    }
    0
}

fn spawn_workers(client: &Client, tx: &Sender<Msg>) -> Sender<(String, String)> {
    // The event stream
    let (c, t) = (client.clone(), tx.clone());
    std::thread::spawn(move || c.watch(&t));

    // Snippets are not in the event stream: refresh them from the summary
    // listing now and then
    let (c, t) = (client.clone(), tx.clone());
    std::thread::spawn(move || {
        loop {
            if let Ok(list) = c.sessions(true)
                && t.send(Msg::Summary(list)).is_err()
            {
                return;
            }
            if t.send(Msg::Variants(tmux::Tmux::default().pane_agents()))
                .is_err()
            {
                return;
            }
            std::thread::sleep(Duration::from_secs(5));
        }
    });

    // Requests for the last reply of the selected session; only the newest
    // pending request is served
    let (req_tx, req_rx) = mpsc::channel::<(String, String)>();
    let (c, t) = (client.clone(), tx.clone());
    std::thread::spawn(move || {
        while let Ok(mut req) = req_rx.recv() {
            while let Ok(newer) = req_rx.try_recv() {
                req = newer;
            }
            let (pane_id, id) = req;
            let text = match c.last_reply(&id) {
                Ok(Some(text)) => text,
                Ok(None) => "(no reply yet)".to_string(),
                Err(e) => format!("(cannot load the reply: {e})"),
            };
            if t.send(Msg::Preview { pane_id, text }).is_err() {
                return;
            }
        }
    });
    req_tx
}

/// A pane to capture: the session's key, the host (none: local) and the pane.
type CaptureRequest = (String, Option<Host>, String);

/// Captures the screen of the selected pane now and then every 500 ms; the
/// newest requested pane wins. A remote pane is captured over ssh.
fn spawn_capture(tx: &Sender<Msg>, ssh: &Ssh) -> Sender<CaptureRequest> {
    let (req_tx, req_rx) = mpsc::channel::<CaptureRequest>();
    let (t, ssh) = (tx.clone(), ssh.clone());
    std::thread::spawn(move || {
        let tmux = tmux::Tmux::default();
        let mut current: Option<CaptureRequest> = None;
        loop {
            match req_rx.recv_timeout(Duration::from_millis(500)) {
                Ok(p) => current = Some(p),
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => return,
            }
            while let Ok(newer) = req_rx.try_recv() {
                current = Some(newer);
            }
            if let Some((key, host, pane)) = current.clone() {
                let screen = match &host {
                    Some(h) => h.capture(&ssh, &pane),
                    None => tmux.capture(&pane),
                };
                if t.send(Msg::Screen {
                    pane_id: key,
                    screen,
                })
                .is_err()
                {
                    return;
                }
            }
        }
    });
    req_tx
}

fn to_key(code: KeyCode, mods: KeyModifiers) -> Option<Key> {
    let ctrl = mods.contains(KeyModifiers::CONTROL);
    let alt = mods.contains(KeyModifiers::ALT);
    let scroll = alt || mods.contains(KeyModifiers::SHIFT);
    Some(match code {
        KeyCode::Char(c) if ctrl => Key::Ctrl(c.to_ascii_lowercase()),
        // Alt-letter has no meaning here and must not type the letter
        KeyCode::Char(_) if alt => return None,
        KeyCode::Char(c) => Key::Char(c),
        KeyCode::Enter if alt => Key::AltEnter,
        KeyCode::Enter => Key::Enter,
        KeyCode::Tab => Key::Tab,
        KeyCode::Esc => Key::Esc,
        KeyCode::Backspace => Key::Backspace,
        KeyCode::Up if scroll => Key::PreviewUp,
        KeyCode::Down if scroll => Key::PreviewDown,
        KeyCode::Up => Key::Up,
        KeyCode::Down => Key::Down,
        KeyCode::PageUp => Key::PageUp,
        KeyCode::PageDown => Key::PageDown,
        KeyCode::Home => Key::Home,
        KeyCode::End => Key::End,
        _ => return None,
    })
}

fn to_mouse(m: MouseEvent) -> Option<Mouse> {
    let (col, row) = (m.column, m.row);
    match m.kind {
        MouseEventKind::Down(MouseButton::Left) => Some(Mouse::Click { col, row }),
        MouseEventKind::ScrollUp => Some(Mouse::WheelUp { col, row }),
        MouseEventKind::ScrollDown => Some(Mouse::WheelDown { col, row }),
        _ => None,
    }
}

/// Turns mouse reporting on and puts the terminal back on drop and on panic
/// (ratatui's own panic hook restores raw mode and the screen, not the mouse).
struct MouseCapture;

impl MouseCapture {
    fn enable() -> std::io::Result<Self> {
        ratatui::crossterm::execute!(std::io::stdout(), EnableMouseCapture)?;
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            let _ = ratatui::crossterm::execute!(std::io::stdout(), DisableMouseCapture);
            previous(info);
        }));
        Ok(Self)
    }
}

impl Drop for MouseCapture {
    fn drop(&mut self) {
        let _ = ratatui::crossterm::execute!(std::io::stdout(), DisableMouseCapture);
    }
}

/// What the event loop needs besides the app and the channels.
struct Context {
    client: Client,
    ssh: Ssh,
    hosts: Vec<Host>,
    styles: config::AgentStyles,
    tmux_client: Option<String>,
    local_name: String,
}

fn interactive(
    client: Client,
    hosts: Vec<Host>,
    tmux_client: Option<String>,
) -> std::io::Result<i32> {
    let (tx, rx): (Sender<Msg>, Receiver<Msg>) = mpsc::channel();
    let ssh = Ssh::from_env();
    let preview_tx = spawn_workers(&client, &tx);
    let capture_tx = spawn_capture(&tx, &ssh);
    remote::spawn_pollers(&hosts, &ssh, &tx);
    let ctx = Context {
        client,
        ssh,
        styles: config::AgentStyles::load(),
        tmux_client,
        local_name: short_hostname(),
        hosts,
    };
    let names: Vec<String> = ctx.hosts.iter().map(|h| h.name.clone()).collect();
    let mut app = App::with_hosts(&names);
    app.local_name = ctx.local_name.clone();
    let mut terminal = ratatui::init();
    let mouse = MouseCapture::enable();
    let result = event_loop(
        &mut terminal,
        &mut app,
        &ctx,
        &tx,
        &rx,
        &(preview_tx, capture_tx),
    );
    drop(mouse);
    ratatui::restore();
    result
}

/// This machine's name without the domain, for the host column.
fn short_hostname() -> String {
    let h = remote::local_hostname();
    h.split('.').next().unwrap_or(&h).to_string()
}

fn event_loop(
    terminal: &mut ratatui::DefaultTerminal,
    app: &mut App,
    ctx: &Context,
    tx: &Sender<Msg>,
    rx: &Receiver<Msg>,
    (preview_tx, capture_tx): &(Sender<(String, String)>, Sender<CaptureRequest>),
) -> std::io::Result<i32> {
    let tmux = tmux::Tmux::default();
    let mut captured: Option<String> = None;
    loop {
        while let Ok(msg) = rx.try_recv() {
            match msg {
                Msg::Event(ev) => app.apply(ev),
                Msg::Connected => app.connected = true,
                Msg::Disconnected => app.connected = false,
                Msg::Summary(list) => {
                    // A summary listing can predate the first snapshot
                    if app.local_total() == 0 {
                        app.apply(DaemonEvent::Snapshot(list));
                    } else {
                        app.apply_snippets(&list);
                    }
                }
                Msg::Preview { pane_id, text } => app.set_preview(pane_id, text),
                Msg::Status(s) => app.status = s,
                Msg::Screen { pane_id, screen } => app.set_screen(pane_id, screen),
                Msg::Variants(v) => app.variants = v,
                Msg::Host { name, result } => app.set_host(&name, result),
            }
        }
        if let Some(s) = app.take_preview_request()
            && s.host.is_empty()
        {
            let _ = preview_tx.send((s.pane_id, s.id));
        }
        // Capture right away when the selection moves
        let selected = app.selected();
        let key = selected.as_ref().map(|s| s.key());
        if key != captured {
            if let Some(s) = &selected {
                let host = ctx.hosts.iter().find(|h| h.name == s.host).cloned();
                let _ = capture_tx.send((s.key(), host, s.pane_id.clone()));
            }
            captured = key;
        }
        terminal.draw(|f| ui::draw(f, app, now(), &ctx.styles))?;

        if !event::poll(Duration::from_millis(200))? {
            continue;
        }
        // Handle everything that is pending before drawing again: a wheel
        // notch sends several events
        let mut outcome = Outcome::Continue;
        loop {
            let key = match event::read()? {
                Event::Key(k) if k.kind != KeyEventKind::Release => to_key(k.code, k.modifiers),
                Event::Mouse(m) => {
                    if let Some(m) = to_mouse(m) {
                        outcome = app.on_mouse(m, std::time::Instant::now());
                    }
                    None
                }
                _ => None,
            };
            if let Some(key) = key {
                outcome = app.on_key(key);
            }
            if outcome != Outcome::Continue || !event::poll(Duration::ZERO)? {
                break;
            }
        }
        let force_window = matches!(outcome, Outcome::SwitchWindow(_));
        match outcome {
            Outcome::Continue => {}
            Outcome::Quit => return Ok(0),
            Outcome::Switch(s) | Outcome::SwitchWindow(s) => {
                let result = if s.host.is_empty() {
                    tmux.switch_to(ctx.tmux_client.as_deref(), &s)
                } else {
                    match ctx.hosts.iter().find(|h| h.name == s.host) {
                        Some(h) => {
                            let enter = if force_window {
                                Enter::Window
                            } else {
                                h.enter.unwrap_or_default()
                            };
                            tmux.enter_remote(ctx.tmux_client.as_deref(), &ctx.ssh, h, &s, enter)
                        }
                        None => Err(format!("unknown host {}", s.host)),
                    }
                };
                match result {
                    Ok(()) => return Ok(0),
                    Err(e) => app.status = e,
                }
            }
            Outcome::Send { host, id, text } => {
                app.status = "sending...".into();
                let (c, t) = (ctx.client.clone(), tx.clone());
                let remote = ctx
                    .hosts
                    .iter()
                    .find(|h| h.name == host)
                    .map(|h| (h.clone(), ctx.ssh.clone()));
                std::thread::spawn(move || {
                    let result = match remote {
                        Some((h, ssh)) => h.send(&ssh, &id, &text),
                        None => c.send(&id, &text),
                    };
                    let msg = match result {
                        Ok(()) => "sent".to_string(),
                        Err(e) => e,
                    };
                    let _ = t.send(Msg::Status(msg));
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terminal_keys_map_to_picker_keys() {
        let (none, ctrl, alt, shift) = (
            KeyModifiers::NONE,
            KeyModifiers::CONTROL,
            KeyModifiers::ALT,
            KeyModifiers::SHIFT,
        );
        assert_eq!(to_key(KeyCode::Char('q'), none), Some(Key::Char('q')));
        assert_eq!(to_key(KeyCode::Char('Q'), shift), Some(Key::Char('Q')));
        assert_eq!(to_key(KeyCode::Char('w'), ctrl), Some(Key::Ctrl('w')));
        assert_eq!(to_key(KeyCode::Char('x'), alt), None);
        assert_eq!(to_key(KeyCode::Enter, none), Some(Key::Enter));
        assert_eq!(to_key(KeyCode::Enter, alt), Some(Key::AltEnter));
        assert_eq!(to_key(KeyCode::Tab, none), Some(Key::Tab));
        assert_eq!(to_key(KeyCode::Up, none), Some(Key::Up));
        assert_eq!(to_key(KeyCode::Up, shift), Some(Key::PreviewUp));
        assert_eq!(to_key(KeyCode::Down, alt), Some(Key::PreviewDown));
        assert_eq!(to_key(KeyCode::PageDown, none), Some(Key::PageDown));
        assert_eq!(to_key(KeyCode::F(1), none), None);
    }

    #[test]
    fn mouse_events_map() {
        let ev = |kind| MouseEvent {
            kind,
            column: 4,
            row: 2,
            modifiers: KeyModifiers::NONE,
        };
        assert_eq!(
            to_mouse(ev(MouseEventKind::Down(MouseButton::Left))),
            Some(Mouse::Click { col: 4, row: 2 })
        );
        assert_eq!(to_mouse(ev(MouseEventKind::Down(MouseButton::Right))), None);
        assert_eq!(to_mouse(ev(MouseEventKind::Moved)), None);
        assert_eq!(
            to_mouse(ev(MouseEventKind::ScrollUp)),
            Some(Mouse::WheelUp { col: 4, row: 2 })
        );
    }

    #[test]
    fn socket_resolution() {
        assert_eq!(
            socket_path(Some(Path::new("/x.sock")), None, None),
            Some("/x.sock".into())
        );
        assert_eq!(
            socket_path(None, Some("/run/u"), Some("/tmp/tmux-1/work,1,0")),
            Some("/run/u/tmux-harness/work.sock".into())
        );
        assert_eq!(
            socket_path(None, Some("/run/u"), None),
            Some("/run/u/tmux-harness/default.sock".into())
        );
        assert_eq!(socket_path(None, None, None), None);
    }
}
