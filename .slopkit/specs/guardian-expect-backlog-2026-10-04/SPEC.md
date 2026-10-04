# Guardian spec: clear the protector expect backlog

Written 2026-10-04 by the guardian. Scope is the six suppressed findings in
`.protector/expect.nix`. Each item below names the exact entry, the guess at what
the finding costs us, the refactor that removes the cause, and how we prove the
fix. Nothing here changes what cram does; the whole point is that `cram` behaves
exactly as it does today while `.protector/expect.nix` shrinks to nothing.

The daily guardian job found four items covering all six entries. Ranked by
consequence, with compliance and dead-dependency findings ahead of tidy-ups.

## 1. `cargo-deny/unattributed` on `Cargo.toml`

Entry: policy `cargo-deny/unattributed`, subject `Cargo.toml`, digest
`f4173f874f9ef62fb56e239f3ecbf8cd80284400b82e89bf66614a5b040a0fa3`.

The proof (`.protector/proofs/938000eb…json`) reads "failed to satisfy license
requirements (crate webpki-roots@0.26.11)". Cargo.lock has two copies of the
crate: `0.26.11` and `1.0.9`, and `0.26.11` depends on `1.0.9`. In other words
the version we pin is a shim that re-exports a newer release, and cargo-deny
cannot attribute a license to the shim's manifest even though the composed
policy already allows MPL-2.0. We ship a release artifact whose dependency
license is unverified, and the suppressed entry means a real license regression
later would look identical to this one.

Fix: depend on the real crate. In the root `Cargo.toml`, change
`webpki-roots = "0.26"` to `webpki-roots = "1"`. `crates/core/Cargo.toml` already
uses `webpki-roots.workspace = true`, so it needs no edit. Refresh `Cargo.lock`
with `cargo update -p webpki-roots@0.26.11` and confirm `0.26.11` is gone while
`1.0.9` stays.

`crates/core/src/http.rs` keeps working untouched: `0.26.11` re-exports the same
`TLS_SERVER_ROOTS` from `1.0.9`, and both spell the trust anchors as
`rustls_pki_types::TrustAnchor<'static>`, which is what
`rustls::RootCertStore::extend` takes. Same constant, same bytes, same trust
store.

If the finding survives the bump, stop. The license list in the stack already
allows MPL-2.0, so the problem would be the rules bundle, not this repo. Fix it
in `slopkit/protector-rules`. Do not add a per-crate license exception here;
that hides the finding instead of removing it.

Acceptance test:

- `protector check --gate ci` no longer reports the violation and the entry is
  deleted from `.protector/expect.nix`.
- Cargo.lock contains one `webpki-roots` package at `1.x`.
- `cargo test --locked` passes, and a vetted HTTPS fetch still succeeds.

## 2. `cargo-machete/unused-dependency` on `crates/adapter-devenv/Cargo.toml`

Entry: policy `cargo-machete/unused-dependency`, subject
`crates/adapter-devenv/Cargo.toml`, digest
`23ed83a8efec996f08970e3d301546329d700f28d81065ccc44be04a781cd1af`.

Line 10 declares `cram-core = { path = "../core" }`, and nothing in
`crates/adapter-devenv/src/lib.rs` mentions `cram_core`. The adapter parses
`devenv info` output and shells out to devenv; it never touches core. A dead
path dependency widens this crate's build graph and lets an unrelated core
change break the adapter.

Fix: delete the `cram-core` line from `[dependencies]` in
`crates/adapter-devenv/Cargo.toml`. Keep `anyhow` (used throughout `lib.rs`) and
the `tempfile` dev-dependency (used by the tests). `cram-cli` still depends on
`cram-core` directly, so nothing else shifts.

Acceptance test:

- `cargo machete` reports no unused dependency for that manifest.
- `cargo test --locked` passes; the adapter tests in `lib.rs` still run.

## 3. `deadnix/unused-lambda-pattern` on `docs/vm-gui/vm.nix`

Entry: policy `deadnix/unused-lambda-pattern`, subject `docs/vm-gui/vm.nix`,
digest `8ff557df71991e594cdd2f4bad4d057ab18fdce4fd2e912df21a54a021641ec5`.

Line 1 binds `config` and `lib`, and the module body uses only `pkgs` and
`modulesPath`. The extra names say the module needs arguments it does not.

Fix: change the module header to `{ pkgs, modulesPath, ... }:`. NixOS fills in
arguments by name, so dropping two unused ones changes nothing about the VM.

Acceptance test:

- `deadnix` reports nothing for the file and the entry is deleted.
- The VM definition still evaluates; the GUI smoke test in `docs/vm-gui` still
  brings up xterm, xeyes, and xclock.

## 4. `nixfmt/nixfmt` on `devenv.nix`, `docs/vm-gui/vm.nix`, `nix/mechanisms.nix`

Entries: policy `nixfmt/nixfmt` for subjects `devenv.nix` (digest
`847af81eb502dbeac504b80a46462bf5409c2cd3a77b2e0ae3b716d920b64a94`),
`docs/vm-gui/vm.nix` (digest
`87d8779e6a820e9b931e05bf5a934c3e078fb220906e54c51111619feee75390`), and
`nix/mechanisms.nix` (digest
`b9be5a4b7be7c23fa525090812ce8e1cd9da44ebded7af40c58b36d42ef4f99a`).

The three files drift from nixfmt's output, so the formatter gate stays muted and
every later edit produces a noisy diff.

Fix: run the `nixfmt` the backend pins over exactly these three files and commit
the result. Whitespace only; no expression changes.

Acceptance test:

- `nixfmt --check` is clean on all three files and all three entries are deleted.
- `devenv shell -- check` and the protector gate pass.
- Diff review shows formatting only.

## Ordering and process

Land these in one `kit::protector` MR, smallest risk first if the reviewer wants
it split: the machete removal and the nixfmt pass are mechanical, the deadnix
header is a one-liner, and the webpki-roots bump is the one to watch because it
touches the dependency graph. Every item ends the same way: the cause is gone
and its `.protector/expect.nix` entry is deleted. No entry gets an exception, a
wider allow list, or a rewritten digest.
