//! Speech to text over a Unix socket, for the dictation of tmux-harness-web.
//! See `docs/speech.md`, which has the protocol: another program that speaks it
//! can take this one's place.
//!
//! Neither audio nor text is written anywhere, the log included.

#[cfg(feature = "engine")]
mod engine;
mod hearing;
mod serve;

use std::error::Error;
use std::os::fd::FromRawFd;
use std::os::unix::net::UnixListener;
use std::path::PathBuf;
use std::time::Duration;

use clap::Parser;

/// A recognized word, and where in the audio it is, in samples.
#[derive(Clone, Debug)]
pub struct Word {
    pub text: String,
    pub start: usize,
    pub end: usize,
}

#[derive(Debug, Default)]
pub struct Heard {
    pub text: String,
    pub words: Vec<Word>,
}

/// Turns finished audio, at `hearing::RATE`, into text.
pub trait Recognizer {
    fn hear(&mut self, audio: &[f32]) -> Result<Heard, String>;
}

/// What the one who speaks asks for.
#[derive(Clone, Debug, Default, serde::Deserialize)]
#[serde(default)]
pub struct Ask {
    /// Language codes. A single one is taken as said, with several the model finds out.
    pub languages: Vec<String>,
    /// Words that are likely to come up, the most likely first.
    pub terms: Vec<String>,
}

/// Holds the model, which is loaded when it is needed.
pub trait Engine: Send + 'static {
    fn recognizer(&mut self, ask: &Ask) -> Result<Box<dyn Recognizer>, String>;
    fn unload(&mut self);
}

/// Speech to text over a Unix socket (systemd's, or --socket)
#[derive(Parser)]
#[command(version)]
struct Args {
    /// The model: a GGUF file for transcribe.cpp that gives words their times
    #[arg(long, value_name = "PATH")]
    model: PathBuf,
    /// Where to listen, for this user alone, when systemd passes no socket
    #[arg(long, value_name = "PATH")]
    socket: Option<PathBuf>,
    /// How many threads recognize [default: half of the processors, at most 8]
    #[arg(long, value_name = "N", value_parser = clap::value_parser!(u16).range(1..=256))]
    threads: Option<u16>,
    /// The language when the page names none, such as "de" (repeatable). Several,
    /// or none: the model finds out
    #[arg(long = "language", value_name = "CODE")]
    languages: Vec<String>,
    /// Give the model's memory back after this long without anybody. Started by a
    /// socket of systemd the program ends then, and is started again by the next one
    #[arg(long, value_name = "MINUTES", default_value_t = 10, value_parser = clap::value_parser!(u16).range(1..=1440))]
    idle: u16,
}

/// The socket systemd passed (`sd_listen_fds(3)`), if it started us through one.
fn from_systemd() -> std::io::Result<Option<UnixListener>> {
    let is = |name, value: u32| std::env::var(name).is_ok_and(|v| v == value.to_string());
    if !is("LISTEN_PID", std::process::id()) || !is("LISTEN_FDS", 1) {
        return Ok(None);
    }
    // SAFETY: systemd passed this descriptor to this very process, and this
    // function, called once at start, is the only one to take it.
    let listener = unsafe {
        libc::fcntl(3, libc::F_SETFD, libc::FD_CLOEXEC);
        UnixListener::from_raw_fd(3)
    };
    // Fails for anything but a Unix socket
    listener.local_addr()?;
    Ok(Some(listener))
}

fn main() -> Result<(), Box<dyn Error>> {
    // SAFETY: cannot fail, and no other thread runs yet.
    unsafe { libc::umask(0o077) };
    let args = Args::parse();
    std::fs::File::open(&args.model).map_err(|e| format!("{}: {e}", args.model.display()))?;
    let (listener, once) = match (from_systemd()?, &args.socket) {
        (Some(listener), _) => (listener, true),
        (None, Some(path)) => {
            use std::os::unix::fs::FileTypeExt;
            // Left by one that ended
            if std::fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_socket())
                && std::os::unix::net::UnixStream::connect(path).is_err()
            {
                std::fs::remove_file(path)?;
            }
            let listener = UnixListener::bind(path);
            (
                listener.map_err(|e| format!("{}: {e}", path.display()))?,
                false,
            )
        }
        (None, None) => return Err("no socket from systemd; pass --socket".into()),
    };
    let threads = args.threads.unwrap_or_else(|| {
        let all = std::thread::available_parallelism().map_or(2, usize::from);
        (all / 2).clamp(1, 8) as u16
    });
    let idle = Duration::from_secs(60 * u64::from(args.idle));
    #[cfg(feature = "engine")]
    {
        let engine = engine::Parakeet::new(args.model, threads, args.languages)?;
        serve::run(&listener, engine, idle, once)?;
        Ok(())
    }
    #[cfg(not(feature = "engine"))]
    {
        let _ = (listener, once, threads, idle, serve::run::<serve::Nobody>);
        Err("built without an engine".into())
    }
}
