//! macOS: the mount table through `getfsstat`, into a buffer this call owns.
#![allow(unsafe_code)]

use std::ffi::OsString;
use std::io;
use std::os::unix::ffi::OsStringExt;
use std::path::PathBuf;

/// Buffer sizes tried before giving up on a table that keeps growing between the two calls.
const TRIES: usize = 4;
/// Room for mounts added between the count and the fill.
const SPARE: usize = 16;

/// The `f_mntonname` of every mounted file system (`MNT_NOWAIT`: the kernel's cached entries, so a
/// hung network file system does not block the call).
pub(crate) fn mount_points() -> io::Result<Vec<PathBuf>> {
    // SAFETY: a null buffer of size 0 asks only for the count; nothing is written.
    let count = unsafe { libc::getfsstat(std::ptr::null_mut(), 0, libc::MNT_NOWAIT) };
    let mut capacity = usize::try_from(count).map_err(|_| io::Error::last_os_error())? + SPARE;
    for _ in 0..TRIES {
        let mut buf: Vec<libc::statfs> = Vec::with_capacity(capacity);
        let bytes = capacity
            .checked_mul(size_of::<libc::statfs>())
            .and_then(|b| libc::c_int::try_from(b).ok())
            .ok_or_else(|| io::Error::from(io::ErrorKind::OutOfMemory))?;
        // SAFETY: `buf` owns room for `capacity` entries and `bytes` is exactly that many bytes;
        // the kernel writes at most `bytes` and returns how many entries it wrote.
        let filled = unsafe { libc::getfsstat(buf.as_mut_ptr(), bytes, libc::MNT_NOWAIT) };
        let filled = usize::try_from(filled).map_err(|_| io::Error::last_os_error())?;
        if filled >= capacity {
            // Possibly cut short: the table grew. Try again with more room.
            capacity = capacity.saturating_mul(2);
            continue;
        }
        // SAFETY: the kernel initialised the first `filled` entries, and `filled < capacity`.
        unsafe { buf.set_len(filled) };
        return buf.iter().map(|fs| mount_point(&fs.f_mntonname)).collect();
    }
    Err(io::ErrorKind::OutOfMemory.into())
}

/// The NUL-terminated name, absolute, as a path; else an error.
fn mount_point(name: &[libc::c_char]) -> io::Result<PathBuf> {
    let bytes: Vec<u8> = name
        .iter()
        .take_while(|&&c| c != 0)
        .map(|&c| c as u8)
        .collect();
    if bytes.len() == name.len() || bytes.first() != Some(&b'/') {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(PathBuf::from(OsString::from_vec(bytes)))
}
