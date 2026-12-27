//! Content snapshots using Git's native pathspec matcher, including archive worktrees.
use crate::{executor::Check, failure, process::Runner, value, Environment, Result};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::Read,
    path::{Path, PathBuf},
};

pub fn file_digest(path: &Path) -> Result<String> {
    let mut file = fs::File::open(path)?;
    let mut hash = Sha256::new();
    let mut buffer = [0; 65536];
    loop {
        let n = file.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        hash.update(&buffer[..n]);
    }
    Ok(hex::encode(hash.finalize()))
}

pub fn executable(name: &str, env: &Environment) -> Result<PathBuf> {
    if Path::new(name).is_absolute() {
        return Ok(Path::new(name).canonicalize()?);
    }
    let paths = env
        .get(std::ffi::OsStr::new("PATH"))
        .ok_or_else(|| failure("Missing tool PATH"))?;
    std::env::split_paths(paths)
        .map(|p| p.join(name))
        .find(|p| p.is_file())
        .ok_or_else(|| failure(format!("Missing cache tool: {name}")))?
        .canonicalize()
        .map_err(Into::into)
}

/// Native Nix closure hashes bind immutable runtime dependencies as well as
/// executable bytes. Non-store tools require explicit additional tool probes
/// for their runtime; deployment supplies the loader through NIX_LD.
pub fn tool_digest(
    name: &str,
    runner: &Runner,
    memo: &mut BTreeMap<Vec<String>, String>,
) -> Result<String> {
    let token = vec!["content-digest".into(), name.into()];
    if let Some(digest) = memo.get(&token) {
        return Ok(digest.clone());
    }
    let digest = tool_set_digest(&BTreeMap::from([("tool".into(), name.into())]), runner)?;
    memo.insert(token, digest.clone());
    Ok(digest)
}

/// Query shared immutable runtime closures once for the complete tool set.
/// Mutable executable bytes remain hashed on every invocation; no mtime memo.
pub fn tool_set_digest(names: &BTreeMap<String, String>, runner: &Runner) -> Result<String> {
    let mut binaries = BTreeMap::new();
    let mut paths = Vec::new();
    for (role, name) in names {
        let path = executable(name, &runner.environment)?;
        binaries.insert(role, file_digest(&path)?);
        paths.push(path);
    }
    let mut roots = BTreeSet::new();
    for path in paths
        .into_iter()
        .chain(value(&runner.environment, "NIX_LD").map(PathBuf::from))
        .chain(
            value(&runner.environment, "NIX_LD_LIBRARY_PATH")
                .into_iter()
                .flat_map(|v| std::env::split_paths(&v).collect::<Vec<_>>()),
        )
    {
        let resolved = path.canonicalize()?;
        if let Ok(relative) = resolved.strip_prefix("/nix/store") {
            if let Some(part) = relative.components().next() {
                roots.insert(
                    Path::new("/nix/store")
                        .join(part.as_os_str())
                        .to_string_lossy()
                        .into_owned(),
                );
            }
        }
    }
    let mut parts = vec![serde_json::to_string(&binaries)?];
    if !roots.is_empty() {
        parts.extend(crate::toolsets::closure_hashes(&roots, runner)?);
    }
    Ok(hex::encode(Sha256::digest(serde_json::to_vec(&parts)?)))
}

#[derive(Serialize)]
struct Leaf {
    path: String,
    kind: &'static str,
    executable: bool,
    digest: Option<String>,
    target: Option<String>,
}

fn leaves(root: &Path, path: &Path, result: &mut BTreeMap<String, Leaf>) -> Result<()> {
    let relative = path
        .strip_prefix(root)?
        .to_str()
        .ok_or_else(|| failure("Input paths require UTF-8"))?
        .replace('\\', "/");
    let meta = fs::symlink_metadata(path)?;
    if meta.is_dir() {
        result.insert(
            relative.clone(),
            Leaf {
                path: relative,
                kind: "directory",
                executable: false,
                digest: None,
                target: None,
            },
        );
        for entry in fs::read_dir(path)? {
            let entry = entry?;
            if entry.file_name() != ".git" {
                leaves(root, &entry.path(), result)?;
            }
        }
    } else if meta.is_symlink() {
        let target = fs::read_link(path)?;
        let resolved = path.canonicalize()?;
        if !resolved.starts_with(root) || !resolved.is_file() {
            return Err(failure(
                "Cached symlinks must resolve to files inside the source closure",
            ));
        }
        result.insert(
            relative.clone(),
            Leaf {
                path: relative,
                kind: "symlink",
                executable: false,
                digest: Some(file_digest(&resolved)?),
                target: Some(
                    target
                        .to_str()
                        .ok_or_else(|| failure("Symlink target requires UTF-8"))?
                        .into(),
                ),
            },
        );
    } else if meta.is_file() {
        #[cfg(unix)]
        let executable = {
            use std::os::unix::fs::PermissionsExt;
            meta.permissions().mode() & 0o111 != 0
        };
        #[cfg(not(unix))]
        let executable = false;
        result.insert(
            relative.clone(),
            Leaf {
                path: relative,
                kind: "file",
                executable,
                digest: Some(file_digest(path)?),
                target: None,
            },
        );
    } else {
        return Err(failure("Special files cannot be cached inputs"));
    }
    Ok(())
}

/// Whether `path` is a task file ccid wrote itself: a run inside the tree (a check that runs ccid on a folder
/// below the root) leaves one there, and it is no source. A `moon.yml` of anyone else stays an input, and so does one
/// git tracks, whatever it begins with: a committed one is read by whatever reads the tree.
fn generated_tasks(root: &Path, path: &str, tracked: &BTreeSet<String>) -> bool {
    path.ends_with("/moon.yml")
        && !tracked.contains(path)
        && fs::symlink_metadata(root.join(path)).is_ok_and(|entry| entry.is_file())
        && fs::read_to_string(root.join(path))
            .is_ok_and(|text| text.starts_with(crate::executor::MARKER))
}

/// Git supplies glob semantics; no hand-written glob implementation. An archive
/// receives a temporary metadata directory, never an invented source commit.
pub fn source_digest(root: &Path, check: &Check, env: &Environment) -> Result<String> {
    let metadata = tempfile::tempdir()?;
    let mut git = vec!["git".into(), "-c".into(), "core.hooksPath=/dev/null".into()];
    let runner = Runner::asking(root.into(), env.clone(), crate::executor::job_time(env))?;
    if !root.join(".git").exists() {
        git.extend([
            "--git-dir".into(),
            metadata.path().to_string_lossy().into_owned(),
            "--work-tree".into(),
            root.to_string_lossy().into_owned(),
        ]);
        let mut init = git.clone();
        init.extend(["init".into(), "--quiet".into()]);
        runner.run(&init, true)?;
    }
    for output in &check.cache_outputs {
        let mut tracked = git.clone();
        tracked.extend([
            "ls-files".into(),
            "--cached".into(),
            "-z".into(),
            "--".into(),
            output.clone(),
        ]);
        if !runner.run_raw(&tracked)?.is_empty() {
            return Err(failure(
                "Cached outputs must not overwrite tracked source inputs",
            ));
        }
    }
    // What git tracks of the task files. An archive tracks nothing it could be asked about, so none is left out there.
    let tracked_tasks: Option<BTreeSet<String>> = if root.join(".git").exists() {
        let mut ask = git.clone();
        ask.extend(["ls-files", "--cached", "-z", "--", ":(glob)**/moon.yml"].map(str::to_owned));
        Some(
            runner
                .run_raw(&ask)?
                .split('\0')
                .map(str::to_owned)
                .collect(),
        )
    } else {
        None
    };
    let mut command = git;
    command.extend([
        "ls-files".into(),
        "--cached".into(),
        "--others".into(),
        "-z".into(),
        "--".into(),
    ]);
    for pattern in check
        .cache_inputs
        .clone()
        .unwrap_or_else(|| vec!["**/*".into()])
    {
        command.push(match pattern.strip_prefix('!') {
            Some(p) => format!(":(glob,exclude){p}"),
            None => format!(":(glob){pattern}"),
        });
    }
    // Locks and tool configuration cannot be accidentally excluded by a narrow declaration.
    let required: &[&str] = match check.kind.as_str() {
        "cargo" => &[
            "**/Cargo.toml",
            "**/Cargo.lock",
            "**/.cargo/**",
            "**/rust-toolchain*",
        ],
        "javascript" => &[
            "**/package.json",
            "**/package-lock.json",
            "**/pnpm-lock.yaml",
            "**/bun.lock*",
            "**/deno.lock",
            "**/deno.json*",
            "**/bunfig.toml",
            "**/.npmrc",
            "**/pnpm-workspace.yaml",
        ],
        "nix" => &["**/*"],
        // A narrow custom-command source declaration must not omit dependency
        // resolution or compiler configuration for any supported ecosystem.
        "commands" => &[
            "**/Cargo.toml",
            "**/Cargo.lock",
            "**/.cargo/**",
            "**/rust-toolchain*",
            "**/go.mod",
            "**/go.sum",
            "**/go.work",
            "**/go.work.sum",
            "**/package.json",
            "**/package-lock.json",
            "**/npm-shrinkwrap.json",
            "**/pnpm-lock.yaml",
            "**/pnpm-workspace.yaml",
            "**/bun.lock*",
            "**/bunfig.toml",
            "**/yarn.lock",
            "**/.yarnrc*",
            "**/.npmrc",
            "**/deno.json*",
            "**/deno.lock",
            "**/tsconfig*.json",
            "**/pyproject.toml",
            "**/uv.lock",
            "**/requirements*.txt",
            "**/poetry.lock",
            "**/Pipfile*",
            "**/.python-version",
            "**/flake.nix",
            "**/flake.lock",
            "**/typst.toml",
            "**/CMakeLists.txt",
            "**/CMakePresets.json",
            "**/conan.lock",
            "**/vcpkg.json",
            "**/vcpkg-configuration.json",
            "**/Dockerfile*",
            "**/.dockerignore",
            "**/docker-bake.*",
            "**/.prototools",
            "**/.tool-versions",
            "**/buf.lock",
            "**/.terraform.lock.hcl",
        ],
        _ => &[],
    };
    for path in [
        ".git/**",
        ".moon/**",
        ".ccid/**",
        "moon.yml",
        "target/**",
        "node_modules/**",
    ] {
        command.push(format!(":(glob,exclude){path}"));
    }
    // Declared outputs are not source inputs. Tracked output/input overlap is
    // rejected below instead of silently hiding source dependencies.
    for output in &check.cache_outputs {
        command.push(format!(":(glob,exclude){output}"));
        command.push(format!(":(glob,exclude){output}/**"));
    }
    let selected = runner.run_raw(&command)?;
    let mut files: BTreeSet<String> = selected
        .split('\0')
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect();
    if !required.is_empty() {
        let separator = command
            .iter()
            .position(|s| s == "--")
            .ok_or_else(|| failure("Missing pathspec boundary"))?;
        command.truncate(separator + 1);
        command.extend(required.iter().map(|s| format!(":(glob){s}")));
        // Required paths are gathered separately so a negative user glob cannot hide them.
        let forced = runner.run_raw(&command)?;
        files.extend(
            forced
                .split('\0')
                .filter(|s| !s.is_empty())
                .map(str::to_owned),
        );
    }
    let mut snapshot = BTreeMap::new();
    for path in files {
        if path
            .split('/')
            .any(|p| matches!(p, ".git" | ".moon" | ".ccid" | "target" | "node_modules"))
            || path == "moon.yml"
            || tracked_tasks
                .as_ref()
                .is_some_and(|tracked| generated_tasks(root, &path, tracked))
        {
            continue;
        }
        leaves(root, &root.join(path), &mut snapshot)?;
    }
    if snapshot.is_empty() {
        return Err(failure("Empty input closure is not cacheable"));
    }
    Ok(hex::encode(Sha256::digest(serde_json::to_vec(
        &snapshot.values().collect::<Vec<_>>(),
    )?)))
}

