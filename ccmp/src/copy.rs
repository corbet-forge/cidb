//! Copy a file whose copy is written to later, or replaces a file.
//!
//! `std::fs::copy` lets a copy-on-write file system share the source's blocks with the copy. ZFS can fail with an
//! input/output error, or worse, when such a copy is truncated and written again (openzfs/zfs pull 20236). The bytes
//! therefore go through this process into a new file beside the destination, which is then renamed over it.

use std::{
    fs,
    io::{self, Write},
    path::Path,
    sync::atomic::{AtomicU64, Ordering},
};

/// The content and permission bits of `source` become `destination`. A destination that is a link to a file stays
/// one, and that file is replaced. The old file is never written into: it is whole until the new one takes its name.
pub(crate) fn file(source: &Path, destination: &Path) -> io::Result<u64> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let permissions = fs::metadata(source)?.permissions();
    // Not `io::copy`: between two files it is the kernel's copy again.
    let bytes = fs::read(source)?;
    let destination = fs::canonicalize(destination).unwrap_or_else(|_| destination.to_path_buf());
    let part = destination.with_file_name(format!(
        ".ccmp-copy-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let mut new = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&part)?;
    let made = new
        .write_all(&bytes)
        .and_then(|()| new.set_permissions(permissions))
        .and_then(|()| {
            drop(new);
            fs::rename(&part, &destination)
        });
    if made.is_err() {
        let _ = fs::remove_file(&part);
    }
    made.map(|()| bytes.len() as u64)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::{symlink, MetadataExt, PermissionsExt};

    fn empty(name: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("ccmp-copy-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir(&d).unwrap();
        d
    }

    fn names(directory: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(directory)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn the_copy_is_a_file_of_its_own_and_replaces_without_writing_into_the_old_one() {
        let d = empty("own");
        let [source, to, old] = ["source", "to", "old"].map(|n| d.join(n));
        fs::write(&source, "new").unwrap();
        fs::set_permissions(&source, fs::Permissions::from_mode(0o755)).unwrap();
        fs::write(&to, "the old content").unwrap();
        // A second name of the old file shows what happens to that file.
        fs::hard_link(&to, &old).unwrap();
        assert_eq!(file(&source, &to).unwrap(), 3);
        assert_eq!(fs::read_to_string(&to).unwrap(), "new");
        assert_eq!(fs::read_to_string(&old).unwrap(), "the old content");
        let (made, from) = (fs::metadata(&to).unwrap(), fs::metadata(&source).unwrap());
        assert_eq!(made.permissions().mode() & 0o7777, 0o755);
        assert_ne!(made.ino(), from.ino());
        assert_eq!(names(&d), ["old", "source", "to"]);
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn a_link_stays_and_a_failed_replacement_changes_nothing() {
        let d = empty("link");
        let [source, target, link, directory] =
            ["source", "target", "link", "directory"].map(|n| d.join(n));
        fs::write(&source, "new").unwrap();
        fs::write(&target, "old").unwrap();
        symlink("target", &link).unwrap();
        file(&source, &link).unwrap();
        assert!(fs::symlink_metadata(&link)
            .unwrap()
            .file_type()
            .is_symlink());
        assert_eq!(fs::read_to_string(&target).unwrap(), "new");
        // A directory with content cannot be renamed over: the new file goes, the old state stays.
        fs::create_dir(&directory).unwrap();
        fs::write(directory.join("kept"), "kept").unwrap();
        assert!(file(&source, &directory).is_err());
        assert!(file(&d.join("missing"), &target).is_err());
        assert_eq!(fs::read_to_string(&target).unwrap(), "new");
        assert_eq!(names(&d), ["directory", "link", "source", "target"]);
        fs::remove_dir_all(&d).unwrap();
    }
}
