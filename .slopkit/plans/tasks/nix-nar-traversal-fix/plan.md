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

## Outcome

The workspace requirement resolves `nix-nar` 0.6.0 or later, the lockfile follows, and extraction refuses an archive that writes outside its destination. The finding leaves the gate report without a waiver, and main's protector gate goes green.

## Work

- Raise the workspace `nix-nar` requirement to the patched series (0.6.0 or later) so it can cross the minor boundary the current `"0.5"` caret range cannot. The core crate keeps using the workspace dependency; no other crate pins it.
- Refresh the lockfile for that package only: confirm 0.5.0 is gone and one 0.6.x entry replaces
  it, and leave every other dependency version untouched.
- Keep `Decoder::unpack` as the extraction call. 0.6.0 rejects a destination that already exists, and the store already skips an entry whose target is present, so the call site stays as it is. If compilation or the round-trip test shows otherwise, report it rather than reshaping the extraction flow.
- Add one escape case at the same seam as the existing round-trip: a NAR that plants a symlink and then writes through it must return an error and leave nothing outside the destination.
- Leave `.protector/expect.nix` untouched, including its empty `violations = [ ]`.

## Acceptance

- `protector:check` reports `unexpected` and `violations` empty, with `.protector/expect.nix` still empty.
- `Cargo.lock` contains a single `nix-nar` entry at 0.6.0 or later, and no 0.5.x.
- The existing extraction round-trip passes unchanged: encoding, packing and unpacking a directory through the install path still yields the same files.
- The new escape case fails on the old pin and passes on the new one.
- Payload format, manifest hashes, signature verification and command output are unchanged, so no published bundle needs rebuilding.
- `cargo test --locked` passes in the workspace.

## Proof

The CI `protector:check` job is the end-to-end evidence: a clean report with no waiver. The round-trip and escape tests are the local evidence that ordinary payloads behave as before and that the traversal case is now refused rather than inherited from the advisory text.