pub fn lock_digest(root: &Path, check: &Check) -> Result<String> {
    let candidates: &[&str] = match check.kind.as_str() {
        "cargo" => &["Cargo.lock"],
        "nix" => &["flake.lock"],
        "javascript" => match check.manager.as_deref().unwrap_or("npm") {
            "npm" => &["package-lock.json"],
            "pnpm" => &["pnpm-lock.yaml"],
            "bun" => &["bun.lock", "bun.lockb"],
            "deno" => &["deno.lock"],
            _ => return Err(failure("Unsupported package manager")),
        },
        _ => return Ok(hex::encode(Sha256::digest(b"no-dependency-lock"))),
    };
    for candidate in candidates {
        if root.join(candidate).is_file() {
            return file_digest(&root.join(candidate));
        }
    }
    Err(failure("Result caching requires a dependency lockfile"))
}

/// Identity of the directories a command check finds programs in.
///
/// Nix store entries are content addressed, so their store path names them
/// exactly. Entries inside the repository are covered by the source digest.
/// Any other directory is mutable: it contributes a digest of its listing
/// (name, kind, size, link target), so an upgraded tool
/// changes the key. Absent entries cannot supply tools and are skipped. The
/// location of a mutable directory is deliberately not part of the identity.
pub fn path_identity(root: &Path, env: &Environment) -> Result<String> {
    let path = env
        .get(std::ffi::OsStr::new("PATH"))
        .ok_or_else(|| failure("Missing tool PATH"))?;
    let root = root.canonicalize().ok();
    let mut parts = Vec::new();
    for entry in std::env::split_paths(path) {
        let Ok(resolved) = entry.canonicalize() else {
            continue;
        };
        if root.as_ref().is_some_and(|r| resolved.starts_with(r)) {
            continue;
        }
        if let Ok(relative) = resolved.strip_prefix("/nix/store") {
            if let Some(part) = relative.components().next() {
                parts.push(format!("store:{}", part.as_os_str().to_string_lossy()));
                continue;
            }
        }
        parts.push(format!("listing:{}", directory_listing_digest(&resolved)?));
    }
    Ok(hex::encode(Sha256::digest(parts.join("\n").as_bytes())))
}

fn directory_listing_digest(directory: &Path) -> Result<String> {
    let mut entries = Vec::new();
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        let meta = fs::symlink_metadata(entry.path())?;
        let detail = if meta.is_symlink() {
            format!("link {}", fs::read_link(entry.path())?.display())
        } else {
            format!("file {}", meta.len())
        };
        entries.push(format!("{} {detail}", entry.file_name().to_string_lossy()));
    }
    entries.sort();
    Ok(hex::encode(Sha256::digest(entries.join("\n").as_bytes())))
}

/// Identity of a Rust toolchain whose sysroot is NOT an immutable store path (a rustup or system
/// toolchain, as on the CI runners), so that its checks can still use the result cache. Two
/// compilers share it only if all of these agree:
/// - the toolchain's name (the sysroot's directory name, for example `stable-x86_64-unknown-linux-gnu`);
/// - the components rustup recorded (`lib/rustlib/components`) and the installed targets (each
///   `lib/rustlib/<target>/lib`), listed explicitly so that a target or component added later
///   changes the identity;
/// - the listing of the toolchain's own files (`toolchain_listing`): every entry's relative path,
///   kind, size and modification time, and each link's target;
/// - the content of the compiler driver library (`lib/librustc_driver-*.so`, `.dylib` or `.dll`)
///   and of `bin/rustc`.
///
/// The caller adds `rustc -vV` and `cargo -vV`. Anything unreadable is an error, so the check runs
/// uncached and says why.
pub fn measure_sysroot(sysroot: &Path) -> Result<String> {
    let name = sysroot
        .file_name()
        .ok_or_else(|| failure("toolchain sysroot has no name"))?
        .to_string_lossy()
        .into_owned();
    let rustlib = sysroot.join("lib/rustlib");
    let components = match fs::read_to_string(rustlib.join("components")) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            "(no component record)".into()
        }
        Err(error) => {
            return Err(failure(format!(
                "toolchain component record unreadable: {error}"
            )))
        }
    };
    let mut targets = Vec::new();
    for entry in fs::read_dir(&rustlib)
        .map_err(|error| failure(format!("toolchain target directory unreadable: {error}")))?
    {
        let entry = entry?;
        if entry.path().join("lib").is_dir() {
            targets.push(entry.file_name().to_string_lossy().into_owned());
        }
    }
    targets.sort();
    let mut listing = Vec::new();
    toolchain_listing(sysroot, &mut listing)
        .map_err(|error| failure(format!("toolchain sysroot listing unreadable: {error}")))?;
    listing.sort();
    let mut drivers = Vec::new();
    for entry in fs::read_dir(sysroot.join("lib"))? {
        let path = entry?.path();
        let file = path.file_name().unwrap_or_default().to_string_lossy();
        if file.starts_with("librustc_driver-") || file.starts_with("rustc_driver-") {
            drivers.push(format!("{file} {}", file_digest(&path)?));
        }
    }
    for entry in fs::read_dir(sysroot.join("bin"))? {
        let path = entry?.path();
        let file = path.file_name().unwrap_or_default().to_string_lossy();
        if file.starts_with("rustc_driver-") && file.ends_with(".dll") {
            drivers.push(format!("{file} {}", file_digest(&path)?));
        }
    }
    if drivers.is_empty() {
        return Err(failure("toolchain sysroot has no compiler driver library"));
    }
    drivers.sort();
    let rustc = ["bin/rustc", "bin/rustc.exe"]
        .iter()
        .map(|file| sysroot.join(file))
        .find(|path| path.is_file())
        .ok_or_else(|| failure("toolchain sysroot has no bin/rustc"))?;
    let parts = [
        format!("toolchain {name}"),
        format!("components {components}"),
        format!("targets {}", targets.join(" ")),
        format!(
            "listing {}",
            hex::encode(Sha256::digest(listing.join("\n").as_bytes()))
        ),
        format!("drivers {}", drivers.join(" ")),
        format!("rustc {}", file_digest(&rustc)?),
    ];
    Ok(hex::encode(Sha256::digest(parts.join("\n").as_bytes())))
}

/// The toolchain's own files, never the rest of a shared prefix: a distribution's toolchain has the
/// sysroot `/usr`, and walking all of it would cost every check and change with any package update.
/// Listed: all of `lib/rustlib`, the entries of `lib/` that are the compiler's libraries, and the
/// entries of `bin/` that are the toolchain's programs.
/// Prefixes are narrow on purpose (`libstd-`, not `libstd`, which would take in GCC's `libstdc++`),
/// and cargo's programs are named exactly (third-party `cargo-*` subcommands also live in `/usr/bin`).
const TOOLCHAIN_LIBRARIES: &[&str] = &["librustc", "libLLVM", "libstd-", "rustc_driver"];
const TOOLCHAIN_PROGRAMS: &[&str] = &["rustc", "rustdoc", "clippy-driver", "rustfmt", "rust-"];
const CARGO_PROGRAMS: &[&str] = &["cargo", "cargo-clippy", "cargo-fmt"];

fn toolchain_program(name: &str) -> bool {
    let stem = name.strip_suffix(".exe").unwrap_or(name);
    CARGO_PROGRAMS.contains(&stem)
        || TOOLCHAIN_PROGRAMS
            .iter()
            .any(|prefix| name.starts_with(prefix))
}

fn toolchain_listing(sysroot: &Path, listing: &mut Vec<String>) -> Result<()> {
    sysroot_listing(sysroot, &sysroot.join("lib/rustlib"), listing, &|_| true)?;
    let library = |name: &str| {
        TOOLCHAIN_LIBRARIES
            .iter()
            .any(|prefix| name.starts_with(prefix))
    };
    let program = |name: &str| toolchain_program(name);
    for (directory, keep) in [
        ("lib", &library as &dyn Fn(&str) -> bool),
        ("bin", &program as &dyn Fn(&str) -> bool),
    ] {
        let directory = sysroot.join(directory);
        if directory.is_dir() {
            sysroot_listing(sysroot, &directory, listing, keep)?;
        }
    }
    Ok(())
}

