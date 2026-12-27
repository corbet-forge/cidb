//! What `nix-store` says about a set of store paths, remembered. The requisites of a store path and their hashes do not
//! change while the path keeps its name, and every run asked for the same few sets again. The answers live below the result
//! cache (`toolsets/`, the store of the kept verdicts beside it: the same people write both). Nothing here can fail a run:
//! whatever cannot be read, trusted or written is asked of `nix-store` as before.

use crate::{process::Runner, value, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeSet,
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
};

const FORMAT: u32 = 1;
const DIRECTORY: &str = "toolsets";
const MACHINE_ID: &str = "/etc/machine-id";
/// No answer of a toolchain comes near this; a larger file is not one of ours.
const LARGEST: u64 = 4 << 20;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Answer {
    format: u32,
    roots: Vec<String>,
    lines: Vec<String>,
    sha256: String,
}

/// The sorted hash lines of the closure of `roots`.
pub(crate) fn closure_hashes(roots: &BTreeSet<String>, runner: &Runner) -> Result<Vec<String>> {
    closure_hashes_on(machine_id(Path::new(MACHINE_ID)), roots, runner)
}

fn closure_hashes_on(
    machine: Option<String>,
    roots: &BTreeSet<String>,
    runner: &Runner,
) -> Result<Vec<String>> {
    let kept = machine.and_then(|machine| place(&machine, roots, runner));
    if let Some((store, file)) = &kept {
        if let Some(lines) = read(store, file, roots) {
            return Ok(lines);
        }
    }
    let lines = ask(roots, runner)?;
    if let Some((store, file)) = &kept {
        // An answer that cannot be kept is asked for again next time.
        let _ = keep(store, file, roots, &lines);
    }
    Ok(lines)
}

fn ask(roots: &BTreeSet<String>, runner: &Runner) -> Result<Vec<String>> {
    let mut query = vec!["nix-store".into(), "--query".into(), "--requisites".into()];
    query.extend(roots.iter().cloned());
    let closure = runner.run(&query, true)?;
    let paths: BTreeSet<&str> = closure.lines().collect();
    let mut hashes = vec!["nix-store".into(), "--query".into(), "--hash".into()];
    hashes.extend(paths.into_iter().map(str::to_owned));
    let mut lines: Vec<String> = runner
        .run(&hashes, true)?
        .lines()
        .map(str::to_owned)
        .collect();
    lines.sort();
    Ok(lines)
}

/// Whether `path` is an entry of `/nix/store` with the name Nix gives it: 32 characters of its base 32, `-`, a name.
fn store_entry(path: &str) -> bool {
    let Some(name) = path.strip_prefix("/nix/store/") else {
        return false;
    };
    let Some((hash, rest)) = name.split_at_checked(32) else {
        return false;
    };
    hash.bytes()
        .all(|byte| b"0123456789abcdfghijklmnpqrsvwxyz".contains(&byte))
        && rest.len() > 1
        && rest.starts_with('-')
        && !rest.contains('/')
}

fn hex_of(value: &impl Serialize) -> Option<String> {
    Some(hex::encode(Sha256::digest(serde_json::to_vec(value).ok()?)))
}

/// The id of this machine, or `None` where it has none: no file, an empty one (an image not yet booted) or the word
/// `uninitialized` (systemd before the first boot) would be the same "machine" for all that share a result cache.
fn machine_id(file: &Path) -> Option<String> {
    let id = fs::read_to_string(file).ok()?;
    let id = id.trim();
    (!id.is_empty() && id != "uninitialized").then(|| id.to_owned())
}

/// The result cache and the file for `roots`, or `None` when nothing is remembered. The machine is part of the name: two
/// machines that share a result cache have stores of their own, and a path built on each may hold other bytes.
fn place(machine: &str, roots: &BTreeSet<String>, runner: &Runner) -> Option<(PathBuf, PathBuf)> {
    let store = PathBuf::from(value(&runner.environment, "CCID_RESULT_CACHE")?);
    if !store.is_absolute() || !roots.iter().all(|root| store_entry(root)) {
        return None;
    }
    let name = hex_of(&(FORMAT, machine, roots))?;
    let file = store.join(DIRECTORY).join(format!("{name}.v{FORMAT}.json"));
    Some((store, file))
}

