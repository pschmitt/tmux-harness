//! `tmux-harness`: the command line side of tmux-harness. `hook` runs on every
//! agent hook event, so it stays small and starts fast: no async runtime, no
//! HTTP client. `pick` is an interactive session picker; `sessions`, `send` and
//! `respond` are thin wrappers of the daemon's endpoints.

mod cli;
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
    /// 0. Prints nothing, except with `--wait` for a `PermissionRequest`: then
    /// it blocks for the daemon's decision and prints Claude's hook output.
    Hook {
        /// Hold a `PermissionRequest` until a client answers it. Without an
        /// answer (no daemon, cancelled, timeout) the agent's dialog decides.
        #[arg(long)]
        wait: bool,
        /// With --wait: the longest to wait, in seconds. Keep it under the
        /// hook's configured `timeout`.
        #[arg(long, default_value_t = 540)]
        timeout: u64,
    },
    /// Full-screen picker of the agent sessions: preview, filter, send a line
    /// of text, switch the tmux client to a session. Runs in a plain terminal,
    /// for example inside `tmux display-popup`.
    Pick(pick::Args),
    /// List the agent sessions of this host's daemon (`pick` runs this on
    /// other hosts over ssh).
    Sessions(cli::SessionsArgs),
    /// Send a line of text to a session, as `pick`'s `s` does.
    Send(cli::SendArgs),
    /// Answer a session's approval or dialog.
    Respond(cli::RespondArgs),
}

fn main() {
    match Cli::parse().command {
        Command::Hook { wait, timeout } => hook::run(hook::Options { wait, timeout }),
        Command::Pick(args) => std::process::exit(pick::run(args)),
        Command::Sessions(args) => std::process::exit(cli::sessions(args)),
        Command::Send(args) => std::process::exit(cli::send(args)),
        Command::Respond(args) => std::process::exit(cli::respond(args)),
    }
}