/// [`measure_sysroot`] once per process and toolchain installation: every cached check of a run asks,
/// and measuring costs a few hundred milliseconds (most of it the driver library's digest). The
/// memory is keyed on the sysroot and on a cheap signature of the files an installation or update
/// replaces (size, modification time and inode of `lib/rustlib`, its component record and channel
/// manifest, `bin/rustc` and the driver library), so that a long-lived process measures again after
/// an update.
pub fn sysroot_identity(sysroot: &Path) -> Result<String> {
    use std::sync::{Mutex, OnceLock};
    static KNOWN: OnceLock<Mutex<BTreeMap<String, String>>> = OnceLock::new();
    let key = sysroot_signature(sysroot)?;
    let known = KNOWN.get_or_init(Default::default);
    if let Some(identity) = known
        .lock()
        .map_err(|_| failure("toolchain identity memory poisoned"))?
        .get(&key)
    {
        return Ok(identity.clone());
    }
    let identity = measure_sysroot(sysroot)?;
    known
        .lock()
        .map_err(|_| failure("toolchain identity memory poisoned"))?
        .insert(key, identity.clone());
    Ok(identity)
}

fn sysroot_signature(sysroot: &Path) -> Result<String> {
    let mut paths = vec![
        sysroot.join("lib/rustlib"),
        sysroot.join("lib/rustlib/components"),
        sysroot.join("lib/rustlib/multirust-channel-manifest.toml"),
        sysroot.join("bin/rustc"),
        sysroot.join("bin/rustc.exe"),
    ];
    for directory in ["lib", "bin"] {
        if let Ok(entries) = fs::read_dir(sysroot.join(directory)) {
            for entry in entries {
                let path = entry?.path();
                if path
                    .file_name()
                    .is_some_and(|name| name.to_string_lossy().contains("rustc_driver-"))
                {
                    paths.push(path);
                }
            }
        }
    }
    paths.sort();
    let mut parts = vec![sysroot.display().to_string()];
    for path in paths {
        parts.push(match fs::metadata(&path) {
            Ok(meta) => {
                let modified = meta
                    .modified()?
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap_or_default();
                #[cfg(unix)]
                let inode = std::os::unix::fs::MetadataExt::ino(&meta);
                #[cfg(not(unix))]
                let inode = 0u64;
                format!(
                    "{} {} {}.{:09} {inode}",
                    path.display(),
                    meta.len(),
                    modified.as_secs(),
                    modified.subsec_nanos()
                )
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                format!("{} absent", path.display())
            }
            Err(error) => return Err(error.into()),
        });
    }
    Ok(parts.join("\n"))
}

fn sysroot_listing(
    root: &Path,
    directory: &Path,
    listing: &mut Vec<String>,
    keep: &dyn Fn(&str) -> bool,
) -> Result<()> {
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        if !keep(&entry.file_name().to_string_lossy()) {
            continue;
        }
        let path = entry.path();
        let meta = fs::symlink_metadata(&path)?;
        let relative = path.strip_prefix(root)?.to_string_lossy().into_owned();
        let modified = meta
            .modified()?
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default();
        let stamp = format!("{}.{:09}", modified.as_secs(), modified.subsec_nanos());
        if meta.is_symlink() {
            listing.push(format!(
                "{relative} link {} {stamp}",
                fs::read_link(&path)?.display()
            ));
        } else if meta.is_dir() {
            listing.push(format!("{relative} directory {stamp}"));
            sysroot_listing(root, &path, listing, &|_| true)?;
        } else {
            listing.push(format!("{relative} file {} {stamp}", meta.len()));
        }
    }
    Ok(())
}

/// Digest of the cargo configuration the runner supplies through
/// `CARGO_HOME` (`config.toml` or `config`): target linkers, rustflags,
/// source replacement. Absent files are distinct from empty ones.
pub fn cargo_home_config(env: &Environment) -> Result<String> {
    let Some(home) = env.get(std::ffi::OsStr::new("CARGO_HOME")) else {
        return Ok("no-cargo-home".into());
    };
    let mut parts = Vec::new();
    for name in ["config.toml", "config"] {
        let path = Path::new(home).join(name);
        parts.push(if path.is_file() {
            format!("{name}:{}", file_digest(&path)?)
        } else {
            format!("{name}:absent")
        });
    }
    Ok(parts.join(" "))
}

pub const SEMANTIC_ENV: &[&str] = &[
    // Build environment supplied by the runner's toolchain wrapper (values are
    // content-addressed store paths): where headers, libraries and tools are.
    "PKG_CONFIG_PATH",
    "PKG_CONFIG_SYSROOT_DIR",
    "LD_LIBRARY_PATH",
    "LIBRARY_PATH",
    "CPATH",
    "C_INCLUDE_PATH",
    "CPLUS_INCLUDE_PATH",
    "NIX_CFLAGS_COMPILE",
    "NIX_CFLAGS_LINK",
    "NIX_LDFLAGS",
    "OPENSSL_DIR",
    "OPENSSL_LIB_DIR",
    "OPENSSL_INCLUDE_DIR",
    "PYTHONPATH",
    "NODE_PATH",
    "CHROME_BIN",
    "CHROMEDRIVER",
    "RUSTFLAGS",
    "CARGO_ENCODED_RUSTFLAGS",
    "RUSTDOCFLAGS",
    "CARGO_ENCODED_RUSTDOCFLAGS",
    "RUSTC_BOOTSTRAP",
    "RUSTUP_TOOLCHAIN",
    "CARGO_BUILD_TARGET",
    "CARGO_INCREMENTAL",
    "CI_LINKER",
    "CI_TEST_THREADS",
    "RUST_TEST_THREADS",
    "CC",
    "CXX",
    "CFLAGS",
    "CXXFLAGS",
    "LDFLAGS",
    "NIX_CONFIG",
    "NODE_OPTIONS",
    "NODE_ENV",
    "GOOS",
    "GOARCH",
    "GOAMD64",
    "GOARM",
    "GOFLAGS",
    "GOEXPERIMENT",
    "GOTOOLCHAIN",
    "CGO_ENABLED",
    "CGO_CFLAGS",
    "CGO_CPPFLAGS",
    "CGO_CXXFLAGS",
    "CGO_LDFLAGS",
    "PYTHONHASHSEED",
    "PYTHONOPTIMIZE",
    "TZ",
    "LANG",
    "LC_ALL",
];

/// Runner plumbing forwarded to cacheable work without entering the key.
const PLUMBING: &[&str] = &[
    "PATH",
    "HOME",
    "CARGO_HOME",
    "RUSTUP_HOME",
    "CARGO_TARGET_DIR",
    "CI_CACHE_ROOT",
    "CI_REPOSITORY_URL",
    "CI_JOBS",
    "CI_MEMORY_MB",
    "CI_MEMORY_PER_JOB_MB",
    "CI_MIN_AVAILABLE_MB",
    "CI_TIMEOUT",
    "CI_NIX_JOBS",
    "CI_NIX_CORES",
    // The rest of ccid's admission inputs (docs/execution.md of ccid): the ledger directory that the jobs of every runner
    // slot share, the admission wait and the I/O and memory pressure bounds. Without them the task's ccid kept its admission ledger in the
    // task's own temporary directory and never waited. (CI_TEST_THREADS is semantic environment: forwarded and keyed.)
    "CI_ADMISSION_DIR",
    "CI_ADMISSION_WAIT_SECONDS",
    "CI_MAX_IO_PSI_AVG10",
    "CI_MAX_MEMORY_PSI_AVG10",
    "TMPDIR",
    "RUNNER_TEMP",
    "RUSTC_WRAPPER",
    // Where the pinned tool releases are fetched from (a read-only package base, no credential): the channel test of ccid fetches each release from it.
    "CCID_TOOL_URL",
    "SCCACHE_DIR",
    "SCCACHE_CACHE_SIZE",
    // Native caches validate their own entries. Their location must reach
    // checked commands without introducing machine paths into content keys.
    "CCACHE_DIR",
    "GOCACHE",
    "GOMODCACHE",
    "npm_config_cache",
    "NPM_CONFIG_CACHE",
    "npm_config_store_dir",
    "pnpm_config_store_dir",
    "PNPM_HOME",
    "YARN_CACHE_FOLDER",
    "UV_CACHE_DIR",
    "UV_PYTHON_INSTALL_DIR",
    "PIP_CACHE_DIR",
    "BUN_INSTALL_CACHE_DIR",
    "BUN_RUNTIME_TRANSPILER_CACHE_PATH",
    "DENO_DIR",
    "NODE_COMPILE_CACHE",
    "TSC_CACHE_DIR",
    "PLAYWRIGHT_BROWSERS_PATH",
    "PUPPETEER_CACHE_DIR",
    "TYPST_PACKAGE_CACHE_PATH",
    "WASM_PACK_CACHE",
    "XDG_CACHE_HOME",
    "NIX_CACHE_HOME",
    "NIX_REMOTE",
    "BUILDKIT_HOST",
    "TF_PLUGIN_CACHE_DIR",
    "SSL_CERT_FILE",
    "NIX_SSL_CERT_FILE",
    "NIX_LD",
    "NIX_LD_LIBRARY_PATH",
    "PROTO_HOME",
    "MOON_HOME",
    "CCID_REMOTE_CACHE",
    "CMNP_TIME",
    // Where a check finds the release channel's fleet data, and the runner's extra spellings of the forge host. The
    // caller keys the fleet data itself (its digest is declared environment, `cache_env`, of every check that reads it);
    // a location or a host spelling names a machine, not the check, so both are forwarded and never keyed.
    "CCID_FLEET_FILE",
    "CCID_FORGE_HOSTS",
    // The retained store (`ccid retained`, exported by `ccid job-run`). The store is content-addressed and the digest a
    // check asks for stands in its own script, so where the folder is changes no result: forwarded, never keyed.
    "CI_RETAINED_ROOT",
    // How long `wasm-bindgen-test-runner` gives a browser test program. A longer limit cannot change a passed result, it
    // only turns a too-slow failure into a pass: forwarded, never keyed.
    "WASM_BINDGEN_TEST_TIMEOUT",
    // Where a cached task finds the resolved locks its key names. The caller keys their digest (`CCID_GIT_RESOLUTION`,
    // declared environment of the check) and the task verifies the files against it, so the location is forwarded and
    // never keyed.
    "CCID_RESOLVED_LOCKS",
    // Where a coverage run finds a stored measurement and the digest of what it must have been made from (`ccid cached` sets
    // both). The measurement is of those sources, tools and environment or it is not used: forwarded, never keyed.
    "CCID_COVERAGE_STORE",
    "CCID_COVERAGE_SOURCES",
    // The machine's heavy-eval lock file (`HEAVY_LOCK`, else the CI runner slot's own pool file `CCID_HEAVY_LOCK`). A tool a check runs takes the same lock the
    // caller would, so the name is forwarded; it names a machine and a slot, not the check, so it is never keyed (a per-slot value would otherwise give every slot its own cache key).
    "CCID_HEAVY_LOCK",
    "HEAVY_LOCK",
    // The seat of the admitted run a caller is inside of (`cida admit`). The task's ccid then does not wait for the
    // heavy-eval lock, whose holder may wait for what that seat holds. It names a run, not the check: never keyed.
    "CIDA_ADMIT_HELD",
    // The runner host's jobserver FIFO (ccid `CCID_JOBSERVER`): the task's ccid points its compilers at the host's one token
    // pool. It names a machine, not the check, so it is forwarded and never keyed.
    "CCID_JOBSERVER",
    // How a dependency fetch reaches its sources. A runner slot hands the job its own git configuration
    // (`GIT_CONFIG_SYSTEM`), which routes the forge's addresses to a local read-only copy, and `ccid job-run` sets
    // `CARGO_NET_GIT_FETCH_WITH_CLI` so cargo fetches with git, which reads that configuration (cargo's own git client
    // does not). They name a machine's file and a fetch method, not the check: forwarded, never keyed. `GIT_CONFIG_GLOBAL`
    // is not forwarded (no runner needs it, and a global git configuration can carry credential helpers); a check that
    // needs it declares it in `cache_env`. The `GIT_CONFIG_COUNT` pairs stay limited to `url.*.insteadOf`
    // (`forward_instead_of`): a pair can carry a credential helper or an extra header.
    "CARGO_NET_GIT_FETCH_WITH_CLI",
    "GIT_CONFIG_SYSTEM",
];

