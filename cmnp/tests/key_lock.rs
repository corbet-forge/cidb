//! The per-key lock file under many processes: never two holders of one key, keys do not wait for each other, and no lock file stays.

use cmnp::key_lock::KeyLock;
use std::{
    fs::{self, OpenOptions},
    path::{Path, PathBuf},
    process::{Child, Command},
    thread,
    time::Duration,
};

const DIR: &str = "KEY_LOCK_TEST_DIR";
const KEYS: &str = "KEY_LOCK_TEST_KEYS";
const ROUNDS: usize = 200;
const PROCESSES: usize = 12;

fn hold(path: &Path) -> KeyLock {
    loop {
        if let Some(lock) = KeyLock::try_acquire(path).unwrap() {
            return lock;
        }
        thread::sleep(Duration::from_micros(200));
    }
}

/// The body of a child process (and nothing when the tests run): take keys in turn, and be alone under each one.
#[test]
fn child() {
    let Some(dir) = std::env::var_os(DIR).map(PathBuf::from) else {
        return;
    };
    let keys: usize = std::env::var(KEYS).unwrap().parse().unwrap();
    for round in 0..ROUNDS {
        let key = (round * 7 + std::process::id() as usize) % keys;
        let lock = hold(&dir.join(format!("{key}.lock")));
        let inside = dir.join(format!("{key}.inside"));
        // create_new fails when another process is inside: two holders of one key.
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&inside)
            .expect("two holders of one key");
        thread::sleep(Duration::from_micros(100));
        fs::remove_file(&inside).unwrap();
        drop(lock);
    }
}

fn spawn(dir: &Path, keys: usize) -> Child {
    Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "child", "--nocapture"])
        .env(DIR, dir)
        .env(KEYS, keys.to_string())
        .spawn()
        .unwrap()
}

fn names(dir: &Path) -> Vec<String> {
    fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect()
}

fn many_processes(keys: usize) {
    let dir = tempfile::tempdir().unwrap();
    let children: Vec<Child> = (0..PROCESSES).map(|_| spawn(dir.path(), keys)).collect();
    for mut child in children {
        assert!(child.wait().unwrap().success());
    }
    assert_eq!(names(dir.path()), Vec::<String>::new());
}

#[test]
fn many_processes_on_one_key() {
    many_processes(1);
}

#[test]
fn many_processes_on_many_keys() {
    many_processes(40);
}

#[test]
fn a_held_key_is_refused_and_another_key_is_not() {
    let dir = tempfile::tempdir().unwrap();
    let (one, two) = (dir.path().join("one.lock"), dir.path().join("two.lock"));
    let held = KeyLock::try_acquire(&one).unwrap().unwrap();
    assert!(KeyLock::try_acquire(&one).unwrap().is_none());
    let other = KeyLock::try_acquire(&two).unwrap().unwrap();
    drop(other);
    drop(held);
    assert_eq!(names(dir.path()), Vec::<String>::new());
}

/// A file left by a killed process is taken and removed by the next holder; a symlink is refused.
#[cfg(unix)]
#[test]
fn a_left_file_is_removed_and_a_symlink_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("one.lock");
    fs::write(&path, b"").unwrap();
    drop(KeyLock::try_acquire(&path).unwrap().unwrap());
    assert!(!path.exists());
    std::os::unix::fs::symlink(dir.path().join("target"), &path).unwrap();
    assert!(KeyLock::try_acquire(&path).is_err());
}
