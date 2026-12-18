//! `tmux-harness`: the command line side of tmux-harness. For now only
//! `hook`, which runs on every agent hook event, so it stays small and starts
//! fast: no async runtime, no HTTP client.

mod hook;

use clap::{Parser, Subcommand};

#[derive(Parser)]
#[command(name = "tmux-harness", version, about)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Handle an agent hook event (JSON on stdin): update the pane state, wake
    /// the tmux-agentbar sidebar and report the event to the daemon. Always
    /// exits 0 and prints nothing.
    // TODO(phase 3): `--wait` for the blocking `PermissionRequest` hook: keep
    // the connection open and print the daemon's decision on stdout.
    Hook,
}

fn main() {
    match Cli::parse().command {
        Command::Hook => hook::run(),
    }
}
