//! A login keychain of the profile's own (macOS), so programs that store a login in the keychain
//! (Claude Code's OAuth token, `gh`, git's credential helper) work in a profile tab.
//!
//! Without one, `security` finds no keychain under the profile's `HOME` and the program's save
//! fails. The keychain is `<home>/Library/Keychains/profile.keychain-db`, made with an empty
//! password and no auto-lock, plus the relative link `login.keychain-db -> profile.keychain-db`
//! that makes it the default keychain of that `HOME`. It is not named `login.keychain-db` itself
//! because `security unlock-keychain` fails on a file of that name (exit 51, measured on macOS
//! 27.2); through the link, the empty password unlocks it. Luneterm handles no secret: the only
//! password it ever passes is the empty string. The user may set a password of their own
//! (`security set-keychain-password profile.keychain-db`); the unlock then fails, is reported on stderr
//! each time a profile tab opens, and is not retried within that open.
//!
//! **Boundary: this runs `/usr/bin/security` with `HOME` set to the profile's home and touches
//! nothing outside it.** Rules, all fail-closed:
//!
//!  - `<home>/Library` and `<home>/Library/Keychains` are `lstat`ed: absent, or a real directory.
//!    A link or another kind means nothing is created, unlocked or run (a link could lead to the
//!    real login keychain);
//!  - the one link Luneterm makes is `login.keychain-db -> profile.keychain-db`; it counts as
//!    ours only when it is a symlink whose `read_link` is exactly that. `login.keychain-db` in any
//!    other form (a real file, another link), or `profile.keychain-db` without our link, means
//!    nothing is touched: a user's keychain is never replaced or deleted;
//!  - the real user's keychain search list and default keychain are never touched (no
//!    `list-keychains -s`, no `default-keychain -s`): the tool sees only the profile's `HOME`;
//!  - the tool is run by its absolute path, no shell, arguments separate, stdio null;
//!  - a keychain that already exists keeps the lock settings the user gave it;
//!  - errors carry a kind only, never a path or the tool's output; nothing here panics.

use std::fmt;
use std::fs::{self, DirBuilder};
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// The tool, by absolute path (a `PATH` search could find another).
const SECURITY: &str = "/usr/bin/security";
/// `errSecDuplicateKeychain` as `security` exits with it: the keychain was made meanwhile.
const EXIT_DUPLICATE: i32 = 48;

/// What [`ensure`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    /// The keychain did not exist: made, with no auto-lock, and linked as the login keychain.
    Created,
    /// The keychain existed: unlocked with the empty password.
    Unlocked,
}

/// Why [`ensure`] did nothing, or not all.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeychainError {
    /// A link where a directory must be.
    Link,
    /// A file where a directory must be, or the reverse.
    NotExpected,
    /// `login.keychain-db` or `profile.keychain-db` is there in a form that is not ours.
    Occupied,
    /// A file-system call failed.
    Io(io::ErrorKind),
    /// `security` ran and exited with this code (`None`: a signal).
    Tool(Option<i32>),
}

impl fmt::Display for KeychainError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            KeychainError::Link => f.write_str("link"),
            KeychainError::NotExpected => f.write_str("not a directory or file"),
            KeychainError::Occupied => f.write_str("keychain files there are not ours"),
            KeychainError::Io(kind) => write!(f, "io {kind:?}"),
            KeychainError::Tool(Some(code)) => write!(f, "security exit {code}"),
            KeychainError::Tool(None) => f.write_str("security ended by a signal"),
        }
    }
}

/// The keychain file's name; the link `login.keychain-db` points at it (relative).
const PROFILE_FILE: &str = "profile.keychain-db";
/// The name macOS looks for as the default keychain of a `HOME`.
const LOGIN_LINK: &str = "login.keychain-db";

/// The keychain file of a profile home.
fn keychain_path(home: &Path) -> PathBuf {
    home.join("Library").join("Keychains").join(PROFILE_FILE)
}

/// The link of a profile home.
fn link_path(home: &Path) -> PathBuf {
    home.join("Library").join("Keychains").join(LOGIN_LINK)
}

