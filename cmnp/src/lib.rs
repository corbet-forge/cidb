//! cmnp: moon and proto execution behind ccid's stable `cached` command.
//!
//! ccid owns the manifest and check definitions; this crate owns how moon and
//! proto run them. Each selected check becomes one moon task whose command is
//! the ordinary tool check for that check. moon hashes the task's inputs,
//! skips work whose inputs already passed, and can share results through a
//! remote cache. See `templates/` for reference moon and proto configuration.

#![forbid(unsafe_code)]

use std::{
    collections::BTreeMap,
    ffi::OsString,
    fs, io,
    path::{Path, PathBuf},
    sync::atomic::AtomicBool,
};

pub static INTERRUPTED: AtomicBool = AtomicBool::new(false);
pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;
pub type Environment = BTreeMap<OsString, OsString>;

pub mod content_key;
pub mod executor;
pub mod inputs;
pub mod key_lock;
mod process;
mod purity;
mod toolsets;

/// Why a check observes live external state and must not be cached by default.
/// `ccid cached --plan` reports it without running anything.
pub use purity::volatile_reason;

fn failure(message: impl Into<String>) -> Box<dyn std::error::Error + Send + Sync> {
    io::Error::other(message.into()).into()
}

fn validate_command(argv: &[String]) -> Result<()> {
    if argv.first().is_none_or(String::is_empty) || argv.iter().any(|arg| arg.contains('\0')) {
        return Err(failure(
            "Commands require a nonempty executable and arguments without NUL bytes",
        ));
    }
    Ok(())
}

/// Environment variable naming the per-run state folder (receipts, cache metrics, workspace lock).
/// Excluded from cache keys by the `CCID_` prefix in `inputs.rs`.
pub const STATE_DIR_ENV: &str = "CCID_STATE_DIR";

/// Directory for per-run state (receipts, cache metrics, executor lock).
/// Defaults to `<root>/.ccid` when `CCID_STATE_DIR` is unset or empty so machines and scripts
/// expecting the old in-tree folder keep working unchanged.
pub fn state_dir(root: &Path, environment: &Environment) -> PathBuf {
    match value(environment, STATE_DIR_ENV) {
        Some(dir) => {
            let path = PathBuf::from(dir);
            if path.is_absolute() {
                path
            } else {
                root.join(path)
            }
        }
        None => root.join(".ccid"),
    }
}

fn value(environment: &Environment, name: &str) -> Option<String> {
    environment
        .get(&OsString::from(name))
        .filter(|v| !v.is_empty())
        .map(|v| v.to_string_lossy().into_owned())
}

fn event(value: serde_json::Value) {
    println!("{value}");
    append_receipt(&value);
}

/// Optional machine-readable copy of every event, enabled by `CCID_RECEIPT=<file>`.
/// The receipt file is a cached task output, so a result restored from the
/// cache still carries the receipt of the run that produced it.
fn append_receipt(value: &serde_json::Value) {
    use std::io::Write;
    use std::sync::{Mutex, OnceLock};
    static RECEIPT: OnceLock<Option<Mutex<fs::File>>> = OnceLock::new();
    let file = RECEIPT.get_or_init(|| {
        let path = std::env::var_os("CCID_RECEIPT").filter(|p| !p.is_empty())?;
        let path = Path::new(&path);
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            let _ = fs::create_dir_all(parent);
        }
        match fs::OpenOptions::new().create(true).append(true).open(path) {
            Ok(file) => Some(Mutex::new(file)),
            Err(error) => {
                eprintln!("cmnp: cannot open CCID_RECEIPT {}: {error}", path.display());
                None
            }
        }
    });
    if let Some(file) = file {
        if let Ok(mut file) = file.lock() {
            let _ = writeln!(file, "{value}");
        }
    }
}