/// Name prefixes and exact names of inherited variables that vary per run, name
/// a job or a location, or reach the network: never forwarded to cacheable work.
const AMBIENT_EXCLUDED_PREFIXES: &[&str] = &[
    "CI_",
    "CCID_",
    "CROW_",
    "CFRG_",
    "SOURCE_",
    "CARGO_TARGET_",
    "DRONE_",
    "PULLREQUEST_",
    "WOODPECKER_",
    "GITHUB_",
    "GITLAB_",
    // The scheduler (Forgejo Actions) and the systemd unit of the runner name
    // the current run, job and process: never a check input.
    "FORGEJO_",
    "ACTIONS_",
    "RUNNER_",
    "KUBERNETES_",
    "BUILDKIT_",
    "GIT_",
    "SSH_",
    "GPG_",
    "DBUS_",
    "MOON_",
    "XDG_RUNTIME_",
    "BASH_FUNC_",
];
const AMBIENT_EXCLUDED_NAMES: &[&str] = &[
    "PWD",
    "OLDPWD",
    "SHLVL",
    "_",
    "HOSTNAME",
    "TERM",
    "COLORTERM",
    "LINES",
    "COLUMNS",
    "LS_COLORS",
    "MAIL",
    "TEMP",
    "TMP",
    "USER",
    "LOGNAME",
    "USERPROFILE",
    "TEMPDIR",
    "NIX_BUILD_TOP",
    "NIX_LOG_FD",
    // One systemd invocation of the runner service, not the check.
    "INVOCATION_ID",
    "JOURNAL_STREAM",
    "SYSTEMD_EXEC_PID",
    "NOTIFY_SOCKET",
    "WATCHDOG_PID",
    "WATCHDOG_USEC",
    "MANAGERPID",
    "LISTEN_FDS",
    "LISTEN_PID",
    "LISTEN_FDNAMES",
];

/// Attributes `nix-shell` exports into the shell it runs. They describe this
/// shell invocation (and repeat the pinned tool closure the key already binds
/// through `PATH`), not the check's inputs.
const NIX_SHELL_ATTRIBUTES: &[&str] = &[
    "buildInputs",
    "nativeBuildInputs",
    "propagatedBuildInputs",
    "propagatedNativeBuildInputs",
    "depsBuildBuild",
    "depsBuildBuildPropagated",
    "depsBuildHost",
    "depsBuildTarget",
    "depsHostHost",
    "depsHostHostPropagated",
    "depsTargetTarget",
    "depsTargetTargetPropagated",
    "shellHook",
    "phases",
    "prePhases",
    "postPhases",
    "configurePhase",
    "buildPhase",
    "checkPhase",
    "installPhase",
    "fixupPhase",
    "distPhase",
    "installCheckPhase",
    "unpackPhase",
    "patchPhase",
    "buildFlags",
    "configureFlags",
    "cmakeFlags",
    "makeFlags",
    "mesonFlags",
    "ninjaFlags",
    "patches",
    "sourceRoot",
    "name",
    "system",
    "out",
    "outputs",
    "outputHash",
    "outputHashAlgo",
    "outputHashMode",
];
const CREDENTIAL_FRAGMENTS: &[&str] = &[
    "TOKEN",
    "SECRET",
    "PASSWORD",
    "PASSWD",
    "NETRC",
    "CREDENTIAL",
    "AUTH",
    "PRIVATE_KEY",
    "API_KEY",
];

/// Inherited variables a custom `commands` check keeps seeing as it would
/// uncached: everything the runner provides except per-run state, credentials
/// and plumbing. They are forwarded AND keyed, so a different toolchain
/// environment can never replay another environment's result. Typed kinds
/// (cargo, javascript, nix) keep their declared environment contract.
/// Per-job directories the runner announces (scratch, working directory): any
/// variable whose value lives under one is about this job, not the check.
fn job_locations(env: &Environment) -> Vec<String> {
    ["TMPDIR", "RUNNER_TEMP", "TEMP", "TMP", "PWD"]
        .iter()
        .filter_map(|name| env.get(std::ffi::OsStr::new(name)))
        .filter_map(|value| value.to_str())
        .filter(|value| Path::new(value).is_absolute() && value.matches('/').count() >= 2)
        .map(str::to_owned)
        .collect()
}
fn names_job_location(value: &str, locations: &[String]) -> bool {
    value.contains("/ccid-job-") || locations.iter().any(|l| value.starts_with(l.as_str()))
}

/// Kubernetes-style service discovery variables (`<SERVICE>_SERVICE_HOST`,
/// `<SERVICE>_PORT_1234_TCP_ADDR`, ...) describe the cluster, not the check.
fn service_discovery(name: &str) -> bool {
    name.ends_with("_SERVICE_HOST")
        || name.contains("_SERVICE_PORT")
        || name.contains("_TCP")
        || name.contains("_UDP")
        || (name.ends_with("_PORT") && name.len() > 5)
}

pub fn ambient_names(check: &Check, env: &Environment) -> Vec<String> {
    inherited_names(check, env, false)
}

/// The inherited variables a `commands` check would see but for their value: it points into a folder of this job. A
/// cached check, and one that runs for lack of moon, does not get them unless `cache_env` names them.
pub fn dropped_names(check: &Check, env: &Environment) -> Vec<String> {
    let mut names = inherited_names(check, env, true);
    names.retain(|name| !check.cache_env.contains(name));
    names
}

fn inherited_names(check: &Check, env: &Environment, in_job_folder: bool) -> Vec<String> {
    if check.kind != "commands" {
        return vec![];
    }
    let locations = job_locations(env);
    env.iter()
        .filter(|(_, value)| {
            names_job_location(value.to_str().unwrap_or(""), &locations) == in_job_folder
        })
        .map(|(key, _)| key)
        .filter_map(|key| key.to_str())
        .filter(|name| {
            !name.is_empty()
                && !PLUMBING.contains(name)
                && !SEMANTIC_ENV.contains(name)
                && !name.starts_with("CARGO_PROFILE_")
                && !AMBIENT_EXCLUDED_NAMES.contains(name)
                && !NIX_SHELL_ATTRIBUTES.contains(name)
                && !AMBIENT_EXCLUDED_PREFIXES
                    .iter()
                    .any(|p| name.starts_with(p))
                && !name.contains("_PRESSURE_")
                && !service_discovery(name)
                && !CREDENTIAL_FRAGMENTS
                    .iter()
                    .any(|f| name.to_ascii_uppercase().contains(f))
        })
        .map(str::to_owned)
        .collect()
}

pub fn semantic_environment(check: &Check, env: &Environment) -> BTreeMap<String, Option<String>> {
    SEMANTIC_ENV
        .iter()
        .map(|s| (*s).to_owned())
        .chain(check.cache_env.iter().cloned())
        .chain(ambient_names(check, env))
        .chain(
            env.keys()
                .filter_map(|s| s.to_str())
                .filter(|s| s.starts_with("CARGO_PROFILE_"))
                .map(str::to_owned),
        )
        .map(|key| {
            let v = env
                .get(std::ffi::OsStr::new(&key))
                .map(|v| v.to_string_lossy().into_owned());
            (key, v)
        })
        .collect()
}

/// Forward the runner's `url.*.insteadOf` rewrites as plumbing.
///
/// The land gate serves the commits it is about to push from local mirrors by
/// setting `GIT_CONFIG_COUNT`/`GIT_CONFIG_KEY_n`/`GIT_CONFIG_VALUE_n`, and the
/// rendered script appends its own entries. A cached command's dependency
/// resolution must reach the same objects the key names, so those entries are
/// passed through (renumbered) but never hashed: the resolved commits are the
/// semantic input, not the routing that found them. Other Git configuration
/// (credentials, `safe.directory`, protocol settings) stays out.
fn forward_instead_of(result: &mut Environment, env: &Environment) {
    let count = value(env, "GIT_CONFIG_COUNT")
        .and_then(|text| text.parse::<usize>().ok())
        .unwrap_or(0)
        .min(1024);
    let mut entries = Vec::new();
    for index in 0..count {
        let key = value(env, &format!("GIT_CONFIG_KEY_{index}"));
        let value = value(env, &format!("GIT_CONFIG_VALUE_{index}"));
        let (Some(key), Some(value)) = (key, value) else {
            continue;
        };
        let lowered = key.to_ascii_lowercase();
        if lowered.starts_with("url.") && lowered.ends_with(".insteadof") {
            entries.push((key, value));
        }
    }
    if entries.is_empty() {
        return;
    }
    result.insert("GIT_CONFIG_COUNT".into(), entries.len().to_string().into());
    for (index, (key, value)) in entries.into_iter().enumerate() {
        result.insert(format!("GIT_CONFIG_KEY_{index}").into(), key.into());
        result.insert(format!("GIT_CONFIG_VALUE_{index}").into(), value.into());
    }
}

