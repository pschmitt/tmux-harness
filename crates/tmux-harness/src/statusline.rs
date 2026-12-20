//! `tmux-harness statusline`: Claude Code's status-line command. It hands the JSON Claude pipes
//! in (model, context window, rate limits, cost, effort) to the daemon and runs the user's own
//! status-line command on the same input, so that nothing of the user's status line changes.
//!
//! It runs as often as Claude redraws, so it stays cheap: no runtime, one short connection to the
//! local socket (a daemon that is down costs a failed `connect`), no process besides the user's
//! command. It never fails Claude's status line: errors of the forward are dropped, the user's
//! command decides the output and the exit status.

use std::env;
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Duration;

use serde_json::{Value, json};

use crate::hook::socket_path;

const MAX_INPUT: u64 = 1 << 20;
/// The daemon answers in well under a millisecond; a slower one is dropped.
const SOCKET_TIMEOUT: Duration = Duration::from_millis(100);
/// The environment variable that names the user's command (run by `sh -c`) when none follows `--`.
pub const COMMAND_ENV: &str = "TMUX_HARNESS_STATUSLINE_COMMAND";

pub fn run(user_command: Vec<String>) -> i32 {
    let mut input = Vec::new();
    let _ = std::io::stdin().take(MAX_INPUT).read_to_end(&mut input);
    let command = command_line(user_command, env::var(COMMAND_ENV).ok().as_deref());

    // The user's command first, so that it runs while the daemon is told
    let child = command.map(|mut c| {
        let mut child = c
            .stdin(Stdio::piped())
            .spawn()
            .map_err(|e| eprintln!("tmux-harness statusline: {e}"))
            .ok();
        if let Some(stdin) = child.as_mut().and_then(|c| c.stdin.take()) {
            let mut stdin = stdin;
            // The command may not read its input: a broken pipe is its business
            let _ = stdin.write_all(&input);
        }
        child
    });

    forward(&input);

    match child {
        Some(Some(mut child)) => child.wait().ok().and_then(|s| s.code()).unwrap_or(0),
        _ => 0,
    }
}

/// The user's command: the arguments after `--`, else `$TMUX_HARNESS_STATUSLINE_COMMAND` through
/// `sh -c`; `None` for neither (the status line stays empty).
fn command_line(args: Vec<String>, from_env: Option<&str>) -> Option<Command> {
    if let Some((program, rest)) = args.split_first() {
        let mut c = Command::new(program);
        c.args(rest);
        return Some(c);
    }
    let line = from_env.filter(|l| !l.trim().is_empty())?;
    let mut c = Command::new("sh");
    c.args(["-c", line]);
    Some(c)
}

/// Posts the status line to the daemon of this tmux server; every problem is dropped.
fn forward(input: &[u8]) {
    let (Some(pane), Some(socket)) = (
        env::var("TMUX_PANE").ok().filter(|p| !p.is_empty()),
        socket_path(
            env::var("TMUX_HARNESS_SOCKET").ok().as_deref(),
            env::var("XDG_RUNTIME_DIR").ok().as_deref(),
            env::var("TMUX").ok().as_deref(),
        ),
    ) else {
        return;
    };
    let Ok(status) = serde_json::from_slice::<Value>(input) else {
        return;
    };
    let _ = post(&socket, &pane, &status);
}

fn http_request(pane: &str, status: &Value) -> Vec<u8> {
    let body = json!({ "pane_id": pane, "status": status }).to_string();
    let mut req = format!(
        "POST /v1/statusline HTTP/1.1\r\nHost: tmux-harness\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    )
    .into_bytes();
    req.extend_from_slice(body.as_bytes());
    req
}

fn post(socket: &Path, pane: &str, status: &Value) -> std::io::Result<()> {
    let mut stream = UnixStream::connect(socket)?;
    stream.set_write_timeout(Some(SOCKET_TIMEOUT))?;
    stream.set_read_timeout(Some(SOCKET_TIMEOUT))?;
    stream.write_all(&http_request(pane, status))?;
    // Wait for the status line so the daemon has it before we go
    let mut status_line = [0u8; 12];
    stream.read_exact(&mut status_line)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_request_carries_pane_and_json() {
        let req = http_request("%4", &json!({"model": {"id": "m"}}));
        let text = String::from_utf8(req).unwrap();
        let (head, body) = text.split_once("\r\n\r\n").unwrap();
        assert!(head.starts_with("POST /v1/statusline HTTP/1.1\r\n"));
        assert!(head.contains(&format!("\r\nContent-Length: {}", body.len())));
        let v: Value = serde_json::from_str(body).unwrap();
        assert_eq!(
            (v["pane_id"].as_str(), v["status"]["model"]["id"].as_str()),
            (Some("%4"), Some("m"))
        );
    }

    #[test]
    fn the_user_command_is_the_args_else_the_environment() {
        let c = command_line(
            vec!["jq".into(), "-r".into(), ".model.id".into()],
            Some("x"),
        );
        let c = c.unwrap();
        assert_eq!(c.get_program(), "jq");
        assert_eq!(c.get_args().count(), 2);
        let c = command_line(Vec::new(), Some("starship prompt")).unwrap();
        assert_eq!(c.get_program(), "sh");
        assert!(command_line(Vec::new(), Some("  ")).is_none());
        assert!(command_line(Vec::new(), None).is_none());
    }
}
