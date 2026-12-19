//! Sessions of other hosts, over plain `ssh`. Every call goes through one
//! ssh `ControlMaster` per host (`ControlPersist`), so polling is cheap, and
//! through `tmux-harness sessions|send|respond` on the remote side, which
//! talk to that host's daemon socket. Nothing here depends on a terminal
//! emulator.

use std::io::{Read, Write};
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};
use std::sync::mpsc::Sender;
use std::time::{Duration, Instant};

use serde_json::Value;
use tmux_harness_core::config::{Enter, HostEntry};

use super::client::Msg;
use super::state::Session;

/// The longest a listing may take, connecting included: a first connection
/// through a ProxyCommand or jump host can take several seconds.
pub const LIST_TIMEOUT: Duration = Duration::from_secs(15);
/// The longest a screen capture, a send or an answer may take.
pub const CALL_TIMEOUT: Duration = Duration::from_secs(12);
/// How often each host is asked for its sessions.
const POLL: Duration = Duration::from_secs(3);

/// A configured remote host.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Host {
    pub name: String,
    /// The ssh destination.
    pub dest: String,
    /// The remote daemon's socket, if the config names one.
    pub socket: Option<String>,
    /// The remote `tmux-harness`, as its shell runs it.
    pub command: String,
    /// The host's own `enter` setting; `None` follows the `[pick]` default.
    pub enter: Option<Enter>,
}

impl Host {
    fn from_entry(e: &HostEntry) -> Self {
        Self {
            name: e.name.clone(),
            dest: e.destination().to_string(),
            socket: e.socket.clone().filter(|s| !s.is_empty()),
            command: e
                .command
                .clone()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| "tmux-harness".into()),
            enter: e.enter,
        }
    }

    /// The remote command line `tmux-harness VERB [--socket S] ARGS`; `args`
    /// are quoted for the remote shell.
    pub fn remote_command(&self, verb: &str, args: &[&str]) -> String {
        let mut cmd = format!("{} {verb}", self.command);
        if let Some(s) = &self.socket {
            cmd.push_str(" --socket ");
            cmd.push_str(&sh_quote(s));
        }
        for a in args {
            cmd.push(' ');
            cmd.push_str(&sh_quote(a));
        }
        cmd
    }
}

/// The name this machine goes by, for leaving it out of `[[hosts]]`.
pub fn local_hostname() -> String {
    std::fs::read_to_string("/proc/sys/kernel/hostname")
        .ok()
        .map(|h| h.trim().to_string())
        .filter(|h| !h.is_empty())
        .or_else(|| std::env::var("HOSTNAME").ok().filter(|h| !h.is_empty()))
        .unwrap_or_default()
}

/// The hosts to ask, in config order, without the local machine (matched on
/// the host name or the ssh destination, ignoring case, the domain and a
/// `user@`).
pub fn hosts_from(entries: &[HostEntry], local: &str) -> Vec<Host> {
    let short = |s: &str| {
        s.rsplit('@')
            .next()
            .unwrap_or(s)
            .split('.')
            .next()
            .unwrap_or(s)
            .to_lowercase()
    };
    let local = short(local);
    entries
        .iter()
        .filter(|e| {
            local.is_empty() || (short(&e.name) != local && short(e.destination()) != local)
        })
        .map(Host::from_entry)
        .collect()
}

/// Single-quotes `s` for a POSIX shell.
pub fn sh_quote(s: &str) -> String {
    if !s.is_empty()
        && s.bytes().all(|b| {
            b.is_ascii_alphanumeric()
                || matches!(
                    b,
                    b'_' | b'-' | b'.' | b'/' | b'=' | b':' | b'@' | b'%' | b'+' | b','
                )
        })
    {
        return s.to_string();
    }
    format!("'{}'", s.replace('\'', "'\\''"))
}

