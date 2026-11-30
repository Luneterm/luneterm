//! Real files in a scratch directory made for each test (it must not exist before). Nothing of the
//! true home or the true config directory is read, linked or written, and no test prints a file.

use std::fs;

use super::blocks::{File as BlockFile, block, edit as block_edit};
use super::*;

struct Scratch(PathBuf);

impl Scratch {
    fn new(tag: &str) -> Scratch {
        let dir = std::env::temp_dir().join(format!("luneterm-home-{}-{tag}", std::process::id()));
        assert!(!dir.exists(), "{} already exists", dir.display());
        fs::create_dir_all(&dir).expect("scratch dir");
        // Canonical, so the lexical and the canonical compares agree where a test needs them to.
        Scratch(dir.canonicalize().expect("canonical scratch"))
    }

    fn path(&self, rel: &str) -> PathBuf {
        self.0.join(rel)
    }

    /// A directory under the scratch, made.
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
        // Directories a test made read-only or unreadable are made usable first.
        #[cfg(unix)]
        fix_modes(&self.0);
        let _ = fs::remove_dir_all(&self.0);
    }
}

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

fn id(text: &str) -> ProfileId {
    ProfileId::parse(text).expect("an id")
}

fn all_on() -> Share {
    Share {
        shell: true,
        powershell: true,
        git: true,
        cloud: false,
    }
}

/// Real paths for a scratch home, as `detect` gives them (the config directory is elsewhere).
fn real_of(s: &Scratch) -> RealPaths {
    let home = s.dir("real");
    RealPaths::detect(&s.path("cfg"), Some(home), None, None).expect("real paths")
}

fn outcome_of(list: &[(Target, Outcome)], rel: &str) -> Outcome {
    list.iter()
        .find(|(t, _)| t.rel.join("/") == rel)
        .unwrap_or_else(|| panic!("no target {rel}"))
        .1
}

/// `path` as an absolute path of this system: on Windows a Unix-looking one gets a drive.
fn p(path: &str) -> PathBuf {
    PathBuf::from(abs_text(path))
}

fn abs_text(path: &str) -> String {
    if cfg!(windows) {
        format!("C:{path}")
    } else {
        path.to_owned()
    }
}

const MARK: &str = "luneterm profile: shared from your home";

// ------------------------------------------------------------------------------------ detect

#[test]
fn the_real_home_is_what_it_is_given_and_the_config_is_xdg_or_dot_config() {
    let r = RealPaths::detect(p("/c").as_path(), Some(p("/Users/a")), None, None).expect("detect");
    assert_eq!(r.home, p("/Users/a"));
    assert_eq!(
        r.config,
        p("/Users/a/.config"),
        "not Library/Application Support"
    );
    assert_eq!(r.documents, None);
    assert!(!r.nested);
    let r = RealPaths::detect(
        p("/c").as_path(),
        Some(p("/Users/a")),
        Some(p("/x/cfg").into()),
        Some(p("/Users/a/Documents")),
    )
    .expect("detect");
    assert_eq!(r.config, p("/x/cfg"));
    assert_eq!(
        r.documents.as_deref(),
        Some(p("/Users/a/Documents").as_path())
    );
}

#[test]
fn a_home_that_is_missing_relative_or_has_a_control_character_is_refused() {
    let detect = |home: Option<&str>| {
        RealPaths::detect(p("/c").as_path(), home.map(PathBuf::from), None, None)
    };
    assert_eq!(detect(None), Err(HomeError::NoHome));
    for bad in [
        "",
        "relative/home",
        "~",
        "./x",
        "/a\nb",
        "/a\0b",
        "/a\u{7f}b",
    ] {
        assert_eq!(detect(Some(bad)), Err(HomeError::BadPath), "{bad:?}");
    }
    #[cfg(unix)]
    {
        use std::ffi::OsString;
        use std::os::unix::ffi::OsStringExt;
        let raw = PathBuf::from(OsString::from_vec(b"/a\xffb".to_vec()));
        assert_eq!(
            RealPaths::detect(p("/c").as_path(), Some(raw), None, None),
            Err(HomeError::BadPath)
        );
    }
    // The error names no path.
    assert!(!HomeError::BadPath.to_string().contains('/'));
}

#[test]
fn an_xdg_config_home_that_is_not_usable_falls_back_to_dot_config() {
    let config = |x: OsString| {
        RealPaths::detect(p("/c").as_path(), Some(p("/h")), Some(x), None)
            .expect("detect")
            .config
    };
    for bad in ["", "relative/cfg", &abs_text("/a\nb")] {
        assert_eq!(config(bad.into()), p("/h/.config"), "{bad:?}");
    }
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStringExt;
        assert_eq!(
            config(OsString::from_vec(b"/a\xffb".to_vec())),
            p("/h/.config")
        );
    }
    // Documents: an unusable one is none.
    let r = RealPaths::detect(
        p("/c").as_path(),
        Some(p("/h")),
        None,
        Some("relative".into()),
    )
    .expect("detect");
    assert_eq!(r.documents, None);
}

