//! `tmux-harness panel open|close`: the panel of an agent, the pane the Chat
//! View shows as a live view (see `docs/design.md`, "Panels"). Both run inside
//! the agent's pane (`$TMUX_PANE`) and act only on that agent's own panel; no
//! daemon is involved, the daemon finds the pane by its `@follow_owner` option.

use clap::Subcommand;

use crate::pick::tmux::Tmux;

#[derive(Subcommand)]
pub enum Action {
    /// Run a command in this agent's panel: a pane split below the agent's,
    /// without taking the focus, tagged so that the Chat View shows it. The
    /// agent's existing panel is reused (respawned) instead of stacking splits.
    /// Prints the pane id.
    Open {
        /// The panel's title (default: the command).
        #[arg(long)]
        title: Option<String>,
        /// The command and its arguments.
        #[arg(last = true, required = true)]
        command: Vec<String>,
    },
    /// Close this agent's panel.
    Close,
}

pub fn run(action: Action) -> i32 {
    let result = match std::env::var("TMUX_PANE") {
        Ok(owner) if !owner.is_empty() => match action {
            Action::Open { title, command } => {
                open(&Tmux::default(), &owner, title.as_deref(), &command).map(|p| println!("{p}"))
            }
            Action::Close => close(&Tmux::default(), &owner),
        },
        _ => Err("not inside a tmux pane ($TMUX_PANE is not set)".to_string()),
    };
    match result {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("tmux-harness: {e}");
            1
        }
    }
}

/// The panel of the agent pane `owner`, if it has one.
fn find_panel(tmux: &Tmux, owner: &str) -> Result<Option<String>, String> {
    let listing = tmux.run(&["list-panes", "-a", "-F", "#{pane_id} #{@follow_owner}"])?;
    Ok(listing
        .lines()
        .filter_map(|l| l.split_once(' '))
        .find(|(_, o)| *o == owner)
        .map(|(pane, _)| pane.to_string()))
}

/// Opens or reuses the panel of `owner`; returns its pane id.
fn open(
    tmux: &Tmux,
    owner: &str,
    title: Option<&str>,
    command: &[String],
) -> Result<String, String> {
    if command.is_empty() {
        return Err("no command".into());
    }
    let title = title.map_or_else(|| command.join(" "), str::to_string);
    let cmd: Vec<&str> = command.iter().map(String::as_str).collect();
    let pane = match find_panel(tmux, owner)? {
        Some(pane) => {
            // The options first: a command that ends at once must still leave its pane
            tmux.run(&["set-option", "-p", "-t", &pane, "remain-on-exit", "on"])?;
            let mut args = vec!["respawn-pane", "-k", "-t", &pane, "--"];
            args.extend(&cmd);
            tmux.run(&args)?;
            pane
        }
        None => {
            let mut args = vec![
                "split-window",
                "-v",
                "-d",
                "-l",
                "35%",
                "-t",
                owner,
                "-P",
                "-F",
                "#{pane_id}",
                "--",
            ];
            args.extend(&cmd);
            tmux.run(&args)?.trim().to_string()
        }
    };
    tmux.run(&["set-option", "-p", "-t", &pane, "@follow_owner", owner])?;
    tmux.run(&["set-option", "-p", "-t", &pane, "remain-on-exit", "on"])?;
    tmux.run(&[
        "select-pane",
        "-t",
        &pane,
        "-T",
        &format!("follow: {title}"),
    ])?;
    Ok(pane)
}

/// Kills the panel of `owner`; no panel is not an error.
fn close(tmux: &Tmux, owner: &str) -> Result<(), String> {
    if let Some(pane) = find_panel(tmux, owner)? {
        tmux.run(&["kill-pane", "-t", &pane])?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::{Command, Stdio};

    /// A private tmux server, killed on drop.
    struct Server(String);

    impl Server {
        fn start() -> (Self, String) {
            let name = format!("tmuxh-panel-{}", std::process::id());
            let out = Command::new("tmux")
                .args([
                    "-L",
                    &name,
                    "-f",
                    "/dev/null",
                    "new-session",
                    "-d",
                    "-s",
                    "one",
                ])
                .args(["-x", "80", "-y", "24", "-P", "-F", "#{pane_id}", "sleep 60"])
                .env_remove("TMUX")
                .env("SHELL", "/bin/sh")
                .stdin(Stdio::null())
                .output()
                .unwrap();
            assert!(out.status.success());
            let pane = String::from_utf8_lossy(&out.stdout).trim().to_string();
            (Self(name), pane)
        }

        fn tmux(&self) -> Tmux {
            Tmux {
                socket_name: Some(self.0.clone()),
            }
        }
    }

    impl Drop for Server {
        fn drop(&mut self) {
            let _ = Command::new("tmux")
                .args(["-L", &self.0, "kill-server"])
                .env_remove("TMUX")
                .status();
        }
    }

    fn argv(args: &[&str]) -> Vec<String> {
        args.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn opens_reuses_and_closes_the_agents_panel() {
        let (srv, agent) = Server::start();
        let t = srv.tmux();
        assert_eq!(find_panel(&t, &agent).unwrap(), None);

        let panel = open(&t, &agent, Some("tests"), &argv(&["sleep", "60"])).unwrap();
        assert_ne!(panel, agent);
        assert_eq!(
            find_panel(&t, &agent).unwrap().as_deref(),
            Some(panel.as_str())
        );
        let info = t
            .run(&[
                "display-message",
                "-p",
                "-t",
                &panel,
                "#{pane_title}|#{@follow_owner}|#{pane_dead}",
            ])
            .unwrap();
        assert_eq!(info.trim(), format!("follow: tests|{agent}|0"));
        let panes = t.run(&["list-panes", "-a", "-F", "#{pane_id}"]).unwrap();
        assert_eq!(panes.lines().count(), 2);

        // The title defaults to the command; a second open reuses the pane
        let again = open(&t, &agent, None, &argv(&["sleep", "61"])).unwrap();
        assert_eq!(again, panel);
        let panes = t.run(&["list-panes", "-a", "-F", "#{pane_id}"]).unwrap();
        assert_eq!(panes.lines().count(), 2);
        let title = t
            .run(&["display-message", "-p", "-t", &panel, "#{pane_title}"])
            .unwrap();
        assert_eq!(title.trim(), "follow: sleep 61");

        // A command that ends keeps its pane, dead, with its status
        open(&t, &agent, Some("fail"), &argv(&["sh", "-c", "exit 3"])).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(500));
        let dead = t
            .run(&[
                "display-message",
                "-p",
                "-t",
                &panel,
                "#{pane_dead} #{pane_dead_status}",
            ])
            .unwrap();
        assert_eq!(dead.trim(), "1 3");

        // Only the caller's own panel is touched
        close(&t, "%99").unwrap();
        assert!(find_panel(&t, &agent).unwrap().is_some());
        close(&t, &agent).unwrap();
        assert_eq!(find_panel(&t, &agent).unwrap(), None);
        close(&t, &agent).unwrap();
    }
}
