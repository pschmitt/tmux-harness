//! Running `tmux` (and other short commands) with a time limit and an answer
//! that says what went wrong. See "Asking tmux" in `docs/design.md`.
//!
//! Everything here blocks: callers sit on a blocking thread.

use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, RawFd};
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::{Condvar, Mutex};
use std::time::{Duration, Instant};

/// How long one tmux command may take, waiting for a slot included.
pub const LIMIT: Duration = Duration::from_secs(5);
/// Background queries running at the same time.
const SLOTS: usize = 4;
const MAX_STDOUT: usize = 8 << 20;
const MAX_STDERR: usize = 64 << 10;

/// Why tmux gave no answer. Only [`TmuxError::NoServer`] says anything about
/// the panes: there are none. After any other error they are unknown.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TmuxError {
    /// No tmux server is running.
    NoServer,
    /// tmux refused the command; its message.
    Failed(String),
    /// tmux was killed at the time limit. A *write* may still have happened:
    /// the server may have had the command already.
    TimedOut,
    /// Too many other queries were running until the time limit; tmux was not
    /// asked.
    Busy,
    /// tmux could not be started.
    Spawn(io::ErrorKind),
}

impl std::fmt::Display for TmuxError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoServer => f.write_str("no tmux server is running"),
            Self::Failed(message) if message.is_empty() => f.write_str("tmux failed"),
            Self::Failed(message) => write!(f, "tmux: {message}"),
            Self::TimedOut => f.write_str("tmux did not answer in time"),
            Self::Busy => f.write_str("too many tmux commands are waiting"),
            Self::Spawn(kind) => write!(f, "tmux could not be started: {kind}"),
        }
    }
}

impl std::error::Error for TmuxError {}

/// What a command printed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Output {
    pub stdout: String,
    /// The end of `stdout` was dropped: it was larger than 8 MiB.
    pub truncated: bool,
}

/// The answer to several commands sent as one (`a ; b ; c`): tmux stops at the
/// first one it refuses, what came before it has been done and printed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Batch {
    pub output: Output,
    /// tmux's message, when it stopped early.
    pub refused: Option<String>,
}

/// One tmux command.
pub struct Tmux {
    cmd: Command,
    stdin: Vec<u8>,
    limit: Duration,
    slot: bool,
}

/// What went wrong with `tmux <command>`, for the user.
pub fn failed(command: &str, error: &TmuxError) -> String {
    match error {
        TmuxError::Failed(message) => format!("tmux {command} failed: {message}"),
        TmuxError::TimedOut => {
            format!("tmux {command} did not end in time; it may still have happened")
        }
        error => format!("tmux {command} failed: {error}"),
    }
}

impl Tmux {
    /// A command that only reads. It waits for one of the background slots
    /// unless it is [`interactive`](Self::interactive).
    pub fn query<'a>(args: impl IntoIterator<Item = &'a str>) -> Self {
        let mut cmd = Command::new("tmux");
        // `-u`: without a UTF-8 locale (a service's environment) tmux prints
        // tabs and non-ASCII characters as `_`
        cmd.arg("-u").args(args);
        Self {
            cmd,
            stdin: Vec::new(),
            limit: LIMIT,
            slot: true,
        }
    }

    /// A command that changes something. It never waits for a slot, and must
    /// not simply be repeated after [`TmuxError::TimedOut`].
    pub fn write<'a>(args: impl IntoIterator<Item = &'a str>) -> Self {
        Self::query(args).interactive()
    }

    /// A write that may start the tmux server, which must outlive this process
    /// (see [`crate::scope`]). A user's shell may take a while to start.
    pub fn starting_server<'a>(args: impl IntoIterator<Item = &'a str>) -> Self {
        let mut cmd = crate::scope::command("tmux");
        cmd.arg("-u").args(args);
        Self {
            cmd,
            stdin: Vec::new(),
            limit: LIMIT * 3,
            slot: false,
        }
    }

    /// Somebody is waiting for the answer: no slot needed.
    pub fn interactive(mut self) -> Self {
        self.slot = false;
        self
    }

    pub fn stdin(mut self, bytes: impl Into<Vec<u8>>) -> Self {
        self.stdin = bytes.into();
        self
    }

    pub fn limit(mut self, limit: Duration) -> Self {
        self.limit = limit;
        self
    }

    pub fn run(self) -> Result<Output, TmuxError> {
        let batch = self.run_batch()?;
        match batch.refused {
            None => Ok(batch.output),
            Some(message) => Err(TmuxError::Failed(message)),
        }
    }

    /// Like [`run`](Self::run), but keeps what tmux printed before it refused
    /// one of several commands; never [`TmuxError::Failed`].
    pub fn run_batch(self) -> Result<Batch, TmuxError> {
        let deadline = Instant::now() + self.limit;
        let _slot = match self.slot {
            true => Some(BACKGROUND.take(deadline).ok_or(TmuxError::Busy)?),
            false => None,
        };
        let child = Reaped::new(self.cmd, !self.stdin.is_empty(), false);
        let done = child.and_then(|c| finish(c, &self.stdin, deadline, MAX_STDOUT));
        let done = done.map_err(|e| match e.kind() {
            io::ErrorKind::TimedOut => TmuxError::TimedOut,
            kind => TmuxError::Spawn(kind),
        })?;
        let message = done.stderr.trim();
        if !done.status.success() && says_no_server(message) {
            return Err(TmuxError::NoServer);
        }
        Ok(Batch {
            output: Output {
                stdout: String::from_utf8_lossy(&done.stdout).into_owned(),
                truncated: done.truncated,
            },
            refused: (!done.status.success()).then(|| message.to_string()),
        })
    }
}