#[test]
fn a_home_inside_the_profiles_folder_is_nested_by_components_not_by_prefix() {
    let nested = |config: &str, home: &str| {
        RealPaths::detect(&p(config), Some(p(home)), None, None)
            .expect("detect")
            .nested
    };
    assert!(nested("/c", "/c/profiles/abcde/home"));
    assert!(nested("/c", "/c/profiles/abcde"));
    assert!(nested("/c/", "/c/profiles/abcde/home/x"));
    // A sibling whose name only starts the same way is not inside.
    assert!(!nested("/c", "/c/profiles-old/abcde/home"));
    assert!(!nested("/c", "/c/profilesabcde"));
    // The folder itself is no one's real home; it counts as inside, the cautious answer.
    assert!(nested("/c", "/c/profiles"));
    assert!(!nested("/c", "/c"));
    assert!(!nested("/c", "/home/a"));
    assert!(!nested("/c/profiles", "/c/profiles-x/home"));
}

#[cfg(unix)]
#[test]
fn a_home_reached_through_a_linked_config_directory_is_nested_by_the_canonical_compare() {
    let s = Scratch::new("detect-linked");
    let real_cfg = s.dir("dotfiles/luneterm");
    let home = s.dir("dotfiles/luneterm/profiles/abcde/home");
    std::os::unix::fs::symlink(&real_cfg, s.path("cfg")).expect("link");
    // The app's config directory is the link; the home is named by the real folder.
    let r = RealPaths::detect(&s.path("cfg"), Some(home.clone()), None, None).expect("detect");
    assert!(r.nested, "canonical forms agree");
    // The other way round: the home named through the link, the config directory the real one.
    let through = s.path("cfg/profiles/abcde/home");
    let r = RealPaths::detect(&real_cfg, Some(through), None, None).expect("detect");
    assert!(r.nested);
    // Neither: not nested.
    let other = s.dir("elsewhere/home");
    let r = RealPaths::detect(&s.path("cfg"), Some(other), None, None).expect("detect");
    assert!(!r.nested);
}

// ----------------------------------------------------------------------------------- prepare

#[test]
fn prepare_makes_the_chain_one_directory_at_a_time_and_is_repeatable() {
    let s = Scratch::new("prepare");
    let cfg = s.path("cfg");
    let home = prepare(&cfg, &id("p7k2m")).expect("prepare");
    assert_eq!(home, cfg.join("profiles/p7k2m/home"));
    assert!(home.is_dir());
    assert_eq!(prepare(&cfg, &id("p7k2m")).expect("again"), home);
    // A second profile shares `profiles`.
    prepare(&cfg, &id("q8n3p")).expect("second");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        for dir in [
            cfg.join("profiles"),
            cfg.join("profiles/p7k2m"),
            cfg.join("profiles/p7k2m/home"),
        ] {
            let mode = fs::metadata(&dir).expect("meta").permissions().mode() & 0o777;
            assert_eq!(mode, 0o700, "{}", dir.display());
        }
    }
}

#[test]
fn prepare_refuses_what_is_not_a_real_directory_and_names_no_path() {
    let s = Scratch::new("prepare-refuse");
    // A file where `profiles` should be.
    let cfg = s.dir("cfg1");
    s.file("cfg1/profiles", b"x");
    let err = prepare(&cfg, &id("p7k2m")).expect_err("a file");
    assert_eq!(err, HomeError::NotADirectory);
    assert!(!err.to_string().contains(s.0.to_str().expect("utf-8")));
    // A file where the config directory should be.
    let file = s.file("cfg-file", b"x");
    assert_eq!(prepare(&file, &id("p7k2m")), Err(HomeError::NotADirectory));
    // A config directory with a control character.
    assert_eq!(
        prepare(Path::new("/tmp/a\nb"), &id("p7k2m")),
        Err(HomeError::BadPath)
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::{PermissionsExt, symlink};
        // `profiles/<id>` as a link to a directory somewhere else.
        let cfg = s.dir("cfg2/profiles");
        // As `prepare` makes it (0700): `create_dir_all` follows the umask, and under 002 a
        // group-writable `profiles` is refused (Writable) before the link below is reached.
        fs::set_permissions(&cfg, fs::Permissions::from_mode(0o700)).expect("chmod");
        let outside = s.dir("outside");
        symlink(&outside, cfg.join("p7k2m")).expect("link");
        assert_eq!(prepare(&s.path("cfg2"), &id("p7k2m")), Err(HomeError::Link));
        assert!(
            outside.read_dir().expect("dir").next().is_none(),
            "nothing made through it"
        );
        // `profiles` itself as a link.
        let cfg = s.dir("cfg3");
        symlink(&outside, cfg.join("profiles")).expect("link");
        assert_eq!(prepare(&cfg, &id("p7k2m")), Err(HomeError::Link));
        assert!(outside.read_dir().expect("dir").next().is_none());
        // A home writable by the group.
        let cfg = s.path("cfg4");
        let home = prepare(&cfg, &id("p7k2m")).expect("prepare");
        fs::set_permissions(&home, fs::Permissions::from_mode(0o770)).expect("chmod");
        assert_eq!(prepare(&cfg, &id("p7k2m")), Err(HomeError::Writable));
        fs::set_permissions(&home, fs::Permissions::from_mode(0o700)).expect("chmod");
        assert!(prepare(&cfg, &id("p7k2m")).is_ok());
        // The config directory may itself be a link.
        let target = s.dir("dotfiles");
        symlink(&target, s.path("cfg5")).expect("link");
        assert!(prepare(&s.path("cfg5"), &id("p7k2m")).is_ok());
        assert!(target.join("profiles/p7k2m/home").is_dir());
    }
}

