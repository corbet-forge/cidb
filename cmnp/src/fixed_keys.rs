//! Every digest that names a cached result, from fixed inputs, against literal values. A digest that moves
//! silently throws away every stored result (or, worse, lets two different inputs share one), and a change of
//! a hashing or formatting library is exactly such a move. A value here changes only with a deliberate change
//! of what a key is made of. Linux x86_64 only: the platform is part of the toolchain identity and the key.
use super::shared_cache::{key_inputs, output_digest};
use super::*;
use crate::inputs;
use std::{
    fs::{self, File},
    os::unix::fs::PermissionsExt,
    path::Path,
    time::{Duration, UNIX_EPOCH},
};

fn write(root: &Path, path: &str, content: &str, mode: u32) {
    let path = root.join(path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, content).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(mode)).unwrap();
}

/// A toolchain listing names modification times, so every entry gets the same one, directories last.
fn stamp(path: &Path) {
    if path.is_dir() {
        for entry in fs::read_dir(path).unwrap() {
            stamp(&entry.unwrap().path());
        }
    }
    File::open(path)
        .unwrap()
        .set_modified(UNIX_EPOCH + Duration::from_secs(1_700_000_000))
        .unwrap();
}

fn request(root: &Path, check: &Check, environment: &Environment) -> Request {
    Request {
        repo: root.into(),
        project: "project".into(),
        manifest_arg: ".ci/ccid.toml".into(),
        checks: BTreeMap::from([("t".into(), check.clone())]),
        selected: vec!["t".into()],
        plan: false,
        force: false,
        tool: "ccid".into(),
        tool_revision: "revision".into(),
        environment: environment.clone(),
    }
}

