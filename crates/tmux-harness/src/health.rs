//! `tmux-harness health`: whether the daemon, or the web UI, answers in time.
//! For monitors: one line, and 0 or 1. `status` says how the daemon is doing.

use std::io::{self, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::Duration;

use clap::Args as ClapArgs;

use crate::cli::Daemon;

const WEB: &str = "/run/tmux-harness-web.sock";
/// Enough of the answer for its first line.
const HEAD: usize = 512;

#[derive(ClapArgs)]
pub struct Args {
    #[command(flatten)]
    daemon: Daemon,
    /// Ask the web UI on this socket instead of the daemon.
    #[arg(long, value_name = "SOCKET", num_args = 0..=1, default_missing_value = WEB,
          conflicts_with = "socket")]
    web: Option<PathBuf>,
    /// The longest to wait, in seconds.
    #[arg(long, default_value_t = 10, value_parser = clap::value_parser!(u64).range(1..=3600))]
    timeout: u64,
}

pub fn run(args: Args) -> i32 {
    let limit = Duration::from_secs(args.timeout);
    let (name, path, request) = match args.web {
        Some(path) => ("tmux-harness-web", Some(path), "/"),
        None => ("tmux-harnessd", args.daemon.path(), "/v1/health"),
    };
    let result = path
        .ok_or_else(|| "no socket path; pass --socket".to_string())
        .and_then(|path| {
            ask(&path, request, limit)
                .and_then(|status| verdict(status).map(|()| status))
                .map_err(|e| format!("{}: {e}", path.display()))
        });
    match result {
        Ok(status) => {
            println!("{name} answers (HTTP {status})");
            0
        }
        Err(e) => {
            eprintln!("{name} does not answer as it should: {e}");
            1
        }
    }
}

/// The web UI sends strangers to the sign-in or refuses them: both are an answer.
fn verdict(status: u16) -> Result<(), String> {
    match status {
        200..=499 => Ok(()),
        _ => Err(format!("HTTP {status}")),
    }
}

/// The status of the answer. On a thread of its own, since connecting to a socket whose
/// owner hangs can block, which no timeout of the socket covers.
fn ask(socket: &Path, path: &str, limit: Duration) -> Result<u16, String> {
    let (tx, rx) = mpsc::channel();
    let (socket, path) = (socket.to_owned(), path.to_string());
    std::thread::spawn(move || tx.send(status_of(&socket, &path, limit)));
    match rx.recv_timeout(limit) {
        Ok(result) => result.map_err(|e| e.to_string()),
        Err(_) => Err(format!("no answer within {} s", limit.as_secs())),
    }
}

fn status_of(socket: &Path, path: &str, limit: Duration) -> io::Result<u16> {
    let mut stream = UnixStream::connect(socket)?;
    stream.set_read_timeout(Some(limit))?;
    stream.set_write_timeout(Some(limit))?;
    // A loopback name is one the web UI always goes by. In one piece, and what went wrong with
    // it counts only without an answer: a server may give that and hang up before it read all.
    let request = format!("GET {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n");
    let sent = stream.write_all(request.as_bytes());
    let mut head = Vec::new();
    let mut part = [0; HEAD];
    while head.len() < HEAD && !head.contains(&b'\n') {
        match stream.read(&mut part) {
            Ok(0) => break,
            Ok(n) => head.extend_from_slice(&part[..n]),
            Err(e) => return Err(sent.err().unwrap_or(e)),
        }
    }
    String::from_utf8_lossy(&head)
        .strip_prefix("HTTP/1.")
        .and_then(|rest| rest.split_whitespace().nth(1)?.parse().ok())
        .ok_or_else(|| {
            sent.err()
                .unwrap_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "that is not HTTP"))
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::net::UnixListener;
    use std::time::Instant;

    /// What `ask` says of a server that answers with this; `None`: with nothing.
    fn asked(name: &str, answer: Option<&'static str>) -> Result<u16, String> {
        let dir = std::env::temp_dir();
        let socket = dir.join(format!("th-health-{name}-{}", std::process::id()));
        let _ = std::fs::remove_file(&socket);
        let listener = UnixListener::bind(&socket).unwrap();
        std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = Vec::new();
            let mut part = [0; HEAD];
            while !request.ends_with(b"\r\n\r\n") {
                match stream.read(&mut part) {
                    Ok(n) if n > 0 => request.extend_from_slice(&part[..n]),
                    _ => return,
                }
            }
            match answer {
                Some(text) => stream.write_all(text.as_bytes()).unwrap(),
                None => std::thread::sleep(Duration::from_secs(5)),
            }
        });
        let got = ask(&socket, "/", Duration::from_secs(1));
        let _ = std::fs::remove_file(&socket);
        got
    }

    #[test]
    fn answers() {
        assert_eq!(asked("ok", Some("HTTP/1.1 200 OK\r\n\r\n{}")), Ok(200));
        assert_eq!(asked("away", Some("HTTP/1.1 303 See Other\r\n")), Ok(303));
        assert!(asked("other", Some("hello\n")).is_err());
        assert!(asked("empty", Some("")).is_err());
        assert!(ask(Path::new("/nonexistent/x"), "/", Duration::from_secs(1)).is_err());
        for (status, good) in [
            (200, true),
            (303, true),
            (401, true),
            (500, false),
            (502, false),
        ] {
            assert_eq!(verdict(status).is_ok(), good, "{status}");
        }
    }

    #[test]
    fn a_hanging_one_is_given_up() {
        let start = Instant::now();
        let why = asked("hangs", None).unwrap_err();
        assert!(start.elapsed() < Duration::from_secs(4), "{why}");
    }
}