/// Runtime plumbing is explicit. Credentials and arbitrary inherited variables
/// are not handed to cacheable work. Check-specific semantic env is hashed.
pub fn execution_environment(check: &Check, env: &Environment) -> Environment {
    let mut result = Environment::new();
    for key in PLUMBING
        .iter()
        .copied()
        .chain(SEMANTIC_ENV.iter().copied())
        .chain(check.cache_env.iter().map(String::as_str))
    {
        if let Some(v) = env.get(std::ffi::OsStr::new(key)) {
            result.insert(key.into(), v.clone());
        }
    }
    for key in ambient_names(check, env) {
        if let Some(v) = env.get(std::ffi::OsStr::new(&key)) {
            result.insert(key.into(), v.clone());
        }
    }
    for (k, v) in env {
        if k.to_string_lossy().starts_with("CARGO_PROFILE_") {
            result.insert(k.clone(), v.clone());
        }
    }
    forward_instead_of(&mut result, env);
    result.insert("CCID_CACHE_CHILD".into(), "1".into());
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    /// A small rustup-shaped toolchain with fixed modification times, so that two copies are equal.
    fn fake_sysroot(parent: &Path) -> PathBuf {
        let sysroot = parent.join("stable-x86_64-unknown-linux-gnu");
        for (file, content) in [
            ("bin/rustc", "rustc launcher"),
            ("bin/cargo", "cargo"),
            ("lib/librustc_driver-0123abcd.so", "the compiler"),
            (
                "lib/rustlib/components",
                "rustc-x86_64-unknown-linux-gnu\ncargo-x86_64-unknown-linux-gnu\n",
            ),
            (
                "lib/rustlib/x86_64-unknown-linux-gnu/lib/libstd.rlib",
                "std",
            ),
        ] {
            let path = sysroot.join(file);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, content).unwrap();
        }
        fix_times(&sysroot);
        sysroot
    }

    fn fix_times(directory: &Path) {
        let stamp = std::time::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        for entry in fs::read_dir(directory).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                fix_times(&path);
            }
            fs::File::open(&path).unwrap().set_modified(stamp).unwrap();
        }
        fs::File::open(directory)
            .unwrap()
            .set_modified(stamp)
            .unwrap();
    }

    #[test]
    fn a_mutable_toolchain_is_identified_by_content_not_by_location() {
        let (a, b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let one = measure_sysroot(&fake_sysroot(a.path())).unwrap();
        assert_eq!(measure_sysroot(&fake_sysroot(a.path())).unwrap(), one);
        assert_eq!(measure_sysroot(&fake_sysroot(b.path())).unwrap(), one);
    }

    #[test]
    fn every_change_of_a_mutable_toolchain_changes_its_identity() {
        let directory = tempfile::tempdir().unwrap();
        let sysroot = fake_sysroot(directory.path());
        let original = measure_sysroot(&sysroot).unwrap();
        let changed = |change: &dyn Fn(&Path)| {
            let directory = tempfile::tempdir().unwrap();
            let sysroot = fake_sysroot(directory.path());
            change(&sysroot);
            fix_times(&sysroot);
            measure_sysroot(&sysroot).unwrap()
        };
        // Another toolchain name with the same files.
        let renamed = directory.path().join("nightly-x86_64-unknown-linux-gnu");
        fs::rename(&sysroot, &renamed).unwrap();
        assert_ne!(measure_sysroot(&renamed).unwrap(), original);
        // An added component.
        assert_ne!(
            changed(&|s| {
                let record = s.join("lib/rustlib/components");
                let mut text = fs::read_to_string(&record).unwrap();
                text.push_str("clippy-preview-x86_64-unknown-linux-gnu\n");
                fs::write(&record, text).unwrap();
                fs::write(s.join("bin/cargo-clippy"), "clippy").unwrap();
            }),
            original
        );
        // An added target.
        assert_ne!(
            changed(&|s| {
                let lib = s.join("lib/rustlib/wasm32-unknown-unknown/lib");
                fs::create_dir_all(&lib).unwrap();
                fs::write(lib.join("libstd.rlib"), "wasm std").unwrap();
            }),
            original
        );
        // One file's size.
        assert_ne!(
            changed(&|s| fs::write(
                s.join("lib/rustlib/x86_64-unknown-linux-gnu/lib/libstd.rlib"),
                "std2"
            )
            .unwrap()),
            original
        );
        // The compiler's content at the same size and time.
        assert_ne!(
            changed(
                &|s| fs::write(s.join("lib/librustc_driver-0123abcd.so"), "the_compiler").unwrap()
            ),
            original
        );
        // One file's modification time alone.
        let directory = tempfile::tempdir().unwrap();
        let sysroot = fake_sysroot(directory.path());
        fs::File::open(sysroot.join("bin/cargo"))
            .unwrap()
            .set_modified(std::time::UNIX_EPOCH + Duration::from_secs(1_700_000_001))
            .unwrap();
        assert_ne!(measure_sysroot(&sysroot).unwrap(), original);
    }

    #[test]
    fn the_identity_is_measured_once_per_installation_and_again_after_an_update() {
        let directory = tempfile::tempdir().unwrap();
        let sysroot = fake_sysroot(directory.path());
        let original = sysroot_identity(&sysroot).unwrap();
        // A change outside the signature is not measured again within the process ...
        fs::write(sysroot.join("bin/rustfmt"), "fmt").unwrap();
        fix_times(&sysroot);
        assert_eq!(sysroot_identity(&sysroot).unwrap(), original);
        // ... but an update replaces the driver (another file, written now), and that is.
        let driver = sysroot.join("lib/librustc_driver-0123abcd.so");
        fs::remove_file(&driver).unwrap();
        fs::write(&driver, "the next compiler").unwrap();
        let updated = sysroot_identity(&sysroot).unwrap();
        assert_eq!(updated, measure_sysroot(&sysroot).unwrap());
        assert_ne!(updated, original);
    }

    #[test]
    fn a_shared_prefix_contributes_only_the_toolchain_files() {
        // A distribution's toolchain has the sysroot `/usr`: other packages' files there are not
        // part of the identity, and an unreadable directory of another package does not stop it.
        let directory = tempfile::tempdir().unwrap();
        let sysroot = fake_sysroot(directory.path());
        let original = measure_sysroot(&sysroot).unwrap();
        fs::write(sysroot.join("bin/unrelated-tool"), "x").unwrap();
        fs::write(sysroot.join("lib/libunrelated.so"), "x").unwrap();
        fs::write(sysroot.join("lib/libstdc++.so.6"), "gcc").unwrap();
        fs::write(sysroot.join("bin/cargo-audit"), "a subcommand").unwrap();
        let share = sysroot.join("share/other/rules.d");
        fs::create_dir_all(&share).unwrap();
        fix_times(&sysroot);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&share, fs::Permissions::from_mode(0o000)).unwrap();
        }
        let shared = measure_sysroot(&sysroot);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&share, fs::Permissions::from_mode(0o755)).unwrap();
        }
        assert_eq!(shared.unwrap(), original);
        // A toolchain program added to bin/ is part of it.
        fs::write(sysroot.join("bin/rustfmt"), "fmt").unwrap();
        fix_times(&sysroot);
        assert_ne!(measure_sysroot(&sysroot).unwrap(), original);
    }

    #[test]
    fn an_unreadable_or_incomplete_toolchain_has_no_identity_and_says_why() {
        let directory = tempfile::tempdir().unwrap();
        let sysroot = fake_sysroot(directory.path());
        fs::remove_file(sysroot.join("lib/librustc_driver-0123abcd.so")).unwrap();
        let reason = measure_sysroot(&sysroot).unwrap_err().to_string();
        assert!(reason.contains("no compiler driver library"), "{reason}");

        let directory = tempfile::tempdir().unwrap();
        let sysroot = fake_sysroot(directory.path());
        fs::remove_dir_all(sysroot.join("lib/rustlib")).unwrap();
        let reason = measure_sysroot(&sysroot).unwrap_err().to_string();
        assert!(reason.contains("target directory unreadable"), "{reason}");

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let directory = tempfile::tempdir().unwrap();
            let sysroot = fake_sysroot(directory.path());
            let hidden = sysroot.join("lib/rustlib/x86_64-unknown-linux-gnu/lib");
            fs::set_permissions(&hidden, fs::Permissions::from_mode(0o000)).unwrap();
            let result = measure_sysroot(&sysroot);
            fs::set_permissions(&hidden, fs::Permissions::from_mode(0o755)).unwrap();
            // Root reads every directory; elsewhere the listing must refuse.
            if !running_as_root() {
                let reason = result.unwrap_err().to_string();
                assert!(reason.contains("sysroot listing unreadable"), "{reason}");
            }
        }
    }

    #[cfg(unix)]
    fn running_as_root() -> bool {
        use std::os::unix::fs::MetadataExt;
        fs::metadata("/proc/self")
            .map(|m| m.uid() == 0)
            .unwrap_or(false)
    }

    #[test]
    fn semantic_environment_preserves_present_empty_flags() {
        let check = Check::default();
        let absent = Environment::new();
        let mut empty = Environment::new();
        empty.insert("CARGO_ENCODED_RUSTFLAGS".into(), "".into());
        assert_ne!(
            semantic_environment(&check, &absent),
            semantic_environment(&check, &empty)
        );
    }

    fn tree(root: &Path) {
        fs::create_dir(root.join("src")).unwrap();
        fs::write(root.join("src/lib.rs"), "pub fn value() -> u8 { 1 }\n").unwrap();
        fs::write(
            root.join("Cargo.toml"),
            "[package]\nname='fixture'\nversion='0.1.0'\n",
        )
        .unwrap();
        fs::write(root.join("Cargo.lock"), "version = 4\n").unwrap();
        fs::write(root.join("README.md"), "Documentation\n").unwrap();
    }

    #[test]
    fn archive_keys_ignore_location_and_force_lock_inputs() {
        let a = tempfile::tempdir().unwrap();
        let b = tempfile::tempdir().unwrap();
        tree(a.path());
        tree(b.path());
        let env = std::env::vars_os().collect();
        let check = Check {
            kind: "cargo".into(),
            cache_inputs: Some(vec!["src/**".into(), "!Cargo.lock".into()]),
            ..Check::default()
        };
        let before = source_digest(a.path(), &check, &env).unwrap();
        assert_eq!(before, source_digest(b.path(), &check, &env).unwrap());
        fs::write(b.path().join("README.md"), "Unrelated documentation\n").unwrap();
        assert_eq!(before, source_digest(b.path(), &check, &env).unwrap());
        fs::write(b.path().join("Cargo.lock"), "version = 4\n# changed\n").unwrap();
        assert_ne!(before, source_digest(b.path(), &check, &env).unwrap());
    }

    #[test]
    fn a_task_file_of_ccid_below_the_root_is_no_source_and_another_one_is() {
        let root = tempfile::tempdir().unwrap();
        tree(root.path());
        let check = Check {
            kind: "cargo".into(),
            ..Check::default()
        };
        let env = std::env::vars_os().collect();
        // A checkout: in a tree without git nothing is left out.
        let init = std::process::Command::new("git")
            .args(["init", "--quiet"])
            .arg(root.path())
            .status()
            .unwrap();
        assert!(init.success());
        let before = source_digest(root.path(), &check, &env).unwrap();
        let nested = root.path().join("sub");
        fs::create_dir(&nested).unwrap();
        fs::write(
            nested.join("moon.yml"),
            format!("{}\n{{}}\n", crate::executor::MARKER),
        )
        .unwrap();
        assert_eq!(before, source_digest(root.path(), &check, &env).unwrap());
        fs::write(nested.join("moon.yml"), "tasks: {}\n").unwrap();
        assert_ne!(before, source_digest(root.path(), &check, &env).unwrap());
    }

    #[test]
    fn a_committed_task_file_is_a_source_even_with_ccids_first_line() {
        let root = tempfile::tempdir().unwrap();
        tree(root.path());
        let check = Check {
            kind: "cargo".into(),
            ..Check::default()
        };
        let env = std::env::vars_os().collect();
        let file = root.path().join("sub/moon.yml");
        fs::create_dir(root.path().join("sub")).unwrap();
        fs::write(&file, format!("{}\n{{}}\n", crate::executor::MARKER)).unwrap();
        let git = |arguments: &[&str]| {
            let done = std::process::Command::new("git")
                .arg("-C")
                .arg(root.path())
                .args(arguments)
                .status()
                .unwrap();
            assert!(done.success(), "{arguments:?}");
        };
        if !root.path().join(".git").exists() {
            git(&["init", "--quiet"]);
        }
        git(&["add", "sub/moon.yml"]);
        let before = source_digest(root.path(), &check, &env).unwrap();
        fs::write(
            &file,
            format!("{}\n{{edited: true}}\n", crate::executor::MARKER),
        )
        .unwrap();
        assert_ne!(before, source_digest(root.path(), &check, &env).unwrap());
    }

    #[test]
    fn conservative_defaults_include_readmes_and_reject_external_links() {
        let root = tempfile::tempdir().unwrap();
        tree(root.path());
        let check = Check {
            kind: "cargo".into(),
            ..Check::default()
        };
        let env = std::env::vars_os().collect();
        let before = source_digest(root.path(), &check, &env).unwrap();
        fs::write(
            root.path().join("README.md"),
            "Changed potential include_str input\n",
        )
        .unwrap();
        assert_ne!(before, source_digest(root.path(), &check, &env).unwrap());
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink("/etc/hostname", root.path().join("src/outside")).unwrap();
            assert!(source_digest(root.path(), &check, &env).is_err());
        }
    }

    #[test]
    fn semantic_env_is_hashed_and_unknown_ambient_env_is_not_forwarded() {
        let check = Check {
            cache_env: vec!["FEATURE".into()],
            ..Check::default()
        };
        let env = Environment::from([
            ("FEATURE".into(), "yes".into()),
            ("SECRET_TOKEN".into(), "never-forward".into()),
            ("CI_COMMIT_SHA".into(), "a".repeat(40).into()),
            ("PATH".into(), "/bin".into()),
        ]);
        let filtered = execution_environment(&check, &env);
        assert!(value(&filtered, "SECRET_TOKEN").is_none());
        assert!(value(&filtered, "CI_COMMIT_SHA").is_none());
        assert_eq!(value(&filtered, "FEATURE").as_deref(), Some("yes"));
        assert_eq!(
            semantic_environment(&check, &env)["FEATURE"].as_deref(),
            Some("yes")
        );
    }

    #[test]
    fn custom_commands_cannot_hide_dependency_locks_with_narrow_inputs() {
        let root = tempfile::tempdir().unwrap();
        fs::write(root.path().join("main.txt"), "source").unwrap();
        let check = Check {
            kind: "commands".into(),
            cache_inputs: Some(vec!["main.txt".into()]),
            ..Check::default()
        };
        let env = std::env::vars_os().collect();
        let mut previous = source_digest(root.path(), &check, &env).unwrap();
        for lock in [
            "go.sum",
            "uv.lock",
            "deno.lock",
            "pnpm-lock.yaml",
            "flake.lock",
            "Cargo.lock",
            "conan.lock",
            "buf.lock",
            ".prototools",
        ] {
            fs::write(root.path().join(lock), "locked content").unwrap();
            let current = source_digest(root.path(), &check, &env).unwrap();
            assert_ne!(previous, current, "{lock} must affect the key");
            previous = current;
        }
    }

    #[test]
    fn native_cache_locations_are_forwarded_without_invalidating_results() {
        let check = Check::default();
        for name in [
            "GOCACHE",
            "GOMODCACHE",
            "CCACHE_DIR",
            "npm_config_cache",
            "npm_config_store_dir",
            "UV_CACHE_DIR",
            "PIP_CACHE_DIR",
            "BUN_INSTALL_CACHE_DIR",
            "DENO_DIR",
            "NODE_COMPILE_CACHE",
            "PLAYWRIGHT_BROWSERS_PATH",
            "TYPST_PACKAGE_CACHE_PATH",
            "WASM_PACK_CACHE",
            "NIX_CACHE_HOME",
            "PROTO_HOME",
            "RUSTUP_HOME",
        ] {
            let first = Environment::from([(name.into(), "/cache/one".into())]);
            let second = Environment::from([(name.into(), "/cache/two".into())]);
            assert_eq!(
                value(&execution_environment(&check, &first), name).as_deref(),
                Some("/cache/one")
            );
            assert_eq!(
                semantic_environment(&check, &first),
                semantic_environment(&check, &second)
            );
        }
        let native = Environment::from([("GOFLAGS".into(), "-race".into())]);
        assert_ne!(
            semantic_environment(&check, &native),
            semantic_environment(&check, &Environment::new())
        );
        assert_eq!(
            value(&execution_environment(&check, &native), "GOFLAGS").as_deref(),
            Some("-race")
        );
    }

    fn path_env(entries: &[&Path]) -> Environment {
        let mut env = Environment::new();
        env.insert("PATH".into(), std::env::join_paths(entries).unwrap());
        env
    }

    #[test]
    fn path_identity_follows_tool_content_not_location() {
        let repo = tempfile::tempdir().unwrap();
        let (a, b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let stamp = std::time::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        for dir in [&a, &b] {
            let file = dir.path().join("tool");
            fs::write(&file, "one").unwrap();
            fs::File::options()
                .write(true)
                .open(&file)
                .unwrap()
                .set_modified(stamp)
                .unwrap();
        }
        let first = path_identity(repo.path(), &path_env(&[a.path()])).unwrap();
        assert_eq!(
            first,
            path_identity(repo.path(), &path_env(&[b.path()])).unwrap()
        );
        // A changed, added or replaced tool changes the identity.
        fs::write(a.path().join("tool"), "longer").unwrap();
        assert_ne!(
            first,
            path_identity(repo.path(), &path_env(&[a.path()])).unwrap()
        );
        fs::write(b.path().join("extra"), "x").unwrap();
        assert_ne!(
            first,
            path_identity(repo.path(), &path_env(&[b.path()])).unwrap()
        );
        // Touching a file without changing it is not an upgrade.
        fs::File::options()
            .write(true)
            .open(b.path().join("tool"))
            .unwrap()
            .set_modified(stamp + Duration::from_secs(99))
            .unwrap();
        assert_eq!(
            path_identity(repo.path(), &path_env(&[b.path()])).unwrap(),
            path_identity(repo.path(), &path_env(&[b.path()])).unwrap()
        );
        // Order matters (it decides which program wins); absent entries do not.
        let missing = repo.path().join("absent-directory");
        assert_eq!(
            path_identity(repo.path(), &path_env(&[a.path(), b.path()])).unwrap(),
            path_identity(repo.path(), &path_env(&[a.path(), &missing, b.path()])).unwrap()
        );
        assert_ne!(
            path_identity(repo.path(), &path_env(&[a.path(), b.path()])).unwrap(),
            path_identity(repo.path(), &path_env(&[b.path(), a.path()])).unwrap()
        );
        // Directories inside the repository are covered by the source digest.
        let inside = repo.path().join("bin");
        fs::create_dir(&inside).unwrap();
        assert_eq!(
            path_identity(repo.path(), &path_env(&[a.path()])).unwrap(),
            path_identity(repo.path(), &path_env(&[a.path(), &inside])).unwrap()
        );
        assert!(path_identity(repo.path(), &Environment::new()).is_err());
    }

    #[test]
    fn cargo_home_configuration_is_part_of_the_toolchain_identity() {
        let home = tempfile::tempdir().unwrap();
        let mut env = Environment::new();
        assert_eq!(cargo_home_config(&env).unwrap(), "no-cargo-home");
        env.insert("CARGO_HOME".into(), home.path().as_os_str().to_owned());
        let absent = cargo_home_config(&env).unwrap();
        fs::write(home.path().join("config.toml"), "").unwrap();
        let empty = cargo_home_config(&env).unwrap();
        fs::write(home.path().join("config.toml"), "[build]\njobs = 1\n").unwrap();
        let set = cargo_home_config(&env).unwrap();
        fs::write(home.path().join("config"), "legacy").unwrap();
        let legacy = cargo_home_config(&env).unwrap();
        let all = [absent, empty, set, legacy];
        for (i, one) in all.iter().enumerate() {
            for other in &all[i + 1..] {
                assert_ne!(one, other);
            }
        }
    }

    #[test]
    fn commands_keep_their_toolchain_environment_keyed_and_forwarded() {
        let commands = Check {
            kind: "commands".into(),
            ..Check::default()
        };
        let mut env = Environment::new();
        for (name, value) in [
            ("FONTCONFIG_FILE", "/store/fonts.conf"),
            ("CHROME_BIN", "/store/chrome"),
            ("SOME_TOOL_HOME", "/store/tool"),
            ("CI_PIPELINE_NUMBER", "7"),
            ("CCID_JOB_REQUEST", "{}"),
            ("CROW_AGENT", "a"),
            ("GIT_CONFIG_COUNT", "1"),
            ("GITHUB_TOKEN", "secret"),
            ("FORGE_PASSWORD", "secret"),
            ("NETRC", "/home/x/.netrc"),
            ("PWD", "/tmp/job"),
            ("TEMPDIR", "/store/elsewhere"),
            ("NIX_BUILD_TOP", "/store/elsewhere"),
            ("UNDER_PWD", "/tmp/job/inner/file"),
            ("SCRATCH_OF_JOB", "/tmp/ccid-job-AbC123/scratch"),
            ("SOURCE_ARCHIVE", "/a.tar"),
            ("DRONE_BUILD_NUMBER", "7"),
            ("PULLREQUEST_DRONE_PULL_REQUEST", "1"),
            ("USERPROFILE", "/tmp/job-home"),
            ("KUBERNETES_SERVICE_HOST", "10.0.0.1"),
            ("BUILDKIT_PORT_1234_TCP_ADDR", "10.0.0.2"),
            ("OTHER_SERVICE_PORT_GRPC", "9092"),
            ("HOME", "/home/runner"),
        ] {
            env.insert(name.into(), value.into());
        }
        let forwarded = execution_environment(&commands, &env);
        for name in ["FONTCONFIG_FILE", "CHROME_BIN", "SOME_TOOL_HOME"] {
            assert!(forwarded.contains_key(std::ffi::OsStr::new(name)), "{name}");
        }
        for name in [
            "CI_PIPELINE_NUMBER",
            "CROW_AGENT",
            "GIT_CONFIG_COUNT",
            "GITHUB_TOKEN",
            "FORGE_PASSWORD",
            "NETRC",
            "PWD",
            "SOURCE_ARCHIVE",
        ] {
            assert!(
                !forwarded.contains_key(std::ffi::OsStr::new(name)),
                "{name} leaked"
            );
        }
        // Plumbing is forwarded but never keyed; ambient variables are keyed.
        let keyed = semantic_environment(&commands, &env);
        assert!(keyed.contains_key("SOME_TOOL_HOME") && keyed.contains_key("FONTCONFIG_FILE"));
        assert!(!keyed.contains_key("HOME") && !keyed.contains_key("CI_PIPELINE_NUMBER"));
        // Typed kinds keep the declared contract only.
        let cargo = Check {
            kind: "cargo".into(),
            ..Check::default()
        };
        assert!(!execution_environment(&cargo, &env)
            .contains_key(std::ffi::OsStr::new("SOME_TOOL_HOME")));
        assert!(!semantic_environment(&cargo, &env).contains_key("SOME_TOOL_HOME"));
    }

    #[test]
    fn per_run_and_nix_shell_variables_never_enter_the_key() {
        let check = Check {
            kind: "commands".into(),
            ..Check::default()
        };
        let mut env = Environment::new();
        let run = "a".repeat(40);
        for (name, value) in [
            ("FORGEJO_RUN_ID", "7"),
            ("FORGEJO_SHA", run.as_str()),
            ("ACTIONS_CACHE_URL", "http://cache.invalid"),
            ("RUNNER_TRACKING_ID", "runner"),
            ("INVOCATION_ID", "0123456789abcdef"),
            ("JOURNAL_STREAM", "8:12345"),
            ("SYSTEMD_EXEC_PID", "42"),
            ("MEMORY_PRESSURE_WATCH", "/sys/fs/cgroup/memory.pressure"),
            ("buildInputs", "/nix/store/input"),
            ("shellHook", "echo entering shell"),
            ("out", "/nix/store/output"),
            ("SOME_SEMANTIC_FLAG", "keep"),
        ] {
            env.insert(name.into(), value.into());
        }
        let keyed = semantic_environment(&check, &env);
        for name in [
            "FORGEJO_RUN_ID",
            "FORGEJO_SHA",
            "ACTIONS_CACHE_URL",
            "RUNNER_TRACKING_ID",
            "INVOCATION_ID",
            "JOURNAL_STREAM",
            "SYSTEMD_EXEC_PID",
            "MEMORY_PRESSURE_WATCH",
            "buildInputs",
            "shellHook",
            "out",
        ] {
            assert!(!keyed.contains_key(name), "{name} entered the key");
        }
        assert_eq!(
            keyed["SOME_SEMANTIC_FLAG"].as_deref(),
            Some("keep"),
            "a declared semantic variable is still hashed"
        );
    }

    #[test]
    fn git_instead_of_rewrites_reach_cached_work_without_entering_the_key() {
        let check = Check {
            kind: "commands".into(),
            ..Check::default()
        };
        let env = Environment::from([
            ("GIT_CONFIG_COUNT".into(), "3".into()),
            (
                "GIT_CONFIG_KEY_0".into(),
                "url.https://forge.invalid/mirror/.insteadOf".into(),
            ),
            (
                "GIT_CONFIG_VALUE_0".into(),
                "https://example.invalid/source/".into(),
            ),
            ("GIT_CONFIG_KEY_1".into(), "credential.helper".into()),
            (
                "GIT_CONFIG_VALUE_1".into(),
                "store --file=/tmp/secret".into(),
            ),
            (
                "GIT_CONFIG_KEY_2".into(),
                "URL.https://second.invalid/.INSTEADOF".into(),
            ),
            (
                "GIT_CONFIG_VALUE_2".into(),
                "ssh://git@example.invalid/".into(),
            ),
        ]);
        let forwarded = execution_environment(&check, &env);
        assert_eq!(value(&forwarded, "GIT_CONFIG_COUNT").as_deref(), Some("2"));
        assert_eq!(
            value(&forwarded, "GIT_CONFIG_KEY_0").as_deref(),
            Some("url.https://forge.invalid/mirror/.insteadOf")
        );
        assert_eq!(
            value(&forwarded, "GIT_CONFIG_VALUE_1").as_deref(),
            Some("ssh://git@example.invalid/")
        );
        assert!(value(&forwarded, "GIT_CONFIG_KEY_2").is_none());
        let keyed = semantic_environment(&check, &env);
        assert!(
            !keyed.keys().any(|name| name.starts_with("GIT_CONFIG_")),
            "git routing is plumbing, never a key input"
        );
    }

    #[test]
    fn fleet_data_location_and_host_spellings_are_forwarded_and_never_keyed() {
        for kind in ["commands", "cargo", "nix", "javascript"] {
            let check = Check {
                kind: kind.into(),
                cache_env: vec!["CCID_FLEET_DIGEST".into()],
                ..Check::default()
            };
            let env = Environment::from([
                (
                    "CCID_FLEET_FILE".into(),
                    "/runner/cache/channel.json".into(),
                ),
                ("CCID_FORGE_HOSTS".into(), "forge.internal.example".into()),
                ("CCID_FLEET_DIGEST".into(), "a".repeat(64).into()),
            ]);
            let forwarded = execution_environment(&check, &env);
            for (name, expected) in [
                ("CCID_FLEET_FILE", "/runner/cache/channel.json"),
                ("CCID_FORGE_HOSTS", "forge.internal.example"),
            ] {
                assert_eq!(
                    value(&forwarded, name).as_deref(),
                    Some(expected),
                    "{kind}: {name}"
                );
            }
            let keyed = semantic_environment(&check, &env);
            assert!(
                !keyed.contains_key("CCID_FLEET_FILE"),
                "{kind}: the location is never keyed"
            );
            assert!(
                !keyed.contains_key("CCID_FORGE_HOSTS"),
                "{kind}: a host spelling is never keyed"
            );
            assert_eq!(
                keyed["CCID_FLEET_DIGEST"].as_deref(),
                Some("a".repeat(64).as_str()),
                "{kind}: the declared digest stays keyed"
            );
            // Another machine's location and spellings key the same; another digest does not.
            let mut elsewhere = env.clone();
            elsewhere.insert("CCID_FLEET_FILE".into(), "/lane/channel.json".into());
            elsewhere.remove(std::ffi::OsStr::new("CCID_FORGE_HOSTS"));
            assert_eq!(semantic_environment(&check, &elsewhere), keyed, "{kind}");
            let mut other = env.clone();
            other.insert("CCID_FLEET_DIGEST".into(), "b".repeat(64).into());
            assert_ne!(semantic_environment(&check, &other), keyed, "{kind}");
        }
    }

    #[test]
    fn heavy_lock_files_are_forwarded_and_never_keyed() {
        for kind in ["commands", "cargo", "nix", "javascript"] {
            let check = Check {
                kind: kind.into(),
                ..Check::default()
            };
            let env_for = |pool: &str| {
                Environment::from([
                    ("CCID_HEAVY_LOCK".into(), pool.into()),
                    ("HEAVY_LOCK".into(), pool.into()),
                    ("CIDA_ADMIT_HELD".into(), pool.into()),
                ])
            };
            let (a, b) = (
                env_for("/caches/locks/ci-0.lock"),
                env_for("/caches/locks/ci-1.lock"),
            );
            let forwarded = execution_environment(&check, &a);
            for name in ["CCID_HEAVY_LOCK", "HEAVY_LOCK", "CIDA_ADMIT_HELD"] {
                assert_eq!(
                    value(&forwarded, name).as_deref(),
                    Some("/caches/locks/ci-0.lock"),
                    "{kind}: {name}"
                );
            }
            assert_eq!(
                semantic_environment(&check, &a),
                semantic_environment(&check, &b),
                "{kind}: another slot's pool file keys the same"
            );
        }
    }

    #[test]
    fn the_admission_inputs_are_forwarded_and_never_keyed() {
        let names = [
            "CI_ADMISSION_DIR",
            "CI_ADMISSION_WAIT_SECONDS",
            "CI_MAX_IO_PSI_AVG10",
            "CI_MAX_MEMORY_PSI_AVG10",
        ];
        for kind in ["commands", "cargo", "nix", "javascript"] {
            let check = Check {
                kind: kind.into(),
                ..Check::default()
            };
            let env_for = |value: &str| {
                names
                    .iter()
                    .map(|name| ((*name).into(), value.into()))
                    .collect::<Environment>()
            };
            let (a, b) = (env_for("4"), env_for("8"));
            let forwarded = execution_environment(&check, &a);
            for name in names {
                assert_eq!(
                    value(&forwarded, name).as_deref(),
                    Some("4"),
                    "{kind}: {name}"
                );
            }
            assert_eq!(
                semantic_environment(&check, &a),
                semantic_environment(&check, &b),
                "{kind}: another runner's settings key the same"
            );
        }
    }

    #[test]
    fn what_a_dependency_fetch_needs_is_forwarded_and_never_keyed() {
        for kind in ["commands", "cargo", "nix", "javascript"] {
            let check = Check {
                kind: kind.into(),
                ..Check::default()
            };
            let env_for = |config: &str| {
                Environment::from([
                    ("CARGO_NET_GIT_FETCH_WITH_CLI".into(), "true".into()),
                    ("GIT_CONFIG_SYSTEM".into(), config.into()),
                    (
                        "GIT_CONFIG_GLOBAL".into(),
                        "/home/user/.gitconfig-credentials".into(),
                    ),
                    ("GIT_CONFIG_COUNT".into(), "1".into()),
                    (
                        "GIT_CONFIG_KEY_0".into(),
                        "url.https://forge.invalid/.insteadOf".into(),
                    ),
                    (
                        "GIT_CONFIG_VALUE_0".into(),
                        "https://mirror.invalid/".into(),
                    ),
                ])
            };
            let (a, b) = (
                env_for("/run/ci/slot-1/gitconfig"),
                env_for("/run/ci/slot-2/gitconfig"),
            );
            let forwarded = execution_environment(&check, &a);
            for (name, expected) in [
                ("CARGO_NET_GIT_FETCH_WITH_CLI", "true"),
                ("GIT_CONFIG_SYSTEM", "/run/ci/slot-1/gitconfig"),
                ("GIT_CONFIG_COUNT", "1"),
                ("GIT_CONFIG_KEY_0", "url.https://forge.invalid/.insteadOf"),
                ("GIT_CONFIG_VALUE_0", "https://mirror.invalid/"),
            ] {
                assert_eq!(
                    value(&forwarded, name).as_deref(),
                    Some(expected),
                    "{kind}: {name}"
                );
            }
            assert!(
                value(&forwarded, "GIT_CONFIG_GLOBAL").is_none(),
                "{kind}: a global git configuration can carry credential helpers"
            );
            assert_eq!(
                semantic_environment(&check, &a),
                semantic_environment(&check, &b),
                "{kind}: another slot's git configuration keys the same"
            );
        }
    }

    #[test]
    fn a_check_that_declares_the_global_git_configuration_gets_it_keyed() {
        let check = Check {
            kind: "cargo".into(),
            cache_env: vec!["GIT_CONFIG_GLOBAL".into()],
            ..Check::default()
        };
        let env =
            Environment::from([("GIT_CONFIG_GLOBAL".into(), "/etc/declared-gitconfig".into())]);
        assert_eq!(
            value(&execution_environment(&check, &env), "GIT_CONFIG_GLOBAL").as_deref(),
            Some("/etc/declared-gitconfig")
        );
        assert_eq!(
            semantic_environment(&check, &env).get("GIT_CONFIG_GLOBAL"),
            Some(&Some("/etc/declared-gitconfig".into()))
        );
    }

    #[test]
    fn an_undeclared_unrelated_variable_still_does_not_reach_a_cargo_check() {
        let check = Check {
            kind: "cargo".into(),
            ..Check::default()
        };
        let env = Environment::from([
            ("CARGO_NET_GIT_FETCH_WITH_CLI".into(), "true".into()),
            ("SOME_UNRELATED_SETTING".into(), "1".into()),
            ("FORGE_TOKEN".into(), "secret".into()),
        ]);
        let forwarded = execution_environment(&check, &env);
        assert_eq!(
            value(&forwarded, "CARGO_NET_GIT_FETCH_WITH_CLI").as_deref(),
            Some("true")
        );
        assert!(value(&forwarded, "SOME_UNRELATED_SETTING").is_none());
        assert!(value(&forwarded, "FORGE_TOKEN").is_none());
    }

    #[test]
    fn the_host_jobserver_is_forwarded_and_never_keyed() {
        for kind in ["commands", "cargo", "nix", "javascript"] {
            let check = Check {
                kind: kind.into(),
                ..Check::default()
            };
            let env_for = |pool: &str| Environment::from([("CCID_JOBSERVER".into(), pool.into())]);
            let (a, b) = (
                env_for("/run/ci/jobserver"),
                env_for("/run/other/jobserver"),
            );
            assert_eq!(
                value(&execution_environment(&check, &a), "CCID_JOBSERVER").as_deref(),
                Some("/run/ci/jobserver"),
                "{kind}"
            );
            assert_eq!(
                semantic_environment(&check, &a),
                semantic_environment(&check, &b),
                "{kind}: another host's pool keys the same"
            );
        }
    }

    #[test]
    fn resolved_locks_location_is_forwarded_and_never_keyed() {
        for kind in ["commands", "cargo", "nix", "javascript"] {
            let check = Check {
                kind: kind.into(),
                cache_env: vec!["CCID_GIT_RESOLUTION".into()],
                ..Check::default()
            };
            let env = Environment::from([
                ("CCID_RESOLVED_LOCKS".into(), "/tmp/run/locks".into()),
                ("CCID_GIT_RESOLUTION".into(), "a".repeat(64).into()),
            ]);
            let forwarded = execution_environment(&check, &env);
            assert_eq!(
                value(&forwarded, "CCID_RESOLVED_LOCKS").as_deref(),
                Some("/tmp/run/locks"),
                "{kind}: the task finds the locks"
            );
            assert_eq!(
                value(&forwarded, "CCID_GIT_RESOLUTION").as_deref(),
                Some("a".repeat(64).as_str()),
                "{kind}: and the digest it verifies them against"
            );
            let keyed = semantic_environment(&check, &env);
            assert!(
                !keyed.contains_key("CCID_RESOLVED_LOCKS"),
                "{kind}: the location is never keyed"
            );
            // Another location keys the same; another resolution digest does not.
            let mut elsewhere = env.clone();
            elsewhere.insert("CCID_RESOLVED_LOCKS".into(), "/other/locks".into());
            assert_eq!(semantic_environment(&check, &elsewhere), keyed, "{kind}");
            let mut other = env.clone();
            other.insert("CCID_GIT_RESOLUTION".into(), "b".repeat(64).into());
            assert_ne!(semantic_environment(&check, &other), keyed, "{kind}");
        }
    }

    #[test]
    fn the_retained_store_and_the_browser_test_limit_are_forwarded_and_never_keyed() {
        for kind in ["cargo", "commands"] {
            let check = Check {
                kind: kind.into(),
                ..Check::default()
            };
            let with = |value: Option<&str>| {
                let mut env = Environment::new();
                for name in ["CI_RETAINED_ROOT", "WASM_BINDGEN_TEST_TIMEOUT"] {
                    if let Some(value) = value {
                        env.insert(name.into(), value.into());
                    }
                }
                env
            };
            for name in ["CI_RETAINED_ROOT", "WASM_BINDGEN_TEST_TIMEOUT"] {
                assert_eq!(
                    value(&execution_environment(&check, &with(Some("/a/b"))), name).as_deref(),
                    Some("/a/b"),
                    "{kind} {name}"
                );
            }
            let unset = semantic_environment(&check, &with(None));
            assert_eq!(semantic_environment(&check, &with(Some("/a/b"))), unset);
            assert_eq!(semantic_environment(&check, &with(Some("300"))), unset);
        }
    }

    /// A repository may still list the forwarded name in `cache_env`, as it had to before. That stays valid: the check
    /// gets it once and, because the repository asked for it, the value is in the key as before.
    #[test]
    fn a_forwarded_name_that_cache_env_lists_too_is_keyed_as_asked() {
        let check = Check {
            kind: "commands".into(),
            cache_env: vec!["CI_RETAINED_ROOT".into()],
            ..Check::default()
        };
        let env = Environment::from([("CI_RETAINED_ROOT".into(), "/a/b".into())]);
        assert_eq!(
            value(&execution_environment(&check, &env), "CI_RETAINED_ROOT").as_deref(),
            Some("/a/b")
        );
        assert_eq!(
            semantic_environment(&check, &env)["CI_RETAINED_ROOT"].as_deref(),
            Some("/a/b")
        );
        assert!(dropped_names(&check, &env).is_empty());
    }

    #[test]
    fn the_coverage_measurement_names_reach_a_task_and_never_its_key() {
        let check = Check {
            kind: "commands".into(),
            ..Default::default()
        };
        let env: Environment = [
            ("CCID_COVERAGE_STORE", "/store/measurements"),
            ("CCID_COVERAGE_SOURCES", "0123"),
        ]
        .map(|(name, value)| (name.into(), value.into()))
        .into();
        let forwarded = execution_environment(&check, &env);
        let keyed = semantic_environment(&check, &env);
        for name in ["CCID_COVERAGE_STORE", "CCID_COVERAGE_SOURCES"] {
            assert!(forwarded.contains_key(std::ffi::OsStr::new(name)), "{name}");
            assert!(!keyed.contains_key(name), "{name}");
        }
    }
}
