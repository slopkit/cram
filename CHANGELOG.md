# Changelog

All notable changes to this project are documented here. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Changed

- The launcher at the head of every app is 479,152 bytes smaller (3,788,432 to
  3,309,280). The flake packs the relocations it applies to itself at start,
  builds the C code in it without unwind tables, and builds the launcher so that
  a panic ends it at once instead of unwinding. A panic still prints its message
  and exits with code 101.

### Fixed

- Signing a release with a gpg key takes `gpg` from cram's own `flake.lock`. It asked
  GitHub for the newest nixpkgs before, and failed when the runner was over GitHub's
  limit for questions without a login.

## [0.3.0] - 2026-12-31

### Added

- `cram release` and `cram promote --target pile`: releases as file packages in
  Pile, with channels as tags. GitLab stays the default.
- `update_url` for an app in `cram.toml`: an update address that is not on
  `domain`. With it, a release on GitLab is the last one there: its copies ask the
  new address. Cram refuses it until that address offers the same file.
- `crank/`, the package `@slopkit/cram`: the release as a step for Workflows of
  Crank in Pile, and `fetched`, which gives another step a released app.
- The release component's `cram:website-version` job turns orange when the app's
  website still names an older version than the one released. The inputs
  `website_url` and `website_name` point it at a site that is not on `domain`.

### Changed

- An app needs `domain` or `update_url`; `domain` alone was required before.
- `cram build` leaves `bwrap` and `proot` out of the artifact of a `relocatable`
  app without a process manager, which never starts them. The artifact is
  2,117,628 bytes smaller. The launcher of such an app no longer looks for them
  or extracts them to `$XDG_DATA_HOME/cram/bin`.
- The release component's `cram:npm-publish` job runs on Node 26 instead of 24.
- The launcher at the front of every artifact is 578,560 bytes smaller
  (3,796,768 instead of 4,375,328). Its SQLite is built without full-text
  search, R-tree, JSON and other parts the store database never uses, and its
  zstd without the decoders for formats older than zstd 0.8, which no artifact
  contains. The `cram` binary is 131,072 bytes smaller.
- An artifact holds `bwrap` and `proot` without symbols and zstd-compressed:
  0.53 MB instead of 2.12 MB. The launcher checks each against the checksum
  stored with it before it installs it. `cram build` with a `--runtime` from
  cram 0.2.0 or older stores them uncompressed, as that launcher expects.

### Fixed

- A signal such as `SIGTERM` to an app that runs under `bwrap` or `proot` reaches
  the app. It ended only `bwrap`, and `proot` ignored it, so after a `kill` or a
  timeout the app ran on. The launcher now stays as the app's parent, passes the
  signal on and exits with the app's code. After Ctrl-C the shell prompt comes
  back when the app has finished, not before. An app gets the fix with its next
  release.

## [0.2.0] - 2026-12-27

### Added

- Anonymous usage telemetry in the `cram` CLI: one `cli.command.completed`
  event per command (command name, exit code, duration, version, OS,
  architecture, CI) to `https://analytics.slopkit.dev`, with a first-run
  notice. `cram analytics [on|off]` shows or changes it; `DO_NOT_TRACK=1` and
  `SLOPKIT_ANALYTICS=off` also turn it off. Packed apps and `cram-runtime`
  send nothing.
- `[project] trusted_keys` and `cram build --trusted-key`: more keys that updates
  may be signed with, to change the signing key without a reinstall. With
  them set, `cram release` refuses an unsigned app.
- The release component's `sign_key` also takes a gpg secret key.
- Cram's own releases are signed, with the gpg key "SlopKit releases".

### Changed

- Artifacts are signed with SSH keys instead of minisign, into a separate
  `<artifact>.sig` that `ssh-keygen -Y verify` can check too. `cram release`
  publishes it next to the artifact. `--sign`, `sign_key` and `verify --pubkey`
  take SSH keys; make one with `ssh-keygen`. `cram keygen` is gone. An app built
  by 0.1 with `--sign` cannot check the new signatures and has to be reinstalled;
  unsigned ones update as before.
