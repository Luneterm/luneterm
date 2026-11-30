//! Deleting a profile (plan "profiles", step 10, D12', D25): its tabs close, their children are
//! seen to exit, its folder `<config>/profiles/<id>/` is renamed out of place, the profile leaves
//! the list, and the renamed folder is erased.
//!
//! **Boundary: this is the only code that deletes a directory tree, and the checks here are what
//! confine it to one profile's folder.**
//!
//!  - The rename of `profiles/<id>` to `profiles/.deleted-<id>-<n>` ([`Trash`]) is the one commit
//!    point. Before it nothing on disk has changed and the profile stays listed; after it the
//!    profile is gone from the list (now, or at the next start: [`replay_commits`]) and whatever
//!    the erase leaves behind is reported and tried again at the next start ([`sweep`]).
//!  - Nothing is renamed until every child of the profile's tabs was seen to exit
//!    (`Session::close_reaped`, one shared deadline of [`EXIT_WAIT`]).
//!  - [`check_profile_dir`] runs immediately before the rename and [`check_trash`] immediately
//!    before the erase: `profiles` and the entry are real directories (`lstat`, not links, no
//!    Windows reparse point, owned by the effective user on Unix), the canonical entry sits
//!    directly in the canonical `profiles` under its own name, and the real home is not inside
//!    it. The config directory itself may be a link (a dotfile manager's); nothing below it may.
//!    No mount point lies at or under the canonical entry ([`mounts`]; an unreadable mount table
//!    fails the check): `remove_dir_all` has no device check and would erase a mounted file
//!    system's files (an `sshfs` or `rclone mount` the user put in the profile's home, whose daemon
//!    the closed tabs do not stop).
//!  - The erase is `std::fs::remove_dir_all`, never a hand-written walk: std does not follow
//!    links and guards the race between the check and the removal with directory-relative calls
//!    (`openat`/`unlinkat` on Unix, handle-relative on Windows). A read-only directory inside is
//!    reported as a leftover, never forced.
//!  - Errors carry a kind, never a path, except the leftover path the user is told.
//!
//! The UI side is [`begin`] (after the confirm) and [`on_message`] (the worker's two messages);
//! the worker is [`run`], on the thread [`spawn`] starts.

use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use lune_ui::strings::{DisplayFormat, StringTable};

use super::create::tilde;
use super::home::RealPaths;
use super::{ProfileId, Profiles, home_dir, profile_dir};
use crate::session::Session;

/// How long the worker waits, in all, for the children of the profile's tabs to exit.
pub const EXIT_WAIT: Duration = Duration::from_secs(3);
/// Windows: a rename refused because a process holds a handle inside (its current directory) is
/// tried again this often, for at most [`RENAME_WAIT`].
const RENAME_RETRY: Duration = Duration::from_millis(100);
const RENAME_WAIT: Duration = Duration::from_secs(3);
/// The name of the worker thread.
pub const WORKER_THREAD: &str = "luneterm-profile-delete";
/// What every renamed folder's name starts with. A [`ProfileId`] never starts with `.`.
const TRASH_PREFIX: &str = ".deleted-";
/// The mount points the checks look at: [`mounts::mount_points`], or a staged table in tests.
type MountTable<'a> = &'a dyn Fn() -> io::Result<Vec<PathBuf>>;

/// Free trash names tried before the rename gives up (the clock gave the same one).
const TRASH_TRIES: u128 = 16;

/// Why a folder fails its check. A kind, never a path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeleteError {
    /// The config directory is relative or not UTF-8.
    BadPath,
    NotADirectory,
    /// A link (or, on Windows, a junction or any reparse point) where a real directory must be.
    Link,
    /// Not owned by the effective user (Unix).
    NotOwned,
    /// The canonical folder is not directly in the canonical `profiles` under its own name.
    Moved,
    /// The real home is not known, so it cannot be shown to lie outside the folder.
    NoHome,
    /// The real home is inside the folder: this Luneterm was started from one of its tabs.
    InsideThisApp,
    /// A mount point lies at or under the folder: erasing it would erase another file system.
    Mounted,
    Io(io::ErrorKind),
}

