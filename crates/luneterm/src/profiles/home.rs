//! The profile's home on disk (plan "profiles", D1, D18, D20, D23): where the real home is,
//! making the profile's home folder, writing and removing the managed blocks in its dotfiles, and
//! the one-time copy of settings files.
//!
//! **Boundary: this is the only code that creates a profile home and writes into it, and it reads
//! the user's real dotfiles for the copy.** The rules, all fail-closed:
//!
//!  - [`RealPaths`] says what the real home is once ([`RealPaths::from_env`]); a Luneterm started
//!    from a profile tab (`nested`) never writes a block, because a block that sources the home
//!    it lives in would load itself without end;
//!  - [`prepare`] creates `<config>/profiles/<id>/home` one directory at a time (never through
//!    `create_dir_all`) and checks each: a real directory, on Unix owned by the user and not
//!    writable by group or others, never a link;
//!  - [`reconcile`] reads, replaces or removes only a regular file reachable from the home through
//!    real directories (each component is `lstat`ed, a link anywhere is a [`Why::Link`]), owned by
//!    the user, of at most 1 MiB; nothing outside the home is ever opened for writing; a file is
//!    replaced by a new 0600 file renamed over it ([`persist::write_atomic`]), so a link is never
//!    written through;
//!  - [`copy_settings_files`] reads a regular file (the source may be a link to one) and writes
//!    only where nothing is yet;
//!  - no error carries a path and nothing prints a file's content.
//!
//! The mode of a replaced dotfile becomes 0600 and its ACLs and extended attributes are lost.
//! That is accepted: the file is in a home Luneterm made 0700, 0600 is only narrower, and copying
//! the mode back after the rename would be a path `chmod` that follows a link.

use std::ffi::OsString;
use std::fmt;
use std::fs::{self, DirBuilder, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use super::blocks::{self, Bom, COMMENT_PREFIX, Dirs, Edit, Item, Target};
use super::{ProfileId, Share, profile_dir};
use crate::persist;
use crate::shell_integration::FileKind;
use crate::spawn::Os;

/// The largest dotfile that is read, replaced or copied.
pub const MAX_FILE_BYTES: u64 = 1 << 20;

/// Why a home cannot be made or found. Names a kind, never a path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HomeError {
    /// The system has no home directory.
    NoHome,
    /// A path is relative, not UTF-8, or has a control character.
    BadPath,
    NotADirectory,
    /// A link (or, on Windows, a junction) where a real directory must be.
    Link,
    NotOwned,
    /// Writable by group or others.
    Writable,
    Io(io::ErrorKind),
}

impl fmt::Display for HomeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            HomeError::NoHome => f.write_str("no home directory"),
            HomeError::BadPath => f.write_str("a path is not usable"),
            HomeError::NotADirectory => f.write_str("not a directory"),
            HomeError::Link => f.write_str("a link where a directory must be"),
            HomeError::NotOwned => f.write_str("not owned by this user"),
            HomeError::Writable => f.write_str("writable by others"),
            HomeError::Io(kind) => write!(f, "{kind:?}"),
        }
    }
}

impl std::error::Error for HomeError {}

// ----------------------------------------------------------------------------------- RealPaths

/// What "the real home" is (D23), found once at start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RealPaths {
    /// `dirs::home_dir()`: absolute, UTF-8, no control character.
    pub home: PathBuf,
    /// `XDG_CONFIG_HOME` when it is usable, else `<home>/.config`, on every system.
    pub config: PathBuf,
    /// The real Documents folder (Windows only).
    pub documents: Option<PathBuf>,
    /// The real home lies inside `<config_dir>/profiles`: Luneterm was started from a profile
    /// tab, and no block is written or changed.
    pub nested: bool,
}

/// `path` when it is absolute, UTF-8 and free of control characters.
fn clean_absolute(path: PathBuf) -> Option<PathBuf> {
    (path.is_absolute() && blocks::text_of(&path).is_ok()).then_some(path)
}

