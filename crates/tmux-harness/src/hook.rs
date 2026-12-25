//! `tmux-harness hook`: reports an agent hook event to the daemon, which owns
//! the agent state. A hook must never fail or slow the agent's turn and some
//! agents interpret a hook's stdout: every error is ignored, nothing is
//! printed and tmux is not touched.
//!
//! With `--wait`, a `PermissionRequest` event is held open until the daemon
//! has a decision, which is printed as Claude's hook output. Without one (the
//! daemon is not running, the request was cancelled, the deadline passed, a
//! SIGTERM) the command exits 0 with no output, and the agent's own dialog
//! decides.
//!
//! `Elicitation` (a form of an MCP server) is held the same way.
//!
//! An agent that another agent of the pane started (`claude -p` from its shell) inherits the
//! pane; its events are marked `nested` and do not move the pane's session.
//!
//! A `PostToolUse` that starts long-running work in a pane without a panel
//! also prints a reminder to open one (see `nudge`).

use std::env;
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use tmux_harness_core::agy_server::Server;

use serde_json::{Value, json};

const MAX_INPUT: u64 = 4 << 20;
const SOCKET_TIMEOUT: Duration = Duration::from_millis(300);

/// How `hook` runs.
pub struct Options {
    /// Hold a `PermissionRequest` open for the daemon's decision.
    pub wait: bool,
    /// The longest to wait, in seconds: a bit under the hook's configured
    /// `timeout`, so that this command ends, not the agent's kill.
    pub timeout: u64,
    /// See [`tmux_harness_core::bypass_bash`].
    pub allow_bash_in_bypass: bool,
}

pub fn run(opts: Options) {
    if opts.wait {
        exit_quietly_on_term();
    }
    let pane = env::var("TMUX_PANE").ok().filter(|p| !p.is_empty());
    if pane.is_none() && !opts.allow_bash_in_bypass {
        return;
    }
    let mut input = String::new();
    let _ = std::io::stdin().take(MAX_INPUT).read_to_string(&mut input);
    let event: Value = serde_json::from_str(&input).unwrap_or_default();
    // Nobody is asked, so the daemon has nothing to show
    if opts.allow_bash_in_bypass
        && tmux_harness_core::bypass_bash::allows(&event, &env::var("HOME").unwrap_or_default())
    {
        println!(
            "{}",
            tmux_harness_core::permission::hook_output(true, None, None)
        );
        return;
    }
    let Some(pane) = pane else { return };

    if let Some(socket) = socket_path(
        env::var("TMUX_HARNESS_SOCKET").ok().as_deref(),
        env::var("XDG_RUNTIME_DIR").ok().as_deref(),
        env::var("TMUX").ok().as_deref(),
    ) {
        let above = ancestors();
        let nested = is_nested(&above)
            || above.iter().any(|p| agent_of(p) == Some("agy"))
                && runs_in_agy_server(&above, Server::discover().map(|d| d.pid));
        let asks = matches!(
            event["hook_event_name"].as_str(),
            Some("PermissionRequest" | "Elicitation")
        );
        // (Nobody can be asked for a nested agent: the pane shows the outer one)
        if opts.wait && asks && !nested {
            let timeout = Duration::from_secs(opts.timeout);
            if let Some(output) = wait_for_decision(&socket, &pane, &event, timeout) {
                println!("{output}");
            }
        } else {
            let _ = post(&socket, &http_request(&pane, &event, false, nested));
        }
    }
    // After the report, so the nudge's tmux calls never delay the daemon
    if let Some(output) = crate::nudge::handle(&pane, &event) {
        println!("{output}");
    }
}

/// SIGTERM (the agent's timeout) and SIGINT end the command at once, with
/// status 0 and nothing printed.
fn exit_quietly_on_term() {
    unsafe extern "C" {
        fn signal(signum: i32, handler: extern "C" fn(i32)) -> usize;
        fn _exit(status: i32) -> !;
    }
    extern "C" fn quit(_: i32) {
        // SAFETY: `_exit` is async-signal-safe
        unsafe { _exit(0) }
    }
    // SAFETY: installs a handler that only calls `_exit`; 2 and 15 are SIGINT
    // and SIGTERM on every platform we run on
    unsafe {
        signal(2, quit);
        signal(15, quit);
    }
}

// --- the daemon -------------------------------------------------------------

