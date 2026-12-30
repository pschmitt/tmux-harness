//! `tmux-harness ask`: starts a quick chat and leaves. The agent answers in
//! the background; clients show it like any other conversation. See "Quick
//! chats" in `docs/design.md`.

use std::io::{IsTerminal, Read, Write};
use std::time::Duration;

use clap::Args as ClapArgs;
use serde_json::{Value, json};

use crate::cli::{Daemon, report};
use crate::pick::client::Client;

/// The first start after a boot loads the agent from the disk.
const PATIENCE: Duration = Duration::from_secs(30);

#[derive(ClapArgs)]
pub struct Args {
    #[command(flatten)]
    daemon: Daemon,
    /// The id of the configured agent (`claude`, `codex`, ...). Default: the first one.
    #[arg(long, short)]
    agent: Option<String>,
    /// The model to start with. Default: the agent's.
    #[arg(long, short)]
    model: Option<String>,
    /// Print the new session as the daemon describes it, as JSON.
    #[arg(long)]
    json: bool,
    /// What to ask. Without it: read from stdin, or asked for in a terminal.
    text: Vec<String>,
}

pub fn run(args: Args) -> i32 {
    report((|| {
        let text = match args.text.is_empty() {
            false => args.text.join(" "),
            true => read()?,
        };
        if text.trim().is_empty() {
            return Err("nothing to ask".into());
        }
        let client = args.daemon.client()?;
        let agent = pick(&client.get_json("/v1/agents")?, args.agent.as_deref())?;
        let session = start(&client, &agent, args.model.as_deref(), text.trim())?;
        if args.json {
            println!("{session}");
        } else {
            println!("{}", session["id"].as_str().unwrap_or_default());
        }
        Ok(())
    })())
}

/// One line in a terminal, else all there is.
fn read() -> Result<String, String> {
    let stdin = std::io::stdin();
    let mut text = String::new();
    if stdin.is_terminal() {
        print!("Ask: ");
        std::io::stdout().flush().map_err(|e| e.to_string())?;
        stdin.read_line(&mut text).map_err(|e| e.to_string())?;
    } else {
        (stdin.lock().read_to_string(&mut text)).map_err(|e| e.to_string())?;
    }
    Ok(text)
}

/// The configured agent to ask: its id and its kind.
fn pick(answer: &Value, wanted: Option<&str>) -> Result<(String, String), String> {
    // A daemon that does not know them would start it in the home directory
    if answer["quick"] != true {
        return Err("quick chats are switched off, or the daemon is too old for them".into());
    }
    let agents: Vec<(&str, &str)> = (answer["agents"].as_array().into_iter().flatten())
        .filter_map(|a| Some((a["id"].as_str()?, a["kind"].as_str()?)))
        .collect();
    let found = match wanted {
        Some(id) => agents.iter().find(|(known, _)| *known == id),
        None => agents.first(),
    };
    found
        .map(|(id, kind)| ((*id).to_string(), (*kind).to_string()))
        .ok_or_else(|| {
            let known: Vec<_> = agents.iter().map(|(id, _)| *id).collect();
            format!("no such agent; there are: {}", known.join(", "))
        })
}

fn start(
    client: &Client,
    (id, kind): &(String, String),
    model: Option<&str>,
    text: &str,
) -> Result<Value, String> {
    let body = json!({
        "agent": kind,
        "agentId": id,
        "model": model,
        "quick": true,
        "prompt": text,
    });
    let (status, answer) = client
        .request_within(PATIENCE, "POST", "/v1/sessions/new", Some(&body))
        .map_err(|e| e.to_string())?;
    if status != 200 {
        let why = String::from_utf8_lossy(&answer);
        return Err(format!("not started: {}", why.trim()));
    }
    serde_json::from_slice(&answer).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_agent_that_is_asked() {
        let answer = json!({
            "quick": true,
            "agents": [{ "id": "claude", "kind": "claude" }, { "id": "work", "kind": "claude" }],
        });
        let is = |id: &str| Ok((id.to_string(), "claude".to_string()));
        assert_eq!(pick(&answer, None), is("claude"));
        assert_eq!(pick(&answer, Some("work")), is("work"));
        let error = pick(&answer, Some("nope")).unwrap_err();
        assert!(error.ends_with("claude, work"), "{error}");
        // Switched off, or from before there were any
        for off in [
            json!({ "quick": false, "agents": [] }),
            json!({ "agents": [] }),
        ] {
            assert!(pick(&off, None).is_err());
        }
    }
}