/// tmux's own words for a server that is not there. A socket it may not open
/// ("Permission denied") is something else.
fn says_no_server(stderr: &str) -> bool {
    stderr.starts_with("no server running on ")
        || (stderr.starts_with("error connecting to ")
            && (stderr.ends_with("(No such file or directory)")
                || stderr.ends_with("(Connection refused)")))
}

/// Another short command (git, sqlite3, an agent's CLI) with a time limit.
/// At the limit it is killed with everything it started.
pub struct Tool {
    cmd: Command,
    limit: Duration,
    max: usize,
    group: bool,
}

/// How a [`Tool`] ended, and what it printed.
#[derive(Debug)]
pub struct Answer {
    pub success: bool,
    pub stdout: Vec<u8>,
    /// The end of `stdout` was dropped.
    pub truncated: bool,
}

impl Answer {
    /// All that a successful command printed.
    pub fn complete(self) -> Option<Vec<u8>> {
        (self.success && !self.truncated).then_some(self.stdout)
    }
}

impl Tool {
    pub fn new(program: &str, limit: Duration) -> Self {
        Self::of(Command::new(program), limit, true)
    }

    /// For a program that may leave a server behind which has to outlive this
    /// process (see [`crate::scope`]): only the program itself is killed.
    pub fn leaving_servers(program: &str, limit: Duration) -> Self {
        Self::of(crate::scope::command(program), limit, false)
    }

    fn of(cmd: Command, limit: Duration, group: bool) -> Self {
        Self {
            cmd,
            limit,
            max: MAX_STDOUT,
            group,
        }
    }

    pub fn args<S: AsRef<std::ffi::OsStr>>(mut self, args: impl IntoIterator<Item = S>) -> Self {
        self.cmd.args(args);
        self
    }

    pub fn env(mut self, name: &str, value: &str) -> Self {
        self.cmd.env(name, value);
        self
    }

    /// Keeps up to `bytes` of the output instead of 8 MiB.
    pub fn max_output(mut self, bytes: usize) -> Self {
        self.max = bytes;
        self
    }

    /// An error means there is no answer: it did not start, or not end in time
    /// ([`io::ErrorKind::TimedOut`]).
    pub fn run(self) -> io::Result<Answer> {
        let deadline = Instant::now() + self.limit;
        let done = finish(
            Reaped::new(self.cmd, false, self.group)?,
            &[],
            deadline,
            self.max,
        )?;
        Ok(Answer {
            success: done.status.success(),
            stdout: done.stdout,
            truncated: done.truncated,
        })
    }
}

// ---------------------------------------------------------------------------
// Slots

static BACKGROUND: Slots = Slots::new(SLOTS);

struct Slots {
    free: Mutex<usize>,
    freed: Condvar,
}

struct Slot<'a>(&'a Slots);

impl Slots {
    const fn new(count: usize) -> Self {
        Self {
            free: Mutex::new(count),
            freed: Condvar::new(),
        }
    }

