//! A lock file per key that does not stay behind: whoever releases it removes its name.
//!
//! Every key has a file of its own, so two keys never wait for each other. Holding a [`KeyLock`] means holding an exclusive lock on the file the name points to *now*.
//!
//! * Unix: the holder removes the name while it still holds the lock, so a second process may have opened the file before the name went away. [`KeyLock::try_acquire`]
//!   therefore compares, after locking, the open file with what the name points to, and starts again when they differ. Only the holder of a file removes its name, so
//!   two processes never both pass that comparison.
//! * Windows: the file is opened without delete sharing, so nobody can remove the name while any process has it open. The releaser closes first and then removes; that
//!   fails as long as somebody else holds or waits for it, and that one removes it later.
//!
//! A process that is killed leaves its file; the next holder of the same key removes it. A program that locks the same file without the comparison (an older release,
//! which never removes a name) can find itself locking a removed file beside a newer holder: it may then compute something a second time.

use std::{
    fs::{self, File, OpenOptions, TryLockError},
    io,
    path::{Path, PathBuf},
    thread,
    time::Duration,
};

/// How often, and how far apart, an open that is refused is tried again: the file may have been created a moment ago and not yet have its group mode, or (Windows) be
/// on its way out. A lasting refusal is an error after about this long.
const REFUSED_TRIES: u32 = 100;
const REFUSED_PAUSE: Duration = Duration::from_millis(2);

/// The held lock of one key. Dropping it removes the file's name and releases the lock.
#[derive(Debug)]
pub struct KeyLock {
    file: Option<File>,
    path: PathBuf,
}

impl KeyLock {
    /// One attempt that does not wait: `Ok(None)` when somebody else holds the key. The caller waits and calls again, with its own deadline.
    pub fn try_acquire(path: &Path) -> io::Result<Option<KeyLock>> {
        KeyLock::try_acquire_after(path, || {})
    }

    /// [`KeyLock::try_acquire`] with a step between opening the file and locking it, where the tests let the holder before us remove the name.
    fn try_acquire_after(path: &Path, mut opened: impl FnMut()) -> io::Result<Option<KeyLock>> {
        let mut refused = 0;
        loop {
            let file = match open(path) {
                Ok(file) => file,
                Err(error) if refused_for_now(&error) && refused < REFUSED_TRIES => {
                    refused += 1;
                    thread::sleep(REFUSED_PAUSE);
                    continue;
                }
                Err(error) => return Err(error),
            };
            if !file.metadata()?.is_file() {
                return Err(io::Error::other("a lock file must be a regular file"));
            }
            opened();
            match file.try_lock() {
                Ok(()) => {}
                Err(TryLockError::WouldBlock) => return Ok(None),
                Err(TryLockError::Error(error)) => return Err(error),
            }
            // Otherwise the holder before us removed this file: lock the one that has the name now.
            if still_named(&file, path)? {
                return Ok(Some(KeyLock {
                    file: Some(file),
                    path: path.to_owned(),
                }));
            }
        }
    }
}

/// An open that may succeed a moment later: access denied, and on Windows also the sharing violation (32) that a removal still in progress answers.
fn refused_for_now(error: &io::Error) -> bool {
    error.kind() == io::ErrorKind::PermissionDenied
        || (cfg!(windows) && error.raw_os_error() == Some(32))
}

fn open(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true).write(true).create(true).truncate(false);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // FILE_SHARE_READ | FILE_SHARE_WRITE, without FILE_SHARE_DELETE.
        options.share_mode(0x1 | 0x2);
    }
    let file = options.open(path)?;
    // A store shared by a group (a directory writable by its group): every member must be able to open the same file, whoever created it.
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let parent = path.parent().unwrap_or(Path::new("."));
        if fs::metadata(parent).is_ok_and(|meta| meta.mode() & 0o020 != 0) {
            // Refused for a file another user created; that user has set it.
            let _ = file.set_permissions(fs::Permissions::from_mode(0o660));
        }
    }
    Ok(file)
}

/// Whether the name still points to the open file. A lock on a file whose name has gone or moved on holds
/// nothing that a later caller would meet.
#[cfg(unix)]
pub fn still_named(file: &File, path: &Path) -> io::Result<bool> {
    use std::os::unix::fs::MetadataExt;
    let named = match fs::symlink_metadata(path) {
        Ok(named) => named,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error),
    };
    if named.file_type().is_symlink() {
        return Err(io::Error::other("a lock file must not be a symlink"));
    }
    let open = file.metadata()?;
    Ok(named.dev() == open.dev() && named.ino() == open.ino())
}

/// Without delete sharing the name cannot have gone while the file is open.
#[cfg(not(unix))]
pub fn still_named(_file: &File, _path: &Path) -> io::Result<bool> {
    Ok(true)
}

impl Drop for KeyLock {
    fn drop(&mut self) {
        // A removal that fails leaves an empty file that the next holder of this key removes; there is nothing to report to.
        #[cfg(unix)]
        {
            if let Some(file) = &self.file {
                // Still under the lock. The comparison keeps a name somebody removed by hand and another process made anew.
                if still_named(file, &self.path).unwrap_or(false) {
                    let _ = fs::remove_file(&self.path);
                }
                // Closing is not enough: a child process being started elsewhere holds a copy of the open file until its program runs, and the lock with it.
                let _ = file.unlock();
            }
            self.file = None;
        }
        #[cfg(not(unix))]
        {
            self.file = None;
            let _ = fs::remove_file(&self.path);
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    /// Two holders on two files of one name: we open the file, its holder removes it, a newcomer makes it anew and takes it. The lock on the file we opened is free,
    /// and it must not count.
    #[test]
    fn a_lock_on_a_removed_file_never_makes_a_second_holder() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("one.lock");
        let mut before = Some(KeyLock::try_acquire(&path).unwrap().unwrap());
        let mut newcomer = None;
        let ours = KeyLock::try_acquire_after(&path, || {
            if let Some(holder) = before.take() {
                drop(holder);
                newcomer = Some(KeyLock::try_acquire(&path).unwrap().unwrap());
            }
        })
        .unwrap();
        assert!(newcomer.is_some());
        assert!(ours.is_none(), "two holders of one key");
    }

    /// The same without a newcomer: we end up holding the file that has the name, not the removed one.
    #[test]
    fn a_removed_file_is_left_for_the_one_that_has_the_name() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("one.lock");
        let mut before = Some(KeyLock::try_acquire(&path).unwrap().unwrap());
        let ours = KeyLock::try_acquire_after(&path, || drop(before.take()))
            .unwrap()
            .unwrap();
        assert!(path.exists());
        assert!(KeyLock::try_acquire(&path).unwrap().is_none());
        drop(ours);
        assert!(!path.exists());
    }

    /// A process that is being started holds a copy of every open file for a moment; the lock is free all the same.
    #[test]
    fn a_released_lock_is_free_while_a_copy_of_its_file_is_open() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("one.lock");
        let mut before = Some(KeyLock::try_acquire(&path).unwrap().unwrap());
        let copy = before.as_ref().unwrap().file.as_ref().unwrap().try_clone();
        let ours = KeyLock::try_acquire_after(&path, || drop(before.take())).unwrap();
        assert!(ours.is_some());
        drop(copy.unwrap());
    }
}
