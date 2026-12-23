//! `GET /v1/status`: what `tmux-harness status` shows. It reads the daemon's
//! own memory and `/proc/self`; tmux and the agents are not asked.

use std::collections::BTreeMap;
use std::sync::LazyLock;
use std::time::Instant;

use axum::extract::State;
use axum::{Json, Router, routing::get};
use serde::Serialize;

use crate::model::{AgentKind, HealthResponse};
use crate::server::AppState;

static STARTED: LazyLock<Instant> = LazyLock::new(Instant::now);

pub fn routes() -> Router<AppState> {
    LazyLock::force(&STARTED);
    Router::new().route("/v1/status", get(status))
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Status {
    #[serde(flatten)]
    health: HealthResponse,
    uptime_seconds: u64,
    pid: u32,
    /// By the agent's name; only those with a session.
    agents: BTreeMap<String, Agent>,
    /// Every session with a state, in the order of the panes.
    states: Vec<Told>,
    /// Event streams of apps and pickers.
    event_clients: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    memory_bytes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    threads: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    open_files: Option<usize>,
    logged: Vec<crate::failure_log::Logged>,
}

/// The state of a session and where it comes from.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Told {
    pane: String,
    agent: String,
    state: String,
    source: crate::hub::Source,
    /// Since the source last said so.
    #[serde(skip_serializing_if = "Option::is_none")]
    seconds_ago: Option<u64>,
}

#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
struct Agent {
    sessions: usize,
    /// How many of them a connection to the agent's own server tells about; the others
    /// are read from hooks, transcripts and the screen. Absent for an agent without one.
    #[serde(skip_serializing_if = "Option::is_none")]
    connected: Option<usize>,
}

async fn status(State(state): State<AppState>) -> Json<Status> {
    let mut agents: BTreeMap<String, Agent> = BTreeMap::new();
    let mut states = Vec::new();
    for session in state.hub.sessions() {
        let connected = match session.agent {
            AgentKind::Codex => Some(crate::codex::attached()),
            AgentKind::Opencode => Some(crate::opencode::attached()),
            AgentKind::Agy => Some(crate::agy_server::attached()),
            _ => None,
        };
        let name = session.id.split(':').next().unwrap_or_default();
        let agent = agents.entry(name.to_string()).or_default();
        agent.sessions += 1;
        agent.connected = connected;
        if let Some((source, ago)) = state.hub.source_of(&session) {
            states.push(Told {
                agent: name.to_string(),
                source,
                seconds_ago: ago.map(|d| d.as_secs()),
                pane: session.pane_id,
                state: session.state.unwrap_or_default(),
            });
        }
    }
    let event_clients = {
        let usage = state.usage_cache.lock().unwrap_or_else(|e| e.into_inner());
        usage.event_clients
    };
    let proc = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    Json(Status {
        uptime_seconds: STARTED.elapsed().as_secs(),
        pid: std::process::id(),
        agents,
        states,
        event_clients,
        memory_bytes: field(&proc, "VmRSS").map(|kib| kib * 1024),
        threads: field(&proc, "Threads"),
        open_files: std::fs::read_dir("/proc/self/fd").ok().map(Iterator::count),
        logged: crate::failure_log::logged(),
        health: crate::server::health_of(&state),
    })
}

/// The number of a `Name:   123 kB` line.
fn field(proc_status: &str, name: &str) -> Option<u64> {
    let value = proc_status
        .lines()
        .find_map(|l| l.strip_prefix(name)?.strip_prefix(':'))?;
    value.split_whitespace().next()?.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_of_proc_status() {
        let text = "Name:\tx\nVmRSS:\t   13412 kB\nThreads:\t7\n";
        assert_eq!(field(text, "VmRSS"), Some(13412));
        assert_eq!(field(text, "Threads"), Some(7));
        assert_eq!(field(text, "Vm"), None);
    }
}