/// Why a profile was not deleted. Nothing on disk changed and it stays listed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotDeleted {
    /// A child of its tabs was not seen to exit in time.
    StillRunning,
    /// Windows: the rename kept failing on a handle inside the folder. Any OS: a file system is
    /// mounted at or under the folder ([`DeleteError::Mounted`]).
    InUse,
    /// The folder failed its check ([`check_profile_dir`]).
    Unchecked(DeleteError),
    /// This Luneterm was started inside it.
    InsideThisApp,
    /// The rename failed otherwise, or the worker could not start.
    Io(io::ErrorKind),
}

/// How a delete ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Done {
    NotDeleted(NotDeleted),
    /// The profile is gone and so is its folder.
    Deleted,
    /// The profile is gone, but its renamed folder (this path) could not be erased (whole).
    Leftover(PathBuf, DeleteError),
}

/// Worker → UI, through the event loop.
pub enum Message {
    /// The folder was renamed: the profile leaves the list now.
    Committed(ProfileId),
    /// The delete ended. `name` is the profile's name as it was asked about (it may be gone from
    /// the list by now); `tabs_closed` says its tabs were closed for it.
    Done {
        id: ProfileId,
        name: String,
        tabs_closed: bool,
        done: Done,
    },
}

impl fmt::Debug for Message {
    /// The id and the outcome; never the name (the user's text) or a path.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Message::Committed(id) => write!(f, "Committed({id})"),
            Message::Done { id, done, .. } => {
                let what = match done {
                    Done::NotDeleted(why) => format!("NotDeleted({why:?})"),
                    Done::Deleted => "Deleted".to_owned(),
                    Done::Leftover(_, why) => format!("Leftover({why:?})"),
                };
                write!(f, "Done({id}, {what})")
            }
        }
    }
}

impl fmt::Debug for Job {
    /// The id and the count of sessions; never the name or a path.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Job")
            .field("id", &self.id)
            .field("sessions", &self.sessions.len())
            .finish_non_exhaustive()
    }
}

// ------------------------------------------------------------------------------------- names

/// The name a profile's folder is renamed to: `.deleted-<id>-<n>`, `n` decimal. Built only here
/// from a [`ProfileId`]; it never parses as one (it starts with `.` and has `-`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Trash {
    id: ProfileId,
    n: u128,
}

impl Trash {
    pub fn new(id: &ProfileId, n: u128) -> Trash {
        Trash { id: id.clone(), n }
    }

    /// `.deleted-<valid id>-<digits>` exactly, else `None`.
    pub fn parse(name: &str) -> Option<Trash> {
        let rest = name.strip_prefix(TRASH_PREFIX)?;
        let (id, digits) = rest.rsplit_once('-')?;
        let id = ProfileId::parse(id)?;
        if digits.is_empty() || digits.len() > 39 || !digits.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        Some(Trash {
            id,
            n: digits.parse().ok()?,
        })
    }

    pub fn id(&self) -> &ProfileId {
        &self.id
    }

    pub fn name(&self) -> String {
        format!("{TRASH_PREFIX}{}-{}", self.id, self.n)
    }
}

// ------------------------------------------------------------------------------------ checks

/// `lstat` of `path`: a real directory (not a link, no reparse point), owned by the effective user
/// on Unix.
#[cfg(unix)]
fn real_dir(path: &Path) -> Result<(), DeleteError> {
    use crate::shell_integration::{FileKind, euid, lstat_facts};
    let facts = lstat_facts(path).map_err(|e| DeleteError::Io(e.kind()))?;
    match facts.kind {
        FileKind::Symlink => Err(DeleteError::Link),
        FileKind::Dir if facts.uid != euid() => Err(DeleteError::NotOwned),
        FileKind::Dir => Ok(()),
        FileKind::File | FileKind::Other => Err(DeleteError::NotADirectory),
    }
}

#[cfg(windows)]
fn real_dir(path: &Path) -> Result<(), DeleteError> {
    use std::os::windows::fs::MetadataExt;
    /// `FILE_ATTRIBUTE_REPARSE_POINT`: a junction, a symlink or any other reparse point.
    const REPARSE_POINT: u32 = 0x400;
    let m = fs::symlink_metadata(path).map_err(|e| DeleteError::Io(e.kind()))?;
    if m.file_type().is_symlink() || m.file_attributes() & REPARSE_POINT != 0 {
        Err(DeleteError::Link)
    } else if m.is_dir() {
        Ok(())
    } else {
        Err(DeleteError::NotADirectory)
    }
}