/// Runs `cmd` for at most `timeout`, feeding it `stdin`. On a timeout the
/// process is killed and the error says so.
pub fn run_with_timeout(
    mut cmd: Command,
    stdin: Option<Vec<u8>>,
    timeout: Duration,
) -> Result<Output, String> {
    let program = cmd.get_program().to_string_lossy().into_owned();
    cmd.stdin(if stdin.is_some() {
        Stdio::piped()
    } else {
        Stdio::null()
    })
    .stdout(Stdio::piped())
    .stderr(Stdio::piped());
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("cannot run {program}: {e}"))?;
    if let (Some(data), Some(mut si)) = (stdin, child.stdin.take()) {
        std::thread::spawn(move || {
            let _ = si.write_all(&data);
        });
    }
    fn drain<R: Read + Send + 'static>(r: Option<R>) -> std::sync::mpsc::Receiver<Vec<u8>> {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            if let Some(mut r) = r {
                let _ = r.read_to_end(&mut buf);
            }
            let _ = tx.send(buf);
        });
        rx
    }
    let (out, err) = (drain(child.stdout.take()), drain(child.stderr.take()));
    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("timed out after {}s", timeout.as_secs().max(1)));
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(10)),
            Err(e) => return Err(e.to_string()),
        }
    };
    // The readers end with the process, unless a grandchild keeps the pipes
    let left = deadline.saturating_duration_since(Instant::now()) + Duration::from_secs(1);
    Ok(Output {
        status,
        stdout: out.recv_timeout(left).unwrap_or_default(),
        stderr: err.recv_timeout(left).unwrap_or_default(),
    })
}

/// How to run ssh.
#[derive(Clone, Debug)]
pub struct Ssh {
    /// The program and its leading arguments (`TMUX_HARNESS_SSH` may hold a
    /// command line, split on whitespace; the tests use `sh stub.sh` so that
    /// no freshly written file is executed, which races with forks).
    program: Vec<String>,
    control_dir: PathBuf,
}

impl Ssh {
    /// `ssh` (or `$TMUX_HARNESS_SSH`, a program with optional arguments) with its control sockets in
    /// `$XDG_RUNTIME_DIR/tmux-harness`.
    pub fn from_env() -> Self {
        let program = std::env::var("TMUX_HARNESS_SSH")
            .ok()
            .filter(|p| !p.is_empty())
            .unwrap_or_else(|| "ssh".into());
        let runtime = std::env::var("XDG_RUNTIME_DIR")
            .ok()
            .filter(|r| !r.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| std::env::temp_dir().join(format!("tmux-harness-{}", super::uid())));
        Self::new(program, runtime.join("tmux-harness"))
    }

    pub fn new(program: String, control_dir: PathBuf) -> Self {
        let mut program: Vec<String> = program.split_whitespace().map(Into::into).collect();
        if program.is_empty() {
            program.push("ssh".into());
        }
        Self {
            program,
            control_dir,
        }
    }

    /// The options that share one connection per host. `batch` forbids any
    /// prompt (for calls without a terminal). Every call is quiet (`-q`): a
    /// `ProxyCommand` may write its route straight to the terminal unless ssh
    /// runs quietly, which would draw over the picker; failures still show up
    /// as the call's exit status.
    pub fn options(&self, batch: bool) -> Vec<String> {
        let mut o = vec![
            "-q".into(),
            "-o".into(),
            "ControlMaster=auto".into(),
            "-o".into(),
            "ControlPersist=10m".into(),
            "-o".into(),
            format!("ControlPath={}/ssh-%C", self.control_dir.display()),
            "-o".into(),
            "ConnectTimeout=10".into(),
        ];
        if batch {
            o.extend(["-o".into(), "BatchMode=yes".into()]);
        }
        o
    }

