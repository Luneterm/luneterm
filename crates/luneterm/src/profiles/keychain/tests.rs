//! Real `security` runs on scratch homes (0700, one per test, must not exist before). The real
//! user's keychains are only listed, never written (test 5 compares the lists before and after).

use std::os::unix::fs::{DirBuilderExt, symlink};
use std::process::Command;

use super::*;

struct Scratch(PathBuf);

impl Scratch {
    fn new(tag: &str) -> Scratch {
        let dir = std::env::temp_dir().join(format!("luneterm-kc-{}-{tag}", std::process::id()));
        assert!(!dir.exists(), "{} already exists", dir.display());
        DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&dir)
            .expect("scratch dir");
        Scratch(dir.canonicalize().expect("canonical scratch"))
    }

    fn path(&self, rel: &str) -> PathBuf {
        self.0.join(rel)
    }

    fn dir(&self, rel: &str) -> PathBuf {
        let p = self.path(rel);
        DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&p)
            .expect("dir");
        p
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// `security <args>` with the given `HOME` (or the process's), stdout as text.
fn security_out(home: Option<&Path>, args: &[&str]) -> String {
    let mut cmd = Command::new(SECURITY);
    cmd.args(args);
    if let Some(home) = home {
        cmd.env("HOME", home);
    }
    let out = cmd.output().expect("security runs");
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

fn real_lists() -> (String, String) {
    (
        security_out(None, &["list-keychains", "-d", "user"]),
        security_out(None, &["default-keychain"]),
    )
}

/// `security <args>` as the profile (HOME = `home`), its exit code.
fn security_code(home: &Path, args: &[&str]) -> Option<i32> {
    Command::new(SECURITY)
        .env("HOME", home)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .expect("runs")
        .code()
}

#[test]
fn fresh_home_gets_an_unlocked_keychain_and_our_link() {
    let before = real_lists();
    let s = Scratch::new("fresh");
    let home = s.dir("home");
    assert_eq!(ensure(&home), Ok(Action::Created));
    let file = keychain_path(&home);
    assert!(file.is_file(), "keychain file made");
    let link = link_path(&home);
    assert!(
        fs::symlink_metadata(&link)
            .expect("link")
            .file_type()
            .is_symlink()
    );
    assert_eq!(
        fs::read_link(&link).expect("target"),
        Path::new(PROFILE_FILE)
    );
    let default = security_out(Some(&home), &["default-keychain"]);
    assert!(
        default.contains(PROFILE_FILE),
        "default keychain of the profile home is its own file: {default:?}"
    );
    let info = security_out(
        Some(&home),
        &["show-keychain-info", file.to_str().expect("utf8")],
    );
    assert!(info.contains("no-timeout"), "{info:?}");

    // A second call unlocks.
    assert_eq!(ensure(&home), Ok(Action::Unlocked));
    // The real user's lists are as they were.
    assert_eq!(real_lists(), before);
}

#[test]
fn unlock_after_lock_succeeds_through_the_link() {
    // The failure that sank the first design: a locked keychain must open again, each time.
    let s = Scratch::new("relock");
    let home = s.dir("home");
    assert_eq!(ensure(&home), Ok(Action::Created));
    let file = keychain_path(&home);
    let file = file.to_str().expect("utf8");
    for _ in 0..3 {
        assert_eq!(security_code(&home, &["lock-keychain", file]), Some(0));
        assert_eq!(ensure(&home), Ok(Action::Unlocked));
        // The tool still reads it afterwards.
        assert_eq!(security_code(&home, &["show-keychain-info", file]), Some(0));
    }
}

#[test]
fn a_real_login_keychain_file_is_left_untouched() {
    let s = Scratch::new("reallogin");
    let home = s.dir("home");
    s.dir("home/Library/Keychains");
    let login = link_path(&home);
    fs::write(&login, b"a user's keychain").expect("file");
    let mtime = fs::metadata(&login)
        .expect("meta")
        .modified()
        .expect("mtime");
    assert_eq!(ensure(&home), Err(KeychainError::Occupied));
    assert_eq!(fs::read(&login).expect("read"), b"a user's keychain");
    assert_eq!(
        fs::metadata(&login)
            .expect("meta")
            .modified()
            .expect("mtime"),
        mtime
    );
    assert!(!keychain_path(&home).exists(), "nothing else made");
}

#[test]
fn a_login_link_elsewhere_is_left_untouched() {
    let s = Scratch::new("otherlink");
    let home = s.dir("home");
    s.dir("home/Library/Keychains");
    let target = s.path("elsewhere.keychain-db");
    fs::write(&target, b"x").expect("target");
    symlink(&target, link_path(&home)).expect("link");
    assert_eq!(ensure(&home), Err(KeychainError::Occupied));
    assert_eq!(fs::read_link(link_path(&home)).expect("target"), target);
    assert_eq!(fs::read(&target).expect("read"), b"x");
    assert!(!keychain_path(&home).exists(), "nothing else made");
}

#[test]
fn a_profile_file_that_does_not_open_is_left_untouched() {
    // `profile.keychain-db` without our link is taken for a half-made one; one the empty password
    // does not open is reported, not changed, and gets no link.
    let s = Scratch::new("nolink");
    let home = s.dir("home");
    s.dir("home/Library/Keychains");
    let file = keychain_path(&home);
    fs::write(&file, b"not a keychain").expect("file");
    assert!(matches!(ensure(&home), Err(KeychainError::Tool(Some(_)))));
    assert_eq!(fs::read(&file).expect("read"), b"not a keychain");
    assert!(
        fs::symlink_metadata(link_path(&home)).is_err(),
        "no link made"
    );
}

/// `show-keychain-info` of the profile's keychain, as the profile.
fn info(home: &Path) -> String {
    let file = keychain_path(home);
    security_out(
        Some(home),
        &["show-keychain-info", file.to_str().expect("utf8")],
    )
}

fn assert_finished(home: &Path) {
    assert_eq!(
        fs::read_link(link_path(home)).expect("our link"),
        Path::new(PROFILE_FILE)
    );
    let info = info(home);
    assert!(info.contains("no-timeout"), "{info:?}");
    assert!(!info.contains("lock-on-sleep"), "{info:?}");
}

#[test]
fn a_dangling_link_of_ours_is_healed() {
    let s = Scratch::new("dangling");
    let home = s.dir("home");
    s.dir("home/Library/Keychains");
    symlink(PROFILE_FILE, link_path(&home)).expect("link");
    assert_eq!(ensure(&home), Ok(Action::Created));
    assert!(keychain_path(&home).is_file());
    assert_finished(&home);
    assert_eq!(ensure(&home), Ok(Action::Unlocked));
}

#[test]
fn a_library_link_is_refused_and_nothing_is_made() {
    let s = Scratch::new("liblink");
    let home = s.dir("home");
    let other = s.dir("other");
    symlink(&other, home.join("Library")).expect("link");
    assert_eq!(ensure(&home), Err(KeychainError::Link));
    assert_eq!(fs::read_dir(&other).expect("read").count(), 0);
    assert_eq!(fs::read_dir(&home).expect("read").count(), 1);
}

#[test]
fn a_keychains_dir_link_is_refused() {
    let s = Scratch::new("kcdirlink");
    let home = s.dir("home");
    let other = s.dir("other");
    s.dir("home/Library");
    symlink(&other, home.join("Library").join("Keychains")).expect("link");
    assert_eq!(ensure(&home), Err(KeychainError::Link));
    assert_eq!(fs::read_dir(&other).expect("read").count(), 0);
}

#[test]
fn a_keychain_file_link_is_refused() {
    let s = Scratch::new("filelink");
    let home = s.dir("home");
    s.dir("home/Library/Keychains");
    let target = s.path("elsewhere.keychain-db");
    fs::write(&target, b"x").expect("target");
    // Our link is in place, but the keychain file itself is a link elsewhere.
    symlink(PROFILE_FILE, link_path(&home)).expect("link");
    symlink(&target, keychain_path(&home)).expect("link");
    assert_eq!(ensure(&home), Err(KeychainError::Link));
    assert_eq!(fs::read(&target).expect("read"), b"x");
}

#[test]
fn a_file_where_a_directory_must_be_is_refused() {
    let s = Scratch::new("notdir");
    let home = s.dir("home");
    fs::write(home.join("Library"), b"x").expect("file");
    assert_eq!(ensure(&home), Err(KeychainError::NotExpected));
}

#[test]
fn a_directory_where_the_keychain_must_be_is_refused() {
    let s = Scratch::new("filedir");
    let home = s.dir("home");
    s.dir("home/Library/Keychains");
    symlink(PROFILE_FILE, link_path(&home)).expect("link");
    s.dir("home/Library/Keychains/profile.keychain-db");
    assert_eq!(ensure(&home), Err(KeychainError::NotExpected));
}

#[test]
fn a_keychain_with_a_password_fails_to_unlock_and_is_reported() {
    let s = Scratch::new("pw");
    let home = s.dir("home");
    assert_eq!(ensure(&home), Ok(Action::Created));
    let file = keychain_path(&home);
    let file = file.to_str().expect("utf8");
    // The user sets a password: the empty one no longer opens it.
    assert_eq!(
        security_code(&home, &["set-keychain-password", "-o", "", "-p", "x", file]),
        Some(0)
    );
    assert_eq!(security_code(&home, &["lock-keychain", file]), Some(0));
    assert!(matches!(ensure(&home), Err(KeychainError::Tool(Some(_)))));
}

#[test]
fn a_run_stopped_after_create_is_completed_next_time() {
    // Stopped after `create-keychain`: the file with the default settings (a 5-minute lock), no
    // link; and locked since, as after the 5 minutes.
    let s = Scratch::new("aftercreate");
    let home = s.dir("home");
    s.dir("home/Library/Keychains");
    let file = keychain_path(&home);
    let file = file.to_str().expect("utf8");
    assert_eq!(
        security_code(&home, &["create-keychain", "-p", "", file]),
        Some(0)
    );
    let before = info(&home);
    assert!(before.contains("timeout=300s"), "the defaults: {before:?}");
    assert_eq!(security_code(&home, &["lock-keychain", file]), Some(0));
    assert_eq!(ensure(&home), Ok(Action::Completed));
    assert_finished(&home);
    assert_eq!(ensure(&home), Ok(Action::Unlocked));
}

#[test]
fn a_run_stopped_after_the_settings_is_linked_next_time() {
    let s = Scratch::new("aftersettings");
    let home = s.dir("home");
    s.dir("home/Library/Keychains");
    let file = keychain_path(&home);
    let file = file.to_str().expect("utf8");
    assert_eq!(
        security_code(&home, &["create-keychain", "-p", "", file]),
        Some(0)
    );
    assert_eq!(
        security_code(&home, &["set-keychain-settings", file]),
        Some(0)
    );
    assert_eq!(ensure(&home), Ok(Action::Completed));
    assert_finished(&home);
    assert_eq!(ensure(&home), Ok(Action::Unlocked));
}

#[test]
fn a_finished_keychain_keeps_the_users_settings() {
    let s = Scratch::new("usersettings");
    let home = s.dir("home");
    assert_eq!(ensure(&home), Ok(Action::Created));
    let file = keychain_path(&home);
    let file = file.to_str().expect("utf8");
    assert_eq!(
        security_code(&home, &["set-keychain-settings", "-l", "-t", "600", file]),
        Some(0)
    );
    assert_eq!(ensure(&home), Ok(Action::Unlocked));
    let info = info(&home);
    assert!(info.contains("timeout=600s"), "{info:?}");
    assert!(info.contains("lock-on-sleep"), "{info:?}");
}

#[test]
fn tabs_of_one_fresh_profile_opening_together_all_succeed() {
    for round in 0..4 {
        let s = Scratch::new(&format!("race{round}"));
        let home = s.dir("home");
        let results: Vec<_> = (0..4)
            .map(|_| {
                let home = home.clone();
                std::thread::spawn(move || ensure(&home))
            })
            .collect::<Vec<_>>()
            .into_iter()
            .map(|t| t.join().expect("no panic"))
            .collect();
        for r in &results {
            assert!(
                matches!(
                    r,
                    Ok(Action::Created | Action::Completed | Action::Unlocked)
                ),
                "{results:?}"
            );
        }
        assert_eq!(
            results
                .iter()
                .filter(|r| **r == Ok(Action::Created))
                .count(),
            1,
            "{results:?}"
        );
        // A tab that found the keychain made but not yet linked finished it (Completed); exactly
        // one made it (Created).
        assert_finished(&home);
        assert_eq!(ensure(&home), Ok(Action::Unlocked));
    }
}
