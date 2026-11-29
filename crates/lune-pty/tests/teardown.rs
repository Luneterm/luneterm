//! Dropping a Unix `Pty` ends what runs in it, reaps the shell and closes every PTY descriptor.
//! One test in its own binary: it counts this process's open descriptors, so no other test may
//! open or close any meanwhile.

#![cfg(unix)]

// Only the constants and `command` / `size`; the rest serves tests/pty.rs.
#[allow(dead_code)]
mod support;

use std::io::Read;
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use lune_pty::{PortablePtyBackend, PtyBackend};
use support::{DEADLINE, command, size};

fn open_fds() -> usize {
    std::fs::read_dir("/dev/fd").expect("/dev/fd").count()
}

/// `ps`'s state letters for `pid`, or `None` once no such process exists.
fn state(pid: u32) -> Option<String> {
    let out = std::process::Command::new("ps")
        .args(["-o", "stat=", "-p", &pid.to_string()])
        .output()
        .expect("ps");
    let state = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    (!state.is_empty()).then_some(state)
}

fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(start.elapsed() < DEADLINE, "{what} not within {DEADLINE:?}");
        thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn drop_ends_a_foreground_job_that_ignores_hangups_and_closes_the_master() {
    let before = open_fds();
    // Job control puts the job in a group of its own and gives it the terminal; it ignores
    // SIGHUP and SIGTERM, so only the drop's SIGKILL to the foreground group ends it. The
    // trailing echo keeps the shell from exec'ing the job.
    let script = r#"set -m
sh -c 'trap "" HUP TERM; echo "JOB:$$:"; exec sleep 300'
echo job-ended"#;
    let mut pty = PortablePtyBackend::new()
        .spawn(&command("/bin/sh", &["-c", script]), size(80, 24))
        .expect("spawn");
    let shell = pty.process_id().expect("shell pid");
    let mut reader = pty.take_reader().expect("take_reader");
    let (tx, rx) = mpsc::channel();
    // The host's side of the contract: read to EOF, also after the drop.
    let drain = thread::spawn(move || {
        let mut text = String::new();
        let mut buf = [0u8; 4096];
        while let Ok(n @ 1..) = reader.read(&mut buf) {
            text.push_str(&String::from_utf8_lossy(&buf[..n]));
            if let Some(pid) = text
                .split("JOB:")
                .nth(1)
                .and_then(|rest| rest.split(':').next())
                .and_then(|pid| pid.parse::<u32>().ok())
            {
                let _ = tx.send(pid);
            }
        }
    });
    let job = rx.recv_timeout(DEADLINE).expect("the job's pid");
    assert_ne!(job, shell);
    wait_until("the job owning the terminal", || {
        pty.foreground_process() == Some(job)
    });

    drop(pty);
    drain.join().expect("reader thread");
    // The job, reparented once the shell is gone, may stay a zombie under a pid 1 that never
    // reaps (a container); the shell is ours and must be reaped.
    wait_until("the job gone", || {
        state(job).is_none_or(|s| s.starts_with('Z'))
    });
    wait_until("the shell reaped", || state(shell).is_none());
    wait_until("every PTY descriptor closed", || open_fds() <= before);
}