- `update` fetches over reqwest (rustls on ring) instead of cram's own HTTP
  client, and trusts the host's CA store through the platform verifier
  instead of a compiled-in Mozilla root list. On Linux the host needs a
  system CA bundle (`ca-certificates`, or `SSL_CERT_FILE`). Redirect, https-only
  and timeout rules are unchanged; a stalled server still fails after 30 s.
  The static `cram-runtime` grows from 3.4 MB to 4.2 MB.

### Security

- The signature covers the whole artifact. Before, it covered only the payload
  hashes: a signed artifact with a replaced launcher passed `cram verify` and
  `update`.
- `cram release` and the release component's `cram:bump` no longer put the
  website and push tokens in git URLs, and the component no longer passes the
  Attic token to `attic login`: arguments show in the process list. git reads
  the tokens from the environment through a credential helper.

## [0.1.0] - 2026-12-12

### Added

- Cram releases itself: `cram.toml` packs `.#cram` as the app `cram`
  (relocatable), and the `cram:release` job publishes it on a bare `X.Y.Z` tag
  with its update channel at `https://cram.slopkit.dev/.well-known/cram/`.
  `curl -fsSL https://cram.slopkit.dev/install.sh | sh` installs it, and
  `cram update` updates it.

- `website_root` in `[project]` (`CRAM_WEBSITE_ROOT`, release component input
  `website_root`): the directory of the website project served as the web
  root. The gitlab target commits pointers below
  `<website_root>/.well-known/cram`, so a site that builds from `public/`
  keeps serving them at the same URL. Defaults to the repository root.

- `relocatable = true` per `[[app]]` (`--relocatable` for a single build): the
  runtime runs `bin` from its real location, the system `/nix/store` copy or
  the private store copy, with no `bwrap`/`proot`, so nothing the app starts
  inherits a sandbox or proot's tracer. `cram build` refuses it for a script or
  a dynamically linked ELF. Recorded as `binary.relocatable` in the manifest;
  older runtimes ignore it.

- `version_files` per `[[app]]`: other files that carry the app's version
  (paths or globs relative to `cram.toml`). `cram bump` rewrites them with
  `cram.toml`, all or nothing: `Cargo.lock` workspace members only (never
  registry packages, nor a vendored crate patched in by path),
  `package-lock.json` root and workspace entries with its
  formatting preserved, and quoted versions on `version` lines in any other
  file. `cram version check <app> [--expect <tag>]` fails and names every file
  that disagrees. The `release` component gains `tag_format` (default
  `{app}-v{version}`, so `{version}` gives bare tags), `cram:bump` commits
  every changed file, and `cram:release` checks the tag against all of them
  and accepts `<app>-vX.Y.Z`, `vX.Y.Z` and `X.Y.Z` tags.

- `cram dev`: watch a project's git-tracked files, release `<version>-dev.N`
  to a local `dev` channel through the same path as `cram release`, serve it
  on loopback, and keep a `$CRAM_DEV_HOME/bin/<app>` shim on the latest build
  (a failed build unpublishes the channel and makes the shim fail loudly).
  `cram serve <dir>` serves a local-dir target. `nix/devenv-module.nix`
  (`devenvModules.default`) runs it as a devenv process. The local-dir target
  writes `release.json` for installer scripts.

- `cram release` and `cram promote`: build, publish and move channel pointers
  from the CLI, with `gitlab` (package registry upload plus website pointer
  commit, the logic of the `release` component) and `local-dir` targets, set
  in `cram.toml` `[release]` or by `CRAM_RELEASE_*` / `CRAM_WEBSITE_*`
  environment variables. `--dry-run` prints the plan.

