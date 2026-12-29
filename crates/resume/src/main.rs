//! `resume`: finds a recorded conversation of any configured agent and opens
//! it again with the agent it belongs to. See `docs/resume.md`.

mod ui;

use std::{
    io::IsTerminal, os::unix::process::CommandExt, path::PathBuf, process::Command, sync::Arc,
};

use anyhow::{Context, Result, bail};
use clap::Parser;
use tmux_harness_core::{config::AgentConfig, resume::state_dir};
use tmux_harness_history::{
    Agents, Cache, Session, active_sessions, agents_of, concord_claims, discover_named,
    relative_time, switch_live,
};

#[derive(Parser)]
#[command(about = "Find and resume locally recorded agent conversations.")]
struct Args {
    /// Session number, ID, Concord agent ID, claim, or search query.
    selection: Option<String>,
    /// Open the interactive picker (default).
    #[arg(long, conflicts_with = "list")]
    pick: bool,
    /// Print sessions without opening the picker.
    #[arg(long)]
    list: bool,
    /// Filter by agent.
    #[arg(long)]
    agent: Option<String>,
    /// Filter by working directory or directory name.
    #[arg(long)]
    cwd: Option<String>,
    /// Maximum listed sessions (zero means all).
    #[arg(long, default_value_t = 0)]
    limit: usize,
}

#[derive(Default)]
struct Filters {
    agent: Option<String>,
    cwd: Option<String>,
}

impl Filters {
    fn matches(&self, row: &Session) -> bool {
        self.agent.as_ref().is_none_or(|agent| agent == &row.key.0)
            && self.cwd.as_ref().is_none_or(|cwd| {
                if cwd.starts_with('/') {
                    row.cwd.as_os_str() == cwd.as_str()
                } else {
                    row.cwd
                        .to_string_lossy()
                        .to_lowercase()
                        .contains(&cwd.to_lowercase())
                }
            })
    }
}

/// Where the daemon keeps the names of conversations.
fn labels() -> PathBuf {
    state_dir().join("labels.json")
}

fn load_agents() -> Result<Agents> {
    let (config, warning) = AgentConfig::default_path()
        .map(|path| AgentConfig::load_from(&path))
        .unwrap_or_default();
    if let Some(warning) = warning {
        eprintln!("resume: {warning}");
    }
    let agents = agents_of(&config);
    if agents.is_empty() {
        bail!("no agent is configured");
    }
    Ok(agents)
}

fn main() -> Result<()> {
    let args = Args::parse();
    let agents = Arc::new(load_agents()?);
    if let Some(agent) = &args.agent
        && !agents.contains_key(agent)
    {
        let names = agents
            .keys()
            .map(String::as_str)
            .collect::<Vec<_>>()
            .join(", ");
        bail!("unknown agent {agent:?}. Available agents: {names}");
    }

    let filters = Filters {
        agent: args.agent,
        cwd: args.cwd,
    };
    let selection = args.selection.unwrap_or_default();
    // OpenCode IDs (ses_...) are not hex, but they are IDs, not search terms.
    let search_term = !selection.is_empty()
        && !selection.contains(':')
        && !selection.starts_with("ses_")
        && !selection
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() || byte == b'-');
    let mut rows = Vec::new();
    let mut query = if search_term {
        selection.clone()
    } else {
        String::new()
    };

    if args.list {
        let active = active_sessions(&agents);
        let mut count = 0;
        discover_named(&agents, &Cache::default(), &labels(), |row| {
            if filters.matches(&row) {
                let live = if active.contains_key(&row.key) {
                    "●"
                } else {
                    " "
                };
                let title: String = row.label().chars().take(500).collect();
                println!(
                    "{:8}  {live} {:11}  {:30}  {title}  —  {}  [{}]",
                    relative_time(row.stamp),
                    row.key.0,
                    row.folder(),
                    row.cwd.display(),
                    row.key.1
                );
                count += 1;
            }
            args.limit == 0 || count < args.limit
        });
        return Ok(());
    }

    if !args.pick && !selection.is_empty() && !search_term {
        discover_named(&agents, &Cache::default(), &labels(), |row| {
            rows.push(Arc::new(row));
            true
        });
        if let Ok(number) = selection.parse::<usize>()
            && let Some(row) = number.checked_sub(1).and_then(|index| rows.get(index))
        {
            return resume(row, &agents);
        }
        let folded = selection.to_lowercase();
        let mut matches: Vec<_> = rows
            .iter()
            .filter(|row| {
                row.ids()
                    .iter()
                    .any(|id| id.to_lowercase().contains(&folded))
            })
            .cloned()
            .collect();
        if matches.is_empty() {
            let claims = concord_claims();
            let owners: Vec<_> = claims
                .iter()
                .filter(|(_, names)| {
                    names
                        .iter()
                        .any(|name| name.to_lowercase().contains(&folded))
                })
                .map(|(owner, _)| owner)
                .collect();
            matches.extend(
                rows.iter()
                    .filter(|row| owners.contains(&&row.concord_id))
                    .cloned(),
            );
            if !owners.is_empty() && matches.is_empty() {
                bail!("claim owner has no locally recorded session");
            }
        }
        if matches.iter().any(|row| {
            row.ids()
                .iter()
                .any(|id| id.eq_ignore_ascii_case(&selection))
        }) {
            matches.retain(|row| {
                row.ids()
                    .iter()
                    .any(|id| id.eq_ignore_ascii_case(&selection))
            });
        }
        if matches.len() == 1 {
            return resume(&matches[0], &agents);
        }
        if matches.is_empty() {
            query = selection;
        } else {
            rows = matches;
        }
        if !std::io::stdin().is_terminal() {
            bail!("session not found or ambiguous");
        }
    }

    if !std::io::stdin().is_terminal() || !std::io::stderr().is_terminal() {
        bail!("the interactive picker needs a terminal (use --list for plain output)");
    }
    if let Some(row) = ui::pick(&agents, filters, rows, query)? {
        return resume(&row, &agents);
    }
    Ok(())
}

fn resume(session: &Session, agents: &Agents) -> Result<()> {
    if switch_live(session, agents) {
        return Ok(());
    }
    if let Some(atuin_id) = &session.remote {
        // Recorded on another host: atuin writes the transcript out locally
        // and starts the agent in the right place.
        Err(Command::new("atuin")
            .args(["threads", "resume", atuin_id])
            .exec())
        .context("launch atuin")?;
    }
    if !session.cwd.is_dir() {
        bail!(
            "original working directory no longer exists: {}",
            session.cwd.display()
        );
    }
    let agent = &agents[&session.key.0];
    let command = agent
        .resume_command(&session.key.1)
        .with_context(|| format!("not a conversation id: {:?}", session.key.1))?;
    // Through a shell, as the daemon starts it: the configured command may
    // have arguments.
    Err(Command::new("sh")
        .args(["-c", &format!("exec {command}")])
        .current_dir(&session.cwd)
        .exec())
    .with_context(|| format!("launch {}", agent.command))
}
