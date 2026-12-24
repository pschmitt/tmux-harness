//! Background clients: `POST /v1/clients/suspend` and `/v1/clients/resume`
//! stop and restart the tmux clients of the caller's own SSH connection, so a
//! phone in the background receives no redraws (see `docs/design.md`,
//! "Background clients").
//!
//! The caller is identified by the peer credentials of its Unix connection
//! (`SO_PEERCRED`): a connection through an SSH `LocalForward` is made by the
//! per-connection sshd process, which is an ancestor of the login shell and of
//! the tmux client of the same connection. A tmux client belongs to the caller
//! when the peer pid is one of its ancestors. Without peer credentials, or when
//! the peer is no ancestor of any client, nothing is touched. The process tree
//! is read only when one of these routes is called.
//!
//! `POST /v1/clients/ignore-size` and `/v1/clients/use-size` set and clear
//! tmux's `ignore-size` flag on the same clients: a phone that shows a chat
//! over its terminal then does not size the windows of everybody else.

use std::collections::HashSet;

use axum::Json;
use axum::Router;
use axum::extract::connect_info::{ConnectInfo, Connected};
use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::routing::post;
use serde_json::{Value, json};
use tokio::net::UnixListener;

use tmux_harness_core::run::{Tmux, TmuxError};

use crate::server::AppState;

/// The process behind a Unix connection, when the kernel told us.
#[derive(Clone, Copy, Debug)]
pub struct PeerPid(pub Option<u32>);

impl Connected<axum::serve::IncomingStream<'_, UnixListener>> for PeerPid {
    fn connect_info(stream: axum::serve::IncomingStream<'_, UnixListener>) -> Self {
        Self(
            stream
                .io()
                .peer_cred()
                .ok()
                .and_then(|c| c.pid())
                .and_then(|p| u32::try_from(p).ok()),
        )
    }
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/v1/clients/suspend", post(suspend))
        .route("/v1/clients/resume", post(resume))
        .route("/v1/clients/ignore-size", post(ignore_size))
        .route("/v1/clients/use-size", post(use_size))
}

/// A tmux client as `list-clients` reports it.
#[derive(Debug, PartialEq, Eq)]
struct Client {
    pid: u32,
    tty: String,
    suspended: bool,
}

fn parse_clients(out: &str) -> Vec<Client> {
    out.lines()
        .filter_map(|line| {
            let mut it = line.splitn(3, ' ');
            let pid = it.next()?.parse().ok()?;
            let tty = it.next()?.to_string();
            let flags = it.next().unwrap_or("");
            Some(Client {
                pid,
                tty,
                suspended: flags.split(',').any(|f| f == "suspended"),
            })
        })
        .collect()
}

/// The parent of `pid`, from `/proc/PID/stat` (the command name may hold
/// spaces and parentheses, so the fields start after the last `)`).
fn proc_ppid(pid: u32) -> Option<u32> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    parse_ppid(&stat)
}

fn parse_ppid(stat: &str) -> Option<u32> {
    let rest = &stat[stat.rfind(')')? + 1..];
    rest.split_whitespace().nth(1)?.parse().ok()
}

/// Whether `ancestor` is a proper ancestor of `pid`, given how to find a
/// parent. Bounded, so a loop in the table cannot hang it.
fn is_ancestor(ancestor: u32, pid: u32, ppid: impl Fn(u32) -> Option<u32>) -> bool {
    if ancestor <= 1 {
        return false;
    }
    let mut seen = HashSet::new();
    let mut cur = pid;
    while let Some(parent) = ppid(cur) {
        if parent == ancestor {
            return true;
        }
        if parent <= 1 || !seen.insert(parent) {
            return false;
        }
        cur = parent;
    }
    false
}

fn list_clients() -> Result<Option<Vec<Client>>, String> {
    match Tmux::query([
        "list-clients",
        "-F",
        "#{client_pid} #{client_tty} #{client_flags}",
    ])
    .interactive()
    .run()
    {
        Ok(out) if !out.truncated => {
            let clients = parse_clients(&out.stdout);
            if clients.len() != out.stdout.lines().count() {
                return Err("tmux client listing malformed".into());
            }
            Ok(Some(clients))
        }
        Ok(_) => Err("tmux client listing truncated".into()),
        Err(TmuxError::NoServer) => Ok(None),
        Err(error) => Err(format!("tmux list-clients failed: {error}")),
    }
}

/// The clients of the connection behind `peer`.
fn callers_clients(peer: Option<u32>) -> Result<Vec<Client>, String> {
    let Some(peer) = peer else {
        return Ok(Vec::new());
    };
    Ok(list_clients()?
        .unwrap_or_default()
        .into_iter()
        .filter(|c| is_ancestor(peer, c.pid, proc_ppid))
        .collect())
}

fn do_suspend(peer: Option<u32>) -> Result<Vec<String>, String> {
    let mut done = Vec::new();
    for c in callers_clients(peer)?.into_iter().filter(|c| !c.suspended) {
        let suspend = Tmux::write(["suspend-client", "-t", &c.tty]);
        if suspend.run().is_ok() {
            done.push(c.tty);
        }
    }
    Ok(done)
}

/// Sets or clears `ignore-size` on the caller's clients; answers with those
/// that are now in the wanted state, so a caller can tell "no client yet" from
/// "already done". tmux sizes the windows again by itself.
fn set_ignore_size(peer: Option<u32>, flag: &str) -> Result<Vec<String>, String> {
    let mut done = Vec::new();
    for c in callers_clients(peer)? {
        let set = Tmux::write(["refresh-client", "-t", &c.tty, "-f", flag]);
        if set.run().is_ok() {
            done.push(c.tty);
        }
    }
    Ok(done)
}

