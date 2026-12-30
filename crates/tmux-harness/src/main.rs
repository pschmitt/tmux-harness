//! `tmux-harness`: the command line side of tmux-harness. `hook` runs on every
//! agent hook event, so it stays small and starts fast: no async runtime, no
//! HTTP client. `pick` is an interactive session picker; `sessions`, `send` and
//! `respond` are thin wrappers of the daemon's endpoints; `kitty-mark` tags a
//! kitty window with the host whose tmux it shows.

mod ask;
mod cli;
mod doctor;
mod health;
mod hook;
mod nudge;
mod osc_tap;
mod panel;
mod pick;
mod status;
mod statusline;
mod topic;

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
        /// Answer Claude's question about a Bash command (one it cannot parse, or an `rm`)
        /// with yes while the session is in bypass-permissions mode, unless an `rm` in it
        /// names an obvious wipe (`/`, `/etc`, the home or something right in it).
        #[arg(long)]
        allow_bash_in_bypass: bool,
    },
    /// Claude Code's status-line command: hands the JSON on stdin (model, context window, rate
    /// limits, cost) to the daemon, then runs your own status-line command on the same input and
    /// prints its output unchanged: `tmux-harness statusline -- your-command args`, or the
    /// command line in `$TMUX_HARNESS_STATUSLINE_COMMAND`. Never fails; a daemon that is down
    /// costs nothing.
    Statusline {
        /// Your own status-line command and its arguments.
        #[arg(last = true)]
        command: Vec<String>,
    },
    /// Reads a pane's output on stdin (`tmux pipe-pane -O`) for agy's OSC 7501 status reports and
    /// tells the daemon when the status changes. Started by the daemon with `[osc] tap = true`;
    /// experimental.
    OscTap {
        /// The pane the output belongs to.
        #[arg(long)]
        pane: String,
        /// The daemon's socket (default: the hook's rules, `$TMUX_HARNESS_SOCKET`).
        #[arg(long, env = "TMUX_HARNESS_SOCKET")]
        socket: Option<std::path::PathBuf>,
    },
    /// Full-screen picker of the agent sessions: preview, filter, send a line
    /// of text, switch the tmux client to a session. Runs in a plain terminal,
    /// for example inside `tmux display-popup`.
    Pick(pick::Args),
    /// List the agent sessions of this host's daemon (`pick` runs this on
    /// other hosts over ssh).
    Sessions(cli::SessionsArgs),
    /// How the daemon is doing: uptime, whether tmux answers, connections to the agents'
    /// servers, failures, resources. Exits with 1 when something is wrong.
    Status(cli::StatusArgs),
    /// Whether the daemon, or with `--web` the web UI, answers in time: for monitors. Exits
    /// with 0 when it does, else with 1.
    Health(health::Args),
    /// What is not set up right and how to fix it: socket, daemon, hooks, transcripts,
    /// connections, agent versions. Changes nothing; exits with 1 when it found a problem.
    Doctor(cli::DoctorArgs),
    /// Send a line of text to a session, as `pick`'s `s` does.
    Send(cli::SendArgs),
    /// Start a quick chat and leave: the agent answers in the background, in a scratch folder of
    /// its own. Prints the id of the session.
    Ask(ask::Args),
    /// Answer a session's approval or dialog.
    Respond(cli::RespondArgs),
    /// The panel of the agent in this pane (`$TMUX_PANE`): a pane next to it
    /// that the Chat View shows live.
    Panel {
        #[command(subcommand)]
        action: panel::Action,
    },
    /// Say in a few words what the conversation in this pane is about: clients show it as the
    /// title. Without words it prints the topic.
    Topic(topic::Args),
    /// Set the `harness_host` kitty user variable of the terminal at `--tty`
    /// to `--host` (clear it without `--host`), so `pick` with
    /// `enter = "kitty"` on another host can focus that window. For tmux's
    /// `client-attached`, `client-detached` and `client-focus-in` hooks:
    /// prints nothing and always exits 0.
    KittyMark {
        /// The client's tty (`#{hook_client}` in a hook).
        #[arg(long)]
        tty: String,
        /// This host's name (`#{host_short}`).
        #[arg(long)]
        host: Option<String>,
    },
}

fn main() {
    match Cli::parse().command {
        Command::Hook {
            wait,
            timeout,
            allow_bash_in_bypass,
        } => hook::run(hook::Options {
            wait,
            timeout,
            allow_bash_in_bypass,
        }),
        Command::Statusline { command } => std::process::exit(statusline::run(command)),
        Command::OscTap { pane, socket } => osc_tap::run(&pane, socket),
        Command::Pick(args) => std::process::exit(pick::run(args)),
        Command::Sessions(args) => std::process::exit(cli::sessions(args)),
        Command::Status(args) => std::process::exit(cli::status(args)),
        Command::Health(args) => std::process::exit(health::run(args)),
        Command::Doctor(args) => std::process::exit(cli::doctor(args)),
        Command::Ask(args) => std::process::exit(ask::run(args)),
        Command::Send(args) => std::process::exit(cli::send(args)),
        Command::Respond(args) => std::process::exit(cli::respond(args)),
        Command::Panel { action } => std::process::exit(panel::run(action)),
        Command::Topic(args) => std::process::exit(topic::run(args)),
        Command::KittyMark { tty, host } => {
            let host = host.filter(|h| !h.trim().is_empty());
            if !tty.is_empty() {
                let _ = pick::kitty::write_to_tty(
                    std::path::Path::new(&tty),
                    &pick::kitty::user_var_sequence(host.as_deref()),
                );
            }
        }
    }
}