/// `$TMUX_HARNESS_SOCKET`, else `$XDG_RUNTIME_DIR/tmux-harness/<name>.sock`
/// with the tmux socket's basename (first field of `$TMUX`) as the name.
pub(crate) fn socket_path(
    explicit: Option<&str>,
    runtime: Option<&str>,
    tmux: Option<&str>,
) -> Option<PathBuf> {
    if let Some(p) = explicit.filter(|p| !p.is_empty()) {
        return Some(PathBuf::from(p));
    }
    let tmux_socket = tmux?.split(',').next().filter(|s| !s.is_empty())?;
    let name = Path::new(tmux_socket).file_name()?.to_str()?;
    let runtime = runtime.filter(|r| !r.is_empty())?;
    Some(
        PathBuf::from(runtime)
            .join("tmux-harness")
            .join(format!("{name}.sock")),
    )
}

/// The bytes of `POST /v1/hook`; `wait` asks the daemon to hold a
/// `PermissionRequest` until it has a decision.
fn http_request(pane: &str, event: &Value, wait: bool, nested: bool) -> Vec<u8> {
    let mut body = json!({ "pane_id": pane, "event": event });
    if wait {
        body["wait"] = json!(true);
    }
    if nested {
        body["nested"] = json!(true);
    }
    let body = body.to_string();
    let mut req = format!(
        "POST /v1/hook HTTP/1.1\r\nHost: tmux-harness\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    )
    .into_bytes();
    req.extend_from_slice(body.as_bytes());
    req
}

pub(crate) fn report(socket: &Path, pane: &str, event: &Value) -> std::io::Result<()> {
    post(socket, &http_request(pane, event, false, false))
}

fn post(socket: &Path, request: &[u8]) -> std::io::Result<()> {
    let mut stream = UnixStream::connect(socket)?;
    stream.set_write_timeout(Some(SOCKET_TIMEOUT))?;
    stream.set_read_timeout(Some(SOCKET_TIMEOUT))?;
    stream.write_all(request)?;
    // Wait for the status line so the daemon has the event before we exit;
    // its value is ignored
    let mut status = [0u8; 12];
    stream.read_exact(&mut status)?;
    Ok(())
}

/// Posts the request and blocks for the daemon's answer: the hook output to
/// print. `None` for everything else: no daemon, 204 (no decision), an
/// answer that is not a hook output, or `timeout` passing. Closing the
/// connection on the way out tells the daemon the request is abandoned. A daemon that goes away
/// (a restart) is given [`RESTART`] to come back, and is asked again.
fn wait_for_decision(
    socket: &Path,
    pane: &str,
    event: &Value,
    timeout: Duration,
) -> Option<String> {
    let deadline = Instant::now() + timeout;
    let mut gone_at: Option<Instant> = None;
    loop {
        match ask(socket, pane, event, deadline) {
            Asked::Answer(output) => return output,
            // Never there: the agent's own dialog decides at once
            Asked::NoDaemon if gone_at.is_none() => return None,
            Asked::NoDaemon => {}
            Asked::Gone => gone_at = Some(Instant::now()),
        }
        if gone_at.is_some_and(|t| t.elapsed() > RESTART) || Instant::now() >= deadline {
            return None;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// How long a daemon that went away may take to come back.
const RESTART: Duration = Duration::from_secs(20);

enum Asked {
    /// What the daemon answered, or nothing in time.
    Answer(Option<String>),
    NoDaemon,
    /// The connection ended without a response.
    Gone,
}

fn ask(socket: &Path, pane: &str, event: &Value, deadline: Instant) -> Asked {
    let Ok(stream) = UnixStream::connect(socket) else {
        return Asked::NoDaemon;
    };
    match read_response(stream, &http_request(pane, event, true, false), deadline) {
        Some(response) if response.is_empty() => Asked::Gone,
        Some(response) => Asked::Answer(hook_output(&response)),
        None => Asked::Answer(None),
    }
}

/// The response to `request`, empty when the connection ended without one; `None` when the
/// deadline passed.
fn read_response(mut stream: UnixStream, request: &[u8], deadline: Instant) -> Option<Vec<u8>> {
    stream.set_write_timeout(Some(SOCKET_TIMEOUT)).ok()?;
    if stream.write_all(request).is_err() {
        return Some(Vec::new());
    }
    let mut response = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        let left = deadline.checked_duration_since(Instant::now())?;
        stream
            .set_read_timeout(Some(left.max(Duration::from_millis(1))))
            .ok()?;
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => response.extend_from_slice(&chunk[..n]),
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) if e.kind() == std::io::ErrorKind::ConnectionReset => return Some(Vec::new()),
            Err(_) => return None,
        }
        if response.len() as u64 > MAX_INPUT {
            return None;
        }
    }
    Some(response)
}

// --- nested agents ----------------------------------------------------------

/// A process above this one: its pid's parent, name and executable's file name.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Ancestor {
    pid: u32,
    comm: String,
    exe: String,
}

