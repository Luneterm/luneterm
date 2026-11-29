//! Unix parts of the portable-pty backend.

use std::fs::OpenOptions;
use std::io;
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::process::ExitStatusExt;
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

use nix::fcntl::OFlag;
use nix::sys::signal::{Signal, killpg};
use nix::sys::termios::{self, LocalFlags, Termios};
use nix::unistd::Pid;
use portable_pty::{Child, MasterPty};

use crate::RawMode;

/// Non-blocking exit code. A signal death reports `128 + signo` (shell convention); portable-pty's
/// own `ExitStatus` reports 1 for every signal, so the std child is read directly.
pub(crate) fn try_exit_code(child: &mut (dyn Child + Send + Sync)) -> io::Result<Option<i32>> {
    let child: &mut dyn Child = child;
    if let Some(std_child) = child.downcast_mut::<std::process::Child>() {
        return Ok(std_child.try_wait()?.map(|status| {
            status
                .code()
                .or_else(|| status.signal().map(|signo| 128 + signo))
                .unwrap_or(1)
        }));
    }
    // Not reached with portable-pty 0.9.0 (its Unix child is a std::process::Child).
    Ok(child
        .try_wait()?
        .map(|status| i32::try_from(status.exit_code()).unwrap_or(1)))
}

fn mode_of(termios: &Termios) -> RawMode {
    if termios.local_flags.contains(LocalFlags::ICANON) {
        RawMode::Cooked
    } else {
        RawMode::Raw
    }
}

/// Line discipline read with `tcgetattr` on the master. `None` when the OS refuses (older macOS
/// is reported to) or the master has no termios.
pub(crate) fn raw_mode_from_master(master: &dyn MasterPty) -> Option<RawMode> {
    master.get_termios().as_ref().map(mode_of)
}

/// Line discipline read by opening the slave `path` transiently. `O_NONBLOCK` keeps the open from
/// waiting, `O_NOCTTY` keeps it from becoming a controlling terminal, and the `File` closes the
/// descriptor on every path (a leaked slave descriptor would starve the reader's EOF).
pub(crate) fn raw_mode_from_slave(path: &Path) -> Option<RawMode> {
    let slave = OpenOptions::new()
        .read(true)
        .custom_flags((OFlag::O_NONBLOCK | OFlag::O_NOCTTY).bits())
        .open(path)
        .ok()?;
    termios::tcgetattr(&slave).ok().as_ref().map(mode_of)
}

/// Total: the master first, then the slave by name, else `Unknown`.
pub(crate) fn raw_mode(master: &dyn MasterPty) -> RawMode {
    raw_mode_from_master(master)
        .or_else(|| {
            master
                .tty_name()
                .and_then(|path| raw_mode_from_slave(&path))
        })
        .unwrap_or(RawMode::Unknown)
}

/// Process id of the foreground process group leader (`tcgetpgrp` on the master).
pub(crate) fn foreground_process(master: &dyn MasterPty) -> Option<u32> {
    master
        .process_group_leader()
        .and_then(|pid| u32::try_from(pid).ok())
}

/// How long each of `SIGHUP` and `SIGTERM` gets before the next, stronger signal.
pub(crate) const GRACE: Duration = Duration::from_millis(500);

/// Ends what runs in the PTY: `SIGHUP`, then `SIGTERM` after [`GRACE`], then `SIGKILL` after
/// another, each sent to the shell's process group and to `foreground` (the terminal's
/// foreground group, read before this call). It stops early once the shell has exited and the
/// foreground group is empty, and it never reaps the shell (the caller's `wait` does).
///
/// The shell is a session and group leader (portable-pty calls `setsid`), so its pid is its
/// group id. That id is only signalled while the shell is unreaped, when it cannot be reused.
/// The foreground group is signalled only while it has members, which also keeps its id from
/// being handed out again; the remaining race (the group empties and the id is reused within
/// the second this runs) needs the pid space to wrap and is accepted. Background jobs in other
/// groups get the shell's own hangup forwarding, as on a closed terminal elsewhere.
pub(crate) fn terminate(child: &mut (dyn Child + Send + Sync), foreground: Option<u32>) {
    end(child, foreground, None);
}

/// [`terminate`] with a `deadline`, for a caller that must know the PTY's processes ended (a
/// reaping close): the same signals to the same groups under the same rules, then, after
/// `SIGKILL`, a wait as well. `true` once the shell has exited and the foreground group is empty,
/// `false` when `deadline` comes first (no further signal is sent then; the `Pty`'s drop runs
/// [`terminate`] again). Blocks the calling thread until one of the two.
pub(crate) fn terminate_until(
    child: &mut (dyn Child + Send + Sync),
    foreground: Option<u32>,
    deadline: Instant,
) -> bool {
    end(child, foreground, Some(deadline))
}

