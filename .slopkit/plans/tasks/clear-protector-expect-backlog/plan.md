---
title: Clear the protector expect backlog
status: "status::draft"
kind: task
spec: guardian-expect-backlog-2026-10-04
source_mr_iid: 2
split_from_mr_iid: 2
---
Remove all six suppressed findings in `.protector/expect.nix` by fixing the causes. One MR, smallest risk first. Nothing here changes cram's behavior.

Source spec: `.slopkit/specs/guardian-expect-backlog-2026-10-04/SPEC.md`.

## Fixes

### 1. webpki-roots bump (dependency graph — watch this one)
- Root `Cargo.toml`: `webpki-roots = "0.26"` → `webpki-roots = "1"`.
- `crates/core/Cargo.toml` uses `webpki-roots.workspace = true`; no edit needed.
- `cargo update -p webpki-roots@0.26.11`; confirm `0.26.11` is gone and `1.0.9` stays in `Cargo.lock`.
- `crates/core/src/http.rs` unchanged: `1.x` re-exports the same `TLS_SERVER_ROOTS` as `rustls_pki_types::TrustAnchor<'static>`.
- If the violation survives the bump, stop and report — the fix then belongs in `slopkit/protector-rules`, not here. Do not add a per-crate license exception.
- Delete the `cargo-deny/unattributed` entry for `Cargo.toml`.

### 2. Dead dependency
- Delete `cram-core = { path = "../core" }` from `[dependencies]` in `crates/adapter-devenv/Cargo.toml`. Keep `anyhow` and the `tempfile` dev-dependency.
- Delete the `cargo-machete/unused-dependency` entry for `crates/adapter-devenv/Cargo.toml`.

### 3. Unused lambda pattern
- `docs/vm-gui/vm.nix` line 1: `{ config, pkgs, lib, modulesPath, ... }:` → `{ pkgs, modulesPath, ... }:`.
- Delete the `deadnix/unused-lambda-pattern` entry for `docs/vm-gui/vm.nix`.

### 4. nixfmt pass (whitespace only)
- Run the backend-pinned `nixfmt` over `devenv.nix`, `docs/vm-gui/vm.nix`, and `nix/mechanisms.nix`; commit the result. No expression changes.
- Delete the three `nixfmt/nixfmt` entries for those subjects.

## Acceptance

- `protector check --gate ci` reports no violations and `.protector/expect.nix` has no entries left.
- `Cargo.lock` contains one `webpki-roots` package at `1.x`.
- `cargo machete` clean for `crates/adapter-devenv/Cargo.toml`.
- `nixfmt --check` clean on the three files.
- `cargo test --locked` passes; a vetted HTTPS fetch still succeeds.
- `devenv shell -- check` and the protector gate pass.
- Diff review shows the nixfmt changes are formatting only.

No entry gets an exception, a wider allow list, or a rewritten digest.
