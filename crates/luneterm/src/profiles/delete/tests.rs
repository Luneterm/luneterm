//! Real folders in a scratch directory made for each test (it must not exist before). **No link
//! points into the true home or the true config directory**: every outside target is a scratch
//! directory or file with known bytes, compared and still present afterwards. Nothing of a file
//! is printed.

use std::fs;
use std::sync::atomic::Ordering;

use super::*;
use crate::profiles::{ProfileColor, Share};
use crate::session::fake_session;

struct Scratch(PathBuf);

impl Scratch {
    fn new(tag: &str) -> Scratch {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let dir = std::env::temp_dir().join(format!(
            "luneterm-delete-{}-{nanos}-{tag}",
            std::process::id()
        ));
        assert!(!dir.exists(), "{} already exists", dir.display());
        fs::create_dir_all(&dir).expect("scratch dir");
        // Canonical, so the lexical and the canonical compares agree.
        Scratch(dir.canonicalize().expect("canonical scratch"))
    }

    fn path(&self, rel: &str) -> PathBuf {
        self.0.join(rel)
    }

    fn dir(&self, rel: &str) -> PathBuf {
        let p = self.path(rel);
        fs::create_dir_all(&p).expect("dir");
        p
    }

    fn file(&self, rel: &str, bytes: &[u8]) -> PathBuf {
        let p = self.path(rel);
        fs::create_dir_all(p.parent().expect("parent")).expect("parent");
        fs::write(&p, bytes).expect("file");
        p
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        #[cfg(unix)]
        fix_modes(&self.0);
        #[cfg(windows)]
        fix_readonly(&self.0);
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Directories a test made read-only are made usable again (never through a link: `file_type`
/// of a directory entry does not follow one).
#[cfg(unix)]
fn fix_modes(dir: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for e in entries.flatten() {
        let Ok(t) = e.file_type() else { continue };
        if t.is_dir() {
            let _ = fs::set_permissions(e.path(), fs::Permissions::from_mode(0o700));
            fix_modes(&e.path());
        }
    }
}

#[cfg(windows)]
fn fix_readonly(dir: &Path) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for e in entries.flatten() {
        let Ok(t) = e.file_type() else { continue };
        if t.is_symlink() {
            continue;
        }
        if let Ok(m) = fs::symlink_metadata(e.path()) {
            let mut p = m.permissions();
            #[allow(clippy::permissions_set_readonly_false)]
            p.set_readonly(false);
            let _ = fs::set_permissions(e.path(), p);
        }
        if t.is_dir() {
            fix_readonly(&e.path());
        }
    }
}

fn id(text: &str) -> ProfileId {
    ProfileId::parse(text).expect("an id")
}

/// A scratch with a config directory `cfg`, a real home `real` beside it, and a listed profile
/// `p7k2m` whose home exists. Returns the scratch, the config dir, the list and the real paths.
fn setup(tag: &str) -> (Scratch, PathBuf, Profiles, RealPaths, ProfileId) {
    let s = Scratch::new(tag);
    let config = s.dir("cfg");
    let real = RealPaths::detect(&config, Some(s.dir("real")), None, None).expect("real paths");
    let pid = id("p7k2m");
    fs::create_dir_all(home_dir(&config, &pid)).expect("home");
    let mut profiles = Profiles::default();
    profiles
        .create(pid.clone(), "Work", ProfileColor::Teal, Share::default())
        .expect("profile");
    (s, config, profiles, real, pid)
}

fn job(config: &Path, pid: &ProfileId, real: &RealPaths, sessions: Vec<Session>) -> Job {
    Job {
        config_dir: config.to_path_buf(),
        id: pid.clone(),
        name: "Work".to_owned(),
        real: Some(real.clone()),
        sessions,
    }
}

/// [`run`] with its messages collected.
fn run_job(job: Job, wait: Duration) -> Vec<Message> {
    let mut got = Vec::new();
    run(job, wait, &mut |m| got.push(m));
    got
}

fn done_of(messages: &[Message]) -> &Done {
    match messages.last() {
        Some(Message::Done { done, .. }) => done,
        other => panic!("no Done last: {other:?}"),
    }
}

fn committed(messages: &[Message]) -> bool {
    messages.iter().any(|m| matches!(m, Message::Committed(_)))
}

/// The entries of `profiles`, sorted.
fn listing(config: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(config.join("profiles"))
        .map(|r| {
            r.filter_map(Result::ok)
                .filter_map(|e| e.file_name().to_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default();
    names.sort();
    names
}

#[cfg(unix)]
fn link_dir(target: &Path, at: &Path) -> bool {
    std::os::unix::fs::symlink(target, at).is_ok()
}

#[cfg(unix)]
fn link_file(target: &Path, at: &Path) -> bool {
    std::os::unix::fs::symlink(target, at).is_ok()
}

#[cfg(windows)]
fn link_dir(target: &Path, at: &Path) -> bool {
    std::os::windows::fs::symlink_dir(target, at).is_ok()
}

#[cfg(windows)]
fn link_file(target: &Path, at: &Path) -> bool {
    std::os::windows::fs::symlink_file(target, at).is_ok()
}

/// A junction made as a user would (`cmd /c mklink /J`).
#[cfg(windows)]
fn junction(target: &Path, at: &Path) -> bool {
    std::process::Command::new("cmd")
        .arg("/c")
        .arg("mklink")
        .arg("/J")
        .arg(at)
        .arg(target)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

// ------------------------------------------------------------------------------------- names

#[test]
fn the_trash_name_never_parses_as_an_id_and_round_trips() {
    let pid = id("p7k2m");
    for n in [0u128, 7, 1_764_000_000_123_456_789, u128::MAX] {
        let t = Trash::new(&pid, n);
        let name = t.name();
        assert!(name.starts_with(".deleted-p7k2m-"));
        assert_eq!(ProfileId::parse(&name), None, "{name}");
        assert_eq!(Trash::parse(&name), Some(t));
    }
    for bad in [
        ".deleted-p7k2m-",
        ".deleted-p7k2m",
        ".deleted--5",
        ".deleted-P7K2M-5",
        ".deleted-default-5",
        ".deleted-p7k2m-5x",
        ".deleted-p7k2m--5",
        ".deleted-p7k2m-+5",
        "deleted-p7k2m-5",
        ".deleted-p7k2m-5/..",
        ".deleted-abc-5",
        "p7k2m",
    ] {
        assert_eq!(Trash::parse(bad), None, "{bad}");
    }
    assert_eq!(
        Trash::parse(".deleted-p7k2m-1234567890123456789012345678901234567890"),
        None,
        "40 digits"
    );
}

// ------------------------------------------------------------------------------- the UI side

#[test]
fn begin_marks_the_profile_and_says_which_tabs_close() {
    let (_s, config, mut profiles, real, pid) = setup("begin");
    let other = id("q8r3n");
    profiles
        .create(other.clone(), "Play", ProfileColor::Blue, Share::default())
        .expect("profile");
    // Mixed tabs: only the profile's close, no Default tab is needed.
    let tabs = [
        (1u64, None),
        (2, Some(&pid)),
        (3, Some(&other)),
        (4, Some(&pid)),
    ];
    let got = begin(&mut profiles, &pid, &tabs, &config, Some(&real));
    assert_eq!(
        got,
        Begin::Go {
            close: vec![2, 4],
            open_default: false
        }
    );
    assert!(profiles.is_deleting(&pid));
    // Marked: plain new tabs, positions and spawns skip it; it stays listed.
    profiles.set_new_tab(Some(&pid));
    assert_eq!(profiles.new_tab_profile(), None);
    assert_eq!(profiles.at_position(2), None);
    assert_eq!(
        profiles.at_position(3),
        Some(crate::profiles::Choice::Profile(other.clone()))
    );
    assert!(profiles.usable(&pid).is_none() && profiles.get(&pid).is_some());
    // A second ask while it runs does nothing.
    assert_eq!(
        begin(&mut profiles, &pid, &tabs, &config, Some(&real)),
        Begin::Nothing
    );
    // Every tab is the profile's: a Default tab opens first.
    let mut fresh = Profiles::default();
    fresh
        .create(pid.clone(), "Work", ProfileColor::Teal, Share::default())
        .expect("profile");
    let all = [(1u64, Some(&pid)), (2, Some(&pid))];
    assert_eq!(
        begin(&mut fresh, &pid, &all, &config, Some(&real)),
        Begin::Go {
            close: vec![1, 2],
            open_default: true
        }
    );
    // No tab: nothing closes and no tab opens.
    let mut fresh = Profiles::default();
    fresh
        .create(pid.clone(), "Work", ProfileColor::Teal, Share::default())
        .expect("profile");
    let none: [(u64, Option<&ProfileId>); 0] = [];
    assert_eq!(
        begin(&mut fresh, &pid, &none, &config, Some(&real)),
        Begin::Go {
            close: vec![],
            open_default: false
        }
    );
    // Not listed: nothing.
    assert_eq!(
        begin(&mut Profiles::default(), &pid, &none, &config, Some(&real)),
        Begin::Nothing
    );
}

#[test]
fn inside_this_app_is_refused_before_anything_closes_and_by_the_worker() {
    let s = Scratch::new("inside");
    let config = s.dir("cfg");
    let pid = id("p7k2m");
    let home = home_dir(&config, &pid);
    fs::create_dir_all(&home).expect("home");
    // This Luneterm was started from a tab of the profile: its real home is the profile's.
    let real = RealPaths::detect(&config, Some(home.clone()), None, None).expect("real");
    let mut profiles = Profiles::default();
    profiles
        .create(pid.clone(), "Work", ProfileColor::Teal, Share::default())
        .expect("profile");
    let tabs = [(1u64, Some(&pid))];
    assert_eq!(
        begin(&mut profiles, &pid, &tabs, &config, Some(&real)),
        Begin::Refused(NotDeleted::InsideThisApp)
    );
    assert!(!profiles.is_deleting(&pid), "nothing marked");
    assert_eq!(
        check_profile_dir(&config, &pid, Some(&real)),
        Err(DeleteError::InsideThisApp)
    );
    let messages = run_job(job(&config, &pid, &real, Vec::new()), EXIT_WAIT);
    assert_eq!(
        done_of(&messages),
        &Done::NotDeleted(NotDeleted::InsideThisApp)
    );
    assert!(!committed(&messages));
    assert!(home.is_dir(), "nothing renamed");
    // An unknown real home cannot be shown to lie outside: refused too.
    assert_eq!(
        precheck(&config, &pid, None),
        Err(NotDeleted::Unchecked(DeleteError::NoHome))
    );
    // A relative config directory is refused.
    assert_eq!(
        precheck(Path::new("cfg"), &pid, Some(&real)),
        Err(NotDeleted::Unchecked(DeleteError::BadPath))
    );
}

#[test]
fn the_messages_change_the_list_and_say_what_happened() {
    let (_s, _config, mut profiles, _real, pid) = setup("messages");
    let strings = crate::strings::english();
    profiles.mark_deleting(&pid);
    profiles.set_new_tab(Some(&pid));
    let done = |done: Done, tabs_closed: bool| Message::Done {
        id: pid.clone(),
        name: "Work".to_owned(),
        tabs_closed,
        done,
    };
    // A refusal clears the mark, keeps the profile and says why.
    let mut kept = profiles.clone();
    for (why, reason) in [
        (NotDeleted::StillRunning, "a program in it did not stop"),
        (NotDeleted::InUse, "its folder is in use"),
        (
            NotDeleted::Unchecked(DeleteError::Link),
            "its folder could not be checked",
        ),
        (
            NotDeleted::InsideThisApp,
            "this Luneterm was started inside it",
        ),
    ] {
        kept.mark_deleting(&pid);
        assert_eq!(
            on_message(
                &mut kept,
                &done(Done::NotDeleted(why), true),
                &strings,
                None
            ),
            Effect::Notice(format!(
                "Profile \"Work\" was not deleted: {reason}. Its tabs were closed."
            ))
        );
        assert!(!kept.is_deleting(&pid) && kept.get(&pid).is_some());
    }
    assert_eq!(
        on_message(
            &mut kept,
            &done(Done::NotDeleted(NotDeleted::StillRunning), false),
            &strings,
            None
        ),
        Effect::Notice("Profile \"Work\" was not deleted: a program in it did not stop.".into())
    );
    // The commit takes it out of the list and as the new-tab profile: save.
    assert_eq!(
        on_message(
            &mut profiles,
            &Message::Committed(pid.clone()),
            &strings,
            None
        ),
        Effect::Save
    );
    assert!(profiles.get(&pid).is_none() && profiles.new_tab.is_none());
    assert!(!profiles.is_deleting(&pid));
    // Then the end: whole, or a leftover named (with `~` for the real home).
    assert_eq!(
        on_message(&mut profiles, &done(Done::Deleted, true), &strings, None),
        Effect::Nothing
    );
    let home = PathBuf::from("/home/u");
    let left = home
        .join(".luneterm")
        .join("profiles")
        .join(".deleted-p7k2m-5");
    assert_eq!(
        on_message(
            &mut profiles,
            &done(
                Done::Leftover(left, DeleteError::Io(io::ErrorKind::Other)),
                true
            ),
            &strings,
            Some(&home)
        ),
        Effect::Notice(format!(
            "Profile \"Work\" was deleted, but some files could not be erased: ~{0}.luneterm{0}profiles{0}.deleted-p7k2m-5",
            std::path::MAIN_SEPARATOR
        ))
    );
}

#[test]
fn the_dialog_copy_names_the_tabs_and_the_folder() {
    let strings = crate::strings::english();
    let pid = id("p7k2m");
    let home = PathBuf::from("/home/u");
    let config = home.join(".luneterm");
    let sep = std::path::MAIN_SEPARATOR;
    let path = format!("~{sep}.luneterm{sep}profiles{sep}p7k2m{sep}home");
    assert_eq!(confirm_title(&strings, "Work"), "Delete profile \"Work\"?");
    assert_eq!(confirm_button(&strings), "Delete Profile");
    let tail =
        format!("home folder is erased for good, with its shell history, keys and logins: {path}");
    assert_eq!(
        confirm_message(&strings, 0, &config, &pid, Some(&home)),
        format!("Its {tail}")
    );
    assert_eq!(
        confirm_message(&strings, 1, &config, &pid, Some(&home)),
        format!("Its 1 open tab will close, and its {tail}")
    );
    assert_eq!(
        confirm_message(&strings, 3, &config, &pid, Some(&home)),
        format!("Its 3 open tabs will close, and its {tail}")
    );
}

// --------------------------------------------------------------------------------- the worker

/// The whole flow with a tab whose child exits when killed: committed, then deleted; the folder
/// is gone and only the other entries of `profiles` remain.
#[test]
fn a_profile_whose_children_exit_is_renamed_then_erased() {
    let (s, config, _profiles, real, pid) = setup("whole");
    s.file("cfg/profiles/p7k2m/home/.zsh_history", b"ls\n");
    let other = s.dir("cfg/profiles/q8r3n/home");
    let (session, probe, _tx) = fake_session(true);
    let messages = run_job(job(&config, &pid, &real, vec![session]), EXIT_WAIT);
    assert!(matches!(&messages[0], Message::Committed(c) if c == &pid));
    assert_eq!(done_of(&messages), &Done::Deleted);
    assert!(matches!(
        messages.last(),
        Some(Message::Done {
            tabs_closed: true,
            ..
        })
    ));
    assert_eq!(probe.kills.load(Ordering::SeqCst), 1);
    assert_eq!(listing(&config), vec!["q8r3n".to_owned()]);
    assert!(other.is_dir());
}

#[test]
fn a_child_that_never_exits_leaves_everything_in_place() {
    let (s, config, _profiles, real, pid) = setup("running");
    let history = s.file("cfg/profiles/p7k2m/home/.zsh_history", b"ls\n");
    let (exits, _p1, _tx1) = fake_session(true);
    let (stays, _p2, _tx2) = fake_session(false);
    let t = Instant::now();
    let messages = run_job(
        job(&config, &pid, &real, vec![exits, stays]),
        Duration::from_millis(400),
    );
    assert!(t.elapsed() < Duration::from_secs(2), "{:?}", t.elapsed());
    assert_eq!(
        done_of(&messages),
        &Done::NotDeleted(NotDeleted::StillRunning)
    );
    assert!(!committed(&messages));
    assert_eq!(listing(&config), vec!["p7k2m".to_owned()]);
    assert_eq!(fs::read(&history).expect("history"), b"ls\n");
}

/// `ps`'s state letters for `pid`; gone, or a zombie left to a pid 1 that may never reap it (a
/// container), counts as gone.
#[cfg(unix)]
fn gone(pid: u32) -> bool {
    let out = std::process::Command::new("ps")
        .args(["-o", "stat=", "-p", &pid.to_string()])
        .output()
        .expect("ps");
    let state = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    state.is_empty() || state.starts_with('Z')
}

/// A real shell on a real PTY, working in the profile's home, whose foreground job (a group of
/// its own, e2e E16's setup) ignores SIGHUP and SIGTERM. Returns its session and the job's pid.
#[cfg(unix)]
fn real_shell_with_a_stubborn_job(home: &Path) -> (Session, u32) {
    use lune_pty::PtyBackend;
    let script = r#"set -m
sh -c 'trap "" HUP TERM; exec sleep 300'
echo job-ended"#;
    let options = lune_pty::SpawnOptions {
        program: Some(PathBuf::from("/bin/sh")),
        args: vec!["-c".to_owned(), script.to_owned()],
        cwd: Some(home.to_path_buf()),
        ..lune_pty::SpawnOptions::default()
    };
    let size = lune_pty::PtySize {
        columns: 20,
        rows: 3,
        pixel_width: 200,
        pixel_height: 60,
    };
    let pty = lune_pty::PortablePtyBackend::new()
        .spawn(&options, size)
        .expect("spawn");
    let shell = pty.process_id().expect("shell pid");
    let t = Instant::now();
    let job = loop {
        if let Some(job) = pty.foreground_process().filter(|&p| p != shell) {
            break job;
        }
        assert!(t.elapsed() < Duration::from_secs(10), "no foreground job");
        thread::sleep(Duration::from_millis(20));
    };
    // The shell makes the job's group foreground before the child has run `trap`; only once it is
    // `sleep` (the `exec` after the trap; ignored signals stay ignored across it) does it ignore
    // SIGHUP for certain.
    while !is_sleep(job) {
        assert!(
            t.elapsed() < Duration::from_secs(10),
            "the job never reached its sleep"
        );
        thread::sleep(Duration::from_millis(20));
    }
    (crate::session::session_on(pty), job)
}

/// Whether `pid`'s command is `sleep` (`ps` gives a full path on macOS).
#[cfg(unix)]
fn is_sleep(pid: u32) -> bool {
    let out = std::process::Command::new("ps")
        .args(["-o", "comm=", "-p", &pid.to_string()])
        .output()
        .expect("ps");
    let comm = String::from_utf8_lossy(&out.stdout);
    comm.trim().rsplit('/').next() == Some("sleep")
}

/// Plan 10.5 as amended (2026-11-30): the delete ends what a plain close ends. A foreground job
/// that ignores SIGHUP and SIGTERM is killed (the SIGKILL after the two 500 ms grace periods,
/// well inside [`EXIT_WAIT`]), and the rename comes only after: at `Committed` the job is
/// already gone.
#[cfg(unix)]
#[test]
fn a_real_shell_and_its_stubborn_foreground_job_end_before_the_rename() {
    let (_s, config, _profiles, real, pid) = setup("real-pty");
    let (session, job) = real_shell_with_a_stubborn_job(&home_dir(&config, &pid));
    let mut gone_at_commit = None;
    let mut got = Vec::new();
    run(job_of(&config, &pid, &real, session), EXIT_WAIT, &mut |m| {
        if matches!(m, Message::Committed(_)) {
            gone_at_commit = Some(gone(job));
        }
        got.push(m);
    });
    assert_eq!(done_of(&got), &Done::Deleted);
    assert_eq!(
        gone_at_commit,
        Some(true),
        "the rename came before the job ended"
    );
    assert!(listing(&config).is_empty());
}

/// The same with too little time for the SIGKILL: nothing on disk changes, and the job still
/// ends (the `Pty`'s drop finishes what the reaping close began).
#[cfg(unix)]
#[test]
fn a_real_stubborn_job_out_of_time_leaves_the_disk_and_still_ends() {
    let (s, config, _profiles, real, pid) = setup("real-pty-short");
    let history = s.file("cfg/profiles/p7k2m/home/.zsh_history", b"ls\n");
    let (session, job) = real_shell_with_a_stubborn_job(&home_dir(&config, &pid));
    let messages = run_job(
        job_of(&config, &pid, &real, session),
        Duration::from_millis(300),
    );
    assert_eq!(
        done_of(&messages),
        &Done::NotDeleted(NotDeleted::StillRunning)
    );
    assert!(!committed(&messages));
    assert_eq!(listing(&config), vec!["p7k2m".to_owned()]);
    assert_eq!(fs::read(&history).expect("history"), b"ls\n");
    let t = Instant::now();
    while !gone(job) {
        assert!(
            t.elapsed() < Duration::from_secs(10),
            "the job outlived the close"
        );
        thread::sleep(Duration::from_millis(20));
    }
}

#[cfg(unix)]
fn job_of(config: &Path, pid: &ProfileId, real: &RealPaths, session: Session) -> Job {
    job(config, pid, real, vec![session])
}

/// Links inside the home are removed as links: what they point at, outside, stays byte for byte.
#[test]
fn links_inside_the_home_are_deleted_as_links_and_their_targets_survive() {
    let (s, config, _profiles, real, pid) = setup("links");
    let outside_dir = s.dir("outside/dir");
    let inside_outside = s.file("outside/dir/keep.txt", b"keep me");
    let outside_file = s.file("outside/file.txt", b"me too");
    let home = home_dir(&config, &pid);
    let nested = s.dir("cfg/profiles/p7k2m/home/nested/deeper");
    let made = link_dir(&outside_dir, &home.join("dirlink"))
        && link_file(&outside_file, &home.join("filelink"))
        && link_dir(&outside_dir, &nested.join("dirlink"));
    if !made {
        println!("not run: symlink");
        return;
    }
    let messages = run_job(job(&config, &pid, &real, Vec::new()), EXIT_WAIT);
    assert_eq!(done_of(&messages), &Done::Deleted);
    assert!(listing(&config).is_empty());
    assert_eq!(fs::read(&inside_outside).expect("kept"), b"keep me");
    assert_eq!(fs::read(&outside_file).expect("kept"), b"me too");
    assert!(outside_dir.is_dir());
}

/// `profiles/<id>` as a link to an outside directory, and `profiles` itself as a link: refused;
/// the link and what it points at remain.
#[test]
fn a_linked_profile_folder_or_profiles_folder_is_refused() {
    let (s, config, _profiles, real, pid) = setup("linked");
    let dir = profile_dir(&config, &pid);
    fs::remove_dir_all(&dir).expect("unmade");
    let outside = s.dir("outside/p");
    let kept = s.file("outside/p/home/keep.txt", b"keep");
    if !link_dir(&outside, &dir) {
        println!("not run: symlink");
        return;
    }
    let messages = run_job(job(&config, &pid, &real, Vec::new()), EXIT_WAIT);
    assert_eq!(
        done_of(&messages),
        &Done::NotDeleted(NotDeleted::Unchecked(DeleteError::Link))
    );
    assert!(!committed(&messages));
    assert!(
        fs::symlink_metadata(&dir)
            .expect("link")
            .file_type()
            .is_symlink()
    );
    assert_eq!(fs::read(&kept).expect("kept"), b"keep");

    // `profiles` as a link to a directory that holds a real `<id>` folder.
    let (s, config, _profiles, real, pid) = setup("linked-profiles");
    fs::remove_dir_all(config.join("profiles")).expect("unmade");
    let elsewhere = s.dir("elsewhere");
    let kept = s.file("elsewhere/p7k2m/home/keep.txt", b"keep");
    if !link_dir(&elsewhere, &config.join("profiles")) {
        println!("not run: symlink");
        return;
    }
    let messages = run_job(job(&config, &pid, &real, Vec::new()), EXIT_WAIT);
    assert_eq!(
        done_of(&messages),
        &Done::NotDeleted(NotDeleted::Unchecked(DeleteError::Link))
    );
    assert_eq!(fs::read(&kept).expect("kept"), b"keep");
    assert!(
        fs::symlink_metadata(config.join("profiles"))
            .expect("link")
            .file_type()
            .is_symlink()
    );
}

/// The config directory itself may be a link (a dotfile manager's): allowed.
#[test]
fn a_linked_config_directory_is_allowed() {
    let s = Scratch::new("linked-config");
    let target = s.dir("dotfiles/luneterm");
    let config = s.path("cfg");
    if !link_dir(&target, &config) {
        println!("not run: symlink");
        return;
    }
    let pid = id("p7k2m");
    fs::create_dir_all(home_dir(&config, &pid)).expect("home");
    s.file("dotfiles/luneterm/profiles/p7k2m/home/.zshrc", b"x");
    let real = RealPaths::detect(&config, Some(s.dir("real")), None, None).expect("real");
    let messages = run_job(job(&config, &pid, &real, Vec::new()), EXIT_WAIT);
    assert_eq!(done_of(&messages), &Done::Deleted);
    assert!(target.join("profiles").is_dir());
    assert!(!target.join("profiles/p7k2m").exists());
}

/// Unix, as root only: `profiles/<id>` owned by another user is refused.
#[cfg(unix)]
#[test]
fn a_profile_folder_of_another_user_is_refused() {
    if crate::shell_integration::euid() != 0 {
        println!("not run: owner (needs root)");
        return;
    }
    let (_s, config, _profiles, real, pid) = setup("owner");
    let dir = profile_dir(&config, &pid);
    std::os::unix::fs::chown(&dir, Some(1), Some(1)).expect("chown");
    let messages = run_job(job(&config, &pid, &real, Vec::new()), EXIT_WAIT);
    assert_eq!(
        done_of(&messages),
        &Done::NotDeleted(NotDeleted::Unchecked(DeleteError::NotOwned))
    );
    assert!(dir.is_dir());
}

/// Unix: a 0555 directory inside cannot be emptied: the delete commits, the profile leaves the
/// list, and the leftover is named.
#[cfg(unix)]
#[test]
fn a_read_only_directory_inside_is_a_named_leftover_and_the_profile_is_gone() {
    use std::os::unix::fs::PermissionsExt;
    if crate::shell_integration::euid() == 0 {
        println!("not run: read-only (root ignores the mode)");
        return;
    }
    let (s, config, mut profiles, real, pid) = setup("readonly");
    let locked = s.dir("cfg/profiles/p7k2m/home/go/pkg/mod");
    s.file("cfg/profiles/p7k2m/home/go/pkg/mod/a.go", b"package a");
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o555)).expect("chmod");
    let messages = run_job(job(&config, &pid, &real, Vec::new()), EXIT_WAIT);
    let strings = crate::strings::english();
    for m in &messages {
        on_message(&mut profiles, m, &strings, Some(&real.home));
    }
    assert!(profiles.get(&pid).is_none(), "gone from the list");
    let Done::Leftover(path, DeleteError::Io(_)) = done_of(&messages) else {
        panic!("{:?}", done_of(&messages));
    };
    let name = path.file_name().and_then(|n| n.to_str()).expect("name");
    assert_eq!(
        Trash::parse(name).map(|t| t.id().clone()),
        Some(pid.clone())
    );
    assert_eq!(path.parent(), Some(config.join("profiles").as_path()));
    assert!(path.is_dir(), "what is left is where the notice says");
    assert!(!profile_dir(&config, &pid).exists());
}

/// Windows (run on the VM): a junction inside the home is removed as a link and its target
/// survives; `profiles/<id>` as a junction is refused; a read-only file inside is reported.
#[cfg(windows)]
#[test]
fn windows_junctions_and_a_read_only_file() {
    let (s, config, _profiles, real, pid) = setup("junction");
    let outside = s.dir("outside/dir");
    let kept = s.file("outside/dir/keep.txt", b"keep me");
    let home = home_dir(&config, &pid);
    assert!(junction(&outside, &home.join("junction")), "mklink /J");
    let messages = run_job(job(&config, &pid, &real, Vec::new()), EXIT_WAIT);
    assert_eq!(done_of(&messages), &Done::Deleted);
    assert_eq!(fs::read(&kept).expect("kept"), b"keep me");
    println!("windows: a junction inside the home: deleted as a link, its target intact");

    let (s, config, _profiles, real, pid) = setup("junction-dir");
    let dir = profile_dir(&config, &pid);
    fs::remove_dir_all(&dir).expect("unmade");
    let outside = s.dir("outside/p");
    let kept = s.file("outside/p/home/keep.txt", b"keep");
    assert!(junction(&outside, &dir), "mklink /J");
    let messages = run_job(job(&config, &pid, &real, Vec::new()), EXIT_WAIT);
    assert_eq!(
        done_of(&messages),
        &Done::NotDeleted(NotDeleted::Unchecked(DeleteError::Link))
    );
    assert_eq!(fs::read(&kept).expect("kept"), b"keep");
    println!("windows: profiles\\<id> as a junction: refused");

    let (s, config, _profiles, real, pid) = setup("readonly-file");
    let file = s.file("cfg/profiles/p7k2m/home/locked.txt", b"x");
    let mut p = fs::metadata(&file).expect("meta").permissions();
    p.set_readonly(true);
    fs::set_permissions(&file, p).expect("read-only");
    let messages = run_job(job(&config, &pid, &real, Vec::new()), EXIT_WAIT);
    assert!(committed(&messages));
    match done_of(&messages) {
        Done::Deleted => println!("windows: a read-only file inside: removed"),
        Done::Leftover(path, why) => {
            assert!(path.is_dir());
            println!("windows: a read-only file inside: Leftover reported ({why:?})");
        }
        other => panic!("{other:?}"),
    }
}

// ---------------------------------------------------------------------------------- the start

/// 10.7: a renamed folder whose profile is still listed while `profiles/<id>` is gone is a commit
/// the list missed: the profile is dropped, then the sweep erases the folder. Nothing else in
/// `profiles` is touched.
#[test]
fn the_start_replays_a_missed_commit_and_sweeps_only_renamed_folders() {
    let (s, config, mut profiles, real, pid) = setup("replay");
    // The delete of `p7k2m` committed: its folder was renamed, the list not saved.
    fs::rename(
        profile_dir(&config, &pid),
        config.join("profiles").join(Trash::new(&pid, 5).name()),
    )
    .expect("rename");
    s.file("cfg/profiles/.deleted-p7k2m-5/home/.zsh_history", b"ls");
    // A listed profile with a leftover of an older delete beside its live folder: kept.
    let other = id("q8r3n");
    profiles
        .create(other.clone(), "Play", ProfileColor::Blue, Share::default())
        .expect("profile");
    s.dir("cfg/profiles/q8r3n/home");
    s.dir("cfg/profiles/.deleted-q8r3n-9/home");
    // Entries that are not renamed folders: untouched.
    s.dir("cfg/profiles/.deleted-bad");
    s.file("cfg/profiles/notes.txt", b"mine");
    s.dir("cfg/profiles/zzzzz9");
    let dropped = replay_commits(&config, &mut profiles);
    assert_eq!(dropped, vec![pid.clone()]);
    assert!(profiles.get(&pid).is_none() && profiles.get(&other).is_some());
    sweep(&config, Some(&real));
    assert_eq!(
        listing(&config),
        vec![
            ".deleted-bad".to_owned(),
            "notes.txt".to_owned(),
            "q8r3n".to_owned(),
            "zzzzz9".to_owned()
        ]
    );
    assert_eq!(
        fs::read(config.join("profiles/notes.txt")).expect("kept"),
        b"mine"
    );
    // A second start finds nothing more to do.
    assert!(replay_commits(&config, &mut profiles).is_empty());
}

/// The sweep checks each renamed folder as the worker does: one that is a link is not followed.
#[test]
fn the_sweep_leaves_a_renamed_folder_that_is_a_link() {
    let (s, config, _profiles, real, pid) = setup("sweep-link");
    let outside = s.dir("outside/t");
    let kept = s.file("outside/t/keep.txt", b"keep");
    let at = config.join("profiles").join(Trash::new(&pid, 1).name());
    if !link_dir(&outside, &at) {
        println!("not run: symlink");
        return;
    }
    sweep(&config, Some(&real));
    assert!(
        fs::symlink_metadata(&at)
            .expect("link")
            .file_type()
            .is_symlink()
    );
    assert_eq!(fs::read(&kept).expect("kept"), b"keep");
    assert_eq!(
        check_trash(&config, &Trash::new(&pid, 1), Some(&real)),
        Err(DeleteError::Link)
    );
}

// ------------------------------------------------------------------------------- mount points

/// A staged mount table of exactly these points (a real mount needs privileges).
fn table(points: Vec<PathBuf>) -> impl Fn() -> io::Result<Vec<PathBuf>> {
    move || Ok(points.clone())
}

fn unreadable() -> io::Result<Vec<PathBuf>> {
    Err(io::ErrorKind::PermissionDenied.into())
}

/// [`commit_and_erase`] with the children exited and a staged table; its messages and outcome.
fn commit_with(
    config: &Path,
    pid: &ProfileId,
    real: &RealPaths,
    mounts: MountTable,
) -> (Vec<Message>, Done) {
    let mut got = Vec::new();
    let done = commit_and_erase(config, pid, Some(real), true, mounts, &mut |m| got.push(m));
    (got, done)
}

#[cfg(unix)]
#[test]
fn mountinfo_lines_give_their_unescaped_mount_points() {
    let table = b"22 1 8:1 / / rw,relatime shared:1 - ext4 /dev/sda1 rw\n\
        41 22 0:40 / /home/u/.luneterm/profiles/p7k2m/home/my\\040drive rw - fuse.rclone r: rw\n\
        42 22 0:41 /x /a\\011b\\012c\\134d rw - tmpfs tmpfs rw\n";
    let points = mounts::parse_mountinfo(table).expect("parsed");
    assert_eq!(
        points,
        vec![
            PathBuf::from("/"),
            PathBuf::from("/home/u/.luneterm/profiles/p7k2m/home/my drive"),
            PathBuf::from("/a\tb\nc\\d"),
        ]
    );
    assert_eq!(
        mounts::parse_mountinfo(b"").expect("empty"),
        Vec::<PathBuf>::new()
    );
    for bad in [
        &b"22 1 8:1 /\n"[..],
        b"22 1 8:1 / relative rw - ext4 x rw\n",
        b"22 1 8:1 / /a\\04 rw - ext4 x rw\n",
        b"22 1 8:1 / /a\\08x rw - ext4 x rw\n",
        b"22 1 8:1 / /a\\400 rw - ext4 x rw\n",
        b"22 1 8:1 / /a\\ rw - ext4 x rw\n",
    ] {
        assert!(mounts::parse_mountinfo(bad).is_err());
    }
}

/// The real table of this OS: `/` is a mount point on Linux and macOS (a known answer); Windows
/// has none to read.
#[test]
fn the_real_mount_table_is_read() {
    let points = mounts::mount_points().expect("mount table");
    if cfg!(windows) {
        assert!(points.is_empty());
    } else {
        assert!(
            points.iter().any(|p| p == Path::new("/")),
            "{} points",
            points.len()
        );
        assert!(points.iter().all(|p| p.is_absolute()));
    }
}

/// A file system mounted at or under the profile's folder: refused before the rename as "in use";
/// nothing on disk changes, the files "in the mount" are still there.
#[test]
fn a_mount_point_in_the_folder_refuses_the_delete_before_the_rename() {
    let (s, config, _profiles, real, pid) = setup("mounted");
    let remote = s.file("cfg/profiles/p7k2m/home/drive/remote.txt", b"remote");
    let folder = profile_dir(&config, &pid);
    for point in [
        folder.join("home/drive"),
        folder.join("home"),
        folder.clone(),
    ] {
        let mounts = table(vec![PathBuf::from("/"), point]);
        assert_eq!(
            check_profile_dir_in(&config, &pid, Some(&real), &mounts),
            Err(DeleteError::Mounted)
        );
        let (messages, done) = commit_with(&config, &pid, &real, &mounts);
        assert_eq!(done, Done::NotDeleted(NotDeleted::InUse));
        assert!(!committed(&messages));
        assert_eq!(listing(&config), vec!["p7k2m".to_owned()]);
        assert_eq!(fs::read(&remote).expect("remote"), b"remote");
    }
}

/// A mount table that cannot be read: nothing is renamed or erased.
#[test]
fn an_unreadable_mount_table_refuses_the_delete() {
    let (s, config, _profiles, real, pid) = setup("no-table");
    let history = s.file("cfg/profiles/p7k2m/home/.zsh_history", b"ls\n");
    let (messages, done) = commit_with(&config, &pid, &real, &unreadable);
    assert_eq!(
        done,
        Done::NotDeleted(NotDeleted::Unchecked(DeleteError::Io(
            io::ErrorKind::PermissionDenied
        )))
    );
    assert!(!committed(&messages));
    assert_eq!(fs::read(&history).expect("history"), b"ls\n");
}

/// Mount points beside the folder, above it, or sharing its name as a prefix do not stop it.
#[test]
fn mount_points_outside_the_folder_do_not_stop_the_delete() {
    let (s, config, _profiles, real, pid) = setup("mounted-beside");
    s.file("cfg/profiles/p7k2m/home/.zsh_history", b"ls\n");
    let other = s.dir("cfg/profiles/p7k2mx/home");
    let mounts = table(vec![
        PathBuf::from("/"),
        config.clone(),
        config.join("profiles"),
        config.join("profiles/p7k2mx"),
        other.clone(),
    ]);
    let (messages, done) = commit_with(&config, &pid, &real, &mounts);
    assert!(committed(&messages));
    assert_eq!(done, Done::Deleted);
    assert_eq!(listing(&config), vec!["p7k2mx".to_owned()]);
}

/// A mount point that shows up in the renamed folder (or a table that cannot be read then): a
/// leftover, nothing erased.
#[test]
fn a_mount_point_in_the_renamed_folder_is_a_leftover_and_nothing_is_erased() {
    let (s, config, _profiles, real, pid) = setup("mounted-trash");
    let trash = Trash::new(&pid, 3);
    let at = config.join("profiles").join(trash.name());
    fs::rename(profile_dir(&config, &pid), &at).expect("rename");
    let remote = s.file(
        &format!("cfg/profiles/{}/home/drive/remote.txt", trash.name()),
        b"remote",
    );
    let mounts = table(vec![at.join("home/drive")]);
    assert_eq!(
        erase(&config, &trash, Some(&real), &mounts),
        Done::Leftover(at.clone(), DeleteError::Mounted)
    );
    assert!(matches!(
        erase(&config, &trash, Some(&real), &unreadable),
        Done::Leftover(_, DeleteError::Io(_))
    ));
    assert_eq!(fs::read(&remote).expect("remote"), b"remote");
}

/// The start sweep checks the mount table as the worker does: a renamed folder with a mount point
/// in it, or any while the table cannot be read, is left whole; one without is erased.
#[test]
fn the_sweep_leaves_a_renamed_folder_with_a_mount_point() {
    let (s, config, _profiles, real, pid) = setup("sweep-mount");
    let mounted = Trash::new(&pid, 1);
    let plain = Trash::new(&pid, 2);
    let remote = s.file(
        &format!("cfg/profiles/{}/home/drive/remote.txt", mounted.name()),
        b"remote",
    );
    let kept = s.file(&format!("cfg/profiles/{}/home/.x", plain.name()), b"x");
    fs::remove_dir_all(profile_dir(&config, &pid)).expect("live folder");
    sweep_in(&config, Some(&real), &unreadable);
    assert_eq!(fs::read(&kept).expect("kept while unreadable"), b"x");
    let mounts = table(vec![
        PathBuf::from("/"),
        config
            .join("profiles")
            .join(mounted.name())
            .join("home/drive"),
    ]);
    sweep_in(&config, Some(&real), &mounts);
    assert_eq!(listing(&config), vec![mounted.name()]);
    assert_eq!(fs::read(&remote).expect("remote"), b"remote");
}