    /// `None` when none became free before the deadline.
    fn take(&self, deadline: Instant) -> Option<Slot<'_>> {
        let free = self.free.lock().unwrap_or_else(|e| e.into_inner());
        let wait = deadline.saturating_duration_since(Instant::now());
        let (mut free, _) = self
            .freed
            .wait_timeout_while(free, wait, |free| *free == 0)
            .unwrap_or_else(|e| e.into_inner());
        if *free == 0 {
            return None;
        }
        *free -= 1;
        Some(Slot(self))
    }
}

impl Drop for Slot<'_> {
    fn drop(&mut self) {
        *self.0.free.lock().unwrap_or_else(|e| e.into_inner()) += 1;
        self.0.freed.notify_one();
    }
}

// ---------------------------------------------------------------------------
// The process

struct Done {
    status: ExitStatus,
    stdout: Vec<u8>,
    truncated: bool,
    stderr: String,
}

/// Kills and reaps the child unless it has ended: no zombie stays behind,
/// however [`finish`] returns.
struct Reaped {
    child: Child,
    /// It leads a process group of its own, which is killed with it.
    group: bool,
}

impl Reaped {
    fn new(mut cmd: Command, stdin: bool, group: bool) -> io::Result<Self> {
        cmd.stdin(match stdin {
            true => Stdio::piped(),
            false => Stdio::null(),
        });
        cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
        if group {
            cmd.process_group(0);
        }
        Ok(Self {
            child: cmd.spawn()?,
            group,
        })
    }
}

impl Drop for Reaped {
    fn drop(&mut self) {
        if !matches!(self.child.try_wait(), Ok(Some(_))) {
            if self.group {
                // SAFETY: a plain system call. The child is not reaped yet, so its
                // id, which is the group's, belongs to no other process.
                unsafe { libc::kill(-(self.child.id() as libc::pid_t), libc::SIGKILL) };
            }
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

/// Runs the command to its end, or kills it at the deadline
/// ([`io::ErrorKind::TimedOut`]). One thread serves all three pipes, so a
/// command that fills one of them cannot block.
fn finish(mut child: Reaped, stdin: &[u8], deadline: Instant, max: usize) -> io::Result<Done> {
    let child = &mut child.child;
    let mut input = child.stdin.take();
    let mut out = Pipe::new(child.stdout.take(), max)?;
    let mut err = Pipe::new(child.stderr.take(), MAX_STDERR)?;
    if let Some(input) = &input {
        nonblocking(input.as_raw_fd())?;
    }
    let mut unsent = stdin;
    // How long to sleep at most before looking whether the child has ended:
    // its end does not close pipes that a process it started still holds.
    let mut nap = Duration::from_millis(1);
    let status = loop {
        // Before reading: what an ended child wrote is all in the pipes
        let ended = child.try_wait()?;
        out.drain()?;
        err.drain()?;
        if let Some(pipe) = &mut input {
            match pipe.write(unsent) {
                Ok(n) => unsent = &unsent[n..],
                Err(e) if would_block(&e) => {}
                // It does not want the rest (EPIPE); its exit status tells
                Err(_) => unsent = &[],
            }
            if unsent.is_empty() {
                input = None;
            }
        }
        if let Some(status) = ended {
            break status;
        }
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(io::ErrorKind::TimedOut.into());
        }
        wait_ready(&[out.fd(), err.fd()], input.as_ref(), nap.min(left))?;
        nap = (nap * 2).min(Duration::from_millis(50));
    };
    Ok(Done {
        status,
        stdout: out.kept,
        truncated: out.truncated,
        stderr: String::from_utf8_lossy(&err.kept).into_owned(),
    })
}

fn would_block(e: &io::Error) -> bool {
    matches!(
        e.kind(),
        io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
    )
}

fn nonblocking(fd: RawFd) -> io::Result<()> {
    // SAFETY: plain fcntl calls on a descriptor the caller owns.
    let ok = unsafe {
        let flags = libc::fcntl(fd, libc::F_GETFL);
        flags != -1 && libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) != -1
    };
    match ok {
        true => Ok(()),
        false => Err(io::Error::last_os_error()),
    }
}

/// Sleeps until a pipe is ready or `limit` is over.
fn wait_ready(
    readers: &[Option<RawFd>],
    writer: Option<&std::process::ChildStdin>,
    limit: Duration,
) -> io::Result<()> {
    let entry = |fd, events| libc::pollfd {
        fd,
        events,
        revents: 0,
    };
    let mut fds: Vec<libc::pollfd> = readers
        .iter()
        .flatten()
        .map(|fd| entry(*fd, libc::POLLIN))
        .chain(writer.map(|w| entry(w.as_raw_fd(), libc::POLLOUT)))
        .collect();
    // Rounded up: a wait of less than 1 ms would spin
    let millis = limit.as_micros().div_ceil(1000) as libc::c_int;
    // SAFETY: `fds` is a valid array of its length for the whole call.
    let n = unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, millis) };
    match n {
        -1 => match io::Error::last_os_error() {
            e if would_block(&e) => Ok(()),
            e => Err(e),
        },
        _ => Ok(()),
    }
}