// ---------------------------------------------------------------------------------- reconcile

#[test]
fn reconcile_writes_a_block_where_an_item_is_on_and_none_where_it_is_off() {
    let s = Scratch::new("reconcile-basic");
    let real = real_of(&s);
    let home = s.dir("home");
    let list = reconcile(&home, all_on(), Some(&real), Os::Macos);
    // Every target of every item is visited.
    assert_eq!(list.len(), 7 + 1 + 1);
    for (t, outcome) in &list {
        assert_eq!(*outcome, Outcome::Written, "{:?}", t.rel);
    }
    let zshrc = fs::read_to_string(home.join(".zshrc")).expect("zshrc");
    assert!(zshrc.starts_with(&format!("# >>> {MARK} >>>\n")), "{zshrc}");
    assert!(zshrc.contains(real.home.to_str().expect("utf-8")));
    assert!(home.join(".config/fish/config.fish").is_file());
    assert!(
        home.join(".config/powershell/Microsoft.PowerShell_profile.ps1")
            .is_file()
    );
    assert!(
        fs::read_to_string(home.join(".gitconfig"))
            .expect("git")
            .contains("[include]")
    );
    // Twice: nothing changes.
    for (t, outcome) in reconcile(&home, all_on(), Some(&real), Os::Macos) {
        assert_eq!(outcome, Outcome::Unchanged, "{:?}", t.rel);
    }
    // An item off: its blocks go, the others stay.
    let off = Share {
        shell: false,
        ..all_on()
    };
    let list = reconcile(&home, off, Some(&real), Os::Macos);
    assert_eq!(outcome_of(&list, ".zshrc"), Outcome::Removed);
    assert_eq!(outcome_of(&list, ".gitconfig"), Outcome::Unchanged);
    assert!(!home.join(".zshrc").exists());
    assert!(home.join(".gitconfig").is_file());
    // A profile that shares nothing writes nothing.
    let s2 = Scratch::new("reconcile-none");
    let home2 = s2.dir("home");
    for (_, outcome) in reconcile(&home2, Share::default(), Some(&real), Os::Macos) {
        assert_eq!(outcome, Outcome::Unchanged);
    }
    assert!(home2.read_dir().expect("dir").next().is_none());
}

#[test]
fn on_then_off_leaves_a_file_that_existed_as_it_was_and_removes_one_that_did_not() {
    let s = Scratch::new("reconcile-roundtrip");
    let real = real_of(&s);
    let home = s.dir("home");
    let mine = b"alias a=b\r\nexport X=1\n# no final newline";
    s.file("home/.zshrc", mine);
    s.file("home/.gitconfig", b"[user]\n\tname = Me\n");
    reconcile(&home, all_on(), Some(&real), Os::Macos);
    assert_ne!(fs::read(home.join(".zshrc")).expect("zshrc"), mine);
    assert!(home.join(".zshenv").is_file());
    reconcile(&home, Share::default(), Some(&real), Os::Macos);
    assert_eq!(fs::read(home.join(".zshrc")).expect("zshrc"), mine);
    assert_eq!(
        fs::read(home.join(".gitconfig")).expect("git"),
        b"[user]\n\tname = Me\n"
    );
    assert!(
        !home.join(".zshenv").exists(),
        "a file that did not exist is gone"
    );
}

#[cfg(unix)]
#[test]
fn a_replaced_dotfile_becomes_0600() {
    use std::os::unix::fs::PermissionsExt;
    let s = Scratch::new("reconcile-mode");
    let real = real_of(&s);
    let home = s.dir("home");
    let file = s.file("home/.zshrc", b"export A=1\n");
    fs::set_permissions(&file, fs::Permissions::from_mode(0o644)).expect("chmod");
    reconcile(&home, all_on(), Some(&real), Os::Macos);
    let mode = fs::metadata(&file).expect("meta").permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);
}

#[test]
fn missing_parents_are_made_one_at_a_time_by_this_module_before_the_write() {
    let s = Scratch::new("reconcile-parents");
    let real = real_of(&s);
    let home = s.dir("home");
    MADE.with(|m| m.borrow_mut().clear());
    let share = Share {
        shell: true,
        ..Share::default()
    };
    let list = reconcile(&home, share, Some(&real), Os::Macos);
    assert_eq!(
        outcome_of(&list, ".config/fish/config.fish"),
        Outcome::Written
    );
    let made = MADE.with(|m| m.borrow().clone());
    assert_eq!(made, [home.join(".config"), home.join(".config/fish")]);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        for dir in [home.join(".config"), home.join(".config/fish")] {
            let mode = fs::metadata(&dir).expect("meta").permissions().mode() & 0o777;
            assert_eq!(mode, 0o700, "{}", dir.display());
        }
    }
    // Turning it off again does not make anything.
    MADE.with(|m| m.borrow_mut().clear());
    reconcile(&home, Share::default(), Some(&real), Os::Macos);
    assert!(MADE.with(|m| m.borrow().is_empty()));
    // An off item whose parents are missing: unchanged, and no directory is made.
    let s2 = Scratch::new("reconcile-parents-off");
    let home2 = s2.dir("home");
    let list = reconcile(&home2, Share::default(), Some(&real), Os::Macos);
    assert_eq!(
        outcome_of(&list, ".config/fish/config.fish"),
        Outcome::Unchanged
    );
    assert!(!home2.join(".config").exists());
}