impl RealPaths {
    /// Pure: the home, the `XDG_CONFIG_HOME` and the Documents folder are given. `config_dir` is
    /// the app's own configuration directory (where `profiles/` is).
    pub fn detect(
        config_dir: &Path,
        home: Option<PathBuf>,
        xdg_config: Option<OsString>,
        documents: Option<PathBuf>,
    ) -> Result<RealPaths, HomeError> {
        let home = home.ok_or(HomeError::NoHome)?;
        let home = clean_absolute(home).ok_or(HomeError::BadPath)?;
        let config = xdg_config
            .and_then(|x| clean_absolute(PathBuf::from(x)))
            .unwrap_or_else(|| home.join(".config"));
        let documents = documents.and_then(clean_absolute);
        let nested = lies_inside_profiles(&home, config_dir);
        Ok(RealPaths {
            home,
            config,
            documents,
            nested,
        })
    }

    /// From this process: `dirs::home_dir()`, `XDG_CONFIG_HOME` and, on Windows only, the
    /// Documents folder.
    pub fn from_env(config_dir: &Path) -> Result<RealPaths, HomeError> {
        #[cfg(windows)]
        let documents = dirs::document_dir();
        #[cfg(not(windows))]
        let documents = None;
        RealPaths::detect(
            config_dir,
            dirs::home_dir(),
            std::env::var_os("XDG_CONFIG_HOME"),
            documents,
        )
    }

    /// The directories as the block texts take them.
    pub fn as_dirs(&self) -> Dirs<'_> {
        Dirs {
            home: &self.home,
            config: &self.config,
            documents: self.documents.as_deref(),
        }
    }
}

/// Whether `home` is inside `<config_dir>/profiles`: by components (so `profiles-old` is not),
/// lexically, and also between the canonical forms when both exist.
fn lies_inside_profiles(home: &Path, config_dir: &Path) -> bool {
    let config = std::path::absolute(config_dir).unwrap_or_else(|_| config_dir.to_path_buf());
    if home.starts_with(config.join("profiles")) {
        return true;
    }
    match (home.canonicalize(), config.canonicalize()) {
        (Ok(home), Ok(config)) => home.starts_with(config.join("profiles")),
        _ => false,
    }
}

// --------------------------------------------------------------------------------- the lstat

/// What `lstat` says of a path.
#[derive(Debug, Clone, Copy)]
struct Stat {
    kind: FileKind,
    /// Owned by the effective user (always true on Windows).
    owned: bool,
    len: u64,
}

#[cfg(unix)]
fn lstat(path: &Path) -> io::Result<Stat> {
    let f = crate::shell_integration::lstat_facts(path)?;
    Ok(Stat {
        kind: f.kind,
        owned: f.uid == crate::shell_integration::euid(),
        len: f.len,
    })
}

#[cfg(windows)]
fn lstat(path: &Path) -> io::Result<Stat> {
    use std::os::windows::fs::MetadataExt;

    // A junction or any other reparse point is a link too.
    const REPARSE_POINT: u32 = 0x400;
    let m = fs::symlink_metadata(path)?;
    let t = m.file_type();
    let kind = if t.is_symlink() || m.file_attributes() & REPARSE_POINT != 0 {
        FileKind::Symlink
    } else if t.is_dir() {
        FileKind::Dir
    } else if t.is_file() {
        FileKind::File
    } else {
        FileKind::Other
    };
    Ok(Stat {
        kind,
        owned: true,
        len: m.len(),
    })
}

/// A new directory, 0700 on Unix, one level only (never the parents).
fn make_dir(path: &Path) -> io::Result<()> {
    #[cfg_attr(not(unix), allow(unused_mut))]
    let mut builder = DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    match builder.create(path) {
        Err(e) if e.kind() != io::ErrorKind::AlreadyExists => Err(e),
        _ => Ok(()),
    }
}

// ---------------------------------------------------------------------------------- prepare