/// The config directory as the checks take it: absolute and UTF-8.
fn config_of(config_dir: &Path) -> Result<&Path, DeleteError> {
    if config_dir.is_absolute() && config_dir.to_str().is_some() {
        Ok(config_dir)
    } else {
        Err(DeleteError::BadPath)
    }
}

/// Whether the real home lies inside `dir` (lexically, or between the canonical forms when they
/// exist). An unknown home is an error: it cannot be shown to lie outside.
fn home_inside(dir: &Path, real: Option<&RealPaths>) -> Result<bool, DeleteError> {
    let real = real.ok_or(DeleteError::NoHome)?;
    if real.home.starts_with(dir) {
        return Ok(true);
    }
    Ok(match (real.home.canonicalize(), dir.canonicalize()) {
        (Ok(home), Ok(dir)) => home.starts_with(dir),
        _ => false,
    })
}

/// The checks of 10.3 for `<config_dir>/profiles/<name>`, then that no mount point of `mounts`
/// lies at or under the canonical entry (component-wise); the path when all hold. A table that
/// cannot be read fails the check.
fn check_entry(
    config_dir: &Path,
    name: &str,
    real: Option<&RealPaths>,
    mounts: MountTable,
) -> Result<PathBuf, DeleteError> {
    let config = config_of(config_dir)?;
    let profiles = config.join("profiles");
    real_dir(&profiles)?;
    let dir = profiles.join(name);
    real_dir(&dir)?;
    let io = |e: io::Error| DeleteError::Io(e.kind());
    let canonical_profiles = profiles.canonicalize().map_err(io)?;
    let canonical = dir.canonicalize().map_err(io)?;
    if canonical.parent() != Some(canonical_profiles.as_path())
        || canonical.file_name().and_then(|n| n.to_str()) != Some(name)
    {
        return Err(DeleteError::Moved);
    }
    if home_inside(&dir, real)? {
        return Err(DeleteError::InsideThisApp);
    }
    if mounts()
        .map_err(io)?
        .iter()
        .any(|p| p.starts_with(&canonical))
    {
        return Err(DeleteError::Mounted);
    }
    Ok(dir)
}

/// Run on the worker immediately before the rename: `<config_dir>/profiles/<id>` is a real
/// directory of this user, directly in the real `profiles` directory, with the real home outside
/// it. Its path, or what is wrong (a kind, no path).
pub fn check_profile_dir(
    config_dir: &Path,
    id: &ProfileId,
    real: Option<&RealPaths>,
) -> Result<PathBuf, DeleteError> {
    check_profile_dir_in(config_dir, id, real, &mounts::mount_points)
}

fn check_profile_dir_in(
    config_dir: &Path,
    id: &ProfileId,
    real: Option<&RealPaths>,
    mounts: MountTable,
) -> Result<PathBuf, DeleteError> {
    let dir = check_entry(config_dir, id.as_str(), real, mounts)?;
    debug_assert_eq!(dir, profile_dir(config_dir, id));
    Ok(dir)
}

/// The same checks for a renamed folder, run immediately before it is erased.
pub fn check_trash(
    config_dir: &Path,
    trash: &Trash,
    real: Option<&RealPaths>,
) -> Result<PathBuf, DeleteError> {
    check_entry(config_dir, &trash.name(), real, &mounts::mount_points)
}

/// The UI's own check before anything closes: a Luneterm started inside the profile cannot
/// delete it, and neither can one that does not know the real home.
pub fn precheck(
    config_dir: &Path,
    id: &ProfileId,
    real: Option<&RealPaths>,
) -> Result<(), NotDeleted> {
    let config = config_of(config_dir).map_err(NotDeleted::Unchecked)?;
    match home_inside(&profile_dir(config, id), real) {
        Ok(false) => Ok(()),
        Ok(true) => Err(NotDeleted::InsideThisApp),
        Err(e) => Err(NotDeleted::Unchecked(e)),
    }
}

// ------------------------------------------------------------------------------------- the UI

/// What the UI does after the confirm ([`begin`]).
#[derive(Debug, PartialEq, Eq)]
pub enum Begin<T> {
    /// Nothing closes and nothing is marked: say why.
    Refused(NotDeleted),
    /// Not listed, or being deleted already: nothing to do.
    Nothing,
    /// The profile is marked deleting. Open a Default tab first when `open_default` (its tabs are
    /// all the tabs), then take the tabs `close` out (no question, no `retire`), save the
    /// workspace and hand their sessions to the worker.
    Go { close: Vec<T>, open_default: bool },
}