/// The signal ladder of [`terminate`] and [`terminate_until`]. With no `deadline` it is exactly
/// the drop's: it returns as soon as `SIGKILL` is sent, and the grace periods are not cut.
fn end(
    child: &mut (dyn Child + Send + Sync),
    foreground: Option<u32>,
    deadline: Option<Instant>,
) -> bool {
    let Some(shell) = child.process_id().and_then(|pid| i32::try_from(pid).ok()) else {
        return matches!(try_exit_code(child), Ok(Some(_)));
    };
    let own = nix::unistd::getpgrp().as_raw();
    let group = |pgid: i32| (pgid > 1 && pgid != own).then(|| Pid::from_raw(pgid));
    let shell_group = group(shell);
    let foreground = foreground
        .and_then(|pgid| i32::try_from(pgid).ok())
        .filter(|&pgid| pgid != shell)
        .and_then(group);
    let mut shell_alive = || matches!(try_exit_code(child), Ok(None));
    let has_members = |pgid: Pid| killpg(pgid, None).is_ok();
    let past = |deadline: Option<Instant>| deadline.is_some_and(|d| Instant::now() >= d);

    for signal in [Signal::SIGHUP, Signal::SIGTERM, Signal::SIGKILL] {
        let shell_running = shell_alive();
        if shell_running {
            if let Some(pgid) = shell_group {
                let _ = killpg(pgid, signal);
            }
        }
        if let Some(pgid) = foreground {
            let _ = killpg(pgid, signal);
        }
        if !shell_running && !foreground.is_some_and(has_members) {
            return true;
        }
        if signal == Signal::SIGKILL {
            break;
        }
        let grace = Instant::now() + GRACE;
        while Instant::now() < grace {
            if !shell_alive() && !foreground.is_some_and(has_members) {
                return true;
            }
            if past(deadline) {
                return false;
            }
            thread::sleep(Duration::from_millis(10));
        }
    }
    // After SIGKILL: the drop's ladder ends here; a deadline waits for the exit it caused.
    let Some(deadline) = deadline else {
        return false;
    };
    loop {
        if !shell_alive() && !foreground.is_some_and(has_members) {
            return true;
        }
        if past(Some(deadline)) {
            return false;
        }
        thread::sleep(Duration::from_millis(10));
    }
}

#[cfg(test)]
mod tests {
    use std::io::Read;
    use std::sync::mpsc;
    use std::thread;
    use std::time::{Duration, Instant};

    use portable_pty::{CommandBuilder, PtySize, native_pty_system};

    use super::*;

    const DEADLINE: Duration = Duration::from_secs(20);

    /// A child on a fresh PTY that has printed `marker` (so its termios state is final), plus the
    /// master. The child sleeps afterwards; dropping the guard kills it.
    struct Fixture {
        master: Box<dyn MasterPty + Send>,
        child: Box<dyn Child + Send + Sync>,
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }

    fn fixture(script: &str, marker: &str) -> Fixture {
        let pair = native_pty_system()
            .openpty(PtySize {
                rows: 24,
                cols: 80,
                pixel_width: 0,
                pixel_height: 0,
            })
            .expect("openpty");
        let mut reader = pair.master.try_clone_reader().expect("reader");
        let mut cmd = CommandBuilder::new("/bin/sh");
        cmd.args(["-c", script]);
        let child = pair.slave.spawn_command(cmd).expect("spawn");
        drop(pair.slave);
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            let mut buf = [0u8; 256];
            while let Ok(n) = reader.read(&mut buf) {
                if n == 0 || tx.send(buf[..n].to_vec()).is_err() {
                    break;
                }
            }
        });
        let fixture = Fixture {
            master: pair.master,
            child,
        };
        let start = Instant::now();
        let mut seen = Vec::new();
        while !String::from_utf8_lossy(&seen).contains(marker) {
            let left = DEADLINE.saturating_sub(start.elapsed());
            assert!(!left.is_zero(), "marker {marker:?} not seen");
            seen.extend(rx.recv_timeout(left).expect("child output"));
        }
        fixture
    }

    fn cooked() -> Fixture {
        fixture("stty sane; echo C; sleep 30", "C")
    }

    fn raw() -> Fixture {
        fixture("stty raw -echo; echo R; sleep 30", "R")
    }

    #[test]
    fn slave_path_reports_both_states() {
        let c = cooked();
        let path = c.master.tty_name().expect("tty_name");
        assert_eq!(raw_mode_from_slave(&path), Some(RawMode::Cooked));
        let r = raw();
        let path = r.master.tty_name().expect("tty_name");
        assert_eq!(raw_mode_from_slave(&path), Some(RawMode::Raw));
    }

    #[test]
    fn master_path_is_correct_on_linux_and_correct_or_absent_on_macos() {
        for (f, want) in [(cooked(), RawMode::Cooked), (raw(), RawMode::Raw)] {
            let got = raw_mode_from_master(f.master.as_ref());
            eprintln!("raw_mode_from_master -> {got:?} (want {want:?})");
            if cfg!(target_os = "linux") {
                assert_eq!(got, Some(want));
            } else {
                assert!(got.is_none() || got == Some(want), "got {got:?}");
            }
        }
    }

    #[test]
    fn combined_query_is_correct_and_total() {
        assert_eq!(raw_mode(cooked().master.as_ref()), RawMode::Cooked);
        assert_eq!(raw_mode(raw().master.as_ref()), RawMode::Raw);
    }

    #[test]
    fn slave_open_failure_is_none() {
        assert_eq!(
            raw_mode_from_slave(Path::new("/nonexistent/lune-pty-tty")),
            None
        );
    }
}
