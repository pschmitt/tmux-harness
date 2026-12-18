//! `tmux-harness`: the command line side of tmux-harness. `hook` runs on every
//! agent hook event, so it stays small and starts fast: no async runtime, no
//! HTTP client. `pick` is an interactive session picker.

mod hook;
mod pick;

use clap::{Parser, Subcommand};

#[derive(Parser)]
#[command(name = "tmux-harness", version, about)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Report an agent hook event (JSON on stdin) to the daemon. Always exits
    /// 0 and prints nothing.
    // TODO(phase 3): `--wait` for the blocking `PermissionRequest` hook: keep
    // the connection open and print the daemon's decision on stdout.
    Hook,
    /// Full-screen picker of the agent sessions: preview, filter, send a line
    /// of text, switch the tmux client to a session. Runs in a plain terminal,
    /// for example inside `tmux display-popup`.
    Pick(pick::Args),
}

fn main() {
    match Cli::parse().command {
        Command::Hook => hook::run(),
        Command::Pick(args) => std::process::exit(pick::run(args)),
    }
}