/// UI step 1, after the one confirm: refuse a Luneterm started inside the profile at once, else
/// mark it deleting and say which tabs close. `tabs` is every tab with its profile.
pub fn begin<T: Copy>(
    profiles: &mut Profiles,
    id: &ProfileId,
    tabs: &[(T, Option<&ProfileId>)],
    config_dir: &Path,
    real: Option<&RealPaths>,
) -> Begin<T> {
    if profiles.get(id).is_none() || profiles.is_deleting(id) {
        return Begin::Nothing;
    }
    if let Err(why) = precheck(config_dir, id, real) {
        return Begin::Refused(why);
    }
    profiles.mark_deleting(id);
    let close: Vec<T> = tabs
        .iter()
        .filter(|(_, p)| *p == Some(id))
        .map(|(t, _)| *t)
        .collect();
    let open_default = !close.is_empty() && close.len() == tabs.len();
    Begin::Go {
        close,
        open_default,
    }
}

/// What the UI does with a worker message ([`on_message`]).
#[derive(Debug, PartialEq, Eq)]
pub enum Effect {
    /// The profile left the list: save `profiles.json` (and rebuild what follows the list).
    Save,
    /// Show this notice.
    Notice(String),
    Nothing,
}

/// UI steps 4 and 6: `Committed` takes the profile out of the list (and as the new-tab profile);
/// `Done` clears the mark and, unless the delete was whole, says what happened.
pub fn on_message(
    profiles: &mut Profiles,
    message: &Message,
    strings: &StringTable,
    real_home: Option<&Path>,
) -> Effect {
    match message {
        Message::Committed(id) => {
            profiles.clear_deleting(id);
            match profiles.remove(id) {
                Some(_) => Effect::Save,
                None => Effect::Nothing,
            }
        }
        Message::Done {
            id,
            name,
            tabs_closed,
            done,
        } => {
            profiles.clear_deleting(id);
            match done {
                Done::Deleted => Effect::Nothing,
                Done::NotDeleted(why) => {
                    Effect::Notice(not_deleted_notice(strings, name, *why, *tabs_closed))
                }
                Done::Leftover(path, _) => {
                    Effect::Notice(leftover_notice(strings, name, &tilde(path, real_home)))
                }
            }
        }
    }
}

// --------------------------------------------------------------------------------- the worker

/// What the worker is handed.
pub struct Job {
    /// Absolute.
    pub config_dir: PathBuf,
    pub id: ProfileId,
    pub name: String,
    pub real: Option<RealPaths>,
    /// The sessions of the profile's tabs, taken out of the tab list.
    pub sessions: Vec<Session>,
}

/// The worker (UI steps 2 to 5 of 10.4): every session signalled, then each waited for against
/// one shared deadline of `exit_wait`; then the check, the rename (the commit, reported as
/// [`Message::Committed`]), the check of the renamed folder and its erase. Ends with one
/// [`Message::Done`].
pub fn run(job: Job, exit_wait: Duration, send: &mut dyn FnMut(Message)) {
    let Job {
        config_dir,
        id,
        name,
        real,
        sessions,
    } = job;
    let tabs_closed = !sessions.is_empty();
    let deadline = Instant::now() + exit_wait;
    for session in &sessions {
        session.begin_reap(deadline);
    }
    let mut exited = true;
    for session in sessions {
        // Every one is waited for, also after one did not exit.
        exited &= session.close_reaped(deadline.saturating_duration_since(Instant::now()));
    }
    let done = commit_and_erase(
        &config_dir,
        &id,
        real.as_ref(),
        exited,
        &mounts::mount_points,
        send,
    );
    send(Message::Done {
        id,
        name,
        tabs_closed,
        done,
    });
}

fn commit_and_erase(
    config_dir: &Path,
    id: &ProfileId,
    real: Option<&RealPaths>,
    exited: bool,
    mounts: MountTable,
    send: &mut dyn FnMut(Message),
) -> Done {
    if !exited {
        return Done::NotDeleted(NotDeleted::StillRunning);
    }
    let dir = match check_profile_dir_in(config_dir, id, real, mounts) {
        Ok(dir) => dir,
        Err(DeleteError::InsideThisApp) => return Done::NotDeleted(NotDeleted::InsideThisApp),
        Err(DeleteError::Mounted) => return Done::NotDeleted(NotDeleted::InUse),
        Err(e) => return Done::NotDeleted(NotDeleted::Unchecked(e)),
    };
    let trash = match rename_out(&dir, config_dir, id) {
        Ok(trash) => trash,
        Err(why) => return Done::NotDeleted(why),
    };
    send(Message::Committed(id.clone()));
    erase(config_dir, &trash, real, mounts)
}

