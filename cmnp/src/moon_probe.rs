//! Whether this moon can be used, asked of moon itself and not of its version number: a throwaway workspace with a
//! trivial task is run three times, built from the same pieces as a real run (the rendered workspace and task, the
//! shared artifact directories, the report reader), each time in another checkout, as another job would. The second
//! run must reuse the first one's result and restore its outputs. The third has another identity, the one input that
//! tells result keys apart, and must compute: a moon that ignores it would answer a new tree with old outputs.
use super::shared_cache::{output_digest, report, share_artifacts};
use super::*;

/// Where passed probes are remembered beside the store, one file per moon binary and version report (behind a shim the
/// binary on `PATH` stays the same while moon changes). A changed contract needs a new name.
const PASSED: &str = "moon-probe-v1";
const OUTPUT: &str = "probe.out";

/// `digest` identifies the moon binary on `PATH`, `version` is its report; `environment` is the one moon is run with.
/// The error says what was different.
pub(super) fn usable(
    store: &Path,
    environment: &Environment,
    digest: &str,
    version: &str,
) -> std::result::Result<(), String> {
    let marker = store.join(PASSED).join(format!(
        "{digest}-{}",
        hex::encode(Sha256::digest(version.as_bytes()))
    ));
    if marker.is_file() {
        return Ok(());
    }
    contract(environment).map_err(|error| error.to_string())?;
    // Remembering is optional: without it the next job asks again.
    let _ = fs::create_dir_all(store.join(PASSED)).and_then(|()| fs::write(&marker, ""));
    Ok(())
}

