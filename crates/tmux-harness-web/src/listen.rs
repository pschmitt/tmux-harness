//! Where the gateway listens: a Unix socket, never a TCP port. systemd hands
//! one over (whose owner is then the only one to get in, such as nginx), or it
//! makes its own, for the user alone.

use std::fs;
use std::io::{self, ErrorKind};
use std::os::fd::FromRawFd;
use std::os::unix::fs::{FileTypeExt, PermissionsExt};
use std::os::unix::net::{UnixListener as StdListener, UnixStream};
use std::path::Path;

use tokio::net::UnixListener;

/// The first descriptor systemd passes (`sd_listen_fds(3)`).
const FIRST_FD: i32 = 3;

/// The socket systemd passed, if it started us through one.
pub fn from_systemd() -> io::Result<Option<UnixListener>> {
    let number = |name| std::env::var(name).ok().and_then(|v| v.parse::<u32>().ok());
    if number("LISTEN_PID") != Some(std::process::id()) {
        return Ok(None);
    }
    match number("LISTEN_FDS") {
        None | Some(0) => return Ok(None),
        Some(1) => {}
        Some(n) => {
            return Err(io::Error::other(format!(
                "systemd passed {n} sockets, not 1"
            )));
        }
    }
    // SAFETY: systemd passed this descriptor to this very process, and this
    // function, called once at start, is the only one to take it.
    let listener = unsafe {
        libc::fcntl(FIRST_FD, libc::F_SETFD, libc::FD_CLOEXEC);
        StdListener::from_raw_fd(FIRST_FD)
    };
    // Fails for anything but a Unix socket: a TCP one would be open to every local user
    listener.local_addr().map_err(|e| {
        io::Error::new(e.kind(), format!("systemd's socket is no Unix socket: {e}"))
    })?;
    listener.set_nonblocking(true)?;
    UnixListener::from_std(listener).map(Some)
}

/// Makes a socket at `path` for this user alone.
pub fn bind(path: &Path) -> io::Result<UnixListener> {
    match fs::symlink_metadata(path) {
        Ok(meta) if !meta.file_type().is_socket() => {
            return Err(io::Error::new(ErrorKind::AlreadyExists, "not a socket"));
        }
        Ok(_) if UnixStream::connect(path).is_ok() => {
            return Err(io::Error::new(ErrorKind::AddrInUse, "already served"));
        }
        // Left by a gateway that ended
        Ok(_) => fs::remove_file(path)?,
        Err(e) if e.kind() == ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    // `main` sets a umask, so nobody else gets in before the mode is set either
    let listener = UnixListener::bind(path)?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    Ok(listener)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn binds_privately_and_replaces_only_dead_sockets() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("web.sock");
        let listener = bind(&path).unwrap();
        let mode = fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        assert_eq!(bind(&path).unwrap_err().kind(), ErrorKind::AddrInUse);
        drop(listener);
        drop(bind(&path).unwrap());

        fs::remove_file(&path).unwrap();
        fs::write(&path, "keep").unwrap();
        assert!(bind(&path).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), "keep");
    }
}