/// A pipe read without blocking, up to a cap; what is beyond it is read and
/// dropped, so the writer goes on.
struct Pipe<R> {
    from: Option<R>,
    kept: Vec<u8>,
    cap: usize,
    truncated: bool,
}

impl<R: Read + AsRawFd> Pipe<R> {
    fn new(from: Option<R>, cap: usize) -> io::Result<Self> {
        if let Some(from) = &from {
            nonblocking(from.as_raw_fd())?;
        }
        Ok(Self {
            from,
            kept: Vec::new(),
            cap,
            truncated: false,
        })
    }

    fn fd(&self) -> Option<RawFd> {
        self.from.as_ref().map(|r| r.as_raw_fd())
    }

    /// Reads what is there, but not for ever: an endless writer must not keep
    /// the caller from looking at the clock.
    fn drain(&mut self) -> io::Result<()> {
        let mut buf = [0; 64 << 10];
        for _ in 0..64 {
            let Some(from) = &mut self.from else {
                break;
            };
            match from.read(&mut buf) {
                Ok(0) => self.from = None,
                Ok(n) => {
                    let keep = n.min(self.cap - self.kept.len());
                    self.kept.extend_from_slice(&buf[..keep]);
                    self.truncated |= keep < n;
                }
                Err(e) if would_block(&e) => break,
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    /// The stub in `mode` instead of tmux.
    fn stub(mode: &str, env: &[(&str, &Path)]) -> Tmux {
        let mut tmux = Tmux::write(["list-panes"]);
        let mut cmd = Command::new("sh");
        cmd.arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/stubs/fake_tmux.sh"
        ));
        cmd.args(tmux.cmd.get_args()).env("TMUX_STUB_MODE", mode);
        cmd.envs(env.iter().copied());
        tmux.cmd = cmd;
        tmux
    }

    fn short(tmux: Tmux) -> (Result<Output, TmuxError>, Duration) {
        let start = Instant::now();
        let result = tmux.limit(Duration::from_millis(700)).run();
        (result, start.elapsed())
    }

    #[test]
    fn answers_and_refusals_are_told_apart() {
        let dir = tempfile::tempdir().unwrap();
        let answer = dir.path().join("answer");
        std::fs::write(&answer, "%1\tä\n").unwrap();
        let out = stub("success", &[("TMUX_STUB_RESPONSE", &answer)]).run();
        assert_eq!(out.unwrap().stdout, "%1\tä\n");
        for mode in ["no-server", "no-socket", "refused"] {
            assert_eq!(stub(mode, &[]).run(), Err(TmuxError::NoServer), "{mode}");
        }
        assert_eq!(
            stub("fail", &[]).run(),
            Err(TmuxError::Failed("can't find pane: %999".into()))
        );
        assert!(!says_no_server(
            "error connecting to /tmp/tmux-0/default (Permission denied)"
        ));
    }

    #[test]
    fn a_batch_keeps_what_came_before_the_refusal() {
        let sh = |script: &str| {
            let mut tmux = Tmux::write([]);
            tmux.cmd = Command::new("sh");
            tmux.cmd.args(["-c", script]);
            tmux
        };
        let refused = "echo one; echo \"can't find pane: %9\" >&2; exit 1";
        let batch = sh(refused).run_batch().unwrap();
        assert_eq!(batch.output.stdout, "one\n");
        assert_eq!(batch.refused.as_deref(), Some("can't find pane: %9"));
        assert!(matches!(sh(refused).run(), Err(TmuxError::Failed(_))));
        assert_eq!(sh("echo one").run_batch().unwrap().refused, None);
        assert_eq!(stub("no-server", &[]).run_batch(), Err(TmuxError::NoServer));
    }

    #[test]
    fn a_missing_program_is_no_answer() {
        let mut tmux = Tmux::query([]);
        tmux.cmd = Command::new("/nonexistent/tmux");
        assert_eq!(tmux.run(), Err(TmuxError::Spawn(io::ErrorKind::NotFound)));
    }

    #[test]
    fn a_hanging_command_is_killed_and_reaped() {
        let dir = tempfile::tempdir().unwrap();
        let pid = dir.path().join("pid");
        for mode in ["hang", "flood-hang"] {
            let (result, took) = short(stub(mode, &[("TMUX_STUB_PID_FILE", &pid)]));
            assert_eq!(result, Err(TmuxError::TimedOut), "{mode}");
            assert!(took < Duration::from_secs(3), "{mode} took {took:?}");
            let pid = std::fs::read_to_string(&pid).unwrap();
            assert!(!Path::new("/proc").join(pid.trim()).exists(), "{mode}");
        }
    }

    #[test]
    fn a_write_that_timed_out_may_have_happened() {
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("written");
        let (result, _) = short(stub(
            "write-then-hang",
            &[("TMUX_STUB_WRITE_FILE", &marker)],
        ));
        assert_eq!(result, Err(TmuxError::TimedOut));
        let written = std::fs::read_to_string(&marker).unwrap();
        assert_eq!(written.lines().count(), 1, "sent once, not repeated");
    }

    #[test]
    fn output_beyond_the_cap_is_dropped_without_blocking() {
        let out = stub("flood", &[]).run().unwrap();
        assert!(out.truncated);
        assert_eq!(out.stdout.len(), MAX_STDOUT);
    }

    #[test]
    fn input_larger_than_a_pipe_goes_through() {
        let text = "x".repeat(1 << 20);
        let out = stub("echo-stdin", &[]).stdin(text.clone()).run().unwrap();
        assert!(out.stdout == text && !out.truncated);
        // A command that does not read its input is no error by itself
        assert!(stub("success", &[]).stdin(text).run().is_ok());
    }

    #[test]
    fn a_process_left_behind_does_not_delay_the_answer() {
        let mut tmux = Tmux::write([]);
        tmux.cmd = Command::new("sh");
        tmux.cmd.args(["-c", "sleep 3 & echo done"]);
        let (result, took) = short(tmux);
        assert_eq!(result.unwrap().stdout, "done\n");
        assert!(took < Duration::from_millis(600), "took {took:?}");
    }

    #[test]
    fn a_tool_is_killed_with_what_it_started() {
        let dir = tempfile::tempdir().unwrap();
        let pid = dir.path().join("pid");
        let script = format!("sleep 60 & echo $! > {}; wait", pid.display());
        let start = Instant::now();
        let error = Tool::new("sh", Duration::from_millis(500))
            .args(["-c", &script])
            .run()
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        assert!(start.elapsed() < Duration::from_secs(3));
        let pid = std::fs::read_to_string(&pid).unwrap();
        // Its new parent may take a moment to reap it
        let stat = Path::new("/proc").join(pid.trim()).join("stat");
        let gone = || std::fs::read_to_string(&stat).map_or(true, |s| s.contains(") Z "));
        while !gone() {
            assert!(start.elapsed() < Duration::from_secs(5), "still running");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn only_a_whole_answer_of_a_tool_counts() {
        let sh = |script: &str| Tool::new("sh", LIMIT).args(["-c", script]).max_output(3);
        assert_eq!(sh("printf abc").run().unwrap().complete().unwrap(), b"abc");
        let cut = sh("printf abcd").run().unwrap();
        assert!(cut.success && cut.truncated && cut.stdout == b"abc");
        assert!(cut.complete().is_none());
        assert!(sh("printf abc; exit 1").run().unwrap().complete().is_none());
        assert!(Tool::new("/nonexistent/tool", LIMIT).run().is_err());
    }

    #[test]
    fn waiting_for_a_slot_ends_at_the_deadline() {
        let slots = Slots::new(1);
        let soon = || Instant::now() + Duration::from_millis(50);
        let held = slots.take(soon()).unwrap();
        assert!(slots.take(soon()).is_none());
        std::thread::scope(|s| {
            let waiting = s.spawn(|| {
                slots
                    .take(Instant::now() + Duration::from_secs(5))
                    .is_some()
            });
            drop(held);
            assert!(waiting.join().unwrap());
        });
        assert!(slots.take(soon()).is_some(), "a slot is given back");
    }
}
