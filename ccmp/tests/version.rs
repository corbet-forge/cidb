//! `ccmp --version` names the crate version, and `ccmp help` lists the flag.

use std::process::Command;

#[test]
fn version_flag_prints_name_and_version() {
    let out = Command::new(env!("CARGO_BIN_EXE_ccmp"))
        .arg("--version")
        .output()
        .expect("run ccmp --version");
    assert!(out.status.success(), "ccmp --version failed: {out:?}");
    assert_eq!(
        String::from_utf8(out.stdout).expect("stdout is text"),
        format!("ccmp {}\n", env!("CARGO_PKG_VERSION"))
    );
}

#[test]
fn help_lists_the_version_flag() {
    let out = Command::new(env!("CARGO_BIN_EXE_ccmp"))
        .arg("help")
        .output()
        .expect("run ccmp help");
    assert!(out.status.success(), "ccmp help failed: {out:?}");
    assert!(String::from_utf8(out.stdout)
        .expect("stdout is text")
        .contains("ccmp --version"));
}
