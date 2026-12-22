//! Starting programs that may leave a server behind.
//!
//! `opencode models` starts the user's shared OpenCode server when none runs,
//! and `tmux new-session` the tmux server. Those servers must outlive the
//! daemon: every agent runs in them. Under systemd they would stay in the
//! cgroup of the daemon's service and be killed with it, so they get a scope of
//! their own. Without systemd (a TermuxPP host runs its services with runit, a
//! daemon may be started in a terminal) they get a session of their own, which
//! a signal to the daemon's process group or terminal does not reach.

use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};
use std::sync::OnceLock;

/// A command for `program` whose leftovers outlive this process: in a systemd
/// scope where one can be made, else in a new session. Environment, directory,
/// output and exit status are the program's own; when it is missing, the
/// command may fail instead of not starting.
pub fn command(program: &str) -> Command {
    if scopes_work() {
        let mut cmd = Command::new("systemd-run");
        cmd.args(SCOPE).arg(program);
        cmd
    } else {
        in_new_session(program)
    }
}

const SCOPE: [&str; 5] = ["--user", "--scope", "--collect", "--quiet", "--"];

/// Whether systemd makes a scope for us. Success is remembered; a failure is
/// tried again the next time, since the user's systemd may only be starting.
fn scopes_work() -> bool {
    static WORKS: OnceLock<()> = OnceLock::new();
    if WORKS.get().is_some() {
        return true;
    }
    let works = Command::new("systemd-run")
        .args(SCOPE)
        .arg("true")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success());
    if works {
        let _ = WORKS.set(());
    }
    works
}

fn in_new_session(program: &str) -> Command {
    let mut cmd = Command::new(program);
    // SAFETY: setsid is async-signal-safe and the closure touches no memory.
    unsafe {
        cmd.pre_exec(|| {
            if libc::setsid() == -1 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    cmd
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn without_systemd_the_program_leads_its_own_session() {
        let out = in_new_session("sh")
            .args(["-c", "echo $$; cut -d' ' -f5,6 /proc/$$/stat"])
            .output()
            .unwrap();
        let text = String::from_utf8(out.stdout).unwrap();
        let (pid, ids) = text.trim().split_once('\n').unwrap();
        assert_eq!(ids, format!("{pid} {pid}"), "process group and session");
    }

    #[test]
    fn output_and_status_are_the_programs_own() {
        let out = command("sh")
            .args(["-c", "echo hi; exit 3"])
            .output()
            .unwrap();
        assert_eq!(out.stdout, b"hi\n");
        assert_eq!(out.status.code(), Some(3));
    }
}
