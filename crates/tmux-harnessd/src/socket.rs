//! Exclusive ownership of a daemon's Unix socket across restarts.

use std::fs::{self, File, OpenOptions};
use std::io;
use std::os::unix::fs::{DirBuilderExt, FileTypeExt, OpenOptionsExt, PermissionsExt};
use std::path::Path;
use std::time::{Duration, Instant};

use tokio::net::{UnixListener, UnixStream};

/// The lock file deliberately survives shutdown: removing it would allow a
/// contender to lock a different inode while another daemon owns the old one.
pub async fn bind(path: &Path, private_dir: bool) -> io::Result<(UnixListener, File)> {
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(parent)?;
        if private_dir {
            fs::set_permissions(parent, fs::Permissions::from_mode(0o700))?;
        }
    }
    let mut lock_path = path.as_os_str().to_os_string();
    lock_path.push(".lock");
    let lock = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(lock_path)?;
    take(&lock).await?;

    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_socket() => {
            // A daemon from before the lock was introduced may still be live.
            match tokio::time::timeout(Duration::from_secs(2), UnixStream::connect(path)).await? {
                Ok(_) => {
                    return Err(io::Error::new(
                        io::ErrorKind::AddrInUse,
                        "daemon already listening",
                    ));
                }
                Err(e) if e.kind() == io::ErrorKind::ConnectionRefused => fs::remove_file(path)?,
                Err(e) => return Err(e),
            }
        }
        Ok(_) => {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "socket path is not a Unix socket",
            ));
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    let listener = UnixListener::bind(path)?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    Ok((listener, lock))
}

/// Takes the lock. A daemon that has just ended can seem to hold it for a
/// moment longer: a child it was starting shares it until its `exec`.
async fn take(lock: &fs::File) -> io::Result<()> {
    let end = Instant::now() + Duration::from_millis(500);
    loop {
        match lock.try_lock() {
            Err(fs::TryLockError::WouldBlock) if Instant::now() < end => {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            result => return result.map_err(io::Error::from),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn second_daemon_cannot_displace_first_and_stale_socket_is_recovered() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("daemon.sock");
        let (listener, lock) = bind(&path, false).await.unwrap();
        assert!(bind(&path, false).await.is_err());
        let _client = UnixStream::connect(&path).await.unwrap();
        listener.accept().await.unwrap();
        drop(listener);
        drop(lock);
        assert!(bind(&path, false).await.is_ok());
    }

    #[tokio::test]
    async fn a_lock_that_is_about_to_be_released_is_waited_for() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("daemon.sock");
        let (listener, lock) = bind(&path, false).await.unwrap();
        // Shares the lock, as a forked child does before its exec
        let shared = lock.try_clone().unwrap();
        drop((listener, lock));
        let release = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(100)).await;
            drop(shared);
        });
        assert!(bind(&path, false).await.is_ok());
        release.await.unwrap();
    }

    #[tokio::test]
    async fn only_tightens_the_default_parent_directory() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("daemon.sock");
        fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o755)).unwrap();
        drop(bind(&path, false).await.unwrap());
        assert_eq!(
            fs::metadata(dir.path()).unwrap().permissions().mode() & 0o777,
            0o755
        );
        let _owned = bind(&path, true).await.unwrap();
        assert_eq!(
            fs::metadata(dir.path()).unwrap().permissions().mode() & 0o777,
            0o700
        );
    }

    #[tokio::test]
    async fn preserves_legacy_listener_and_non_socket_files() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("daemon.sock");
        let listener = UnixListener::bind(&path).unwrap();
        assert!(bind(&path, false).await.is_err());
        drop(listener);
        fs::remove_file(&path).unwrap();
        fs::write(&path, "keep me").unwrap();
        assert!(bind(&path, false).await.is_err());
        assert_eq!(fs::read_to_string(path).unwrap(), "keep me");
    }
}