/// What `symlink_metadata` says of `path`: `None` when it is absent.
fn lstat(path: &Path) -> Result<Option<fs::Metadata>, KeychainError> {
    match fs::symlink_metadata(path) {
        Ok(m) => Ok(Some(m)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(KeychainError::Io(e.kind())),
    }
}

/// `path` as a real directory, made (0700, one level) when absent.
fn ensure_dir(path: &Path) -> Result<(), KeychainError> {
    use std::os::unix::fs::DirBuilderExt;
    match lstat(path)? {
        Some(m) if m.file_type().is_symlink() => Err(KeychainError::Link),
        Some(m) if m.is_dir() => Ok(()),
        Some(_) => Err(KeychainError::NotExpected),
        None => {
            match DirBuilder::new().mode(0o700).create(path) {
                Ok(()) => {}
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(KeychainError::Io(e.kind())),
            }
            // Made by someone else in between: check it again.
            match lstat(path)? {
                Some(m) if m.file_type().is_symlink() => Err(KeychainError::Link),
                Some(m) if m.is_dir() => Ok(()),
                _ => Err(KeychainError::NotExpected),
            }
        }
    }
}

/// Runs `security <words> <paths>` with `HOME` = `home` and returns its exit code.
fn run(home: &Path, words: &[&str], paths: &[&Path]) -> Result<i32, KeychainError> {
    let mut cmd = Command::new(SECURITY);
    cmd.env("HOME", home)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    for word in words {
        cmd.arg(word);
    }
    for path in paths {
        cmd.arg(path);
    }
    let status = cmd.status().map_err(|e| KeychainError::Io(e.kind()))?;
    match status.code() {
        Some(code) => Ok(code),
        None => Err(KeychainError::Tool(None)),
    }
}

/// Whether `meta` (of `login.keychain-db`) is the link Luneterm makes.
fn is_our_link(meta: &fs::Metadata, path: &Path) -> bool {
    meta.file_type().is_symlink() && fs::read_link(path).is_ok_and(|t| t == Path::new(PROFILE_FILE))
}

/// Makes the profile's link and keychain when they are missing, unlocks it when it exists
/// with our link. `home` is the absolute profile home (as [`super::home::prepare`] returns it).
pub fn ensure(home: &Path) -> Result<Action, KeychainError> {
    let library = home.join("Library");
    let keychains = library.join("Keychains");
    let file = keychain_path(home);
    let link = link_path(home);
    // Look at everything before anything is made or run.
    for dir in [&library, &keychains] {
        match lstat(dir)? {
            Some(m) if m.file_type().is_symlink() => return Err(KeychainError::Link),
            Some(m) if !m.is_dir() => return Err(KeychainError::NotExpected),
            _ => {}
        }
    }
    let ours = match lstat(&link)? {
        Some(m) if is_our_link(&m, &link) => true,
        Some(_) => return Err(KeychainError::Occupied),
        None => false,
    };
    let exists = match lstat(&file)? {
        Some(m) if m.file_type().is_symlink() => return Err(KeychainError::Link),
        Some(m) if m.is_file() => true,
        Some(_) => return Err(KeychainError::NotExpected),
        None => false,
    };
    // The keychain without our link: someone's own file, not touched.
    if exists && !ours {
        return Err(KeychainError::Occupied);
    }
    // The link first, then the keychain: whatever stops this half way (the app quitting, a failed
    // step) leaves our link, which the next open completes; the other order would leave a keychain
    // without a link, which is indistinguishable from a user's own file.
    if !ours {
        ensure_dir(&library)?;
        ensure_dir(&keychains)?;
        make_link(&link)?;
    }
    if !exists {
        match run(home, &["create-keychain", "-p", ""], &[&file])? {
            0 => {
                // No timeout and no lock on sleep: the flags are the absence of `-t` and `-l`.
                return match run(home, &["set-keychain-settings"], &[&file])? {
                    0 => Ok(Action::Created),
                    code => Err(KeychainError::Tool(Some(code))),
                };
            }
            // Made by another tab of the profile meanwhile: unlock it below.
            EXIT_DUPLICATE => {}
            code => return Err(KeychainError::Tool(Some(code))),
        }
    }
    match run(home, &["unlock-keychain", "-p", ""], &[&file])? {
        0 => Ok(Action::Unlocked),
        code => Err(KeychainError::Tool(Some(code))),
    }
}

/// The relative link `login.keychain-db -> profile.keychain-db`. One that appeared meanwhile is
/// fine when it is ours (another tab of the profile ran first), `Occupied` when it is not.
fn make_link(link: &Path) -> Result<(), KeychainError> {
    match std::os::unix::fs::symlink(PROFILE_FILE, link) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => match lstat(link)? {
            Some(m) if is_our_link(&m, link) => Ok(()),
            _ => Err(KeychainError::Occupied),
        },
        Err(e) => Err(KeychainError::Io(e.kind())),
    }
}

/// [`ensure_in_background`] for the profile `id` under `config_dir`, whose home a spawn has just
/// made (`home::prepare` succeeded; this does not make it again).
pub fn ensure_for_profile(config_dir: &Path, id: &super::ProfileId) {
    if let Ok(config) = std::path::absolute(config_dir) {
        ensure_in_background(super::profile_dir(&config, id).join("home"));
    }
}

/// [`ensure`] on a thread of its own, so the UI thread never waits for the tool. A failure prints
/// one line to stderr and changes nothing else: the tab starts either way.
pub fn ensure_in_background(home: PathBuf) {
    let _ = std::thread::Builder::new()
        .name("profile-keychain".to_owned())
        .spawn(move || {
            if let Err(e) = ensure(&home) {
                eprintln!("luneterm: profile keychain: {e}");
            }
        });
}

#[cfg(test)]
mod tests;
