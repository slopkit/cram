# cram

Cram entire environments into a single binary.

`cram` takes a flake output, a binary path, and an optional process manager,
and produces one Linux file that unpacks a Nix-native store into a user-writable
location and runs the app. No Nix is required on the target machine; the runtime
is pure Rust.

## Status

Milestones 1-4 complete: `flake -> manifest -> NAR payload -> polyglot
artifact`, executed against the system store or extracted into a private XDG
store and bound in with `bwrap`/`proot`; ref-graph/TTL GC; signed `update`;
SBOM + notices; GitLab CI.

- [x] Cargo workspace and crates
- [x] Manifest schema
- [x] NAR payload generation (zstd) via Nix at build time
- [x] Polyglot self-extracting container (ELF + appended ZIP + trailer)
- [x] Runtime that reads its own manifest and executes the app
- [x] `build` / `inspect` / `verify`
- [x] Private XDG store extraction + Nix schema v10 store DB (`rusqlite`)
- [x] `bwrap` -> `proot` mechanism ladder with per-path store binds
- [x] Ref-graph/TTL GC with per-app roots + throttled background sweep
- [x] `app update` (file:// / curl, atomic self-replace)
- [x] minisign signing + fail-closed verification (`keygen`, `--sign`, `--pubkey`)
- [x] CycloneDX SBOM + third-party notices embedded and emitted as sidecars
- [x] GitLab CI (fmt, clippy, test, release build)
- [ ] Clean-store matrix test for the extraction + bind path (CI)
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
$ ./hello notices       # embedded third-party notices
$ ./hello sbom          # embedded CycloneDX SBOM
$ ./hello gc --dry-run  # ref-graph + TTL GC
$ ./hello update        # fetch + replace (when built with --update-url)
$ cram verify ./hello
$ cram inspect ./hello
```

`build` also accepts `--update-url` (a `file://`, bare path, or `http(s)://`
URL), `--gc-max-age-days`, `--sbom <path>` and `--notices <path>` (sidecar
copies of the always-embedded files). On startup an app refreshes its GC root
and, at most once per day, spawns a background sweep of orphaned paths older
than its max age.

`--runtime` selects the launcher ELF the payload is appended to. By default the
tool looks for `cram-runtime` next to the CLI, or
`$CRAM_RUNTIME`.

### Signing

```console
$ cram keygen --secret cram.sec --public cram.pub     # unencrypted CI key
$ cram build --flake nixpkgs#hello --bin bin/hello \
    --name hello --version 1.0.0 --sign cram.sec \
    --update-url https://example.com/hello -o hello
$ cram verify ./hello --pubkey cram.pub
```

The signature covers the manifest fingerprint (sha256 over the payload's NAR
hashes); each embedded NAR is also checked against its manifest hash on
extraction, on `verify`, and before `update`. When `--sign` and `--update-url`
are combined, the matching public key is pinned in the artifact and `update`
fails closed on a missing or invalid signature.

### SBOM and notices

Every artifact embeds `sbom.cdx.json` (CycloneDX 1.5) and
`THIRD_PARTY_NOTICES`, generated from the closure. Follow the
[link-to-original-sources policy](README.md): licenses and source are resolved
upstream from each store path.

### CI

`.gitlab-ci.yml` runs `cargo fmt`, `clippy -D warnings`, `test`, and a release
build on `rust:latest`, with the toolchain pinned in `rust-toolchain.toml` and
dependencies pinned in `Cargo.lock`.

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