/// Ours to believe: a folder or a plain file (no link) of the group the result cache belongs to, that not everyone may write.
#[cfg(unix)]
fn trusted(store: &Path, meta: &fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    fs::metadata(store).is_ok_and(|root| meta.gid() == root.gid()) && meta.mode() & 0o002 == 0
}

#[cfg(not(unix))]
fn trusted(_: &Path, _: &fs::Metadata) -> bool {
    false
}

fn read(store: &Path, file: &Path, roots: &BTreeSet<String>) -> Option<Vec<String>> {
    let folder = fs::symlink_metadata(file.parent()?).ok()?;
    let meta = fs::symlink_metadata(file).ok()?;
    if !folder.is_dir() || !meta.is_file() || !trusted(store, &folder) || !trusted(store, &meta) {
        return None;
    }
    let mut bytes = Vec::new();
    fs::File::open(file)
        .ok()?
        .take(LARGEST)
        .read_to_end(&mut bytes)
        .ok()?;
    let answer: Answer = serde_json::from_slice(&bytes).ok()?;
    let ours = answer.format == FORMAT
        && answer.roots.iter().eq(roots.iter())
        && !answer.lines.is_empty()
        && hex_of(&(answer.format, &answer.roots, &answer.lines))? == answer.sha256;
    ours.then_some(answer.lines)
}

/// Written new and renamed, with the modes of the verdict store: its folder `2775`, its files `0660`.
fn keep(store: &Path, file: &Path, roots: &BTreeSet<String>, lines: &[String]) -> Option<()> {
    let folder = file.parent()?;
    match fs::DirBuilder::new().create(folder) {
        Ok(()) => shared(folder, 0o2775)?,
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(_) => return None,
    }
    let meta = fs::symlink_metadata(folder).ok()?;
    if !meta.is_dir() || !trusted(store, &meta) {
        return None;
    }
    let roots: Vec<String> = roots.iter().cloned().collect();
    let sha256 = hex_of(&(FORMAT, &roots, lines))?;
    let answer = Answer {
        format: FORMAT,
        roots,
        lines: lines.to_vec(),
        sha256,
    };
    let mut new = tempfile::NamedTempFile::new_in(folder).ok()?;
    shared(new.path(), 0o660)?;
    new.write_all(&serde_json::to_vec(&answer).ok()?).ok()?;
    new.as_file().sync_all().ok()?;
    new.persist(file).ok()?;
    Some(())
}

#[cfg(unix)]
fn shared(path: &Path, mode: u32) -> Option<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).ok()
}

