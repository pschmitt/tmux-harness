//! Switching the tmux client to a session's pane.

use std::collections::HashMap;
use std::process::Command;

use super::state::Session;

/// How to reach tmux; `socket` selects a private server (`tmux -L name`),
/// which the tests use. Normally empty: tmux finds the server through `$TMUX`.
#[derive(Clone, Default)]
pub struct Tmux {
    pub socket_name: Option<String>,
}

impl Tmux {
    fn run(&self, args: &[&str]) -> Result<String, String> {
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

    /// The pane's visible screen with its colours (`capture-pane -p -e`).
    pub fn capture(&self, pane_id: &str) -> Result<String, String> {
        self.run(&["capture-pane", "-p", "-e", "-t", pane_id])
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
                .stdout(Stdio::null())
                .status()
                .unwrap()
                .success();
            assert!(ok);
            Self(name)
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
}
