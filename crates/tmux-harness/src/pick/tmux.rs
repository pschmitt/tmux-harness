//! Switching the tmux client to a session's pane.

use std::collections::HashMap;
use std::process::Command;

use tmux_harness_core::config::Enter;

use super::kitty;
use super::remote::{self, Host, Ssh};
use super::state::Session;

/// How to reach tmux; `socket` selects a private server (`tmux -L name`),
/// which the tests use. Normally empty: tmux finds the server through `$TMUX`.
#[derive(Clone, Default)]
pub struct Tmux {
    pub socket_name: Option<String>,
}

impl Tmux {
    pub(super) fn run(&self, args: &[&str]) -> Result<String, String> {
        let mut cmd = Command::new("tmux");
        if let Some(name) = &self.socket_name {
            cmd.args(["-L", name]);
        }
        let out = cmd
            .args(args)
            .output()
            .map_err(|e| format!("cannot run tmux: {e}"))?;
        if out.status.success() {
            Ok(String::from_utf8_lossy(&out.stdout).into_owned())
        } else {
            let err = String::from_utf8_lossy(&out.stderr);
            Err(format!("tmux {}: {}", args[0], err.trim()))
        }
    }

    /// The pane's visible screen with its colours (`capture-pane -p -e -N`:
    /// `-N` keeps trailing spaces, so panels painted with a background stay
    /// full width).
    pub fn capture(&self, pane_id: &str) -> Result<String, String> {
        self.run(&["capture-pane", "-p", "-e", "-N", "-t", pane_id])
    }