/// One directory of the chain: made if it is absent, then checked.
fn ensure_dir(path: &Path) -> Result<(), HomeError> {
    let kind = |e: io::Error| HomeError::Io(e.kind());
    #[cfg(unix)]
    {
        use crate::shell_integration::{Unsafe, check_dir, euid, lstat_facts};
        match lstat_facts(path) {
            Ok(_) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => make_dir(path).map_err(kind)?,
            Err(e) => return Err(kind(e)),
        }
        let facts = lstat_facts(path).map_err(kind)?;
        if facts.kind == FileKind::Symlink {
            return Err(HomeError::Link);
        }
        check_dir(&facts, euid()).map_err(|u| match u {
            Unsafe::NotADirectory | Unsafe::NotAFile => HomeError::NotADirectory,
            Unsafe::NotOwned => HomeError::NotOwned,
            Unsafe::Writable => HomeError::Writable,
        })
    }
    #[cfg(not(unix))]
    {
        match lstat(path) {
            Ok(_) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => make_dir(path).map_err(kind)?,
            Err(e) => return Err(kind(e)),
        }
        match lstat(path).map_err(kind)?.kind {
            FileKind::Dir => Ok(()),
            FileKind::Symlink => Err(HomeError::Link),
            _ => Err(HomeError::NotADirectory),
        }
    }
}

/// Makes `<config_dir>/profiles/<id>/home` and returns it. Each of `profiles`, `<id>` and `home`
/// is created on its own and checked ([`ensure_dir`]); the config directory itself may be a link
/// (a dotfile manager's) and is made when it is missing. On Windows `Documents\PowerShell` and
/// `Documents\WindowsPowerShell` are made too, so `$PROFILE` resolves.
pub fn prepare(config_dir: &Path, id: &ProfileId) -> Result<PathBuf, HomeError> {
    let config = std::path::absolute(config_dir).map_err(|_| HomeError::BadPath)?;
    blocks::text_of(&config).map_err(|_| HomeError::BadPath)?;
    match fs::metadata(&config) {
        Ok(m) if m.is_dir() => {}
        Ok(_) => return Err(HomeError::NotADirectory),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            persist::create_dir(&config).map_err(|e| HomeError::Io(e.kind()))?;
        }
        Err(e) => return Err(HomeError::Io(e.kind())),
    }
    ensure_dir(&config.join("profiles"))?;
    let dir = profile_dir(&config, id);
    ensure_dir(&dir)?;
    let home = dir.join("home");
    ensure_dir(&home)?;
    #[cfg(windows)]
    for name in ["PowerShell", "WindowsPowerShell"] {
        ensure_dir(&home.join("Documents"))?;
        ensure_dir(&home.join("Documents").join(name))?;
    }
    Ok(home)
}

// ---------------------------------------------------------------------------------- reconcile

/// What happened to one target.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Unchanged,
    Written,
    Removed,
    Skipped(Why),
}

/// Why a target was left alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Why {
    /// A link (or junction) in the path or at the target.
    Link,
    /// A directory, a pipe or a device where a file or a directory must be.
    NotAFile,
    NotOwned,
    /// Over 1 MiB.
    TooLarge,
    /// The markers are not one BEGIN followed by one END.
    Damaged,
    /// A block was wanted in a file saved as UTF-16 (a UTF-16 BOM first).
    Utf16,
    /// There are no usable real paths, or the one this block needs has none.
    BadPath,
    /// Luneterm was started from a profile tab (D23).
    Nested,
    Io(io::ErrorKind),
}

/// What the path components down to `dirs` are.
enum Parents {
    /// Every one is a real directory.
    Present,
    /// Some are not there yet (and none is anything else).
    Missing,
}

/// `lstat`s `home` and each of `dirs` under it: a link or a non-directory gives `Err`.
fn check_parents(home: &Path, dirs: &[&str]) -> Result<Parents, Why> {
    let mut path = home.to_path_buf();
    for (n, part) in std::iter::once(None)
        .chain(dirs.iter().map(Some))
        .enumerate()
    {
        if let Some(part) = part {
            path.push(part);
        }
        match lstat(&path) {
            Ok(s) => match s.kind {
                FileKind::Dir => {}
                FileKind::Symlink => return Err(Why::Link),
                _ => return Err(Why::NotAFile),
            },
            // The home itself is `prepare`'s: never made here.
            Err(e) if e.kind() == io::ErrorKind::NotFound && n > 0 => return Ok(Parents::Missing),
            Err(e) => return Err(Why::Io(e.kind())),
        }
    }
    Ok(Parents::Present)
}

