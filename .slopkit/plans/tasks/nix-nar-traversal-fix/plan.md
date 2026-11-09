---
title: Move nix-nar to the patched 0.6 series
status: "status::draft"
kind: task
spec: guardian-nix-nar-2026-11-09
source_mr_iid: 35
split_from_mr_iid: 35
mr_iid: 36
---
Cram is pinned to `nix-nar` 0.5, whose `Decoder::unpack` follows a symlink a NAR planted earlier in the same extraction and writes a later entry through it. RUSTSEC-2026-0425 marks that as code execution and lists 0.6.0 as the only fixed range. Main's `protector:check` has been red since 2026-10-30 because of it, and the expect file is empty on purpose.

Source spec: `.slopkit/specs/guardian-nix-nar-2026-11-09/SPEC.md`.

## Evidence

- The workspace requirement is `nix-nar = "0.5"`; a caret range below 0.6 can never resolve the fix, on any `cargo update`.
- `Cargo.lock` resolves a single `nix-nar` 0.5.0. Nothing else in the graph pins the crate, and the core crate takes it from the workspace, so one requirement change moves the whole workspace.
- `store::extract` is the only production call site. It verifies the minisign chain and each embedded NAR's hash before handing bytes to `Decoder::unpack`. That narrows the attack path but leaves the library — the thing that should contain the archive — vulnerable.
- The finding is `cargo-deny/unattributed` on `Cargo.toml`, present but waived nowhere, so the gate is red because of code, not a stale baseline.

## Outcome

The workspace requirement resolves `nix-nar` 0.6.0 or later, the lockfile follows, and extraction refuses an archive that writes outside its destination. The finding leaves the gate report without a waiver, and main's protector gate goes green.

## Behaviour in scope

- The workspace requires the patched series and the lockfile holds exactly one `nix-nar`, at 0.6.0 or later — no 0.5.x anywhere.
- Extraction keeps going through the library's `unpack`. Every payload cram produces today installs as before: same files, same hashes, same manifest, same signature check, same command output. No published bundle needs rebuilding.
- A NAR that plants a symlink and then writes a later entry through it makes extraction return an error and creates nothing outside the destination.
- `.protector/expect.nix` stays empty; the finding has to leave the report on its own.

## Dependencies

- A `nix-nar` 0.6.x release is on crates.io with `Decoder` and `Encoder` usable roughly as today. The spec asserts 0.6.0 exists; the first build after the bump is what proves it.
- The crate's MSRV fits the workspace's 1.80 floor.
- Protector's cargo-deny policy reads the lockfile, so the finding clears when the resolved version leaves the vulnerable range, not when the manifest changes.

## Risks

- **API drift.** 0.6 may change `Decoder::new` or `unpack` signatures or their error types. Mechanical adaptation at the call site is in scope. Changing how extraction is sequenced, how entries are skipped, or adding an unpack implementation here is not — stop and report instead.
- **Existing destination.** 0.6 refuses to unpack onto a destination that already exists. Normal installs are unaffected because `store::extract` skips a store path whose target is present. The open question is failure: a refused unpack may leave a partially written destination, and a later run's presence check would then treat it as installed. Record what remains after the error. Do not invent cleanup or rollback behaviour without a decision from the human.
- **Test fidelity.** `Encoder` cannot emit a malicious NAR, so the escape case must be a hand-built NAR byte stream whose hash is computed and put in the manifest — otherwise the case fails at the hash check and never reaches the decoder. It also has to be shown to actually escape on 0.5: the evidence is a file appearing outside the destination, not just an error. A stricter parser rejecting the fixture for an unrelated reason would look like a pass while proving nothing. If the fixture cannot reproduce the escape on the old pin, stop and report.
- **Test-process isolation.** The extraction integration test overrides `CRAM_DATA_HOME` process-wide and lives in its own test binary for that reason. A second test function in the same binary would race on that variable, so the escape case needs to run without that race, not alongside it.
- **MSRV.** If 0.6 needs a compiler newer than 1.80, stop and ask. Raising the workspace floor is a different decision from fixing an advisory.
- **Lockfile churn.** The bump may change the crate's own dependency set (0.5 pulls `camino`, `is_executable`, `symlink`, `thiserror`). Review the lockfile diff: no unrelated package should change version, and no second `nix-nar` entry may appear. Any new transitive package is also new cargo-deny surface and could produce a fresh finding, which would be reported rather than waived.

## Acceptance

- `protector:check` on the MR pipeline reports `unexpected` and `violations` empty, with `.protector/expect.nix` still `violations = [ ]`.
- `Cargo.lock` contains a single `nix-nar` entry at 0.6.0 or later, and no 0.5.x.
- The existing extraction round-trip passes unchanged: encoding, packing and unpacking a directory through the install path still yields the same files.
- The new escape case fails on the old pin — a file is written outside the destination — and passes on the new one with an error and nothing created outside.
- Payload format, manifest hashes, signature verification and command output are unchanged, so no published bundle needs rebuilding.
- `cargo test --locked` passes in the workspace.

## Proof

The CI `protector:check` job is the end-to-end evidence: a clean report with no waiver. The round-trip and escape tests are the local evidence that ordinary payloads behave as before and that the traversal case is now refused rather than inherited from the advisory text. The pre-bump reproduction of the escape is the evidence the new test is measuring the right thing.
