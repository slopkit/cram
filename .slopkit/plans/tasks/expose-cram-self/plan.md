---
title: Set CRAM_SELF to the running artifact path
status: "status::draft"
kind: task
spec: expose-self-path
source_mr_iid: 9
split_from_mr_iid: 9
---
Set `CRAM_SELF` in the runtime so an exec'd app can run `$CRAM_SELF update`.
One variable, set once, proven by the clean-room run.

Source spec: `.slopkit/specs/expose-self-path/SPEC.md`.

## Runtime — `crates/runtime/src/main.rs`

- `run()` already computes `self_path` with `std::env::current_exe()` (line 28).
  Pass it into both `exec` call sites: the `services` branch and the default app
  exec.
- Add a `self_path: &Path` parameter to `exec` and forward it to `build_env`.
- `build_env(manifest, self_path)` inserts `CRAM_SELF` = the absolute path
  (`self_path.display().to_string()`). Insert it before the `manifest.env` loop
  so ordering matches `PATH`.
- `current_exe()` resolves `/proc/self/exe`, so a symlinked invocation yields the
  real artifact — the file `update` replaces.

## Unit test — same file

- Add a `build_env` test asserting the returned map contains `CRAM_SELF` equal to
  the path passed in. Build the `Manifest` from a minimal in-module fixture;
  `crates/core/src/roots.rs` and `crates/core/src/artifact.rs` have fixtures to
  copy from. Keep it to the one assertion; the clean-room run is the real proof.

## End to end — `scripts/clean-room-test.sh`

- The packed app must print the environment it receives. Pack an env-printing
  binary (for example `nixpkgs#coreutils`'s `env`) in place of `hello`, or add it
  as a second pack, and run it in the container as before.
- Assert the container output contains `CRAM_SELF=/hello` — the path the artifact
  is invoked as, matching the `-v /tmp/cram-hello:/hello:ro` mount.
- Fail the script when the line is missing.

## Docs — `README.md`

- Add `CRAM_SELF` to the environment list (around line 36). Note that the runtime
  sets it for the launched app and that it is optional (absent on a bare run).

## Acceptance

- `cargo test --locked` green, including the new `build_env` test.
- `scripts/clean-room-test.sh` asserts `CRAM_SELF=/hello`.
- README lists `CRAM_SELF`.
- Apps that ignore the variable behave exactly as before.
