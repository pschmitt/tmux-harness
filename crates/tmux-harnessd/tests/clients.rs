//! Suspending and resuming the tmux clients of the caller's connection,
//! against an isolated tmux server: the daemon runs as a real process,
//! pointed at the server through `$TMUX`. The user's own tmux server is never
//! involved.
//!
//! The test process plays the sshd of a connection: it calls the daemon
//! (so its pid is the peer pid) and one tmux client (on a pty of its own) is
//! its child. A second client is started through a shell that exits, so it is
//! reparented and the test process is not its ancestor: it must stay alone.

use std::fs::File;
use std::io::Read;
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use serde_json::Value;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixStream;

struct Env {
    dir: PathBuf,
    tmux_socket: PathBuf,
    daemon: Option<Child>,
    clients: Vec<Child>,
}

/// A pty whose master is drained by a thread that counts the bytes.
struct Pty {
    slave: File,
    bytes: Arc<AtomicUsize>,
}

fn pty() -> Pty {
    let (mut m, mut s) = (0, 0);
    let ws = libc::winsize {
        ws_row: 24,
        ws_col: 80,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    // SAFETY: openpty fills the two fds; they are owned by the Files below.
    let rc = unsafe { libc::openpty(&mut m, &mut s, std::ptr::null_mut(), std::ptr::null(), &ws) };
    assert_eq!(rc, 0);
    // SAFETY: fresh fds from openpty.
    let (mut master, slave) = unsafe { (File::from_raw_fd(m), File::from_raw_fd(s)) };
    let bytes = Arc::new(AtomicUsize::new(0));
    let counter = bytes.clone();
    std::thread::spawn(move || {
        let mut buf = [0u8; 4096];
        while let Ok(n) = master.read(&mut buf) {
            if n == 0 {
                break;
            }
            counter.fetch_add(n, Ordering::Relaxed);
        }
    });
    Pty { slave, bytes }
}

fn on_pty(cmd: &mut Command, pty: &Pty) {
    for stdio in 0..3 {
        let f = pty.slave.try_clone().unwrap();
        match stdio {
            0 => cmd.stdin(Stdio::from(f)),
            1 => cmd.stdout(Stdio::from(f)),
            _ => cmd.stderr(Stdio::from(f)),
        };
    }
    let fd = pty.slave.as_raw_fd();
    // SAFETY: setsid and TIOCSCTTY between fork and exec only.
    unsafe {
        cmd.pre_exec(move || {
            libc::setsid();
            libc::ioctl(fd, libc::TIOCSCTTY as _, 0);
            Ok(())
        });
    }
}

impl Env {
    fn new() -> Self {
        let dir = std::env::temp_dir().join(format!("thcl-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Self {
            tmux_socket: dir.join("tmux.sock"),
            dir,
            daemon: None,
            clients: Vec::new(),
        }
    }

    fn tmux_cmd(&self) -> Command {
        let mut c = Command::new("tmux");
        c.arg("-S")
            .arg(&self.tmux_socket)
            .env_remove("TMUX")
            .env("TERM", "xterm")
            .env("SHELL", "/bin/sh");
        c
    }

    fn tmux_ok(&self, args: &[&str]) -> String {
        let out = self.tmux_cmd().args(args).output().unwrap();
        assert!(out.status.success(), "tmux {args:?}: {out:?}");
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    /// `(pid, tty, suspended)` of every client.
    fn clients(&self) -> Vec<(u32, String, bool)> {
        self.tmux_ok(&[
            "list-clients",
            "-F",
            "#{client_pid} #{client_tty} #{client_flags}",
        ])
        .lines()
        .map(|l| {
            let mut it = l.splitn(3, ' ');
            (
                it.next().unwrap().parse().unwrap(),
                it.next().unwrap().to_string(),
                it.next().unwrap_or("").split(',').any(|f| f == "suspended"),
            )
        })
        .collect()
    }

    fn start_daemon(&mut self) -> PathBuf {
        let sock = self.dir.join("harness.sock");
        self.daemon = Some(
            Command::new(env!("CARGO_BIN_EXE_tmux-harnessd"))
                .arg("--socket")
                .arg(&sock)
                .env("TMUX", format!("{},0,0", self.tmux_socket.display()))
                .env("HOME", &self.dir)
                .env("XDG_STATE_HOME", self.dir.join("state"))
                .env("XDG_DATA_HOME", self.dir.join("data"))
                .env("XDG_CACHE_HOME", self.dir.join("cache"))
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .unwrap(),
        );
        wait_until("the daemon socket", Duration::from_secs(10), || {
            sock.exists()
        });
        sock
    }
}

impl Drop for Env {
    fn drop(&mut self) {
        for c in &mut self.clients {
            let _ = c.kill();
            let _ = c.wait();
        }
        if let Some(d) = &mut self.daemon {
            let _ = d.kill();
            let _ = d.wait();
        }
        let _ = self.tmux_cmd().arg("kill-server").output();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn wait_until(what: &str, timeout: Duration, mut f: impl FnMut() -> bool) {
    let end = Instant::now() + timeout;
    while !f() {
        assert!(Instant::now() < end, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

async fn post(sock: &Path, path: &str) -> Value {
    let mut stream = UnixStream::connect(sock).await.unwrap();
    let request = format!("POST {path} HTTP/1.0\r\nContent-Length: 0\r\n\r\n");
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut raw = String::new();
    stream.read_to_string(&mut raw).await.unwrap();
    let (head, body) = raw.split_once("\r\n\r\n").unwrap();
    assert!(head.starts_with("HTTP/1.0 200"), "{head}");
    serde_json::from_str(body).unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn only_the_clients_below_the_caller_are_suspended_and_resumed() {
    let mut env = Env::new();
    env.tmux_ok(&[
        "-f",
        "/dev/null",
        "new-session",
        "-d",
        "-s",
        "main",
        "-x",
        "80",
        "-y",
        "24",
        "while :; do date +%s%N; sleep 0.1; done",
    ]);
    let sock = env.start_daemon();

    // ours: a child of this process
    let ours_pty = pty();
    let mut ours = env.tmux_cmd();
    ours.args(["attach", "-t", "main"]);
    on_pty(&mut ours, &ours_pty);
    let ours = ours.spawn().unwrap();
    let ours_pid = ours.id();
    env.clients.push(ours);
    wait_until("our client", Duration::from_secs(10), || {
        env.clients().iter().any(|c| c.0 == ours_pid)
    });

    // theirs: started by a shell that exits at once, so it has another parent
    let theirs_pty = pty();
    let mut theirs = Command::new("sh");
    theirs.arg("-c").arg(format!(
        "TERM=xterm setsid -c tmux -S {} attach -t main <&0 &",
        env.tmux_socket.display()
    ));
    theirs.env_remove("TMUX");
    // the shell is no session leader: `setsid -c` gives tmux the pty
    for stdio in 0..3 {
        let f = theirs_pty.slave.try_clone().unwrap();
        match stdio {
            0 => theirs.stdin(Stdio::from(f)),
            1 => theirs.stdout(Stdio::from(f)),
            _ => theirs.stderr(Stdio::from(f)),
        };
    }
    theirs.status().unwrap();
    wait_until("their client", Duration::from_secs(10), || {
        env.clients().len() == 2
    });
    let ours_tty = env
        .clients()
        .into_iter()
        .find(|c| c.0 == ours_pid)
        .unwrap()
        .1;
    let theirs_tty = env
        .clients()
        .into_iter()
        .find(|c| c.0 != ours_pid)
        .unwrap()
        .1;

    // ignore-size: only our client gets the flag, and it is cleared again
    let ignoring = |env: &Env| -> Vec<String> {
        env.tmux_ok(&["list-clients", "-F", "#{client_tty} #{client_flags}"])
            .lines()
            .filter(|l| l.contains("ignore-size"))
            .map(|l| l.split(' ').next().unwrap().to_string())
            .collect()
    };
    for _ in 0..2 {
        let out = post(&sock, "/v1/clients/ignore-size").await;
        assert_eq!(out, serde_json::json!({"clients": [ours_tty]}));
        assert_eq!(ignoring(&env).join(" "), ours_tty);
    }
    let out = post(&sock, "/v1/clients/use-size").await;
    assert_eq!(out, serde_json::json!({"clients": [ours_tty]}));
    assert!(ignoring(&env).is_empty());

    // output flows
    wait_until("output", Duration::from_secs(20), || {
        ours_pty.bytes.load(Ordering::Relaxed) > 0
    });

    let out = post(&sock, "/v1/clients/suspend").await;
    assert_eq!(out, serde_json::json!({"suspended": [ours_tty]}));
    // tmux leaves a suspended client out of list-clients
    wait_until("the client to drop out", Duration::from_secs(20), || {
        env.clients().iter().all(|c| c.0 != ours_pid)
    });
    assert_eq!(env.clients().len(), 1, "the other client stays running");
    // idempotent: nothing left to suspend
    let again = post(&sock, "/v1/clients/suspend").await;
    assert_eq!(again, serde_json::json!({"suspended": []}));

    // no redraws while suspended, redraws still go to the other client
    std::thread::sleep(Duration::from_millis(700));
    ours_pty.bytes.store(0, Ordering::Relaxed);
    theirs_pty.bytes.store(0, Ordering::Relaxed);
    std::thread::sleep(Duration::from_millis(1500));
    assert_eq!(ours_pty.bytes.load(Ordering::Relaxed), 0);
    assert!(theirs_pty.bytes.load(Ordering::Relaxed) > 0);

    let out = post(&sock, "/v1/clients/resume").await;
    assert_eq!(out, serde_json::json!({"resumed": [ours_tty]}));
    wait_until("output again", Duration::from_secs(20), || {
        ours_pty.bytes.load(Ordering::Relaxed) > 0
    });
    wait_until("the flag gone", Duration::from_secs(20), || {
        env.clients().len() == 2 && env.clients().iter().all(|c| !c.2)
    });
    let again = post(&sock, "/v1/clients/resume").await;
    assert_eq!(again, serde_json::json!({"resumed": []}));
    assert!(env.clients().iter().any(|c| c.1 == theirs_tty));
}