#[test]
fn every_key_of_fixed_inputs_keeps_its_value() {
    let mut got: Vec<(&str, String)> = Vec::new();

    // Source tree, lock files and built outputs.
    let root = tempfile::tempdir().unwrap();
    for (path, content) in [
        ("src/main.txt", "one\n"),
        ("src/deeper/more.txt", "two\n"),
        (".ci/ccid.toml", "schema = 1\n"),
        ("Cargo.lock", "version = 4\n"),
        ("flake.lock", "{}\n"),
    ] {
        write(root.path(), path, content, 0o644);
    }
    write(root.path(), "run.sh", "#!/bin/sh\n", 0o755);
    got.push((
        "file",
        inputs::file_digest(&root.path().join("src/main.txt")).unwrap(),
    ));

    let check = Check {
        kind: "commands".into(),
        commands: vec![vec!["mytool".into(), "--run".into()]],
        ..Check::default()
    };
    let source =
        inputs::source_digest(root.path(), &check, &std::env::vars_os().collect()).unwrap();
    got.push(("source", source.clone()));
    for (name, kind) in [
        ("lock-cargo", "cargo"),
        ("lock-nix", "nix"),
        ("lock-none", "commands"),
    ] {
        let of = Check {
            kind: kind.into(),
            ..check.clone()
        };
        got.push((name, inputs::lock_digest(root.path(), &of).unwrap()));
    }

    // Tools and the directories programs are found in: nothing of the host is on this PATH.
    let tools = tempfile::tempdir().unwrap();
    write(tools.path(), "mytool", "#!/bin/sh\necho v1\n", 0o755);
    write(
        tools.path(),
        "executor",
        "#!/bin/sh\necho executor\n",
        0o755,
    );
    let environment: Environment = [
        ("PATH", tools.path().to_str().unwrap()),
        ("RUSTFLAGS", "-C debuginfo=0"),
        ("CARGO_PROFILE_DEV_DEBUG", "0"),
    ]
    .into_iter()
    .map(|(k, v)| (k.into(), v.into()))
    .collect();
    let runner = Runner::new(
        root.path().into(),
        environment.clone(),
        Duration::from_secs(20),
    )
    .unwrap();
    got.push((
        "tool-set",
        inputs::tool_set_digest(&BTreeMap::from([("tool".into(), "mytool".into())]), &runner)
            .unwrap(),
    ));
    got.push((
        "path",
        inputs::path_identity(root.path(), &environment).unwrap(),
    ));

    // The toolchain identity and the result key, without and with a declared version probe.
    let executor = tools.path().join("executor").to_str().unwrap().to_owned();
    let probed = Check {
        cache_tools: vec![vec!["mytool".into(), "--version".into()]],
        ..check.clone()
    };
    for (identity_name, key_name, of) in [
        ("identity", "key", &check),
        ("identity-probed", "key-probed", &probed),
    ] {
        let identity = tool_identity(
            &runner,
            of,
            &environment,
            &executor,
            "revision",
            &mut BTreeMap::new(),
        )
        .unwrap();
        got.push((identity_name, identity.clone()));
        let key = key_inputs(
            &request(root.path(), of, &environment),
            of,
            "t",
            root.path(),
            source.clone(),
            identity,
            "a".repeat(64),
        )
        .unwrap()
        .key_hex()
        .unwrap();
        got.push((key_name, key));
    }

    // A Rust toolchain outside the store.
    let sysroots = tempfile::tempdir().unwrap();
    let sysroot = sysroots.path().join("stable-fixture");
    for (path, content) in [
        ("lib/rustlib/components", "rustc\ncargo\n"),
        (
            "lib/rustlib/x86_64-unknown-linux-gnu/lib/libstd-1.rlib",
            "std",
        ),
        ("lib/librustc_driver-1.so", "driver"),
        ("bin/rustc", "compiler"),
        ("bin/cargo", "cargo"),
    ] {
        write(&sysroot, path, content, 0o644);
    }
    stamp(&sysroot);
    got.push(("sysroot", inputs::measure_sysroot(&sysroot).unwrap()));

    write(root.path(), "out/a.bin", "built", 0o755);
    write(root.path(), "out/deeper/b.txt", "also built", 0o644);
    got.push((
        "output",
        output_digest(root.path(), &["out".into()]).unwrap(),
    ));

    let expected: Vec<(&str, String)> = [
        (
            "file",
            "2c8b08da5ce60398e1f19af0e5dccc744df274b826abe585eaba68c525434806",
        ),
        (
            "source",
            "478f41480d1218e116f0921c3661f54476b2957c7e75132e1a62d4556d15c911",
        ),
        (
            "lock-cargo",
            "083791b01c1a67ae66aca99070c9ee48082d04307473d494376e6de7cf9a654a",
        ),
        (
            "lock-nix",
            "ca3d163bab055381827226140568f3bef7eaac187cebd76878e0b63e9e442356",
        ),
        (
            "lock-none",
            "02274b4b23e558e90078c73ce25c992ad111f5fbfe0c31a1a7b7eb19180f75e4",
        ),
        (
            "tool-set",
            "9e75fc6966e2e26eff98ca046545e0ff42bc10fb7cda8a0202e4ef97ab94d5f5",
        ),
        (
            "path",
            "965ccdfefb978259d5b91317da369d3ace42cd6f3dc3a61e7a035121bff124de",
        ),
        (
            "identity",
            "de85da6e3c24367f22ed816018d1296a1b3c9e8a94516a13dc8197e49f64ec9a",
        ),
        (
            "key",
            "f5d524793a79d083de25ea96bd5e078bab750f83fbabcb5c8a930523ee7a05e0",
        ),
        (
            "identity-probed",
            "412a7e316918ab30e92fb9826f9461f644f9eb85b45a1ed7ae3f60bddc2a2e3b",
        ),
        (
            "key-probed",
            "46ba0d155ca42518831f62ff1e2699e07cecbbe5f3b732cfab0f64bd9d32a917",
        ),
        (
            "sysroot",
            "e9e1706ea21578c4b16089ce018c5aef5396ea9efd6ca42699bb79c970cdc8c4",
        ),
        (
            "output",
            "8834acaa8095a70a139ba968e9f6f70a724bda2b190d6ed3aba1bd196fc56b15",
        ),
    ]
    .into_iter()
    .map(|(name, value): (&str, &str)| (name, value.to_owned()))
    .collect();
    assert_eq!(got, expected);
}

/// A passed moon probe is remembered under a name made of the version report; under another name it would run again.
#[test]
fn a_remembered_moon_probe_keeps_its_name() {
    let store = tempfile::tempdir().unwrap();
    let marker =
        "moon-probe-v1/binary-e3c9cb5ac424f7914df42c767be90f04f22b72c2ca8a5fbc094f5d8f308fbb7c";
    write(store.path(), marker, "", 0o644);
    super::moon_probe::usable(store.path(), &Environment::new(), "binary", "moon 2.0.0").unwrap();
}