#[test]
fn with_no_real_paths_or_a_nested_one_every_target_is_skipped_and_nothing_changes() {
    let s = Scratch::new("reconcile-skip");
    let home = s.dir("home");
    let existing = s.file("home/.zshrc", b"export A=1\n");
    let before = fs::read(&existing).expect("read");
    let real = real_of(&s);
    let nested = RealPaths {
        nested: true,
        ..real.clone()
    };
    for (real, why) in [(None, Why::BadPath), (Some(&nested), Why::Nested)] {
        for share in [all_on(), Share::default()] {
            let list = reconcile(&home, share, real, Os::Macos);
            assert_eq!(list.len(), 9);
            for (t, outcome) in list {
                assert_eq!(outcome, Outcome::Skipped(why), "{:?}", t.rel);
            }
        }
    }
    assert_eq!(fs::read(&existing).expect("read"), before);
    assert_eq!(
        fs::read_dir(&home).expect("dir").count(),
        1,
        "nothing was made"
    );
}

#[test]
fn damaged_markers_are_left_alone_and_reported() {
    let s = Scratch::new("reconcile-damaged");
    let real = real_of(&s);
    let home = s.dir("home");
    let text = format!("# >>> {MARK} >>>\nmy own lines\n");
    let file = s.file("home/.zshrc", text.as_bytes());
    for share in [all_on(), Share::default()] {
        let list = reconcile(&home, share, Some(&real), Os::Macos);
        assert_eq!(outcome_of(&list, ".zshrc"), Outcome::Skipped(Why::Damaged));
        assert_eq!(fs::read(&file).expect("read"), text.as_bytes());
    }
}

#[test]
fn a_file_over_1_mib_is_never_read_or_replaced() {
    let s = Scratch::new("reconcile-large");
    let real = real_of(&s);
    let home = s.dir("home");
    let big = vec![b'x'; (MAX_FILE_BYTES + 1) as usize];
    let file = s.file("home/.zshrc", &big);
    for share in [all_on(), Share::default()] {
        let list = reconcile(&home, share, Some(&real), Os::Macos);
        assert_eq!(outcome_of(&list, ".zshrc"), Outcome::Skipped(Why::TooLarge));
    }
    assert_eq!(fs::read(&file).expect("read"), big);
    // Exactly 1 MiB is read.
    let ok = vec![b'x'; MAX_FILE_BYTES as usize];
    fs::write(&file, &ok).expect("write");
    let list = reconcile(&home, all_on(), Some(&real), Os::Macos);
    assert_eq!(outcome_of(&list, ".zshrc"), Outcome::Written);
}

#[test]
fn a_directory_or_a_pipe_at_the_target_is_not_a_file() {
    let s = Scratch::new("reconcile-notafile");
    let real = real_of(&s);
    let home = s.dir("home");
    s.dir("home/.zshrc");
    let list = reconcile(&home, all_on(), Some(&real), Os::Macos);
    assert_eq!(outcome_of(&list, ".zshrc"), Outcome::Skipped(Why::NotAFile));
    assert!(home.join(".zshrc").is_dir());
    #[cfg(unix)]
    {
        let fifo = home.join(".zshenv");
        fs::remove_file(&fifo).expect("the block written above");
        let made = std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .expect("mkfifo");
        assert!(made.success());
        for share in [all_on(), Share::default()] {
            let list = reconcile(&home, share, Some(&real), Os::Macos);
            assert_eq!(
                outcome_of(&list, ".zshenv"),
                Outcome::Skipped(Why::NotAFile)
            );
        }
    }
}

#[cfg(unix)]
#[test]
fn a_link_at_the_target_or_in_the_path_is_never_followed_and_the_outside_stays_as_it_was() {
    use std::os::unix::fs::symlink;
    let s = Scratch::new("reconcile-links");
    let real = real_of(&s);
    let home = s.dir("home");
    // A target that is a link to a file outside the home.
    let outside_file = s.file("outside/zshrc", b"outside bytes\n");
    symlink(&outside_file, home.join(".zshrc")).expect("link");
    // A link to a file that is not there.
    symlink(s.path("outside/nothing"), home.join(".zshenv")).expect("dangling");
    // A parent that is a link to a directory outside.
    let outside_dir = s.dir("outside/dotconfig");
    let inner = s.file("outside/dotconfig/fish/config.fish", b"fish bytes\n");
    symlink(&outside_dir, home.join(".config")).expect("link");
    for share in [all_on(), Share::default()] {
        let list = reconcile(&home, share, Some(&real), Os::Macos);
        assert_eq!(outcome_of(&list, ".zshrc"), Outcome::Skipped(Why::Link));
        assert_eq!(outcome_of(&list, ".zshenv"), Outcome::Skipped(Why::Link));
        for rel in [
            ".config/fish/config.fish",
            ".config/powershell/Microsoft.PowerShell_profile.ps1",
        ] {
            assert_eq!(outcome_of(&list, rel), Outcome::Skipped(Why::Link), "{rel}");
        }
    }
    assert_eq!(fs::read(&outside_file).expect("read"), b"outside bytes\n");
    assert_eq!(fs::read(&inner).expect("read"), b"fish bytes\n");
    assert!(
        s.path("outside/dotconfig").read_dir().expect("dir").count() == 1,
        "nothing was made in the directory the link points at"
    );
    assert!(
        fs::symlink_metadata(home.join(".zshrc"))
            .expect("meta")
            .file_type()
            .is_symlink()
    );
}

