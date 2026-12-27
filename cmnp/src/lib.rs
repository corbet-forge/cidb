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
/// Both `cmnp` (cidb) and `ccidl` (cidc) hold a copy of this exact rule and must stay equal.
pub const STATE_DIR_ENV: &str = "CCID_STATE_DIR";

/// Scheduler job/run variables included in the per-run subfolder hash under `CCID_STATE_DIR`.
/// Constant across all processes of one job (never PID, time, or random), so separate processes
/// in the same job compute the exact same folder while distinct jobs sharing `CCID_STATE_DIR`
/// never collide. Both `cmnp` (cidb) and `ccidl` (cidc) hold a copy of this list and must stay equal.
const STATE_DIR_SCOPE_ENV: &[&str] = &[
    "CI_JOB_ID",
    "CI_PIPELINE_ID",
    "CI_PIPELINE_NUMBER",
    "GITHUB_RUN_ID",
    "GITHUB_RUN_ATTEMPT",
    "GITHUB_JOB",
    "FORGEJO_RUN_ID",
    "FORGEJO_RUN_ATTEMPT",
    "FORGEJO_JOB",
];

/// Deterministic subfolder name under `CCID_STATE_DIR` for one checkout and job.
/// Uses the canonical checkout root and fixed scheduler job/run variables so every writer and
/// reader in the same job computes the same path across processes, while distinct checkouts or
/// jobs sharing `CCID_STATE_DIR` never touch each other's receipts, metrics, or locks.
/// Both `cmnp` (cidb) and `ccidl` (cidc) hold a copy of this exact rule and must stay equal.
fn state_dir_scope(canonical_root: &Path, environment: &Environment) -> String {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(b"ccid-state-dir-v1\0");
    hasher.update(canonical_root.as_os_str().as_encoded_bytes());
    hasher.update(b"\0");
    for name in STATE_DIR_SCOPE_ENV {
        if let Some(val) = value(environment, name) {
            hasher.update(name.as_bytes());
            hasher.update(b"=");
            hasher.update(val.as_bytes());
            hasher.update(b"\0");
        }
    }
    hex::encode(hasher.finalize())[..32].to_owned()
}

/// Directory for per-run state (receipts, cache metrics, executor lock).
/// Defaults to `<root>/.ccid` when `CCID_STATE_DIR` is unset or empty so machines and scripts
/// expecting the old in-tree folder keep working unchanged.
/// When `CCID_STATE_DIR` is set, places state in a deterministic per-checkout and per-job
/// subfolder (`<base>/<scope>`) so checkouts or jobs sharing `CCID_STATE_DIR` never overwrite
/// each other's receipts or metrics.
/// Both `cmnp` (cidb) and `ccidl` (cidc) hold a copy of this exact rule and must stay equal.
pub fn state_dir(root: &Path, environment: &Environment) -> PathBuf {
    match value(environment, STATE_DIR_ENV) {
        Some(dir) => {
            let canonical_root = fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
            let path = PathBuf::from(dir);
            let base = if path.is_absolute() {
                path
            } else {
                canonical_root.join(path)
            };
            base.join(state_dir_scope(&canonical_root, environment))
        }
        None => root.join(".ccid"),
    }
}

pub(crate) fn remove_if_exists(path: &Path) -> Result<()> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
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