    fn ensure_control_dir(&self) {
        use std::os::unix::fs::DirBuilderExt;
        let _ = std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&self.control_dir);
    }

    /// Runs `remote` (one shell command line) on `dest`; the output on
    /// success, else the reason in one line.
    pub fn run(
        &self,
        dest: &str,
        remote: &str,
        stdin: Option<&str>,
        timeout: Duration,
    ) -> Result<String, String> {
        self.ensure_control_dir();
        let mut cmd = Command::new(&self.program[0]);
        cmd.args(&self.program[1..])
            .args(self.options(true))
            .args(["--", dest, remote]);
        let out = run_with_timeout(cmd, stdin.map(|s| s.as_bytes().to_vec()), timeout)?;
        if out.status.success() {
            return Ok(String::from_utf8_lossy(&out.stdout).into_owned());
        }
        let err = String::from_utf8_lossy(&out.stderr);
        let line = err
            .lines()
            .map(str::trim)
            .rfind(|l| !l.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| match out.status.code() {
                Some(c) => format!("exit status {c}"),
                None => "killed by a signal".into(),
            });
        Err(line)
    }

    /// A command line for a local tmux window: an interactive ssh that runs
    /// `remote` on `dest` with a terminal. A failure waits for Enter so the
    /// window does not vanish with the message.
    pub fn attach_shell_command(&self, dest: &str, remote: &str) -> String {
        self.ensure_control_dir();
        let words: Vec<String> = self
            .program
            .iter()
            .map(|w| sh_quote(w))
            // -q (in the options): no "Connection to X closed." or banners in the window
            .chain(["-t".to_string()])
            .chain(self.options(false).iter().map(|o| sh_quote(o)))
            .collect();
        let inner = format!(
            "{} -- {} {} || {{ printf 'ssh failed; press Enter to close\\n'; read dummy; }}",
            words.join(" "),
            sh_quote(dest),
            sh_quote(remote)
        );
        // Through `sh -c`, so the user's login shell (fish, nologin in a
        // sandbox) never parses it
        format!("sh -c {}", sh_quote(&inner))
    }
}

/// The remote command that attaches to `session` and shows the window and
/// pane. The `\;` reaches the remote shell, which hands a bare `;` to tmux.
pub fn attach_remote_command(session: &str, window_index: u32, pane_id: &str) -> String {
    let target = format!("={session}");
    format!(
        "tmux attach -t {} \\; select-window -t {} \\; select-pane -t {}",
        sh_quote(&target),
        sh_quote(&format!("{target}:{window_index}")),
        sh_quote(pane_id)
    )
}

/// The remote command that only selects the window and pane, for a client
/// that is already attached.
pub fn select_remote_command(session: &str, window_index: u32, pane_id: &str) -> String {
    let target = format!("={session}");
    format!(
        "tmux select-window -t {} \\; select-pane -t {}",
        sh_quote(&format!("{target}:{window_index}")),
        sh_quote(pane_id)
    )
}

impl Host {
    /// The sessions of the host's daemon, from `tmux-harness sessions --json`.
    pub fn fetch_sessions(&self, ssh: &Ssh) -> Result<Vec<Session>, String> {
        let out = ssh.run(
            &self.dest,
            &self.remote_command("sessions", &["--json"]),
            None,
            LIST_TIMEOUT,
        )?;
        let v: Value = serde_json::from_str(&out).map_err(|e| format!("bad answer: {e}"))?;
        serde_json::from_value(v.get("sessions").cloned().unwrap_or(Value::Null))
            .map_err(|e| format!("bad answer: {e}"))
    }

    /// The pane's screen with its colours, from the host's tmux.
    pub fn capture(&self, ssh: &Ssh, pane_id: &str) -> Result<String, String> {
        ssh.run(
            &self.dest,
            &format!("tmux capture-pane -e -p -N -t {}", sh_quote(pane_id)),
            None,
            CALL_TIMEOUT,
        )
    }

    /// Sends a line of text to a session; the text travels on stdin.
    pub fn send(&self, ssh: &Ssh, id: &str, text: &str) -> Result<(), String> {
        let cmd = self.remote_command("send", &["--", id]);
        ssh.run(&self.dest, &cmd, Some(text), CALL_TIMEOUT)
            .map(|_| ())
    }
}