#[test]
fn a_home_that_is_missing_is_never_made_here() {
    let s = Scratch::new("reconcile-nohome");
    let real = real_of(&s);
    let home = s.path("no-such-home");
    let list = reconcile(&home, all_on(), Some(&real), Os::Macos);
    for (t, outcome) in list {
        assert_eq!(
            outcome,
            Outcome::Skipped(Why::Io(io::ErrorKind::NotFound)),
            "{:?}",
            t.rel
        );
    }
    assert!(!home.exists());
}

#[test]
fn a_block_text_that_cannot_be_made_skips_only_its_target() {
    let s = Scratch::new("reconcile-badtext");
    let home = s.dir("home");
    // A real config directory with a control character: the fish, PowerShell and git blocks
    // name it, the shell blocks do not.
    let real = RealPaths {
        config: s.path("cfg\nx"),
        ..real_of(&s)
    };
    let list = reconcile(&home, all_on(), Some(&real), Os::Macos);
    assert_eq!(outcome_of(&list, ".zshrc"), Outcome::Written);
    assert_eq!(
        outcome_of(&list, ".config/fish/config.fish"),
        Outcome::Skipped(Why::BadPath)
    );
    assert_eq!(
        outcome_of(&list, ".gitconfig"),
        Outcome::Skipped(Why::BadPath)
    );
    assert!(!home.join(".gitconfig").exists());
}

// ------------------------------------------------------------------------------------- copy

#[test]
fn the_copy_takes_the_settings_files_and_nothing_else() {
    let s = Scratch::new("copy-basic");
    let from = s.dir("from");
    let to = s.dir("to");
    s.file("from/.zshrc", b"export A=1\n");
    s.file("from/.bash_profile", b"echo hi\n");
    s.file("from/.gitconfig", b"[user]\n\tname = Me\n");
    s.file("from/.config/fish/config.fish", b"set x 1\n");
    s.file(
        "from/.config/powershell/Microsoft.PowerShell_profile.ps1",
        b"$x = 1\n",
    );
    // Never a history, key or credential file, whatever the home holds.
    s.file("from/.zsh_history", b"secret history\n");
    s.file("from/.ssh/id_ed25519", b"key\n");
    s.file("from/.aws/credentials", b"aws\n");
    s.dir("from/.zprofile");
    let list = copy_settings_files(CopyFrom::Profile(&from), &to, Os::Macos);
    let written: Vec<_> = list
        .iter()
        .filter(|(_, o)| *o == Outcome::Written)
        .map(|(p, _)| p.to_str().expect("utf-8").replace('\\', "/"))
        .collect();
    assert_eq!(
        written,
        [
            ".zshrc",
            ".config/fish/config.fish",
            ".config/powershell/Microsoft.PowerShell_profile.ps1",
            ".bash_profile",
            ".gitconfig"
        ]
    );
    assert_eq!(fs::read(to.join(".zshrc")).expect("read"), b"export A=1\n");
    for never in [".zsh_history", ".ssh", ".aws"] {
        assert!(!to.join(never).exists(), "{never}");
    }
    // A directory where a file belongs is not a file; a missing source is nothing to do.
    let zprofile = list
        .iter()
        .find(|(p, _)| p == Path::new(".zprofile"))
        .expect("zprofile");
    assert_eq!(zprofile.1, Outcome::Skipped(Why::NotAFile));
    let login = list
        .iter()
        .find(|(p, _)| p == Path::new(".bash_login"))
        .expect("login");
    assert_eq!(login.1, Outcome::Unchanged);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(to.join(".zshrc"))
            .expect("meta")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600);
    }
}

#[test]
fn the_copy_takes_a_managed_block_out_and_never_replaces_a_file() {
    let s = Scratch::new("copy-block");
    let from = s.dir("from");
    let to = s.dir("to");
    let with_block = format!("{}export A=1\n", block("#", "shared line\n"));
    s.file("from/.zshrc", with_block.as_bytes());
    s.file("from/.zshenv", block("#", "only a block\n").as_bytes());
    s.file(
        "from/.zlogin",
        format!("# >>> {MARK} >>>\nbroken\n").as_bytes(),
    );
    s.file("to/.zprofile", b"mine\n");
    s.file("from/.zprofile", b"theirs\n");
    let list = copy_settings_files(CopyFrom::Profile(&from), &to, Os::Linux);
    let find = |n: &str| list.iter().find(|(p, _)| p == Path::new(n)).expect(n).1;
    assert_eq!(find(".zshrc"), Outcome::Written);
    assert_eq!(fs::read(to.join(".zshrc")).expect("read"), b"export A=1\n");
    assert_eq!(
        find(".zshenv"),
        Outcome::Unchanged,
        "nothing but a block: nothing to copy"
    );
    assert!(!to.join(".zshenv").exists());
    assert_eq!(find(".zlogin"), Outcome::Skipped(Why::Damaged));
    assert!(!to.join(".zlogin").exists());
    assert_eq!(find(".zprofile"), Outcome::Unchanged);
    assert_eq!(fs::read(to.join(".zprofile")).expect("read"), b"mine\n");
    // A second copy changes nothing.
    for (p, o) in copy_settings_files(CopyFrom::Profile(&from), &to, Os::Linux) {
        assert_ne!(o, Outcome::Written, "{}", p.display());
    }
}