- `CRAM_UPDATE_URL` overrides the update base baked into an artifact, so a
  build can be released to and updated from a local target without changing
  its bytes. The pinned public key still gates every update. `app update` is
  now a no-op when the fetched artifact has the running artifact's fingerprint.
  `cram_core::sign::ensure_dev_keypair` creates a development minisign keypair
  on first use, for local builds that must stay fail-closed without a
  production secret.

- The `release` component warns when it publishes an artifact but moves no
  channel. An empty `website_project` used to log one line and pass, so apps
  kept resolving the previous version. The job now prints a warning and exits
  42, which `cram:release` accepts as `allow_failure`, so the pipeline turns
  orange. An app with no update domain sets `website_optional: "true"`.

- Private-store mode for apps that embed Nix. When the host has no
  `/nix/store`, the launcher binds the whole private store at `/nix/store` and
  its state at `/nix/var/nix`, then sets `NIX_REMOTE=local`,
  `sandbox = false`, an empty `build-users-group`, `NIX_LOG_DIR` under
  `$XDG_DATA_HOME/cram/var/log/nix`, and `NIX_SSL_CERT_FILE`. An app that links
  `libnix` (devenv) can evaluate and build into the private store without a
  host Nix installation. `CRAM_PRIVATE_STORE` and `CRAM_SYSTEM_STORE` force
  either mode. Background GC stays off in this mode, because Nix builds paths
  that cram's roots do not cover.

### Changed

- The `release` CI component's `cram:release` and `cram:promote` jobs now call
  `cram release` and `cram promote` instead of inlining the upload and pointer
  shell. Behavior is the same (exit 42 when no channel moves, a rebase-retry on
  a racing pointer push), with one correction: the artifact is now built with
  the released version (the tag's), where it used the `cram.toml` version.
  `[project] website` in `cram.toml` is used when the `website_project` input
  is empty. `cram:bump` is unchanged.
- The Rust minimum is 1.99; `rust-toolchain.toml` pins 1.99.1.
- Bundled `proot` is 5.5.0 on x86_64, from upstream's static release. 5.4.0
  corrupts memory in multithreaded programs such as `cargo` and `lld` under the
  ptrace fallback. aarch64 keeps the 5.4.0 Alpine apk until upstream publishes
  an aarch64 static build.

### Fixed

- `cram verify --pubkey cram.pub` reads the public key file, as the README
  shows; it used to accept only the bare base64 key and reported the file as
  an "invalid minisign public key".

- An app whose payload paths are all in the host's `/nix/store` (and none in
  the private store) now runs directly instead of under `bwrap`/`proot`, which
  had nothing to bind. A `proot` fallback there broke apps that ptrace their
  own children (jetlag segfaulted in proot's loader). `CRAM_MECHANISM` still
  forces a mechanism.
- `bwrap` now mounts a tmpfs overlay over the system `/nix/store` before
  creating per-path binds, so the bind mount points can be created in a store
  that is root-owned. The probe uses the same layout, so a host that refuses it
  falls back to `proot` instead of failing.
- An extracted `bwrap`/`proot` is replaced when the artifact is newer than the
  extraction, so a bundled mechanism upgrade takes effect instead of being
  shadowed by the first extraction forever. The extraction is written beside
  the target and renamed, so an interrupted run cannot leave a truncated
  helper.
- Fixed an interrupted first run leaving an empty or partial private store path that every later run trusted, so the app started with an empty path bound and failed later with a misleading missing-library error. The next run now re-extracts such a path.

### Security

- Updated the bundled SQLite to 3.54.1, closing the memory disclosure described in RUSTSEC-2026-0459.

[Unreleased]: https://gitlab.techtailors.net/slopkit/cram/-/compare/0.3.0...main
[0.3.0]: https://gitlab.techtailors.net/slopkit/cram/-/compare/0.2.0...0.3.0
[0.2.0]: https://gitlab.techtailors.net/slopkit/cram/-/compare/0.1.0...0.2.0
[0.1.0]: https://gitlab.techtailors.net/slopkit/cram/-/tags/0.1.0