fn do_ignore_size(peer: Option<u32>) -> Result<Vec<String>, String> {
    set_ignore_size(peer, "ignore-size")
}

fn do_use_size(peer: Option<u32>) -> Result<Vec<String>, String> {
    set_ignore_size(peer, "!ignore-size")
}

/// Suspended tmux clients below `peer`. tmux leaves a suspended client out of
/// `list-clients`, so they are the processes named `tmux: client` below the
/// peer that the server does not list. (Not "state T": a client that is a
/// process group leader of its own session ignores SIGTSTP and keeps running,
/// though the server sends it nothing.) The `/proc` scan runs only on a
/// resume call.
fn suspended_clients(peer: u32, listed: &HashSet<u32>) -> Vec<(u32, String)> {
    let Ok(dir) = std::fs::read_dir("/proc") else {
        return Vec::new();
    };
    let mut ppids = std::collections::HashMap::new();
    let mut candidates = Vec::new();
    for entry in dir.flatten() {
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|n| n.parse::<u32>().ok())
        else {
            continue;
        };
        let Ok(stat) = std::fs::read_to_string(entry.path().join("stat")) else {
            continue;
        };
        let (Some(open), Some(close)) = (stat.find('('), stat.rfind(')')) else {
            continue;
        };
        let Some(ppid) = parse_ppid(&stat) else {
            continue;
        };
        ppids.insert(pid, ppid);
        if &stat[open + 1..close] == "tmux: client" && !listed.contains(&pid) {
            candidates.push(pid);
        }
    }
    candidates
        .into_iter()
        .filter(|&pid| is_ancestor(peer, pid, |p| ppids.get(&p).copied()))
        .filter_map(|pid| {
            // An attached client has its terminal on stdin. A tmux command
            // that runs right now is named and unlisted the same way, but has
            // none, the daemon's own queries for one
            let tty = std::fs::read_link(format!("/proc/{pid}/fd/0")).ok()?;
            let tty = tty.display().to_string();
            (tty.starts_with("/dev/pts/") || tty.starts_with("/dev/tty")).then_some((pid, tty))
        })
        .collect()
}

fn do_resume(peer: Option<u32>) -> Result<Vec<String>, String> {
    let Some(peer) = peer else {
        return Ok(Vec::new());
    };
    let mut done = Vec::new();
    let Some(clients) = list_clients()? else {
        return Ok(Vec::new());
    };
    let listed: HashSet<u32> = clients.iter().map(|c| c.pid).collect();
    for (pid, tty) in suspended_clients(peer, &listed) {
        // SIGCONT makes the tmux client send its wake-up message; the server
        // then clears the flag and redraws the client.
        // SAFETY: plain kill(2) on a tmux client process we just found.
        if unsafe { libc::kill(pid as libc::pid_t, libc::SIGCONT) } == 0 {
            done.push(tty);
        }
    }
    Ok(done)
}

fn peer_of(req: &Request) -> Option<u32> {
    req.extensions()
        .get::<ConnectInfo<PeerPid>>()
        .and_then(|c| c.0.0)
}

async fn run(
    req: Request,
    key: &'static str,
    f: fn(Option<u32>) -> Result<Vec<String>, String>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let peer = peer_of(&req);
    let list = tokio::task::spawn_blocking(move || f(peer))
        .await
        .map_err(|_| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                "worker join error".into(),
            )
        })?
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;
    Ok(Json(json!({ key: list })))
}

async fn suspend(
    State(_): State<AppState>,
    req: Request,
) -> Result<Json<Value>, (StatusCode, String)> {
    run(req, "suspended", do_suspend).await
}

async fn resume(
    State(_): State<AppState>,
    req: Request,
) -> Result<Json<Value>, (StatusCode, String)> {
    run(req, "resumed", do_resume).await
}

async fn ignore_size(
    State(_): State<AppState>,
    req: Request,
) -> Result<Json<Value>, (StatusCode, String)> {
    run(req, "clients", do_ignore_size).await
}

async fn use_size(
    State(_): State<AppState>,
    req: Request,
) -> Result<Json<Value>, (StatusCode, String)> {
    run(req, "clients", do_use_size).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    #[test]
    fn ancestor_walk() {
        // 1 -> 10 -> 20 -> 30; 1 -> 40
        let t: HashMap<u32, u32> = [(10, 1), (20, 10), (30, 20), (40, 1)].into();
        let f = |p: u32| t.get(&p).copied();
        assert!(is_ancestor(10, 30, f));
        assert!(is_ancestor(20, 30, f));
        assert!(!is_ancestor(30, 30, f));
        assert!(!is_ancestor(10, 40, f));
        assert!(!is_ancestor(1, 30, f), "init is never a caller");
        assert!(!is_ancestor(99, 30, f));
        let cyc: HashMap<u32, u32> = [(2, 3), (3, 2)].into();
        assert!(!is_ancestor(9, 2, |p| cyc.get(&p).copied()));
    }

    #[test]
    fn stat_parsing() {
        assert_eq!(parse_ppid("123 (a b) c) S 77 1 1"), Some(77));
        assert_eq!(parse_ppid("garbage"), None);
    }

    #[test]
    fn client_lines() {
        let c = parse_clients(
            "10 /dev/pts/9 attached,focused,UTF-8\n11 /dev/pts/3 attached,suspended\nbad\n12 /dev/pts/4 \n",
        );
        assert_eq!(c.len(), 3);
        assert!(!c[0].suspended);
        assert!(c[1].suspended);
        assert_eq!(c[1].tty, "/dev/pts/3");
    }
}
