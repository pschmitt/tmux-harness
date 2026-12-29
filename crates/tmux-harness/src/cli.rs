//! Thin command line wrappers of the daemon's endpoints: `sessions`, `send`
//! and `respond`. `pick` runs them on other hosts over ssh; they are also
//! handy in scripts.

use std::io::Read;
use std::path::PathBuf;

use clap::Args as ClapArgs;

use crate::pick::client::Client;

#[derive(ClapArgs)]
pub struct Daemon {
    /// The daemon's Unix socket. Default: `$TMUX_HARNESS_SOCKET`, else
    /// `<runtime dir>/tmux-harness/<name>.sock` with the name of the current
    /// tmux server (`default` outside tmux); the runtime dir is
    /// `$XDG_RUNTIME_DIR`, else `/run/user/UID`.
    #[arg(long, env = "TMUX_HARNESS_SOCKET")]
    socket: Option<PathBuf>,
}

impl Daemon {
    pub(crate) fn path(&self) -> Option<PathBuf> {
        let runtime = crate::pick::runtime_dir();
        crate::pick::socket_path(
            self.socket.as_deref(),
            Some(runtime.as_str()),
            std::env::var("TMUX").ok().as_deref(),
        )
    }

    pub(crate) fn client(&self) -> Result<Client, String> {
        let path = self.path().ok_or("no socket path; pass --socket")?;
        let client = Client::new(path.clone());
        client
            .health()
            .map_err(|e| format!("cannot reach tmux-harnessd at {}: {e}", path.display()))?;
        Ok(client)
    }
}

#[derive(ClapArgs)]
pub struct SessionsArgs {
    #[command(flatten)]
    daemon: Daemon,
    /// Print the daemon's answer as JSON (`{"host":..., "sessions":[...]}`).
    #[arg(long)]
    json: bool,
}

#[derive(ClapArgs)]
pub struct StatusArgs {
    #[command(flatten)]
    daemon: Daemon,
    /// Print the daemon's answer as JSON.
    #[arg(long)]
    json: bool,
}

#[derive(ClapArgs)]
pub struct DoctorArgs {
    #[command(flatten)]
    daemon: Daemon,
    /// Print a report to give to somebody else instead, as JSON: states, counts and
    /// versions, without host names, paths, titles, prompts or messages.
    #[arg(long)]
    report: bool,
}

#[derive(ClapArgs)]
pub struct SendArgs {
    #[command(flatten)]
    daemon: Daemon,
    /// The session id (`tmux-harness sessions`).
    id: String,
    /// The text; read from stdin when omitted (one trailing newline is dropped).
    text: Option<String>,
}

#[derive(ClapArgs)]
pub struct RespondArgs {
    #[command(flatten)]
    daemon: Daemon,
    /// The session id.
    id: String,
    /// The answer: `approve`, `deny`, `option:N`, ... as the daemon's
    /// `/respond` endpoint takes it.
    action: String,
    /// Free text that goes with the answer.
    #[arg(long)]
    text: Option<String>,
    /// The id of the dialog the answer is for (`dialog.id` of the session): refused when
    /// another one is open by then.
    #[arg(long)]
    dialog: Option<String>,
}

pub(crate) fn report(r: Result<(), String>) -> i32 {
    match r {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("tmux-harness: {e}");
            1
        }
    }
}

pub fn sessions(args: SessionsArgs) -> i32 {
    report((|| {
        let raw = args.daemon.client()?.sessions_raw()?;
        if args.json {
            println!("{raw}");
            return Ok(());
        }
        let list: Vec<crate::pick::Session> =
            serde_json::from_value(raw.get("sessions").cloned().unwrap_or_default())
                .map_err(|e| e.to_string())?;
        crate::pick::print_rows(list);
        Ok(())
    })())
}

pub fn status(args: StatusArgs) -> i32 {
    let mut well = true;
    let code = report((|| {
        let status = args.daemon.client()?.status()?;
        if args.json {
            well = status["ok"].as_bool().unwrap_or(false);
            println!("{status}");
        } else {
            let (ok, text) = crate::status::render(&status);
            well = ok;
            print!("{text}");
        }
        Ok(())
    })());
    if well { code } else { 1 }
}

pub fn doctor(args: DoctorArgs) -> i32 {
    if args.report {
        let report = crate::doctor::report(args.daemon.path());
        println!("{report:#}");
        return 0;
    }
    i32::from(!crate::doctor::run(args.daemon.path()))
}

pub fn send(args: SendArgs) -> i32 {
    report((|| {
        let text = match args.text {
            Some(t) => t,
            None => {
                let mut t = String::new();
                std::io::stdin()
                    .read_to_string(&mut t)
                    .map_err(|e| e.to_string())?;
                t.strip_suffix('\n').unwrap_or(&t).to_string()
            }
        };
        if text.trim().is_empty() {
            return Err("nothing to send".into());
        }
        args.daemon.client()?.send(&args.id, &text)
    })())
}

pub fn respond(args: RespondArgs) -> i32 {
    report((|| {
        args.daemon.client()?.respond(
            &args.id,
            &args.action,
            args.text.as_deref(),
            args.dialog.as_deref(),
        )
    })())
}
