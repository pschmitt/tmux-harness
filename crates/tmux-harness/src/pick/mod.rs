//! `tmux-harness pick`: a full-screen picker of the agent sessions the daemon
//! knows, for `tmux display-popup` or any plain terminal. It is a client of
//! the daemon's socket (`/v1/sessions`, `/v1/events`, messages and send); it
//! discovers nothing itself.

mod ansi;
mod client;
mod config;
mod state;
mod tmux;
mod ui;

use std::io::{IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use clap::Args as ClapArgs;
use ratatui::crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};

use client::{Client, Msg};
use state::{App, DaemonEvent, Key, Outcome, row_cells, sort_sessions};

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

    /// Print the sessions once, sorted, and exit.
    #[arg(long)]
    list: bool,
}

/// `explicit`, else `<runtime>/tmux-harness/<name>.sock` with the tmux
/// server's socket basename from `$TMUX` as the name, else `default`.
fn socket_path(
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
    if args.list {
        return list(&client);
    }
    match interactive(client, args.client) {
        Ok(code) => code,
        Err(e) => fail(&format!("terminal error: {e}")),
    }
}

fn list(client: &Client) -> i32 {
    let mut sessions = match client.sessions(true) {
        Ok(s) => s,
        Err(e) => return fail(&e),
    };
    sort_sessions(&mut sessions);
    let now = now();
    for s in &sessions {
        println!("{}", row_cells(s, now).join("\t"));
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

/// Captures the screen of the selected pane now and then every 500 ms; the
/// newest requested pane wins.
fn spawn_capture(tx: &Sender<Msg>) -> Sender<String> {
    let (req_tx, req_rx) = mpsc::channel::<String>();
    let t = tx.clone();
    std::thread::spawn(move || {
        let tmux = tmux::Tmux::default();
        let mut current: Option<String> = None;
        loop {
            match req_rx.recv_timeout(Duration::from_millis(500)) {
                Ok(p) => current = Some(p),
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => return,
            }
            while let Ok(newer) = req_rx.try_recv() {
                current = Some(newer);
            }
            if let Some(pane_id) = current.clone() {
                let screen = tmux.capture(&pane_id);
                if t.send(Msg::Screen { pane_id, screen }).is_err() {
                    return;
                }
            }
        }
    });
    req_tx
}

fn to_key(code: KeyCode, mods: KeyModifiers) -> Option<Key> {
    Some(match code {
        KeyCode::Char(c) if mods.contains(KeyModifiers::CONTROL) => Key::Ctrl(c),
        KeyCode::Char(c) => Key::Char(c),
        KeyCode::Enter => Key::Enter,
        KeyCode::Esc => Key::Esc,
        KeyCode::Backspace => Key::Backspace,
        KeyCode::Up => Key::Up,
        KeyCode::Down => Key::Down,
        KeyCode::Home => Key::Home,
        KeyCode::End => Key::End,
        _ => return None,
    })
}

fn interactive(client: Client, tmux_client: Option<String>) -> std::io::Result<i32> {
    let (tx, rx): (Sender<Msg>, Receiver<Msg>) = mpsc::channel();
    let preview_tx = spawn_workers(&client, &tx);
    let capture_tx = spawn_capture(&tx);
    let styles = config::AgentStyles::load();
    let mut app = App::new();
    let mut terminal = ratatui::init();
    let result = event_loop(
        &mut terminal,
        &mut app,
        &client,
        &tx,
        &rx,
        &(preview_tx, capture_tx),
        &(styles, tmux_client.as_deref()),
    );
    ratatui::restore();
    result
}

fn event_loop(
    terminal: &mut ratatui::DefaultTerminal,
    app: &mut App,
    client: &Client,
    tx: &Sender<Msg>,
    rx: &Receiver<Msg>,
    (preview_tx, capture_tx): &(Sender<(String, String)>, Sender<String>),
    (styles, tmux_client): &(config::AgentStyles, Option<&str>),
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
                    if app.total() == 0 {
                        app.apply(DaemonEvent::Snapshot(list));
                    } else {
                        app.apply_snippets(&list);
                    }
                }
                Msg::Preview { pane_id, text } => app.set_preview(pane_id, text),
                Msg::Status(s) => app.status = s,
                Msg::Screen { pane_id, screen } => app.set_screen(pane_id, screen),
                Msg::Variants(v) => app.variants = v,
            }
        }
        if let Some(s) = app.take_preview_request() {
            let _ = preview_tx.send((s.pane_id, s.id));
        }
        // Capture right away when the selection moves
        let pane = app.selected().map(|s| s.pane_id);
        if pane != captured {
            if let Some(p) = &pane {
                let _ = capture_tx.send(p.clone());
            }
            captured = pane;
        }
        terminal.draw(|f| ui::draw(f, app, now(), styles))?;

        if !event::poll(Duration::from_millis(200))? {
            continue;
        }
        let Event::Key(k) = event::read()? else {
            continue;
        };
        if k.kind == KeyEventKind::Release {
            continue;
        }
        let Some(key) = to_key(k.code, k.modifiers) else {
            continue;
        };
        match app.on_key(key) {
            Outcome::Continue => {}
            Outcome::Quit => return Ok(0),
            Outcome::Switch(s) => match tmux.switch_to(*tmux_client, &s) {
                Ok(()) => return Ok(0),
                Err(e) => app.status = e,
            },
            Outcome::Send { id, text } => {
                app.status = "sending...".into();
                let (c, t) = (client.clone(), tx.clone());
                std::thread::spawn(move || {
                    let msg = match c.send(&id, &text) {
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
