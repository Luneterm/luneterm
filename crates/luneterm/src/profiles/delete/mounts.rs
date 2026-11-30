//! The mount points of this process's view of the file system, for Delete Profile's check that no
//! other file system is mounted at or under the folder it erases (`std::fs::remove_dir_all` has no
//! device check, so it would erase the mounted file system's files too).
//!
//! Every error is returned, never an empty list in its place: the caller refuses to erase when the
//! table cannot be read.
//!
//!  - Linux: `/proc/self/mountinfo`, field 5 (the mount point), octal escapes undone.
//!  - macOS: `getfsstat` with `MNT_NOWAIT` into a buffer of our own (`getmntinfo`'s is shared by
//!    the process, and the worker and the start sweep run on threads of their own), `f_mntonname`.
//!    A rename of a folder above a mount point keeps the mount and the table follows it (measured,
//!    a disk image attached under a scratch folder, then the folder renamed).
//!  - Windows: no table, an empty list. A volume mount point is a reparse point; the checks refuse
//!    one at the folder and `remove_dir_all` does not descend into one below it.
//!  - Any other OS: unsupported, so nothing is erased.

#[cfg(not(target_os = "macos"))]
use std::{io, path::PathBuf};

#[cfg(target_os = "macos")]
mod macos;

#[cfg(target_os = "macos")]
pub(super) use macos::mount_points;

/// The mount points of this process's mount namespace, from `/proc/self/mountinfo`.
#[cfg(target_os = "linux")]
pub(super) fn mount_points() -> io::Result<Vec<PathBuf>> {
    parse_mountinfo(&std::fs::read("/proc/self/mountinfo")?)
}

/// Windows has no mount table to read here (see the module comment): an empty list.
#[cfg(windows)]
pub(super) fn mount_points() -> io::Result<Vec<PathBuf>> {
    Ok(Vec::new())
}

/// Not read on this OS, so the delete erases nothing.
#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
pub(super) fn mount_points() -> io::Result<Vec<PathBuf>> {
    Err(io::ErrorKind::Unsupported.into())
}

/// The mount points of a `mountinfo` table: field 5 of each line, with the kernel's `\ooo` escapes
/// (space, tab, newline, backslash) undone. A line without that field, a mount point that is not
/// absolute or any other backslash is an error: the table is not trusted in part.
#[cfg(all(unix, any(target_os = "linux", test)))]
pub(super) fn parse_mountinfo(table: &[u8]) -> std::io::Result<Vec<std::path::PathBuf>> {
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt;
    use std::{io, path::PathBuf};
    let bad = || io::Error::from(io::ErrorKind::InvalidData);
    let mut points = Vec::new();
    for line in table.split(|&b| b == b'\n').filter(|l| !l.is_empty()) {
        let field = line
            .split(|&b| b == b' ')
            .nth(4)
            .filter(|f| f.first() == Some(&b'/'))
            .ok_or_else(bad)?;
        let mut point = Vec::with_capacity(field.len());
        let mut rest = field;
        while let Some((&b, tail)) = rest.split_first() {
            if b != b'\\' {
                point.push(b);
                rest = tail;
                continue;
            }
            let [a, b, c, ..] = *tail else {
                return Err(bad());
            };
            let octal = |d: u8| (b'0'..=b'7').contains(&d).then(|| u32::from(d - b'0'));
            let value = match (octal(a), octal(b), octal(c)) {
                (Some(a), Some(b), Some(c)) => a * 64 + b * 8 + c,
                _ => return Err(bad()),
            };
            point.push(u8::try_from(value).map_err(|_| bad())?);
            rest = &tail[3..];
        }
        points.push(PathBuf::from(OsString::from_vec(point)));
    }
    Ok(points)
}
