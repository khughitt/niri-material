use std::os::fd::OwnedFd;
use std::os::unix::net::{SocketAddr, UnixListener};

use anyhow::{anyhow, ensure, Context as _};
use rustix::fs::{lstat, mkdir};
use rustix::process::getuid;
use smithay::reexports::rustix::fs::{unlink, Mode, OFlags};
use smithay::reexports::rustix::io::Errno;
use smithay::reexports::rustix::process::{getpid, test_kill_process, Pid};
use smithay::reexports::rustix::{self};

pub mod satellite;

const TMP_UNIX_DIR: &str = "/tmp";
const X11_TMP_UNIX_DIR: &str = "/tmp/.X11-unix";

struct X11Connection {
    display_name: String,
    // Optional because there are no abstract sockets on FreeBSD.
    abstract_fd: Option<OwnedFd>,
    unix_fd: OwnedFd,
    _unix_guard: Unlink,
    _lock_guard: Unlink,
}

struct Unlink(String);
impl Drop for Unlink {
    fn drop(&mut self) {
        let _ = unlink(&self.0);
    }
}

// Adapted from Mutter code:
// https://gitlab.gnome.org/GNOME/mutter/-/blob/48.3.1/src/wayland/meta-xwayland.c?ref_type=tags#L513
fn ensure_x11_unix_dir() -> anyhow::Result<()> {
    match mkdir(X11_TMP_UNIX_DIR, 0o1777.into()) {
        Ok(()) => Ok(()),
        Err(Errno::EXIST) => {
            ensure_x11_unix_perms().context("wrong X11 directory permissions")?;
            Ok(())
        }
        Err(err) => Err(err).context("error creating X11 directory"),
    }
}

fn ensure_x11_unix_perms() -> anyhow::Result<()> {
    let x11_tmp = lstat(X11_TMP_UNIX_DIR).context("error checking X11 directory permissions")?;
    let tmp = lstat(TMP_UNIX_DIR).context("error checking /tmp directory permissions")?;

    ensure!(
        x11_tmp.st_uid == tmp.st_uid || x11_tmp.st_uid == getuid().as_raw(),
        "wrong ownership for X11 directory"
    );
    ensure!(
        (x11_tmp.st_mode & 0o022) == 0o022,
        "X11 directory is not writable"
    );
    ensure!(
        (x11_tmp.st_mode & 0o1000) == 0o1000,
        "X11 directory is missing the sticky bit"
    );

    Ok(())
}

fn is_stale_lock(lock_path: &str) -> bool {
    // Open with O_NOFOLLOW so symlinks in /tmp are never followed.
    let Ok(fd) = rustix::fs::open(
        lock_path,
        OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW,
        Mode::empty(),
    ) else {
        return false;
    };

    // X11 lock files contain a 10-character right-aligned decimal PID followed by '\n'.
    let mut buf = [0u8; 32];
    let Ok(n) = rustix::io::read(&fd, &mut buf) else {
        return false;
    };
    if n == 0 {
        // An empty file may belong to a concurrent process that created the lock
        // with O_CREAT|O_EXCL and has not written its PID yet.
        return false;
    }

    let Ok(text) = std::str::from_utf8(&buf[..n]) else {
        return false;
    };
    let Ok(raw_pid) = text.trim().parse::<i32>() else {
        return false;
    };
    if raw_pid <= 0 {
        return false;
    }
    let Some(pid) = Pid::from_raw(raw_pid) else {
        return false;
    };

    // ESRCH means no process with that PID exists; Ok(()) and EPERM both mean it is alive.
    matches!(test_kill_process(pid), Err(Errno::SRCH))
}

fn pick_x11_display(start: u32) -> anyhow::Result<(u32, OwnedFd, Unlink)> {
    pick_x11_display_in(TMP_UNIX_DIR, start)
}

fn pick_x11_display_in(tmp_dir: &str, start: u32) -> anyhow::Result<(u32, OwnedFd, Unlink)> {
    let flags = OFlags::WRONLY | OFlags::CLOEXEC | OFlags::CREATE | OFlags::EXCL;
    for n in start..start + 50 {
        let lock_path = format!("{tmp_dir}/.X{n}-lock");
        match rustix::fs::open(&lock_path, flags, 0o444.into()) {
            Ok(lock_fd) => return Ok((n, lock_fd, Unlink(lock_path))),
            Err(Errno::EXIST) if is_stale_lock(&lock_path) => {
                if unlink(&lock_path).is_ok() {
                    if let Ok(lock_fd) = rustix::fs::open(&lock_path, flags, 0o444.into()) {
                        debug!("reclaimed stale X11 lock file {lock_path}");
                        return Ok((n, lock_fd, Unlink(lock_path)));
                    }
                }
            }
            Err(_) => (),
        }
    }

    Err(anyhow!("no free X11 display found after 50 attempts"))
}

fn bind_to_socket(addr: &SocketAddr) -> anyhow::Result<UnixListener> {
    let listener = UnixListener::bind_addr(addr).context("error binding socket")?;
    Ok(listener)
}

#[cfg(target_os = "linux")]
fn bind_to_abstract_socket(display: u32) -> anyhow::Result<UnixListener> {
    use std::os::linux::net::SocketAddrExt;

    let name = format!("/tmp/.X11-unix/X{display}");
    let addr = SocketAddr::from_abstract_name(name).unwrap();
    bind_to_socket(&addr)
}