/// Polls every host on its own thread until the receiver is gone.
pub fn spawn_pollers(hosts: &[Host], ssh: &Ssh, tx: &Sender<Msg>) {
    for host in hosts {
        let (host, ssh, tx) = (host.clone(), ssh.clone(), tx.clone());
        std::thread::spawn(move || {
            loop {
                let result = host.fetch_sessions(&ssh);
                let msg = Msg::Host {
                    name: host.name.clone(),
                    result,
                };
                if tx.send(msg).is_err() {
                    return;
                }
                std::thread::sleep(POLL);
            }
        });
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::path::Path;

    pub fn entry(name: &str, ssh: Option<&str>) -> HostEntry {
        HostEntry {
            name: name.into(),
            ssh: ssh.map(Into::into),
            ..HostEntry::default()
        }
    }

    /// Writes an executable script.
    pub fn script(path: &Path, body: &str) {
        std::fs::write(path, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    pub fn stub_ssh(dir: &Path, body: &str) -> Ssh {
        let p = dir.join("ssh-stub");
        script(&p, body);
        // Run through sh: executing a file this process just wrote races
        // with forks of other test threads (ETXTBSY)
        Ssh::new(format!("/bin/sh {}", p.display()), dir.join("ctl"))
    }

    pub fn temp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("tmuxh-remote-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn quoting() {
        assert_eq!(sh_quote("abc-1.2/x"), "abc-1.2/x");
        assert_eq!(sh_quote(""), "''");
        assert_eq!(sh_quote("a b"), "'a b'");
        assert_eq!(sh_quote("it's"), "'it'\\''s'");
        assert_eq!(sh_quote("$(rm -rf ~);`x`"), "'$(rm -rf ~);`x`'");
        assert_eq!(sh_quote("%12"), "%12");
    }

    #[test]
    fn quoting_survives_a_shell() {
        for s in [
            "a b",
            "it's",
            "$HOME",
            "x;y",
            "`id`",
            "tab\there",
            "new\nline",
            "*",
            "\\",
        ] {
            let out = Command::new("sh")
                .args(["-c", &format!("printf %s {}", sh_quote(s))])
                .output()
                .unwrap();
            assert_eq!(String::from_utf8_lossy(&out.stdout), s);
        }
    }

    #[test]
    fn remote_commands() {
        let mut h = Host::from_entry(&entry("nas", None));
        assert_eq!(
            h.remote_command("sessions", &["--json"]),
            "tmux-harness sessions --json"
        );
        h.socket = Some("/run/user/1000/a b.sock".into());
        h.command = "/opt/tmux-harness".into();
        assert_eq!(
            h.remote_command("send", &["--", "id 1"]),
            "/opt/tmux-harness send --socket '/run/user/1000/a b.sock' -- 'id 1'"
        );
        assert_eq!(
            attach_remote_command("my sess", 3, "%7"),
            "tmux attach -t '=my sess' \\; select-window -t '=my sess:3' \\; select-pane -t %7"
        );
        assert_eq!(
            select_remote_command("main", 0, "%1"),
            "tmux select-window -t =main:0 \\; select-pane -t %1"
        );
    }

    #[test]
    fn the_attach_command_reaches_remote_tmux_as_separate_commands() {
        // A shell that stands in for ssh's remote end: the `;` must be an
        // argument of tmux, not a command separator
        let dir = temp("attach");
        // `tmux` is a shell function: no executable to write and exec
        let remote = format!(
            "tmux() {{ for a; do printf '[%s]' \"$a\"; done; }}; {}",
            attach_remote_command("a;b", 2, "%3")
        );
        let out = Command::new("/bin/sh")
            .args(["-c", &remote])
            .output()
            .unwrap();
        assert_eq!(
            String::from_utf8_lossy(&out.stdout),
            "[attach][-t][=a;b][;][select-window][-t][=a;b:2][;][select-pane][-t][%3]"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn merges_hosts_in_config_order_without_the_local_one() {
        let entries = [
            entry("build", None),
            entry("laptop", Some("me@Laptop.example.net")),
            entry("nas", None),
            entry("Local1", None),
        ];
        let names = |local: &str| {
            hosts_from(&entries, local)
                .into_iter()
                .map(|h| h.name)
                .collect::<Vec<_>>()
        };
        assert_eq!(names("elsewhere"), ["build", "laptop", "nas", "Local1"]);
        assert_eq!(names("laptop"), ["build", "nas", "Local1"]);
        assert_eq!(names("local1.lan"), ["build", "laptop", "nas"]);
        assert_eq!(names(""), ["build", "laptop", "nas", "Local1"]);
    }

    #[test]
    fn ssh_options_share_one_connection_and_never_prompt() {
        let ssh = Ssh::new("ssh".into(), "/run/u/tmux-harness".into());
        let o = ssh.options(true).join(" ");
        assert!(o.contains("ControlMaster=auto"), "{o}");
        assert!(o.contains("ControlPersist=10m"), "{o}");
        assert!(o.contains("ControlPath=/run/u/tmux-harness/ssh-%C"), "{o}");
        assert!(o.contains("BatchMode=yes"), "{o}");
        assert!(o.contains("ConnectTimeout=10"), "{o}");
        assert!(o.starts_with("-q "), "every call is quiet: {o}");
        assert!(ssh.options(false).join(" ").starts_with("-q "));
        assert!(!ssh.options(false).join(" ").contains("BatchMode"));
        let c = ssh.attach_shell_command("me@h", "tmux attach \\; x");
        assert!(c.starts_with("sh -c "), "{c}");
        assert!(c.contains("ssh -t -q -o ControlMaster=auto"), "{c}");
        assert!(c.contains("tmux attach \\; x"), "{c}");
        // the inner command line is one POSIX word: `printf` stands in for ssh
        let echo = Ssh::new("printf [%s]".into(), "/run/u/tmux-harness".into());
        let c = echo.attach_shell_command("me@h", "tmux attach \\; x");
        let out = Command::new("/bin/sh").args(["-c", &c]).output().unwrap();
        let out = String::from_utf8_lossy(&out.stdout).into_owned();
        assert!(out.starts_with("[-t][-q][-o][ControlMaster=auto]"), "{out}");
        assert!(out.ends_with("[--][me@h][tmux attach \\; x]"), "{out}");
    }

    #[test]
    fn fetches_sessions_through_ssh() {
        let dir = temp("fetch");
        let ssh = stub_ssh(
            &dir,
            r#"echo "$@" > "$0.args"
echo '{"host":"h","sessions":[{"id":"a","agent":"claude","paneId":"%1","tmuxSession":"main","agentId":"claude-work","icon":"X","state":"waiting"}]}'"#,
        );
        let mut h = Host::from_entry(&entry("nas", Some("me@nas")));
        h.socket = Some("/s.sock".into());
        let list = h.fetch_sessions(&ssh).unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].agent_id.as_deref(), Some("claude-work"));
        let args = std::fs::read_to_string(dir.join("ssh-stub.args")).unwrap();
        assert!(args.contains("BatchMode=yes"), "{args}");
        assert!(
            args.contains("-- me@nas tmux-harness sessions --socket /s.sock --json"),
            "{args}"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_hanging_host_times_out_and_a_broken_one_says_why() {
        let dir = temp("timeout");
        let ssh = stub_ssh(&dir, "sleep 30");
        let started = Instant::now();
        let err = ssh
            .run("h", "x", None, Duration::from_millis(300))
            .unwrap_err();
        assert!(err.contains("timed out"), "{err}");
        assert!(started.elapsed() < Duration::from_secs(5));

        let ssh = stub_ssh(
            &dir,
            "echo 'ssh: connect to host h port 22: No route' >&2; exit 255",
        );
        let err = ssh.run("h", "x", None, Duration::from_secs(5)).unwrap_err();
        assert_eq!(err, "ssh: connect to host h port 22: No route");
        let ssh = stub_ssh(&dir, "exit 3");
        assert_eq!(
            ssh.run("h", "x", None, Duration::from_secs(5)).unwrap_err(),
            "exit status 3"
        );
        let ssh = stub_ssh(&dir, "echo not json");
        let h = Host::from_entry(&entry("h", None));
        assert!(h.fetch_sessions(&ssh).unwrap_err().contains("bad answer"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn stdin_reaches_the_remote_side() {
        let dir = temp("stdin");
        let ssh = stub_ssh(&dir, "cat > \"$0.in\"");
        let h = Host::from_entry(&entry("h", None));
        h.send(&ssh, "id-1", "line one\nline 'two'").unwrap();
        assert_eq!(
            std::fs::read_to_string(dir.join("ssh-stub.in")).unwrap(),
            "line one\nline 'two'"
        );
        let _ = std::fs::remove_dir_all(dir);
    }
}
