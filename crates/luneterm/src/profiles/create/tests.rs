//! The create flow over a scratch config directory and a scratch "real home". Nothing of the true
//! home or the true config directory is read or written, and no test prints a file.

use std::cell::Cell;
use std::fs;

use super::*;
use crate::profiles::MAX_PROFILES;
use crate::profiles::blocks::COMMENT_PREFIX;

struct Scratch(PathBuf);

impl Scratch {
    fn new(tag: &str) -> Scratch {
        let dir =
            std::env::temp_dir().join(format!("luneterm-create-{}-{tag}", std::process::id()));
        assert!(!dir.exists(), "{} already exists", dir.display());
        fs::create_dir_all(&dir).expect("scratch dir");
        Scratch(dir.canonicalize().expect("canonical scratch"))
    }

    fn path(&self, rel: &str) -> PathBuf {
        self.0.join(rel)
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
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn id(text: &str) -> ProfileId {
    ProfileId::parse(text).expect("an id")
}

/// The real paths for the scratch's `real` folder, with the config directory `cfg` beside it.
/// On Windows the real Documents folder is `real/Documents` (the app reads it from the system;
/// without one the PowerShell row is unavailable there).
fn real_of(s: &Scratch) -> RealPaths {
    let home = s.path("real");
    fs::create_dir_all(&home).expect("real home");
    let documents = cfg!(windows).then(|| home.join("Documents"));
    RealPaths::detect(&s.path("cfg"), Some(home), None, documents).expect("real paths")
}

fn draft(text: &str, name: &str, start: Start) -> Draft {
    Draft {
        id: id(text),
        name: name.to_owned(),
        color: ProfileColor::Teal,
        start,
        share: Share::recommended(),
        copy_from: Choice::Default,
        copy_open: false,
        failure: None,
    }
}

fn rel_path(base: &Path, rel: &[&str]) -> PathBuf {
    rel.iter().fold(base.to_path_buf(), |p, c| p.join(c))
}

/// What `create` does, with a counter of how often it saved and a copy of what it saved.
fn run(
    profiles: &mut Profiles,
    draft: &Draft,
    cfg: &Path,
    real: Option<&RealPaths>,
) -> (Result<Created, CreateFailure>, usize, Option<Profiles>) {
    let saves = Cell::new(0usize);
    let mut saved = None;
    let result = create(
        profiles,
        draft,
        &Env {
            config_dir: cfg,
            real,
            os: Os::HOST,
        },
        &mut |p| {
            saves.set(saves.get() + 1);
            saved = Some(p.clone());
        },
    );
    (result, saves.get(), saved)
}

fn has_block(path: &Path) -> bool {
    fs::read_to_string(path)
        .map(|t| t.contains(&blocks::begin(COMMENT_PREFIX)))
        .unwrap_or(false)
}

use crate::profiles::blocks;

#[test]
fn a_new_profile_has_a_home_a_list_entry_and_a_saved_file_and_shares_what_was_ticked() {
    let s = Scratch::new("share");
    let real = real_of(&s);
    let cfg = s.path("cfg");
    let mut profiles = Profiles::default();
    let d = draft("p7k2m", "  Work ", Start::Share);
    let (made, saves, saved) = run(&mut profiles, &d, &cfg, Some(&real));
    let made = made.expect("created");
    assert_eq!(made.id, id("p7k2m"));
    assert_eq!(saves, 1, "saved once");
    assert_eq!(saved.as_ref(), Some(&profiles));
    assert_eq!(profiles.list.len(), 1);
    let p = &profiles.list[0];
    assert_eq!(p.name, "Work", "trimmed");
    assert_eq!(p.color, ProfileColor::Teal);
    assert_eq!(p.share, Share::recommended());
    let home = home_dir(&cfg, &id("p7k2m"));
    assert!(home.is_dir());
    // The ticked PowerShell row wrote its block on every system; git (not ticked) did not.
    let pwsh = blocks::targets(blocks::Item::Powershell, Os::HOST)[0].rel;
    assert!(has_block(&rel_path(&home, pwsh)), "the PowerShell block");
    assert!(!home.join(".gitconfig").exists());
    assert!(made.copied.is_empty());
    #[cfg(unix)]
    assert!(has_block(&home.join(".zshrc")), "the shell block");
}

#[test]
fn an_empty_start_shares_nothing_and_writes_no_dotfile() {
    let s = Scratch::new("empty");
    let real = real_of(&s);
    let cfg = s.path("cfg");
    let mut profiles = Profiles::default();
    // Rows ticked in the dialog count only under the first choice.
    let d = draft("e5x3k", "Bare", Start::Empty);
    assert_eq!(d.share, Share::recommended());
    let (made, saves, _) = run(&mut profiles, &d, &cfg, Some(&real));
    assert!(made.is_ok());
    assert_eq!(saves, 1);
    assert_eq!(profiles.list[0].share, Share::default());
    let home = home_dir(&cfg, &id("e5x3k"));
    let entries: Vec<_> = fs::read_dir(&home)
        .expect("home")
        .flatten()
        .map(|e| e.file_name())
        .collect();
    // Windows has its Documents folders; no file of any kind.
    for e in &entries {
        assert!(home.join(e).is_dir(), "{e:?} is not a directory");
    }
}

#[test]
fn a_copy_start_copies_settings_files_shares_nothing_and_keeps_the_sources_bytes() {
    let s = Scratch::new("copy");
    let real = real_of(&s);
    let cfg = s.path("cfg");
    s.file("real/.gitconfig", b"[user]\n\tname = Real\n");
    let mut profiles = Profiles::default();
    let mut d = draft("c9t4d", "Clone", Start::Copy);
    d.copy_from = Choice::Default;
    let (made, saves, _) = run(&mut profiles, &d, &cfg, Some(&real));
    let made = made.expect("created");
    assert_eq!(saves, 1);
    assert_eq!(profiles.list[0].share, Share::default());
    let home = home_dir(&cfg, &id("c9t4d"));
    assert_eq!(
        fs::read(home.join(".gitconfig")).expect("copied"),
        b"[user]\n\tname = Real\n"
    );
    assert!(
        made.copied
            .iter()
            .any(|(p, o)| p.ends_with(".gitconfig") && *o == Outcome::Written)
    );
    assert!(
        made.outcomes
            .iter()
            .all(|(_, o)| !matches!(o, Outcome::Written)),
        "no block was written: nothing is shared"
    );
    // A second profile copies from the first.
    let mut d2 = draft("d2m8w", "Third", Start::Copy);
    d2.copy_from = Choice::Profile(id("c9t4d"));
    let (made2, _, _) = run(&mut profiles, &d2, &cfg, Some(&real));
    assert!(made2.is_ok());
    assert_eq!(
        fs::read(home_dir(&cfg, &id("d2m8w")).join(".gitconfig")).expect("copied"),
        b"[user]\n\tname = Real\n"
    );
}

#[test]
fn a_copy_from_a_profile_that_is_not_listed_copies_nothing() {
    let s = Scratch::new("copy-none");
    let real = real_of(&s);
    let cfg = s.path("cfg");
    s.file("real/.gitconfig", b"x");
    let mut profiles = Profiles::default();
    let mut d = draft("f3g7h", "Lone", Start::Copy);
    d.copy_from = Choice::Profile(id("zzzzz"));
    let (made, _, _) = run(&mut profiles, &d, &cfg, Some(&real));
    assert!(made.expect("created").copied.is_empty());
    // And "Default" with no real home is not a source either.
    let mut d = draft("h4j8k", "Lone2", Start::Copy);
    d.copy_from = Choice::Default;
    let (made, _, _) = run(&mut profiles, &d, &cfg, None);
    assert!(made.expect("created").copied.is_empty());
}

#[test]
fn a_home_that_cannot_be_made_takes_the_profile_out_again_and_saves_nothing() {
    let s = Scratch::new("no-home");
    let real = real_of(&s);
    let cfg = s.path("cfg");
    // A file where `profiles` must be a directory.
    s.file("cfg/profiles", b"in the way");
    let mut profiles = Profiles::default();
    let (made, saves, saved) = run(
        &mut profiles,
        &draft("m6n2p", "Work", Start::Share),
        &cfg,
        Some(&real),
    );
    assert_eq!(made, Err(CreateFailure::Home));
    assert_eq!(saves, 0);
    assert_eq!(saved, None);
    assert!(profiles.list.is_empty());
    assert_eq!(
        fs::read(cfg.join("profiles")).expect("untouched"),
        b"in the way"
    );
}

#[test]
fn a_name_that_cannot_be_used_creates_nothing_on_disk() {
    let s = Scratch::new("bad-name");
    let cfg = s.path("cfg");
    let mut profiles = Profiles::default();
    let first = draft("q4r7s", "Work", Start::Empty);
    assert!(run(&mut profiles, &first, &cfg, None).0.is_ok());
    for (name, why) in [
        ("", NameError::Empty),
        ("   ", NameError::Empty),
        ("default", NameError::Reserved),
        ("work", NameError::Taken),
        (&"x".repeat(33), NameError::TooLong),
        ("a\nb", NameError::Control),
    ] {
        let other = draft("t3v8w", name, Start::Empty);
        let (made, saves, _) = run(&mut profiles, &other, &cfg, None);
        assert_eq!(made, Err(CreateFailure::Name(why)), "{name:?}");
        assert_eq!(saves, 0);
        assert_eq!(profiles.list.len(), 1);
        assert!(!profile_dir(&cfg, &id("t3v8w")).exists(), "{name:?}");
    }
}

#[test]
fn the_thirty_third_profile_is_refused_and_leaves_no_folder() {
    let s = Scratch::new("too-many");
    let cfg = s.path("cfg");
    let mut profiles = Profiles::default();
    for i in 0..MAX_PROFILES {
        let pid = id(&format!("pf{i:03}"));
        profiles
            .create(pid, &format!("P{i}"), ProfileColor::Blue, Share::default())
            .expect("fill");
    }
    let (made, saves, _) = run(
        &mut profiles,
        &draft("w9x2y", "One more", Start::Empty),
        &cfg,
        None,
    );
    assert_eq!(made, Err(CreateFailure::TooMany));
    assert_eq!(saves, 0);
    assert_eq!(profiles.list.len(), MAX_PROFILES);
    assert!(!profile_dir(&cfg, &id("w9x2y")).exists());
}

#[test]
fn opening_and_cancelling_the_dialog_leaves_no_trace() {
    let s = Scratch::new("cancel");
    let cfg = s.path("cfg");
    fs::create_dir_all(&cfg).expect("cfg");
    let profiles = Profiles::default();
    let reserved = reserve_id(&cfg, &profiles).expect("an id");
    let d = Draft::new(reserved.clone(), &profiles, &[]);
    assert!(profiles.list.is_empty());
    assert!(!profile_dir(&cfg, &reserved).exists());
    assert_eq!(
        fs::read_dir(&cfg).expect("cfg").count(),
        0,
        "no directory, no file"
    );
    assert_eq!(d.name, "");
    assert_eq!(d.start, Start::Share);
}

#[test]
fn the_reserved_id_is_free_in_the_list_and_on_disk() {
    let s = Scratch::new("reserve");
    let cfg = s.path("cfg");
    let mut profiles = Profiles::default();
    for _ in 0..20 {
        let got = reserve_id(&cfg, &profiles).expect("an id");
        assert!(ProfileId::parse(got.as_str()).is_some());
        assert!(profiles.get(&got).is_none());
        assert!(!profile_dir(&cfg, &got).exists());
        profiles
            .create(
                got,
                &format!("P{}", profiles.list.len()),
                ProfileColor::Blue,
                Share::default(),
            )
            .expect("listed");
    }
}

#[test]
fn a_new_draft_takes_the_first_colour_no_profile_has() {
    let mut profiles = Profiles::default();
    let d = Draft::new(id("aaaaa"), &profiles, &[]);
    assert_eq!(d.color, ProfileColor::Blue);
    profiles
        .create(id("bbbbb"), "One", ProfileColor::Blue, Share::default())
        .expect("one");
    profiles
        .create(id("ccccc"), "Two", ProfileColor::Teal, Share::default())
        .expect("two");
    assert_eq!(
        Draft::new(id("ddddd"), &profiles, &[]).color,
        ProfileColor::Green
    );
    // The first source is the one the copy list starts at.
    let d = Draft::new(id("eeeee"), &profiles, &[Choice::Profile(id("bbbbb"))]);
    assert_eq!(d.copy_from, Choice::Profile(id("bbbbb")));
}

#[test]
fn copy_offers_default_only_when_the_real_home_is_known() {
    let s = Scratch::new("sources");
    let real = real_of(&s);
    let mut profiles = Profiles::default();
    assert_eq!(copy_sources(&profiles, Some(&real)), [Choice::Default]);
    assert!(copy_sources(&profiles, None).is_empty());
    profiles
        .create(id("kkkkk"), "One", ProfileColor::Blue, Share::default())
        .expect("one");
    assert_eq!(
        copy_sources(&profiles, Some(&real)),
        [Choice::Default, Choice::Profile(id("kkkkk"))]
    );
    assert_eq!(
        copy_sources(&profiles, None),
        [Choice::Profile(id("kkkkk"))]
    );
}

#[test]
fn the_real_home_is_shown_as_a_tilde() {
    let home = std::env::temp_dir().join("luneterm-create-tilde-home");
    let sep = std::path::MAIN_SEPARATOR;
    assert_eq!(tilde(&home, Some(&home)), "~");
    assert_eq!(
        tilde(&home.join(".luneterm").join("profiles"), Some(&home)),
        format!("~{sep}.luneterm{sep}profiles")
    );
    let elsewhere = std::env::temp_dir().join("luneterm-create-tilde-other");
    assert_eq!(
        tilde(&elsewhere, Some(&home)),
        elsewhere.display().to_string()
    );
    assert_eq!(
        tilde(&elsewhere, None),
        elsewhere.display().to_string(),
        "no real home: the path as it is"
    );
    // A sibling folder that only shares the text prefix is not inside the home.
    let sibling = std::env::temp_dir().join("luneterm-create-tilde-home-old");
    assert_eq!(tilde(&sibling, Some(&home)), sibling.display().to_string());
}

#[test]
fn the_mark_letter_is_the_first_letter_or_digit_in_upper_case() {
    use crate::profiles::mark_letter;
    assert_eq!(mark_letter("work"), Some('W'));
    assert_eq!(mark_letter("  \u{201c}ops\u{201d}"), Some('O'));
    assert_eq!(mark_letter("3d"), Some('3'));
    assert_eq!(mark_letter("\u{e9}cole"), Some('\u{c9}'));
    assert_eq!(mark_letter("!!!"), None);
    assert_eq!(mark_letter(""), None);
}