#[cfg(test)]
thread_local! {
    /// The directories [`make_parents`] made, in order (a test reads them).
    static MADE: std::cell::RefCell<Vec<PathBuf>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// Makes the missing directories of `dirs` under `home`, one at a time, each `lstat`ed again
/// after it is made. Only called when a file is to be written.
fn make_parents(home: &Path, dirs: &[&str]) -> Result<(), Why> {
    let mut path = home.to_path_buf();
    for part in dirs {
        path.push(part);
        match lstat(&path) {
            Ok(_) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                make_dir(&path).map_err(|e| Why::Io(e.kind()))?;
                #[cfg(test)]
                MADE.with(|m| m.borrow_mut().push(path.clone()));
            }
            Err(e) => return Err(Why::Io(e.kind())),
        }
        match lstat(&path) {
            Ok(s) if s.kind == FileKind::Dir => {}
            Ok(s) if s.kind == FileKind::Symlink => return Err(Why::Link),
            Ok(_) => return Err(Why::NotAFile),
            Err(e) => return Err(Why::Io(e.kind())),
        }
    }
    Ok(())
}

/// Reads at most [`MAX_FILE_BYTES`] of `file`, without following a link at the last component
/// (Unix: `O_NOFOLLOW`, and `O_NONBLOCK` so a pipe swapped in cannot block).
fn read_limited(path: &Path, follow: bool) -> Result<Vec<u8>, Why> {
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    if !follow {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(not(unix))]
    let _ = follow;
    let file: File = options.open(path).map_err(|e| Why::Io(e.kind()))?;
    let meta = file.metadata().map_err(|e| Why::Io(e.kind()))?;
    if !meta.is_file() {
        return Err(Why::NotAFile);
    }
    let mut data = Vec::new();
    file.take(MAX_FILE_BYTES + 1)
        .read_to_end(&mut data)
        .map_err(|e| Why::Io(e.kind()))?;
    if data.len() as u64 > MAX_FILE_BYTES {
        return Err(Why::TooLarge);
    }
    Ok(data)
}

/// The target as it is: `None` when absent; a regular file owned by the user and within the
/// limit is read; anything else is a reason to leave it.
fn read_target(path: &Path) -> Result<Option<Vec<u8>>, Why> {
    let stat = match lstat(path) {
        Ok(s) => s,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(Why::Io(e.kind())),
    };
    match stat.kind {
        FileKind::File => {}
        FileKind::Symlink => return Err(Why::Link),
        FileKind::Dir | FileKind::Other => return Err(Why::NotAFile),
    }
    if !stat.owned {
        return Err(Why::NotOwned);
    }
    if stat.len > MAX_FILE_BYTES {
        return Err(Why::TooLarge);
    }
    read_limited(path, false).map(Some)
}

/// Writes `bytes` as the file `rel` under `home`. The parents were checked, or are made here one
/// by one.
fn put(home: &Path, rel: &[&str], parents: &Parents, bytes: &[u8]) -> Result<(), Why> {
    let (name, dirs) = rel.split_last().ok_or(Why::BadPath)?;
    if matches!(parents, Parents::Missing) {
        make_parents(home, dirs)?;
    }
    let dir = dirs.iter().fold(home.to_path_buf(), |p, c| p.join(c));
    // `write_atomic` makes `dir` too, and recursively (`persist::create_dir`). That is a no-op
    // here, because every parent exists and was checked or made above, one at a time: the
    // parents are never left to it.
    persist::write_atomic(&dir, name, bytes).map_err(|e| Why::Io(e.kind()))
}