fn contract(environment: &Environment) -> Result<()> {
    let parent = value(environment, "RUNNER_TEMP")
        .or_else(|| value(environment, "TMPDIR"))
        .map_or_else(std::env::temp_dir, PathBuf::from);
    let scratch = tempfile::Builder::new()
        .prefix("cmnp-moon-probe-")
        .tempdir_in(parent)?;
    let env = crate::inputs::execution_environment(&Check::default(), environment);
    let check = Check {
        cache_outputs: vec![OUTPUT.into()],
        ..Check::default()
    };
    let outputs = [OUTPUT.to_owned(), format!("{RESULTS}/t.jsonl")];
    let run = |checkout: &str, identity: &str, word: &str| -> Result<(String, String, String)> {
        let root = scratch.path().join(checkout);
        fs::create_dir_all(&root)?;
        let runner = Runner::asking(root.clone(), env.clone(), super::job_time(environment))?;
        runner.run(&argv(&["git", "init", "-q"]), true)?;
        runner.run(
            &argv(&[
                "git",
                "-c",
                "user.name=probe",
                "-c",
                "user.email=probe@localhost",
                "-c",
                "commit.gpgsign=false",
                "-c",
                "core.hooksPath=/dev/null",
                "commit",
                "-q",
                "--allow-empty",
                "-m",
                "probe",
            ]),
            true,
        )?;
        // The task's command is `sh check ...`. The script is not an input, so each checkout writes its own word:
        // the first one's word in the second checkout can only have been restored.
        fs::write(
            root.join("check"),
            format!("mkdir -p {RESULTS} && echo {word} > {OUTPUT} && : > {RESULTS}/t.jsonl\n"),
        )?;
        share_artifacts(&root, &scratch.path().join("store"))?;
        write_generated(
            &root.join(".moon/workspace.yml"),
            &render_workspace("probe", &default_branch(&root)),
        )?;
        write_generated(
            &root.join("moon.yml"),
            &render_tasks(
                &BTreeMap::from([("t".into(), check.clone())]),
                &["t".into()],
                "manifest",
                "sh",
                &BTreeMap::from([("t".into(), identity.repeat(64))]),
            ),
        )?;
        runner.run(&argv(&["moon", "run", "probe:t"]), true)?;
        let (status, hash) = report(&root, "probe:t")?;
        let output = output_digest(&root, &outputs)
            .map_err(|error| failure(format!("the declared outputs are missing: {error}")))?;
        Ok((status, hash, output))
    };
    let named = |number: &str, error| failure(format!("the {number} run: {error}"));
    let first = run("first", "0", "computed").map_err(|error| named("first", error))?;
    let second = run("second", "0", "computed-again").map_err(|error| named("second", error))?;
    let other = run("other", "1", "computed-anew").map_err(|error| named("third", error))?;
    let different = if first.0 != "passed" {
        format!("the first run reported `{}`, not `passed`", first.0)
    } else if second.0 != "cached" {
        format!("the second run reported `{}`, not `cached`", second.0)
    } else if second.1 != first.1 {
        "the two runs report different task hashes".into()
    } else if second.2 != first.2 {
        "the cached run did not restore the outputs of the first".into()
    } else if other.0 != "passed" {
        format!(
            "a run with another identity reported `{}`, not `passed`",
            other.0
        )
    } else if other.1 == first.1 {
        "another identity gave the same task hash".into()
    } else if other.2 == first.2 {
        "a run with another identity left the outputs of the first".into()
    } else {
        return Ok(());
    };
    Err(failure(different))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    /// A moon that keeps the contract, except where `$FAULT` says otherwise. It answers with a version that no
    /// released moon has.
    const FAKE: &str = r#"#!/bin/sh
if [ "$1" = --version ]; then echo 'moon 99.0.0'; exit 0; fi
id=$(grep -o 'CCID_TOOL_IDENTITY": "[0-9a-f]*' moon.yml | grep -o '[0-9a-f]*$')
[ "$FAULT" = ignores-inputs ] && id=$(printf '0%.0s' $(seq 64))
hash=$id
[ "$FAULT" = same-hash ] && hash=$(printf '0%.0s' $(seq 64))
store=.moon/cache/outputs/$id
if [ -f $store/done ] && [ "$FAULT" != never-cached ]; then
    status=cached
    [ "$FAULT" = other-hash ] && hash=$(printf 'b%.0s' $(seq 64))
    [ "$FAULT" = no-restore ] || cp -R $store/tree/. .
else
    status=passed
    sh check || exit 1
    mkdir -p $store/tree/.ccid/results
    cp probe.out $store/tree/ && cp .ccid/results/t.jsonl $store/tree/.ccid/results/ && : > $store/done
fi
[ "$FAULT" = first-cached ] && status=cached
[ "$FAULT" = short-hash ] && hash=abc
[ "$FAULT" = fails ] && exit 1
[ "$FAULT" = no-report ] && exit 0
printf '{"context":{"targetStates":{"probe:t":{"hash":"%s"}}},"actions":[{"node":{"action":"run-task","params":{"target":"probe:t"}},"status":"%s"}]}' \
    "$hash" "$status" > .moon/cache/runReport.json
"#;

    fn probe(fault: &str, store: &Path) -> std::result::Result<(), String> {
        probe_as("moon 99.0.0", fault, store)
    }

    fn probe_as(version: &str, fault: &str, store: &Path) -> std::result::Result<(), String> {
        let tools = tempfile::tempdir().unwrap();
        let moon = tools.path().join("moon");
        // FAULT is written into the script: the probe passes moon only the environment of a real run.
        fs::write(&moon, FAKE.replacen('\n', &format!("\nFAULT={fault}\n"), 1)).unwrap();
        fs::set_permissions(&moon, fs::Permissions::from_mode(0o755)).unwrap();
        let path = std::env::var_os("PATH").unwrap_or_default();
        let paths = std::iter::once(tools.path().to_path_buf()).chain(std::env::split_paths(&path));
        let env = Environment::from([
            ("PATH".into(), std::env::join_paths(paths).unwrap()),
            ("HOME".into(), tools.path().into()),
        ]);
        usable(store, &env, "digest", version)
    }

    #[test]
    fn a_moon_that_keeps_the_contract_is_used_whatever_its_version_and_asked_once() {
        let store = tempfile::tempdir().unwrap();
        probe("none", store.path()).unwrap();
        // Remembered: the same binary reporting the same version is not asked again.
        probe("fails", store.path()).unwrap();
        // The same binary on PATH, another moon behind it.
        assert!(probe_as("moon 99.0.1", "fails", store.path()).is_err());
    }

    #[test]
    fn each_broken_point_is_named_and_not_remembered() {
        for (fault, says) in [
            ("fails", "the first run: moon failed"),
            ("no-report", "the first run: "),
            ("short-hash", "the first run: "),
            ("first-cached", "first run reported `cached`"),
            ("never-cached", "second run reported `passed`"),
            ("other-hash", "different task hashes"),
            (
                "no-restore",
                "the second run: the declared outputs are missing",
            ),
            ("ignores-inputs", "another identity reported `cached`"),
            ("same-hash", "another identity gave the same task hash"),
        ] {
            let store = tempfile::tempdir().unwrap();
            let error = probe(fault, store.path()).unwrap_err();
            assert!(error.contains(says), "{fault}: {error}");
            assert!(!store.path().join(PASSED).exists(), "{fault}");
        }
    }

    /// Against the moon on `PATH`: `cargo test -p cmnp -- --ignored real_moon`.
    #[test]
    #[ignore = "needs a real moon on PATH"]
    fn real_moon() {
        let store = tempfile::tempdir().unwrap();
        let env: Environment = std::env::vars_os().collect();
        usable(store.path(), &env, "real", "real").unwrap();
    }
}