const BOM: &[u8] = b"\xEF\xBB\xBF";

/// Every Unix target with a BOM-first file of its own (`<BOM>own <file>\n`).
fn bom_first_files(s: &Scratch, home_rel: &str) -> Vec<(&'static [&'static str], Vec<u8>)> {
    let mut files = Vec::new();
    for item in [Item::Shell, Item::Powershell, Item::Git] {
        for t in blocks::targets(item, Os::Linux) {
            let rel = t.rel.join("/");
            let bytes = [BOM, format!("own {rel}\n").as_bytes()].concat();
            s.file(&format!("{home_rel}/{rel}"), &bytes);
            files.push((t.rel, bytes));
        }
    }
    files
}

#[test]
fn reconcile_puts_the_block_where_each_files_reader_reads_a_bom() {
    // F12: a shell reads a BOM as the first bytes of the first line (a block after it would
    // make BEGIN a parse error), PowerShell, git and fish skip it (a block before it would
    // put it at the start of the user's first line).
    let s = Scratch::new("reconcile-bom");
    let real = real_of(&s);
    let home = s.dir("home");
    let files = bom_first_files(&s, "home");
    let on = reconcile(&home, all_on(), Some(&real), Os::Linux);
    for (rel, before) in &files {
        let joined = rel.join("/");
        assert_eq!(outcome_of(&on, &joined), Outcome::Written, "{joined}");
        let target = blocks::targets(Item::Shell, Os::Linux)
            .iter()
            .chain(blocks::targets(Item::Powershell, Os::Linux))
            .chain(blocks::targets(Item::Git, Os::Linux))
            .find(|t| t.rel == *rel)
            .expect("target");
        let text = blocks::block_text(target.file, &real.as_dirs(), Os::Linux).expect("text");
        let block = block(COMMENT_PREFIX, &text);
        let own = &before[BOM.len()..];
        let want = match target.file {
            BlockFile::Fish | BlockFile::Pwsh | BlockFile::Gitconfig => {
                [BOM, block.as_bytes(), own].concat()
            }
            _ => [block.as_bytes(), before.as_slice()].concat(),
        };
        let path = rel.iter().fold(home.clone(), |p, c| p.join(c));
        assert!(
            fs::read(&path).expect("read") == want,
            "{joined}: the block is not where its reader needs it"
        );
    }
    // Again: in line. Off: every file as it was.
    let again = reconcile(&home, all_on(), Some(&real), Os::Linux);
    assert!(again.iter().all(|(_, o)| *o == Outcome::Unchanged));
    reconcile(&home, Share::default(), Some(&real), Os::Linux);
    for (rel, before) in &files {
        let path = rel.iter().fold(home.clone(), |p, c| p.join(c));
        assert!(
            fs::read(&path).expect("read") == *before,
            "{}: not given back",
            rel.join("/")
        );
    }
}

#[test]
fn a_utf16_file_is_left_and_says_so() {
    // F14: a UTF-16 file gets no block, and the reason is its encoding, not its markers.
    let s = Scratch::new("reconcile-utf16");
    let real = real_of(&s);
    let home = s.dir("home");
    let utf16 = b"\xff\xfe[\x00u\x00]\x00\n\x00";
    s.file("home/.gitconfig", utf16);
    s.file("home/.zshrc", b"\xfe\xff\x00x\x00\n");
    let on = reconcile(&home, all_on(), Some(&real), Os::Linux);
    assert_eq!(outcome_of(&on, ".gitconfig"), Outcome::Skipped(Why::Utf16));
    assert_eq!(outcome_of(&on, ".zshrc"), Outcome::Skipped(Why::Utf16));
    assert_eq!(fs::read(home.join(".gitconfig")).expect("read"), utf16);
    let off = reconcile(&home, Share::default(), Some(&real), Os::Linux);
    assert_eq!(outcome_of(&off, ".gitconfig"), Outcome::Unchanged);
    assert_eq!(fs::read(home.join(".gitconfig")).expect("read"), utf16);
}

#[test]
fn the_copy_takes_the_block_out_of_a_bom_first_file_as_its_reader_reads_it() {
    // F12, the copy path: a profile whose BOM-first files carry blocks (written by `reconcile`)
    // copies each file as it was before the block, BOM first.
    let s = Scratch::new("copy-bom");
    let real = real_of(&s);
    let from = s.dir("from");
    let to = s.dir("to");
    let files = bom_first_files(&s, "from");
    reconcile(&from, all_on(), Some(&real), Os::Linux);
    // The bash files no block is written into are read as bash reads them: a BOM is text, so a
    // BOM + BEGIN line is not a marker.
    let plain = [BOM, b"echo plain\n"].concat();
    s.file("from/.bash_profile", &plain);
    let resaved = [BOM, block("#", "x\n").as_bytes(), b"echo login\n"].concat();
    s.file("from/.bash_login", &resaved);
    let list = copy_settings_files(CopyFrom::Profile(&from), &to, Os::Linux);
    let find = |n: &str| {
        list.iter()
            .find(|(p, _)| p == &n.split('/').collect::<PathBuf>())
            .expect(n)
            .1
    };
    for (rel, before) in &files {
        let joined = rel.join("/");
        assert_eq!(find(&joined), Outcome::Written, "{joined}");
        let path = rel.iter().fold(to.clone(), |p, c| p.join(c));
        assert!(
            fs::read(&path).expect("read") == *before,
            "{joined}: the copy is not the file without its block"
        );
    }
    assert_eq!(find(".bash_profile"), Outcome::Written);
    assert_eq!(fs::read(to.join(".bash_profile")).expect("read"), plain);
    assert_eq!(find(".bash_login"), Outcome::Skipped(Why::Damaged));
    assert!(!to.join(".bash_login").exists());
}