/// Checks the renamed folder (a mount point in it is a leftover, nothing erased), then
/// `remove_dir_all` of it.
fn erase(config_dir: &Path, trash: &Trash, real: Option<&RealPaths>, mounts: MountTable) -> Done {
    let path = config_dir.join("profiles").join(trash.name());
    match check_entry(config_dir, &trash.name(), real, mounts) {
        Ok(checked) => match fs::remove_dir_all(&checked) {
            Ok(()) => Done::Deleted,
            Err(e) => Done::Leftover(checked, DeleteError::Io(e.kind())),
        },
        Err(e) => Done::Leftover(path, e),
    }
}

/// A free `.deleted-<id>-<n>` beside `dir`, `n` the clock's nanoseconds, and the rename to it.
fn rename_out(dir: &Path, config_dir: &Path, id: &ProfileId) -> Result<Trash, NotDeleted> {
    let base = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let profiles = config_dir.join("profiles");
    let trash = (0..TRASH_TRIES)
        .map(|k| Trash::new(id, base.saturating_add(k)))
        .find(|t| {
            matches!(fs::symlink_metadata(profiles.join(t.name())),
                Err(e) if e.kind() == io::ErrorKind::NotFound)
        })
        .ok_or(NotDeleted::Io(io::ErrorKind::AlreadyExists))?;
    let to = profiles.join(trash.name());
    let started = Instant::now();
    loop {
        match fs::rename(dir, &to) {
            Ok(()) => return Ok(trash),
            Err(e) if in_use(&e) => {
                if started.elapsed() >= RENAME_WAIT {
                    return Err(NotDeleted::InUse);
                }
                thread::sleep(RENAME_RETRY);
            }
            Err(e) => return Err(NotDeleted::Io(e.kind())),
        }
    }
}

/// Windows: a rename refused because a process holds a handle inside (access denied, sharing or
/// lock violation). Never on Unix, where a rename does not care about open handles.
fn in_use(e: &io::Error) -> bool {
    /// `ERROR_ACCESS_DENIED`, `ERROR_SHARING_VIOLATION`, `ERROR_LOCK_VIOLATION`.
    const CODES: [i32; 3] = [5, 32, 33];
    cfg!(windows)
        && (e.kind() == io::ErrorKind::PermissionDenied
            || e.raw_os_error().is_some_and(|c| CODES.contains(&c)))
}

/// Starts [`run`] on the thread [`WORKER_THREAD`]; `send` posts each message to the UI. On an
/// error the job (and its sessions, which shut down as they drop) is gone and nothing on disk
/// changed.
pub fn spawn(job: Job, send: impl FnMut(Message) + Send + 'static) -> io::Result<()> {
    let mut send = send;
    thread::Builder::new()
        .name(WORKER_THREAD.into())
        .spawn(move || run(job, EXIT_WAIT, &mut send))
        .map(|_| ())
}

// ---------------------------------------------------------------------------------- the start

/// The renamed folders in `<config_dir>/profiles`, by name. Anything else is not looked at.
fn trashes(config_dir: &Path) -> Vec<Trash> {
    let Ok(entries) = fs::read_dir(config_dir.join("profiles")) else {
        return Vec::new();
    };
    entries
        .filter_map(Result::ok)
        .filter_map(|e| e.file_name().to_str().and_then(Trash::parse))
        .collect()
}

/// At start, before the restore needs the list (10.7): a delete that committed (its folder was
/// renamed) but whose list was not saved is finished here. For each `.deleted-<id>-<n>` whose id
/// is listed while `profiles/<id>` does not exist, the profile leaves the list. The ids dropped;
/// the caller saves the list and does not restore their tabs. Only `lstat`s and one directory
/// listing.
pub fn replay_commits(config_dir: &Path, profiles: &mut Profiles) -> Vec<ProfileId> {
    let mut dropped = Vec::new();
    for trash in trashes(config_dir) {
        let id = trash.id();
        let gone = matches!(fs::symlink_metadata(profile_dir(config_dir, id)),
            Err(e) if e.kind() == io::ErrorKind::NotFound);
        if gone && profiles.remove(id).is_some() {
            dropped.push(id.clone());
        }
    }
    dropped
}