fn bind_to_unix_socket(display: u32) -> anyhow::Result<(UnixListener, Unlink)> {
    let name = format!("/tmp/.X11-unix/X{display}");
    let addr = SocketAddr::from_pathname(&name).unwrap();
    // Unlink old leftover socket if any.
    let _ = unlink(&name);
    let guard = Unlink(name);
    bind_to_socket(&addr).map(|listener| (listener, guard))
}

fn open_display_sockets(
    display: u32,
) -> anyhow::Result<(Option<UnixListener>, UnixListener, Unlink)> {
    #[cfg(target_os = "linux")]
    let a = Some(bind_to_abstract_socket(display).context("error binding to abstract socket")?);
    #[cfg(not(target_os = "linux"))]
    let a = None;

    let (u, g) = bind_to_unix_socket(display).context("error binding to unix socket")?;
    Ok((a, u, g))
}

fn setup_connection() -> anyhow::Result<X11Connection> {
    let _span = tracy_client::span!("open_x11_sockets");

    ensure_x11_unix_dir()?;

    let mut n = 0;
    let mut attempt = 0;
    let (display, lock_guard, a, u, unix_guard) = loop {
        let (display, lock_fd, lock_guard) = pick_x11_display(n)?;

        // Write our PID into the lock file.
        let pid_string = format!("{:>10}\n", getpid().as_raw_nonzero());
        if let Err(err) = rustix::io::write(&lock_fd, pid_string.as_bytes()) {
            return Err(err).context("error writing PID to X11 lock file");
        }
        drop(lock_fd);

        match open_display_sockets(display) {
            Ok((a, u, g)) => {
                break (display, lock_guard, a, u, g);
            }
            Err(err) => {
                if attempt == 50 {
                    return Err(err)
                        .context("error opening X11 sockets after creating a lock file");
                }

                n = display + 1;
                attempt += 1;
                continue;
            }
        }
    };

    let display_name = format!(":{display}");
    let abstract_fd = a.map(OwnedFd::from);
    let unix_fd = OwnedFd::from(u);

    Ok(X11Connection {
        display_name,
        abstract_fd,
        unix_fd,
        _unix_guard: unix_guard,
        _lock_guard: lock_guard,
    })
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::symlink;
    use std::path::PathBuf;
    use std::process::Command;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    struct TestDir(PathBuf);

    impl TestDir {
        fn new(label: &str) -> Self {
            static COUNTER: AtomicUsize = AtomicUsize::new(0);
            let n = COUNTER.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!(
                "niri-xwayland-test-{label}-{}-{n}",
                getpid().as_raw_nonzero()
            ));
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        fn as_str(&self) -> &str {
            self.0.to_str().unwrap()
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn dead_pid() -> u32 {
        let mut child = Command::new("/bin/true").spawn().unwrap();
        let pid = child.id();
        let status = child.wait().unwrap();
        assert!(status.success());
        pid
    }

    #[test]
    fn pick_x11_display_picks_first_free_slot() {
        let dir = TestDir::new("free");
        let (display, _fd, _guard) = pick_x11_display_in(dir.as_str(), 0).unwrap();
        assert_eq!(display, 0);
        assert!(dir.0.join(".X0-lock").exists());
    }

    #[test]
    fn pick_x11_display_skips_live_pid_lock() {
        let dir = TestDir::new("live");
        let lock0 = dir.0.join(".X0-lock");
        fs::write(&lock0, format!("{:>10}\n", getpid().as_raw_nonzero())).unwrap();

        let (display, _fd, _guard) = pick_x11_display_in(dir.as_str(), 0).unwrap();
        assert_eq!(display, 1);
        assert!(lock0.exists(), "live lock must not be removed");
    }

    #[test]
    fn pick_x11_display_reclaims_stale_dead_pid_lock() {
        let dir = TestDir::new("stale");
        let lock0 = dir.0.join(".X0-lock");
        fs::write(&lock0, format!("{:>10}\n", dead_pid())).unwrap();

        let (display, _fd, _guard) = pick_x11_display_in(dir.as_str(), 0).unwrap();
        assert_eq!(display, 0);
    }

    #[test]
    fn pick_x11_display_reclaims_when_all_50_slots_are_stale() {
        let dir = TestDir::new("all-stale");
        let pid = dead_pid();
        for n in 0..50 {
            fs::write(dir.0.join(format!(".X{n}-lock")), format!("{pid:>10}\n")).unwrap();
        }

        let (display, _fd, _guard) = pick_x11_display_in(dir.as_str(), 0).unwrap();
        assert_eq!(display, 0);
    }

    #[test]
    fn pick_x11_display_never_reclaims_empty_malformed_nonpositive_or_symlink_locks() {
        let dir = TestDir::new("unsafe-locks");
        fs::write(dir.0.join(".X0-lock"), "").unwrap();
        fs::write(dir.0.join(".X1-lock"), "not-a-pid\n").unwrap();
        fs::write(dir.0.join(".X2-lock"), "         0\n").unwrap();
        fs::write(dir.0.join(".X3-lock"), "        -1\n").unwrap();
        let target = dir.0.join("victim");
        fs::write(&target, format!("{:>10}\n", dead_pid())).unwrap();
        symlink(&target, dir.0.join(".X4-lock")).unwrap();

        let (display, _fd, _guard) = pick_x11_display_in(dir.as_str(), 0).unwrap();
        assert_eq!(display, 5);
        for n in 0..=4 {
            assert!(
                fs::symlink_metadata(dir.0.join(format!(".X{n}-lock"))).is_ok(),
                ".X{n}-lock must not be unlinked"
            );
        }
        assert!(target.exists());
    }
}