#[cfg(not(unix))]
fn shared(_: &Path, _: u32) -> Option<()> {
    None
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::{collections::BTreeMap, os::unix::fs::PermissionsExt, time::Duration};

    const ROOT: &str = "/nix/store/0123456789abcdfghijklmnpqrsvwxyz-tool-1.0";

    /// A `nix-store` that notes each question and answers two lines.
    fn runner(dir: &Path, store: Option<&Path>) -> Runner {
        let bin = dir.join("nix-store");
        fs::write(
            &bin,
            format!(
                "#!/bin/sh\necho \"$2\" >> {}\nif [ \"$2\" = --requisites ]; then echo {ROOT}; else echo sha256:b; echo sha256:a; fi\n",
                dir.join("asked").display()
            ),
        )
        .unwrap();
        fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();
        let mut environment = BTreeMap::from([("PATH".into(), dir.into())]);
        if let Some(store) = store {
            environment.insert("CCID_RESULT_CACHE".into(), store.into());
        }
        Runner::new(dir.into(), environment, Duration::from_secs(20)).unwrap()
    }

    fn asked(dir: &Path) -> usize {
        fs::read_to_string(dir.join("asked")).map_or(0, |text| text.lines().count())
    }

    fn only_file(store: &Path) -> PathBuf {
        let mut files = fs::read_dir(store.join(DIRECTORY)).unwrap();
        let file = files.next().unwrap().unwrap().path();
        assert!(files.next().is_none());
        file
    }

    /// Whatever the machine the tests run on says about itself, or if it says nothing.
    fn on_a_machine(roots: &BTreeSet<String>, runner: &Runner) -> Result<Vec<String>> {
        closure_hashes_on(Some("a-machine".to_owned()), roots, runner)
    }

    #[test]
    fn a_machine_without_an_id_remembers_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("machine-id");
        assert_eq!(machine_id(&file), None);
        for none in ["", "\n", "uninitialized\n"] {
            fs::write(&file, none).unwrap();
            assert_eq!(machine_id(&file), None, "{none:?}");
        }
        fs::write(&file, "abc\n").unwrap();
        assert_eq!(machine_id(&file).as_deref(), Some("abc"));
        let tools = tempfile::tempdir().unwrap();
        let store = tempfile::tempdir().unwrap();
        let roots = BTreeSet::from([ROOT.to_owned()]);
        let kept = runner(tools.path(), Some(store.path()));
        for _ in 0..2 {
            closure_hashes_on(None, &roots, &kept).unwrap();
        }
        assert_eq!(asked(tools.path()), 4);
        assert_eq!(fs::read_dir(store.path()).unwrap().count(), 0);
    }

    #[test]
    fn a_remembered_answer_is_the_asked_one_and_nix_store_is_not_asked_again() {
        let tools = tempfile::tempdir().unwrap();
        let store = tempfile::tempdir().unwrap();
        let roots = BTreeSet::from([ROOT.to_owned()]);
        let plain = on_a_machine(&roots, &runner(tools.path(), None)).unwrap();
        assert_eq!(plain, ["sha256:a", "sha256:b"]);
        assert_eq!(asked(tools.path()), 2);
        let kept = runner(tools.path(), Some(store.path()));
        assert_eq!(on_a_machine(&roots, &kept).unwrap(), plain);
        assert_eq!(asked(tools.path()), 4);
        assert_eq!(on_a_machine(&roots, &kept).unwrap(), plain);
        assert_eq!(asked(tools.path()), 4);
    }

    #[test]
    fn what_cannot_be_believed_is_asked_again_and_is_no_error() {
        let tools = tempfile::tempdir().unwrap();
        let store = tempfile::tempdir().unwrap();
        let roots = BTreeSet::from([ROOT.to_owned()]);
        let kept = runner(tools.path(), Some(store.path()));
        let plain = on_a_machine(&roots, &kept).unwrap();
        let file = only_file(store.path());
        let good = fs::read_to_string(&file).unwrap();
        for bad in ["", "{", &good.replace("sha256:a", "sha256:c")] {
            let before = asked(tools.path());
            fs::write(&file, bad).unwrap();
            assert_eq!(on_a_machine(&roots, &kept).unwrap(), plain);
            assert_eq!(asked(tools.path()), before + 2);
        }
        // Writable by everyone: not ours to believe.
        fs::set_permissions(&file, fs::Permissions::from_mode(0o666)).unwrap();
        let before = asked(tools.path());
        assert_eq!(on_a_machine(&roots, &kept).unwrap(), plain);
        assert_eq!(asked(tools.path()), before + 2);
        // A link to a good answer is not an answer.
        let elsewhere = store.path().join("elsewhere");
        fs::rename(&file, &elsewhere).unwrap();
        std::os::unix::fs::symlink(&elsewhere, &file).unwrap();
        assert_eq!(on_a_machine(&roots, &kept).unwrap(), plain);
        assert_eq!(asked(tools.path()), before + 4);
        // No result cache to write into: still answered.
        let gone = runner(tools.path(), Some(&store.path().join("missing/deeper")));
        assert_eq!(on_a_machine(&roots, &gone).unwrap(), plain);
    }

    #[test]
    fn only_entries_of_the_store_are_remembered() {
        assert!(store_entry(ROOT));
        for other in [
            "/tmp/0123456789abcdfghijklmnpqrsvwxyz-tool",
            "/nix/store/tool",
            "/nix/store/0123456789abcdfghijklmnpqrsvwxyz",
            "/nix/store/0123456789abcdfghijklmnpqrsvwxyz-tool/bin",
            "/nix/store/eeee456789abcdfghijklmnpqrsvwxyz-tool",
        ] {
            assert!(!store_entry(other), "{other}");
        }
    }
}