fn ancestors() -> Vec<Ancestor> {
    let mut out = Vec::new();
    let mut pid = std::os::unix::process::parent_id();
    while pid > 1 && out.len() < 64 {
        let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else {
            break;
        };
        // `PID (COMM) STATE PPID ...`; the name may hold spaces and brackets
        let (Some(open), Some(close)) = (stat.find('('), stat.rfind(')')) else {
            break;
        };
        let exe = std::fs::read_link(format!("/proc/{pid}/exe"))
            .ok()
            .and_then(|p| Some(p.file_name()?.to_string_lossy().into_owned()))
            .unwrap_or_default();
        out.push(Ancestor {
            pid,
            comm: stat[open + 1..close].to_string(),
            exe,
        });
        let parent = stat[close + 1..].split_whitespace().nth(1);
        let Some(parent) = parent.and_then(|p| p.parse().ok()) else {
            break;
        };
        pid = parent;
    }
    out
}

/// The agent a process is, by its name. A shell script of that name is only a wrapper.
fn agent_of(p: &Ancestor) -> Option<&'static str> {
    if matches!(
        p.exe.as_str(),
        "bash" | "sh" | "dash" | "zsh" | "fish" | "env"
    ) {
        return None;
    }
    // `.opencode-wrapped` is cut to 15 characters
    let name = p.comm.trim_start_matches('.');
    let name = name.split_once("-wrap").map_or(name, |(n, _)| n);
    let version = name.split('.').count() == 3
        && name
            .split('.')
            .all(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
    match name {
        "claude" => Some("claude"),
        // Claude's native build is named by its version
        _ if version => Some("claude"),
        "codex" => Some("codex"),
        "agy" => Some("agy"),
        "opencode" => Some("opencode"),
        _ => None,
    }
}

/// Whether two agents are above this hook. A parent and child of one agent (a launcher, a
/// server of its own) count once.
fn is_nested(above: &[Ancestor]) -> bool {
    let mut agents = 0;
    let mut below = None;
    for p in above {
        let agent = agent_of(p);
        if agent.is_some() && agent != below {
            agents += 1;
        }
        below = agent;
    }
    agents > 1
}

/// Whether agy's shared server runs this hook. It runs the hooks of all windows attached to it,
/// and `TMUX_PANE` is the pane it happened to be started from: only an event that names that
/// pane's own conversation counts.
fn runs_in_agy_server(above: &[Ancestor], server: Option<u32>) -> bool {
    server.is_some_and(|server| above.iter().any(|p| p.pid == server))
}