/// At start, on a thread (10.7): every `.deleted-<valid id>-<digits>` in `profiles` is checked
/// ([`check_trash`], so one with a mount point in it is left whole) and erased. A failure is one
/// stderr line with a kind; no other entry is touched.
pub fn sweep(config_dir: &Path, real: Option<&RealPaths>) {
    sweep_in(config_dir, real, &mounts::mount_points);
}

fn sweep_in(config_dir: &Path, real: Option<&RealPaths>, mounts: MountTable) {
    for trash in trashes(config_dir) {
        let result = check_entry(config_dir, &trash.name(), real, mounts)
            .and_then(|path| fs::remove_dir_all(path).map_err(|e| DeleteError::Io(e.kind())));
        if let Err(e) = result {
            eprintln!("luneterm: a deleted profile's folder was not erased: {e:?}");
        }
    }
}

/// [`sweep`] on the thread `luneterm-profile-sweep`, when there is anything to sweep.
pub fn spawn_sweep(config_dir: PathBuf, real: Option<RealPaths>) {
    if trashes(&config_dir).is_empty() {
        return;
    }
    let started = thread::Builder::new()
        .name("luneterm-profile-sweep".into())
        .spawn(move || sweep(&config_dir, real.as_ref()));
    if let Err(e) = started {
        eprintln!("luneterm: profile sweep thread: {:?}", e.kind());
    }
}

// ------------------------------------------------------------------------------------- copy

/// The confirm dialog's title.
pub fn confirm_title(strings: &StringTable, name: &str) -> String {
    strings.tr_fmt("profile.delete.title", &[&name], &DisplayFormat)
}

/// The confirm dialog's text: how many tabs close (no clause for none) and the home folder that
/// is erased, the real home as `~`.
pub fn confirm_message(
    strings: &StringTable,
    tabs: usize,
    config_dir: &Path,
    id: &ProfileId,
    real_home: Option<&Path>,
) -> String {
    let path = tilde(&home_dir(config_dir, id), real_home);
    match tabs {
        0 => strings.tr_fmt("profile.delete.messageNone", &[&path], &DisplayFormat),
        1 => strings.tr_fmt("profile.delete.messageOne", &[&path], &DisplayFormat),
        n => strings.tr_fmt("profile.delete.message", &[&path, &n], &DisplayFormat),
    }
}

/// The confirm button.
pub fn confirm_button(strings: &StringTable) -> &str {
    strings.tr("profile.delete.confirm")
}

/// `Profile "<name>" was not deleted: <reason>.`, and ` Its tabs were closed.` when they were.
pub fn not_deleted_notice(
    strings: &StringTable,
    name: &str,
    why: NotDeleted,
    tabs_closed: bool,
) -> String {
    let reason = strings.tr(match why {
        NotDeleted::StillRunning => "profile.delete.reason.running",
        NotDeleted::InUse => "profile.delete.reason.inUse",
        NotDeleted::InsideThisApp => "profile.delete.reason.inside",
        NotDeleted::Unchecked(_) | NotDeleted::Io(_) => "profile.delete.reason.unchecked",
    });
    let key = if tabs_closed {
        "profile.delete.notDeletedClosed"
    } else {
        "profile.delete.notDeleted"
    };
    strings.tr_fmt(key, &[&name, &reason], &DisplayFormat)
}

/// `Profile "<name>" was deleted, but some files could not be erased: <path>`.
pub fn leftover_notice(strings: &StringTable, name: &str, path: &str) -> String {
    strings.tr_fmt("profile.delete.leftover", &[&name, &path], &DisplayFormat)
}

/// The keys of this module's copy (the strings test checks each is present).
pub fn required_keys() -> Vec<String> {
    [
        "profile.delete.title",
        "profile.delete.message",
        "profile.delete.messageOne",
        "profile.delete.messageNone",
        "profile.delete.confirm",
        "profile.delete.notDeleted",
        "profile.delete.notDeletedClosed",
        "profile.delete.reason.running",
        "profile.delete.reason.inUse",
        "profile.delete.reason.unchecked",
        "profile.delete.reason.inside",
        "profile.delete.leftover",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect()
}

mod mounts;

#[cfg(test)]
mod tests;