/// Applies `want` (the text of the block, or none) to the file `rel` under `home`, whose reader
/// takes a UTF-8 BOM as `bom` says.
fn apply(home: &Path, rel: &[&str], want: Option<&str>, bom: Bom) -> Outcome {
    let Some((name, dirs)) = rel.split_last() else {
        return Outcome::Skipped(Why::BadPath);
    };
    let parents = match check_parents(home, dirs) {
        Ok(p) => p,
        Err(why) => return Outcome::Skipped(why),
    };
    let path = dirs
        .iter()
        .fold(home.to_path_buf(), |p, c| p.join(c))
        .join(name);
    let existing = match parents {
        Parents::Present => match read_target(&path) {
            Ok(e) => e,
            Err(why) => return Outcome::Skipped(why),
        },
        Parents::Missing => None,
    };
    match blocks::edit(existing.as_deref(), want, COMMENT_PREFIX, bom) {
        Edit::Keep => Outcome::Unchanged,
        Edit::Damaged => Outcome::Skipped(Why::Damaged),
        Edit::Utf16 => Outcome::Skipped(Why::Utf16),
        // `read_target` made sure it is a regular file; `remove_file` never follows a link.
        Edit::Delete => match fs::remove_file(&path) {
            Ok(()) => Outcome::Removed,
            Err(e) => Outcome::Skipped(Why::Io(e.kind())),
        },
        Edit::Write(bytes) => match put(home, rel, &parents, &bytes) {
            Ok(()) => Outcome::Written,
            Err(why) => Outcome::Skipped(why),
        },
    }
}

fn wanted(item: Item, share: Share) -> bool {
    match item {
        Item::Shell => share.shell,
        Item::Powershell => share.powershell,
        Item::Git => share.git,
    }
}

/// Brings every target of every item into line with `share`: a block where the item is on, none
/// where it is off. Every target is visited, on or off. With no real paths every target is
/// [`Why::BadPath`]; from a Luneterm started inside a profile, [`Why::Nested`]; no file changes
/// in either case. Run twice, the second time everything is [`Outcome::Unchanged`].
pub fn reconcile(
    home: &Path,
    share: Share,
    real: Option<&RealPaths>,
    os: Os,
) -> Vec<(Target, Outcome)> {
    let mut out = Vec::new();
    for item in [Item::Shell, Item::Powershell, Item::Git] {
        for target in blocks::targets(item, os) {
            let outcome = match real {
                None => Outcome::Skipped(Why::BadPath),
                Some(real) if real.nested => Outcome::Skipped(Why::Nested),
                Some(real) => reconcile_one(home, target, wanted(item, share), real, os),
            };
            out.push((*target, outcome));
        }
    }
    out
}

fn reconcile_one(home: &Path, target: &Target, on: bool, real: &RealPaths, os: Os) -> Outcome {
    let text = if on {
        match blocks::block_text(target.file, &real.as_dirs(), os) {
            Ok(text) => Some(text),
            Err(_) => return Outcome::Skipped(Why::BadPath),
        }
    } else {
        None
    };
    apply(home, target.rel, text.as_deref(), target.file.bom())
}

// ------------------------------------------------------------------------------------- copy

/// The files "Copy another profile" copies (D18): the shell startup files, the PowerShell
/// profile and `.gitconfig`, each with the block file it is (`None`: a file no block is written
/// into, `.bash_profile` and `.bash_login`, read by bash). Never a directory, a history file or a
/// credential file.
fn copy_list(os: Os) -> Vec<(Option<blocks::File>, &'static [&'static str])> {
    let mut list: Vec<(Option<blocks::File>, &'static [&'static str])> = Vec::new();
    for item in [Item::Shell, Item::Powershell] {
        list.extend(
            blocks::targets(item, os)
                .iter()
                .map(|t| (Some(t.file), t.rel)),
        );
    }
    if os != Os::Windows {
        list.push((None, &[".bash_profile"]));
        list.push((None, &[".bash_login"]));
    }
    list.extend(
        blocks::targets(Item::Git, os)
            .iter()
            .map(|t| (Some(t.file), t.rel)),
    );
    list
}

