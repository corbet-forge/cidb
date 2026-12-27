# Unreleased

- A task file ccid wrote below the root (`moon.yml` of a run on a folder of the tree) is no source input: a check that runs
  ccid on such a folder can store its pass. A `moon.yml` of anyone else stays an input.
- An empty or `uninitialized` `/etc/machine-id` counts as none: nothing about a tool set is remembered there.
- What `nix-store` says about the store paths of a tool set is remembered below the result cache (`toolsets/`), per
  machine: a run that finds it asks nothing. The keys are the same; an answer that cannot be read or trusted is asked anew.
- A task is told where a stored coverage measurement is (`CCID_COVERAGE_STORE`, `CCID_COVERAGE_SOURCES`), never keyed.
- A checkout whose `.moon/cache/hashes` or `outputs` is a link to another place (a repository script that linked its own
  state) no longer leaves every check uncached: the link is replaced by the result cache's own. A real directory there is
  still refused.
- `mac-cross` (build, lipo and ad-hoc sign macOS artifacts of a Rust repository on Linux) comes into this repository from the
  deployer's package of the same name and is a release file: `mac-cross-v<version>.tar.gz`.
- The questions asked before a cached run (versions, paths, the moon probe) have no limit of their own any more, only the
  job's: a command is ended when it writes nothing and uses no processor for 15 minutes. On a loaded machine they ran
  into 30 to 120 seconds and the check lost its result cache.

# ccmp 0.1.1

- A cached check now sees `CI_RETAINED_ROOT` and `WASM_BINDGEN_TEST_TIMEOUT`; neither is part of a result key. A
  `cache_env` line that only passes `CI_RETAINED_ROOT` on can go (kept, it still keys the value).
- A `commands` check prints the names of the variables it does not get because their value points into the job's own
  folder, and fails when its command, or a script it runs directly, names one. `cache_env` passes such a variable on
  (and keys it).
- From this release on, a ccmp release also carries the wild-cc link driver (`wild-cc-v<version>`) and its real-link test
  (`test-wild-cc-v<version>.sh`). A change of wild-cc is a ccmp release.
- Copies that are written to later get blocks of their own (no shared blocks on a copy-on-write file system).
