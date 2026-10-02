# cram

Cram entire environments into a single binary.

`cram` takes a flake output, a binary path, and an optional process manager,
and produces one Linux file that unpacks a Nix-native store into a user-writable
location and runs the app. No Nix is required on the target machine; the runtime
is pure Rust.

## Status

Milestones 1-3 complete: `flake -> manifest -> NAR payload -> polyglot
artifact`, executed against the system store or extracted into a private XDG
store and bound in with `bwrap`/`proot`, with ref-graph/TTL GC and `update`.

- [x] Cargo workspace and crates
- [x] Manifest schema
- [x] NAR payload generation (zstd) via Nix at build time
- [x] Polyglot self-extracting container (ELF + appended ZIP + trailer)
- [x] Runtime that reads its own manifest and executes the app
- [x] `build` / `inspect` / `verify`
- [x] Private XDG store extraction + Nix schema v10 store DB (`rusqlite`)
- [x] `bwrap` -> `proot` mechanism ladder with per-path store binds
- [x] Ref-graph/TTL GC with per-app roots + throttled background sweep
- [x] `app update` (file:// / curl, atomic self-replace; signature in M4)
- [ ] Clean-store matrix test for the extraction + bind path (milestone 2, CI)
- [ ] CI, reproducibility, signing (milestone 4)
- [ ] devenv adapter (milestone 5)
- [ ] Windows/WSL launcher (milestone 6)

Environment overrides: `CRAM_DATA_HOME`, `CRAM_MECHANISM`,
`CRAM_BWRAP`, `CRAM_PROOT`, `CRAM_DEBUG`,
`CRAM_QUIET`.

## Usage

```console
$ cram build \
    --flake nixpkgs#hello \
    --bin bin/hello \
    --name hello --version 2.12.3 \
    -o hello

$ ./hello
Hello, world!

$ ./hello info          # embedded manifest
$ ./hello gc --dry-run  # ref-graph + TTL GC
$ ./hello update        # fetch + replace (when built with --update-url)
$ cram verify ./hello
$ cram inspect ./hello
```

`build` also accepts `--update-url` (a `file://`, bare path, or `http(s)://`
URL) and `--gc-max-age-days`. On startup an app refreshes its GC root and, at
most once per day, spawns a background sweep of orphaned paths older than its
max age.

`--runtime` selects the launcher ELF the payload is appended to. By default the
tool looks for `cram-runtime` next to the CLI, or
`$CRAM_RUNTIME`.

### GC

Each installed app records its closure in `$XDG_DATA_HOME/cram/roots/
<name>.roots`. `app gc` marks every registered app's transitive references live
and deletes only unreachable paths older than the app's `--gc-max-age-days`.

## Artifact format

```
[ launcher ELF ][ ZIP archive ][ zip_len: u64 LE ][ "CRAM0001" ]
```

Trailing bytes after an ELF are ignored by the loader, so the file is both
directly executable and read as an archive. The ZIP contains `manifest.json`
and one zstd-compressed NAR per store path.

## Workspace

```
crates/core              manifest, NAR payload, container, packer
crates/runtime           self-reading launcher binary
crates/cli               cram CLI
crates/adapter-devenv    devenv -> flake adapter (stub)
crates/windows-launcher  WSL launcher (stub)
```

## Development

The workspace pins `stable` in `rust-toolchain.toml`. If your default toolchain
is a broken `nightly`, run Cargo through rustup:

```console
$ rustup run stable cargo test
```