/// Where a copy reads from.
#[derive(Debug, Clone, Copy)]
pub enum CopyFrom<'a> {
    /// The real home: each file from where the sharing block of the same file reads it, so the
    /// PowerShell and fish files come from the real config directory (`XDG_CONFIG_HOME`) or, on
    /// Windows, the real Documents folder (a OneDrive redirect too), the rest from the real home.
    Real(&'a RealPaths),
    /// Another profile's home: every file at its own relative path.
    Profile(&'a Path),
}

impl CopyFrom<'_> {
    /// The source of the file at `rel` under a profile home; `None` when the real Documents
    /// folder is not known (Windows).
    fn source(&self, file: Option<blocks::File>, rel: &[&str], os: Os) -> Option<PathBuf> {
        use blocks::File as F;
        let join = |base: &Path, parts: &[&str]| -> PathBuf {
            parts.iter().fold(base.to_path_buf(), |p, c| p.join(c))
        };
        match self {
            CopyFrom::Profile(home) => Some(join(home, rel)),
            CopyFrom::Real(real) => match (file, os) {
                // `rel` is `Documents\<folder>\<profile>`: the part after `Documents`.
                (Some(F::Pwsh | F::PwshLegacy), Os::Windows) => {
                    Some(join(real.documents.as_deref()?, &rel[1..]))
                }
                // `rel` is `.config/<dir>/<file>`: the part after `.config`.
                (Some(F::Pwsh | F::Fish), _) => Some(join(&real.config, &rel[1..])),
                _ => Some(join(&real.home, rel)),
            },
        }
    }
}

/// Copies the settings files of `from` (the real home, or another profile's home) that `to` does
/// not have yet. The source may be a link to a regular file and is read up to 1 MiB; a managed
/// block in it is taken out of the copy. The destination follows the rules of [`reconcile`], and
/// a file that is already there is never replaced. Returns each file's relative path under `to`
/// and what happened; a source that is not there is [`Outcome::Unchanged`], a real Documents
/// folder that is not known (Windows) [`Why::BadPath`]. Contents are never logged.
pub fn copy_settings_files(from: CopyFrom<'_>, to: &Path, os: Os) -> Vec<(PathBuf, Outcome)> {
    copy_list(os)
        .into_iter()
        .map(|(file, rel)| {
            let shown: PathBuf = rel.iter().collect();
            let outcome = match from.source(file, rel, os) {
                // A file with no block of its own is a bash file: a BOM is its text.
                Some(source) => copy_one(&source, to, rel, file.map_or(Bom::Text, |f| f.bom())),
                None => Outcome::Skipped(Why::BadPath),
            };
            (shown, outcome)
        })
        .collect()
}

fn copy_one(source: &Path, to: &Path, rel: &[&str], bom: Bom) -> Outcome {
    // `metadata` follows a link: a dotfile that is a link to a regular file is the common case.
    let meta = match fs::metadata(source) {
        Ok(m) => m,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Outcome::Unchanged,
        Err(e) => return Outcome::Skipped(Why::Io(e.kind())),
    };
    if !meta.is_file() {
        return Outcome::Skipped(Why::NotAFile);
    }
    if meta.len() > MAX_FILE_BYTES {
        return Outcome::Skipped(Why::TooLarge);
    }
    let bytes = match read_limited(source, true) {
        Ok(b) => b,
        Err(why) => return Outcome::Skipped(why),
    };
    let bytes = match blocks::edit(Some(&bytes), None, COMMENT_PREFIX, bom) {
        // A UTF-16 file has no block to take out (`Utf16` is only for a wanted block).
        Edit::Keep | Edit::Utf16 => bytes,
        Edit::Write(without_block) => without_block,
        // Nothing but a block: nothing to copy.
        Edit::Delete => return Outcome::Unchanged,
        Edit::Damaged => return Outcome::Skipped(Why::Damaged),
    };
    let Some((name, dirs)) = rel.split_last() else {
        return Outcome::Skipped(Why::BadPath);
    };
    let parents = match check_parents(to, dirs) {
        Ok(p) => p,
        Err(why) => return Outcome::Skipped(why),
    };
    if matches!(parents, Parents::Present) {
        let path = dirs
            .iter()
            .fold(to.to_path_buf(), |p, c| p.join(c))
            .join(name);
        match lstat(&path) {
            // Whatever is there stays.
            Ok(_) => return Outcome::Unchanged,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Outcome::Skipped(Why::Io(e.kind())),
        }
    }
    match put(to, rel, &parents, &bytes) {
        Ok(()) => Outcome::Written,
        Err(why) => Outcome::Skipped(why),
    }
}

#[cfg(test)]
mod tests;