#[cfg(unix)]
#[test]
fn the_copy_reads_through_a_link_to_a_regular_file_and_writes_only_below_the_destination() {
    use std::os::unix::fs::symlink;
    let s = Scratch::new("copy-links");
    let from = s.dir("from");
    let to = s.dir("to");
    // The common case: a dotfile that is a link into a dotfiles repository.
    let repo = s.file("repo/zshrc", b"export FROM_REPO=1\n");
    symlink(&repo, from.join(".zshrc")).expect("link");
    // A link to a directory is not a file.
    symlink(s.dir("repo/dir"), from.join(".zshenv")).expect("link");
    // A link to nothing is nothing.
    symlink(s.path("repo/none"), from.join(".zprofile")).expect("link");
    // A link at the destination: left alone, and what it points at stays.
    let victim = s.file("victim/file", b"victim bytes\n");
    symlink(&victim, to.join(".zlogin")).expect("link");
    s.file("from/.zlogin", b"export LOGIN=1\n");
    // A destination parent that is a link: refused.
    let outside = s.dir("outside");
    symlink(&outside, to.join(".config")).expect("link");
    s.file("from/.config/fish/config.fish", b"set x 1\n");
    let list = copy_settings_files(CopyFrom::Profile(&from), &to, Os::Linux);
    let find = |n: &str| list.iter().find(|(p, _)| p == Path::new(n)).expect(n).1;
    assert_eq!(find(".zshrc"), Outcome::Written);
    let copied = to.join(".zshrc");
    assert!(
        !fs::symlink_metadata(&copied)
            .expect("meta")
            .file_type()
            .is_symlink()
    );
    assert_eq!(fs::read(&copied).expect("read"), b"export FROM_REPO=1\n");
    assert_eq!(find(".zshenv"), Outcome::Skipped(Why::NotAFile));
    assert_eq!(find(".zprofile"), Outcome::Unchanged);
    assert_eq!(find(".zlogin"), Outcome::Unchanged);
    assert_eq!(fs::read(&victim).expect("read"), b"victim bytes\n");
    assert_eq!(
        find(".config/fish/config.fish"),
        Outcome::Skipped(Why::Link)
    );
    assert!(outside.read_dir().expect("dir").next().is_none());
    assert_eq!(fs::read(&repo).expect("read"), b"export FROM_REPO=1\n");
}

#[test]
fn the_copy_leaves_a_file_over_1_mib_alone() {
    let s = Scratch::new("copy-large");
    let from = s.dir("from");
    let to = s.dir("to");
    s.file("from/.zshrc", &vec![b'x'; (MAX_FILE_BYTES + 1) as usize]);
    let list = copy_settings_files(CopyFrom::Profile(&from), &to, Os::Macos);
    let zshrc = list
        .iter()
        .find(|(p, _)| p == Path::new(".zshrc"))
        .expect("zshrc");
    assert_eq!(zshrc.1, Outcome::Skipped(Why::TooLarge));
    assert!(!to.join(".zshrc").exists());
}

#[test]
fn the_copy_list_on_windows_has_no_shell_files() {
    let s = Scratch::new("copy-windows-list");
    let list = copy_settings_files(CopyFrom::Profile(&s.dir("from")), &s.dir("to"), Os::Windows);
    let names: Vec<_> = list
        .iter()
        .map(|(p, _)| p.to_str().expect("utf-8").replace('\\', "/"))
        .collect();
    assert_eq!(
        names,
        [
            "Documents/PowerShell/Microsoft.PowerShell_profile.ps1",
            "Documents/WindowsPowerShell/Microsoft.PowerShell_profile.ps1",
            ".gitconfig"
        ]
    );
}

