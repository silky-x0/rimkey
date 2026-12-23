use std::fs::File;
use std::io;
use std::os::fd::AsRawFd;
use std::path::PathBuf;

/// Makes this the only daemon until the file is closed.
pub fn lock_instance() -> Result<File, String> {
    lock_in(dirs::runtime_dir())
}

/// Only asks, so a daemon that starts at the same moment is not held up.
pub fn daemon_running() -> bool {
    is_locked_in(dirs::runtime_dir())
}

fn lock_in(folder: Option<PathBuf>) -> Result<File, String> {
    let path = file_in(folder).ok_or(
        "XDG_RUNTIME_DIR is not set. Start Rimkey from your desktop session, or with\n  \
         systemctl --user start rimkey",
    )?;
    let problem = |error: io::Error| format!("Cannot lock {}: {}", path.display(), error.kind());
    let file = File::options()
        .write(true)
        .create(true)
        .truncate(false)
        .open(&path)
        .map_err(problem)?;
    match request(&file, libc::F_OFD_SETLK) {
        Ok(_) => Ok(file),
        Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
            Err("Rimkey is already running.".into())
        }
        Err(error) => Err(problem(error)),
    }
}

fn is_locked_in(folder: Option<PathBuf>) -> bool {
    file_in(folder)
        .and_then(|path| File::open(path).ok())
        .and_then(|file| request(&file, libc::F_OFD_GETLK).ok())
        .is_some_and(|found| found != libc::F_UNLCK)
}

fn file_in(folder: Option<PathBuf>) -> Option<PathBuf> {
    folder.map(|folder| folder.join("rimkey.lock"))
}

/// Returns the type of the lock in the answer.
fn request(file: &File, command: libc::c_int) -> io::Result<libc::c_int> {
    // SAFETY: `flock` is plain numbers, and zeros mean the whole file.
    let mut lock: libc::flock = unsafe { std::mem::zeroed() };
    lock.l_type = libc::F_WRLCK as libc::c_short;
    // SAFETY: the kernel only accesses `lock` during the call.
    match unsafe { libc::fcntl(file.as_raw_fd(), command, &mut lock) } {
        0.. => Ok(lock.l_type.into()),
        _ => Err(io::Error::last_os_error()),
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::*;

    #[test]
    fn one_daemon_holds_the_lock_and_asking_does_not() {
        assert!(lock_in(None).unwrap_err().contains("XDG_RUNTIME_DIR"));
        assert!(!is_locked_in(None));
        let root = std::env::temp_dir().join(format!("rimkey-lock-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let folder = Some(root.clone());
        assert!(!is_locked_in(folder.clone()), "no file yet");
        let path = file_in(folder.clone()).unwrap();
        std::fs::write(&path, "kept").unwrap();
        assert!(!is_locked_in(folder.clone()), "left by a daemon that ended");

        let asking = File::open(&path).unwrap();
        request(&asking, libc::F_OFD_GETLK).unwrap();
        let held = lock_in(folder.clone()).unwrap();
        assert!(is_locked_in(folder.clone()));
        assert_eq!(
            lock_in(folder.clone()).unwrap_err(),
            "Rimkey is already running."
        );
        drop(held);
        let start = Instant::now();
        // A child being started by another test shares the file for a moment.
        while is_locked_in(folder.clone()) {
            assert!(start.elapsed() < Duration::from_secs(60));
        }
        assert_eq!(std::fs::read_to_string(path).unwrap(), "kept");
        std::fs::remove_dir_all(root).unwrap();
    }
}