/// The hook output in a `200` response; `None` for any other response.
fn hook_output(response: &[u8]) -> Option<String> {
    let text = std::str::from_utf8(response).ok()?;
    let (head, body) = text.split_once("\r\n\r\n")?;
    if head.lines().next()?.split_whitespace().nth(1)? != "200" {
        return None;
    }
    let output: Value = serde_json::from_str(body.trim()).ok()?;
    output.get("hookSpecificOutput")?.as_object()?;
    Some(body.trim().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn socket_from_tmux_env() {
        let p = socket_path(
            None,
            Some("/run/user/1000"),
            Some("/tmp/tmux-1000/default,123,0"),
        );
        assert_eq!(p, Some("/run/user/1000/tmux-harness/default.sock".into()));
        let p = socket_path(
            None,
            Some("/run/user/1000"),
            Some("/tmp/tmux-1000/work,9,2"),
        );
        assert_eq!(p, Some("/run/user/1000/tmux-harness/work.sock".into()));
    }

    #[test]
    fn socket_override_and_missing() {
        assert_eq!(
            socket_path(Some("/x/y.sock"), None, None),
            Some("/x/y.sock".into())
        );
        assert_eq!(socket_path(None, Some("/run"), None), None);
        assert_eq!(socket_path(None, None, Some("/tmp/t/default,1,0")), None);
        assert_eq!(
            socket_path(Some(""), Some("/run"), Some("/t/a,1,0")),
            Some("/run/tmux-harness/a.sock".into())
        );
    }

    #[test]
    fn request_bytes() {
        let req = http_request("%3", &json!({"hook_event_name": "Stop"}), false, false);
        let text = String::from_utf8(req).unwrap();
        let (head, body) = text.split_once("\r\n\r\n").unwrap();
        assert!(head.starts_with("POST /v1/hook HTTP/1.1\r\n"));
        assert!(head.contains("\r\nConnection: close"));
        assert!(head.contains(&format!("\r\nContent-Length: {}", body.len())));
        let v: Value = serde_json::from_str(body).unwrap();
        assert_eq!(v["pane_id"], "%3");
        assert_eq!(v["event"]["hook_event_name"], "Stop");
        assert!(v.get("wait").is_none());
        let waiting = http_request("%3", &json!({}), true, false);
        assert!(
            String::from_utf8(waiting)
                .unwrap()
                .ends_with("\"wait\":true}")
        );
    }

    fn chain(names: &[(&str, &str)]) -> Vec<Ancestor> {
        names
            .iter()
            .map(|(comm, exe)| Ancestor {
                pid: 0,
                comm: (*comm).into(),
                exe: (*exe).into(),
            })
            .collect()
    }

    #[test]
    fn a_hook_of_the_shared_server_is_told_by_its_pid() {
        let above = |pid| {
            vec![Ancestor {
                pid,
                comm: "agy".into(),
                exe: "agy".into(),
            }]
        };
        assert!(runs_in_agy_server(&above(7), Some(7)));
        // A window's own hook while a server runs, and without one
        assert!(!runs_in_agy_server(&above(8), Some(7)));
        assert!(!runs_in_agy_server(&above(8), None));
    }

    #[test]
    fn an_agent_run_by_an_agent_is_nested() {
        let shell = ("zsh", "zsh");
        let claude = (".claude-wrapped", ".claude-wrapped");
        assert!(!is_nested(&chain(&[shell, claude, shell])));
        assert!(is_nested(&chain(&[shell, claude, shell, claude, shell])));
        assert!(is_nested(&chain(&[("codex", "codex"), shell, claude])));
        // A wrapper script, a launcher and its child, a version as the name
        assert!(!is_nested(&chain(&[
            shell,
            claude,
            ("claude", "bash"),
            shell
        ])));
        assert!(!is_nested(&chain(&[claude, claude, shell])));
        assert!(!is_nested(&chain(&[("2.1.354", "2.1.354"), claude])));
        assert!(!is_nested(&chain(&[(".opencode-wrapp", "x"), shell])));
    }

    #[test]
    fn a_restarted_daemon_is_asked_again() {
        let dir = std::env::temp_dir().join(format!("th-hook-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let sock = dir.join("d.sock");
        let _ = std::fs::remove_file(&sock);
        let listener = std::os::unix::net::UnixListener::bind(&sock).unwrap();
        let server = std::thread::spawn(move || {
            let mut buf = [0u8; 4096];
            // The old daemon stops with the request open
            let (mut first, _) = listener.accept().unwrap();
            let _ = first.read(&mut buf).unwrap();
            drop(first);
            let (mut second, _) = listener.accept().unwrap();
            let _ = second.read(&mut buf).unwrap();
            second
                .write_all(b"HTTP/1.1 200 OK\r\n\r\n{\"hookSpecificOutput\":{\"a\":1}}")
                .unwrap();
        });
        let event = json!({"hook_event_name": "PermissionRequest"});
        let out = wait_for_decision(&sock, "%1", &event, Duration::from_secs(10));
        server.join().unwrap();
        assert_eq!(out.as_deref(), Some("{\"hookSpecificOutput\":{\"a\":1}}"));
        std::fs::remove_dir_all(&dir).unwrap();
        // None at all: no wait
        let none = wait_for_decision(&sock, "%1", &event, Duration::from_secs(10));
        assert_eq!(none, None);
    }

    #[test]
    fn only_a_200_with_a_hook_output_is_a_decision() {
        let ok = b"HTTP/1.1 200 OK\r\ncontent-type: application/json\r\n\r\n{\"hookSpecificOutput\":{\"decision\":{\"behavior\":\"allow\"}}}";
        assert_eq!(
            hook_output(ok).as_deref(),
            Some("{\"hookSpecificOutput\":{\"decision\":{\"behavior\":\"allow\"}}}")
        );
        assert_eq!(hook_output(b"HTTP/1.1 204 No Content\r\n\r\n"), None);
        assert_eq!(hook_output(b"HTTP/1.1 200 OK\r\n\r\n{}"), None);
        assert_eq!(hook_output(b"HTTP/1.1 200 OK\r\n\r\nnot json"), None);
        assert_eq!(
            hook_output(b"HTTP/1.1 400 Bad\r\n\r\n{\"hookSpecificOutput\":{}}"),
            None
        );
        assert_eq!(hook_output(b""), None);
    }
}