/// The real home's PowerShell and fish files are read where the sharing blocks read them: the
/// real config directory (`XDG_CONFIG_HOME`) and, on Windows, the real Documents folder (a
/// OneDrive redirect), both outside the real home here; the copies land at the profile-home paths.
#[test]
fn the_copy_from_the_real_home_reads_the_real_config_and_documents_folders() {
    let s = Scratch::new("copy-real-dirs");
    let home = s.dir("real");
    let to = s.dir("to");
    let xdg = s.dir("xdg");
    let docs = s.dir("OneDrive/Documents");
    s.file("real/.zshrc", b"zshrc\n");
    s.file("real/.gitconfig", b"[user]\n");
    s.file("xdg/fish/config.fish", b"fish\n");
    s.file(
        "xdg/powershell/Microsoft.PowerShell_profile.ps1",
        b"pwsh unix\n",
    );
    s.file(
        "OneDrive/Documents/PowerShell/Microsoft.PowerShell_profile.ps1",
        b"pwsh 7\n",
    );
    s.file(
        "OneDrive/Documents/WindowsPowerShell/Microsoft.PowerShell_profile.ps1",
        b"pwsh 5\n",
    );
    // Decoys at the fixed relative paths under the real home: never the ones copied.
    s.file("real/.config/fish/config.fish", b"decoy\n");
    s.file(
        "real/.config/powershell/Microsoft.PowerShell_profile.ps1",
        b"decoy\n",
    );
    s.file(
        "real/Documents/PowerShell/Microsoft.PowerShell_profile.ps1",
        b"decoy\n",
    );
    let real = RealPaths::detect(
        &s.path("cfg"),
        Some(home.clone()),
        Some(xdg.clone().into_os_string()),
        Some(docs.clone()),
    )
    .expect("real paths");
    let read = |rel: &str| fs::read(rel.split('/').fold(to.clone(), |p, c| p.join(c)));
    for (p, o) in copy_settings_files(CopyFrom::Real(&real), &to, Os::Linux) {
        assert_ne!(o, Outcome::Skipped(Why::BadPath), "{}", p.display());
    }
    assert_eq!(read(".zshrc").expect("zshrc"), b"zshrc\n");
    assert_eq!(read(".gitconfig").expect("gitconfig"), b"[user]\n");
    assert_eq!(read(".config/fish/config.fish").expect("fish"), b"fish\n");
    assert_eq!(
        read(".config/powershell/Microsoft.PowerShell_profile.ps1").expect("pwsh"),
        b"pwsh unix\n"
    );
    // Windows: from the Documents folder, into the profile home's own Documents.
    let to = s.dir("to-windows");
    let read = |rel: &str| fs::read(rel.split('/').fold(to.clone(), |p, c| p.join(c)));
    let list = copy_settings_files(CopyFrom::Real(&real), &to, Os::Windows);
    assert!(list.iter().all(|(_, o)| *o == Outcome::Written), "{list:?}");
    assert_eq!(
        read("Documents/PowerShell/Microsoft.PowerShell_profile.ps1").expect("pwsh 7"),
        b"pwsh 7\n"
    );
    assert_eq!(
        read("Documents/WindowsPowerShell/Microsoft.PowerShell_profile.ps1").expect("pwsh 5"),
        b"pwsh 5\n"
    );
    // No Documents folder known: the PowerShell files are unavailable, and say so.
    let real = RealPaths::detect(&s.path("cfg"), Some(home), None, None).expect("real paths");
    let to = s.dir("to-no-docs");
    let list = copy_settings_files(CopyFrom::Real(&real), &to, Os::Windows);
    let pwsh: Vec<_> = list
        .iter()
        .filter(|(p, _)| p.ends_with("Microsoft.PowerShell_profile.ps1"))
        .map(|(_, o)| *o)
        .collect();
    assert_eq!(
        pwsh,
        [
            Outcome::Skipped(Why::BadPath),
            Outcome::Skipped(Why::BadPath)
        ]
    );
    assert!(!to.join("Documents").exists());
}

#[test]
fn the_block_of_a_shared_file_is_what_the_editor_makes() {
    // A pin that `reconcile` writes exactly what `blocks::edit` says, with the same comment
    // prefix, so the copy's removal and the toggle's removal agree.
    let s = Scratch::new("reconcile-pin");
    let real = real_of(&s);
    let home = s.dir("home");
    reconcile(&home, all_on(), Some(&real), Os::Linux);
    let text = blocks::block_text(BlockFile::Bashrc, &real.as_dirs(), Os::Linux).expect("text");
    let want = block_edit(None, Some(&text), COMMENT_PREFIX, BlockFile::Bashrc.bom());
    assert_eq!(
        want,
        Edit::Write(fs::read(home.join(".bashrc")).expect("read"))
    );
}

/// 6.4a: what `prepare` + `reconcile` cost on the UI thread for a profile that is already in
/// line (the common spawn): every target present, every block current. Run in release:
/// `cargo test -p luneterm --release --lib --locked profile_prepare_cost -- --ignored --nocapture`.
#[test]
#[ignore = "a measurement; run in release with --nocapture"]
fn profile_prepare_cost() {
    use std::time::Instant;
    let s = Scratch::new("cost");
    let real = real_of(&s);
    let cfg = s.dir("cfg");
    let id = id("p7k2m");
    // Every target present, with some of the user's own text below the block.
    let first = prepare(&cfg, &id).expect("prepare");
    for (target, _) in reconcile(&first, all_on(), Some(&real), Os::HOST) {
        let path = target.rel.iter().fold(first.clone(), |p, c| p.join(c));
        if !path.exists() {
            s.file(
                path.strip_prefix(&s.0)
                    .expect("under")
                    .to_str()
                    .expect("utf-8"),
                b"",
            );
        }
    }
    reconcile(&first, all_on(), Some(&real), Os::HOST);
    let mut times = Vec::new();
    for _ in 0..50 {
        let t = Instant::now();
        let home = prepare(&cfg, &id).expect("prepare");
        let outcomes = reconcile(&home, all_on(), Some(&real), Os::HOST);
        times.push(t.elapsed());
        assert!(
            outcomes.iter().all(|(_, o)| *o == Outcome::Unchanged),
            "the blocks are current: nothing is written"
        );
    }
    times.sort();
    println!(
        "profile_prepare_cost: median {:?}, max {:?} over {} runs ({} targets)",
        times[times.len() / 2],
        times[times.len() - 1],
        times.len(),
        reconcile(&first, all_on(), Some(&real), Os::HOST).len()
    );
}