    /// The `@agent` option of every pane that sets it (the variant of an
    /// agent, for example `claude-work`), by pane id.
    pub fn pane_agents(&self) -> HashMap<String, String> {
        self.run(&["list-panes", "-a", "-F", "#{pane_id} #{@agent}"])
            .map(|out| {
                out.lines()
                    .filter_map(|l| l.split_once(' '))
                    .filter(|(_, a)| !a.is_empty())
                    .map(|(p, a)| (p.to_string(), a.to_string()))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Selects the window and pane, then points `client` (or the client tmux
    /// picks when `None`) at the session. The window and pane are selected
    /// first, so the client lands on the right pane without a flicker.
    pub fn switch_to(&self, client: Option<&str>, s: &Session) -> Result<(), String> {
        if !s.window_id.is_empty() {
            self.run(&["select-window", "-t", &s.window_id])?;
        }
        self.run(&["select-pane", "-t", &s.pane_id])?;
        if let Some(c) = client {
            self.run(&[
                "switch-client",
                "-c",
                c,
                "-t",
                &format!("={}", s.tmux_session),
            ])?;
        } else if std::env::var_os("TMUX").is_some() || self.socket_name.is_some() {
            self.run(&["switch-client", "-t", &format!("={}", s.tmux_session)])?;
        } else {
            return Err("not inside tmux: selected the pane, no client to switch".into());
        }
        Ok(())
    }
}

/// The local window that holds the ssh client of a remote host.
fn window_name(host: &str) -> String {
    format!("@{host}")
}

impl Tmux {
    /// The tty and terminal type of `client` (or of the client tmux picks):
    /// `(client_tty, client_termname, client_termtype)`.
    fn client_term(&self, client: Option<&str>) -> Result<(String, String, String), String> {
        let mut args = vec!["display-message", "-p"];
        if let Some(c) = client {
            args.extend(["-c", c]);
        }
        args.push("#{client_tty}||#{client_termname}||#{client_termtype}");
        let out = self.run(&args)?;
        let mut f = out.trim_end().split("||");
        match (f.next(), f.next(), f.next()) {
            (Some(a), Some(b), Some(c)) if !a.is_empty() => {
                Ok((a.to_string(), b.to_string(), c.to_string()))
            }
            _ => Err("no tmux client tty".into()),
        }
    }

    /// Shows a session of another host as `enter` says. With `Enter::Kitty`
    /// and a kitty client, the remote tmux selects the window and pane, then
    /// kitty is told to focus the window that runs ssh to the host; the
    /// picker's tmux is left alone. Any failure on that path, and any other
    /// terminal, takes the local window ([`Tmux::switch_remote`]).
    pub fn enter_remote(
        &self,
        client: Option<&str>,
        ssh: &Ssh,
        host: &Host,
        s: &Session,
        enter: Enter,
    ) -> Result<(), String> {
        if enter == Enter::Kitty
            && let Ok((tty, termname, termtype)) = self.client_term(client)
            && kitty::use_kitty(enter, kitty::is_kitty(&termname, &termtype))
        {
            // Select the pane and learn the name the host's tmux hooks put
            // in its kitty windows (`tmux-harness kitty-mark`).
            let cmd = format!(
                "{} \\; display-message -p '#{{host_short}}'",
                remote::select_remote_command(&s.tmux_session, s.window_index, &s.pane_id)
            );
            if let Ok(out) = ssh.run(&host.dest, &cmd, None, remote::CALL_TIMEOUT)
                && let Some(name) = out.lines().map(str::trim).rfind(|l| !l.is_empty())
                && kitty::write_to_tty(
                    std::path::Path::new(&tty),
                    &kitty::focus_sequence(&kitty::match_expression(name)),
                )
                .is_ok()
            {
                return Ok(());
            }
        }
        self.switch_remote(client, ssh, host, s)
    }

    /// Shows a session of another host: reuses or opens the local window
    /// `@HOST` (marked with the window option `@harness_remote`) in the
    /// session of `client`. The window runs `ssh -t HOST tmux attach ...`.
    /// When it already shows that remote session, the remote tmux is only told
    /// to select the window and pane (through the shared ssh connection); when
    /// it shows another one, the window's command is replaced. Then the local
    /// window is selected.
    pub fn switch_remote(
        &self,
        client: Option<&str>,
        ssh: &Ssh,
        host: &Host,
        s: &Session,
    ) -> Result<(), String> {
        if client.is_none() && std::env::var_os("TMUX").is_none() && self.socket_name.is_none() {
            return Err("not inside tmux: cannot open a window for the remote session".into());
        }
        let mut display = vec!["display-message", "-p"];
        if let Some(c) = client {
            display.extend(["-c", c]);
        }
        display.push("#{session_id}");
        let local = self.run(&display)?.trim().to_string();
        let windows = self.run(&[
            "list-windows",
            "-t",
            &local,
            "-F",
            "#{window_id}||#{window_name}||#{@harness_remote}||#{@harness_remote_session}",
        ])?;
        let name = window_name(&host.name);
        let existing = windows.lines().find_map(|l| {
            let mut f = l.split("||");
            let (id, n, h, sess) = (f.next()?, f.next()?, f.next()?, f.next()?);
            (n == name && h == host.name).then(|| (id.to_string(), sess.to_string()))
        });
        let attach = ssh.attach_shell_command(
            &host.dest,
            &remote::attach_remote_command(&s.tmux_session, s.window_index, &s.pane_id),
        );
        let window = match existing {
            Some((id, shown)) if shown == s.tmux_session => {
                // Already attached to that session: move the remote selection
                let cmd =
                    remote::select_remote_command(&s.tmux_session, s.window_index, &s.pane_id);
                ssh.run(&host.dest, &cmd, None, remote::CALL_TIMEOUT)?;
                id
            }
            Some((id, _)) => {
                self.run(&["respawn-window", "-k", "-t", &id, &attach])?;
                self.mark_remote(&id, host, s)?;
                id
            }
            None => {
                let id = self.run(&[
                    "new-window",
                    "-d",
                    "-P",
                    "-F",
                    "#{window_id}",
                    "-t",
                    &format!("{local}:"),
                    "-n",
                    &name,
                    &attach,
                ])?;
                let id = id.trim().to_string();
                self.mark_remote(&id, host, s)?;
                id
            }
        };
        self.run(&["select-window", "-t", &window])?;
        Ok(())
    }

    fn mark_remote(&self, window: &str, host: &Host, s: &Session) -> Result<(), String> {
        self.run(&[
            "set-option",
            "-w",
            "-t",
            window,
            "@harness_remote",
            &host.name,
        ])?;
        self.run(&[
            "set-option",
            "-w",
            "-t",
            window,
            "@harness_remote_session",
            &s.tmux_session,
        ])?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Stdio;

    /// A private tmux server, killed on drop.
    struct Server(String);

    impl Server {
        fn start() -> Self {
            static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
            let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let name = format!("tmuxh-pick-{}-{n}", std::process::id());
            let ok = Command::new("tmux")
                .args([
                    "-L",
                    &name,
                    "-f",
                    "/dev/null",
                    "new-session",
                    "-d",
                    "-s",
                    "one",
                    "-x",
                    "80",
                    "-y",
                    "24",
                ])
                .env_remove("TMUX")
                // Windows run through the default shell, which falls back to
                // the passwd entry: `/noshell` in a Nix sandbox
                .env("SHELL", "/bin/sh")
                .stdout(Stdio::null())
                .status()
                .unwrap()
                .success();
            assert!(ok);
            let srv = Self(name);
            srv.tmux()
                .run(&["set-option", "-g", "default-shell", "/bin/sh"])
                .unwrap();
            srv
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

    #[test]
    fn selects_window_and_pane() {
        let srv = Server::start();
        let t = srv.tmux();
        t.run(&["new-window", "-t", "one"]).unwrap();
        t.run(&["split-window", "-t", "one:1"]).unwrap();
        let target = t
            .run(&[
                "display-message",
                "-p",
                "-t",
                "one:0",
                "#{window_id} #{pane_id}",
            ])
            .unwrap();
        let (win, pane) = target.trim().split_once(' ').unwrap();
        // The current window is the new one (index 1)
        let before = t.run(&["display-message", "-p", "#{window_id}"]).unwrap();
        assert_ne!(before.trim(), win);
        let s = Session {
            tmux_session: "one".into(),
            window_id: win.into(),
            pane_id: pane.into(),
            ..Session::default()
        };
        // No client is attached, so the last step fails; the selection
        // before it must already have happened.
        let _ = t.switch_to(None, &s);
        let now = t
            .run(&["display-message", "-p", "#{window_id} #{pane_id}"])
            .unwrap();
        assert_eq!(now.trim(), format!("{win} {pane}"));
    }

    #[test]
    fn captures_the_screen_with_colours_and_reads_the_variant() {
        let srv = Server::start();
        let t = srv.tmux();
        let pane = t
            .run(&[
                "new-window",
                "-P",
                "-F",
                "#{pane_id}",
                "-t",
                "one",
                "printf '\\033[31mRED\\033[0m plain\\n'; read _",
            ])
            .unwrap();
        let pane = pane.trim();
        t.run(&["set-option", "-p", "-t", pane, "@agent", "claude-work"])
            .unwrap();
        let mut shot = String::new();
        for _ in 0..50 {
            shot = t.capture(pane).unwrap();
            if shot.contains("plain") {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        assert!(shot.contains("\x1b[31m"), "{shot:?}");
        let lines = super::super::ansi::parse(&shot);
        assert_eq!(lines[0].spans[0].content, "RED");
        assert_eq!(
            t.pane_agents().get(pane).map(String::as_str),
            Some("claude-work")
        );
        assert!(t.capture("%999").is_err());
    }

    #[test]
    fn missing_pane_is_an_error() {
        let srv = Server::start();
        let s = Session {
            tmux_session: "one".into(),
            window_id: "@999".into(),
            pane_id: "%999".into(),
            ..Session::default()
        };
        assert!(srv.tmux().switch_to(None, &s).is_err());
    }

    fn count_windows(t: &Tmux) -> usize {
        t.run(&["list-windows", "-t", "one", "-F", "#{window_id}"])
            .unwrap()
            .lines()
            .count()
    }

    #[test]
    fn opens_and_reuses_the_window_of_a_remote_host() {
        let srv = Server::start();
        let t = srv.tmux();
        let dir = super::super::remote::tests::temp("switch");
        // A stub ssh that records its command line; as a window's interactive
        // client (`-t` first) it fails, so the window waits for Enter
        let ssh = super::super::remote::tests::stub_ssh(
            &dir,
            "echo \"$@\" >> \"$0.log\"; [ \"$1\" = -t ] && exit 1; exit 0",
        );
        let host = Host {
            name: "box".into(),
            dest: "me@box".into(),
            socket: None,
            command: "tmux-harness".into(),
            enter: None,
        };
        let sess = |session: &str, idx: u32, pane: &str| Session {
            tmux_session: session.into(),
            window_index: idx,
            pane_id: pane.into(),
            host: "box".into(),
            ..Session::default()
        };
        let before = count_windows(&t);

        t.switch_remote(None, &ssh, &host, &sess("work", 2, "%5"))
            .unwrap();
        assert_eq!(count_windows(&t), before + 1);
        let info = t
            .run(&[
                "list-windows",
                "-t",
                "one",
                "-F",
                "#{window_name}|#{@harness_remote}|#{@harness_remote_session}|#{window_active}",
            ])
            .unwrap();
        assert!(info.lines().any(|l| l == "@box|box|work|1"), "{info}");
        // The window runs ssh with the attach command (the stub exits at once
        // and leaves the window to its "press Enter" wait)
        let mut log = String::new();
        for _ in 0..50 {
            log = std::fs::read_to_string(dir.join("ssh-stub.log")).unwrap_or_default();
            if !log.is_empty() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        assert!(log.contains("-t"), "{log}");
        assert!(
            log.contains(
                "-- me@box tmux attach -t =work \\; select-window -t =work:2 \\; select-pane -t %5"
            ),
            "{log}"
        );

        // Same remote session: no new window, the remote selection moves
        std::fs::remove_file(dir.join("ssh-stub.log")).unwrap();
        t.run(&["select-window", "-t", "one:0"]).unwrap();
        t.switch_remote(None, &ssh, &host, &sess("work", 4, "%9"))
            .unwrap();
        assert_eq!(count_windows(&t), before + 1);
        let log = std::fs::read_to_string(dir.join("ssh-stub.log")).unwrap();
        assert!(log.contains("BatchMode=yes"), "{log}");
        assert!(
            log.contains("tmux select-window -t =work:4 \\; select-pane -t %9"),
            "{log}"
        );
        assert!(!log.contains("attach"), "{log}");
        let info = t
            .run(&[
                "list-windows",
                "-t",
                "one",
                "-F",
                "#{window_name}|#{window_active}",
            ])
            .unwrap();
        assert!(info.lines().any(|l| l == "@box|1"), "{info}");

        // Another remote session: the same window, new command
        t.switch_remote(None, &ssh, &host, &sess("play", 1, "%2"))
            .unwrap();
        assert_eq!(count_windows(&t), before + 1);
        let info = t
            .run(&[
                "list-windows",
                "-t",
                "one",
                "-F",
                "#{window_name}|#{@harness_remote_session}",
            ])
            .unwrap();
        assert!(info.lines().any(|l| l == "@box|play"), "{info}");

        // A local window of the same name that is not ours is left alone
        t.run(&["new-window", "-d", "-t", "one:", "-n", "@other"])
            .unwrap();
        let other = Host {
            name: "other".into(),
            ..host.clone()
        };
        t.switch_remote(None, &ssh, &other, &sess("work", 1, "%1"))
            .unwrap();
        assert_eq!(
            count_windows(&t),
            before + 3,
            "no window with the marker: a new one"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn kitty_enter_falls_back_without_a_kitty_client() {
        let srv = Server::start();
        let t = srv.tmux();
        let dir = super::super::remote::tests::temp("kitty");
        let ssh = super::super::remote::tests::stub_ssh(
            &dir,
            "echo \"$@\" >> \"$0.log\"; [ \"$1\" = -t ] && exit 1; exit 0",
        );
        let host = Host {
            name: "box".into(),
            dest: "me@box".into(),
            socket: None,
            command: "tmux-harness".into(),
            enter: None,
        };
        let sess = Session {
            tmux_session: "work".into(),
            window_index: 2,
            pane_id: "%5".into(),
            host: "box".into(),
            ..Session::default()
        };
        let before = count_windows(&t);
        // No client is attached to the private server: no kitty, so the
        // local window opens even though enter is "kitty"
        t.enter_remote(None, &ssh, &host, &sess, Enter::Kitty)
            .unwrap();
        assert_eq!(count_windows(&t), before + 1);
        let _ = std::fs::remove_dir_all(dir);
    }
}
