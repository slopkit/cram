---
title: "guardian 2026-11-09: cram is pinned to a nix-nar release with an archive-escape bug"
kind: spec
mr_iid: 35
---
# Guardian review, 2026-11-09

## Layout

Current. `.protector/stack.nix`, `.protector/expect.nix`, `.protector/flake.nix` and
`.protector/flake.lock` are all in place, no legacy root `protector.stack.nix` or
`protector.expect.nix` exists, and no `.protector/` path is missing from the default branch.
Nothing to move, nothing to regenerate, so no `kit::protector` migration MR today.

The sandbox binary cannot settle this on its own: it is older than the pinned CLI and rejects
`backends.gitlab-ci.dependsOn`, a field the stack's pinned rev accepts. The CI `protector:check`
job is the authority, and it composes the stack (423 proofs in the 2026-11-08 run), so the
layout is live rather than stale.

The backlog file is empty:

```nix
{
  violations = [ ];
}
```

There is nothing suppressed to rank. What follows is the violation the gate reports as
unexpected, which is why main is red.

## Problem Statement

`protector:check` has failed on every pipeline for main since 2026-10-30. The failing report is
`check.expect-mismatch`: one gap between what the stack finds and what `.protector/expect.nix`
waives.

- policy `cargo-deny/unattributed`, subject `Cargo.toml`
- message:

  ```text
  `nix-nar`: `Decoder::unpack` writes archive entries outside the destination directory
  (path traversal) (crate nix-nar@0.5.0) (advisory RUSTSEC-2026-0425)
  ```

Seen in the `protector:check` job of the 2026-11-03 (`79648`), 2026-11-05 (`79911`),
2026-11-06 (`80077`), 2026-11-07 (`80338`) and 2026-11-08 (`80800`) main pipelines. The
finding is not waived, and the waiver file is empty, so the gate is red because of the code
rather than because of a stale baseline.

The exposure is real. Cram unpacks a NAR while it extracts a bundle payload:
[crates/core/src/store.rs](../../../crates/core/src/store.rs). RUSTSEC-2026-0425 says
`Decoder::unpack` follows a symlink an archive planted earlier in the same extraction, then
writes a later entry through it, so an archive can create files outside the destination. The
advisory classifies that as code execution.

Two checks narrow the path before extraction: the update path verifies a minisign signature over
the manifest fingerprint, and extraction compares every embedded NAR against the hash in the
manifest. A tampered payload has to break that chain first. Those checks are why this is not an
open door. They are not a reason to ship a release the advisory marks as code execution, because
the library is the thing that should contain the archive, not the caller around it.

The second cost is the red job. Every merge request carries the same failing check, so a new
finding looks like the one that has been red for ten days, and the merge gate on this project
cannot go green.

## Solution

Cram moves to a nix-nar release that contains the traversal fix. The violation then disappears
from the check output, the waiver file stays empty, and main's protector gate passes again.
Extraction of every payload cram produces today behaves the same. An archive that tries to write
outside its destination now fails instead of writing.

## Delivery shape

- Size: tiny
- Shape: single-task
- Rationale: one workspace dependency moves to the patched series, the lockfile follows, and the
  existing extraction tests carry the proof.

## User Stories

1. As a cram maintainer, I want main's protector gate to pass, so a new finding stands out instead
   of disappearing into a job that has been red all week.
2. As someone installing a cram bundle, I want payload extraction to refuse an archive that writes
   outside its destination, so a payload whose signature chain is broken cannot plant files next
   to the Nix store.
3. As a reviewer, I want the bundle format, hashes, signature check and command output to stay as
   they are, so the change needs no re-release of any published bundle.

## Implementation Decisions

- The workspace requirement moves to the patched series, 0.6.0 or later. RUSTSEC-2026-0425 lists
  `>= 0.6.0` as the only fixed range, and today's `"0.5"` requirement is a caret range below
  0.6, so it can never resolve the fix. See [Cargo.toml](../../../Cargo.toml) for the current pin
  and [Cargo.lock](../../../Cargo.lock) for the resolved 0.5.0.
- `Decoder::unpack` stays the extraction call. The 0.6.0 release refuses a destination that
  already exists, and cram already skips an entry whose target is present, so the call site needs
  no behavior change to satisfy it.
- The payload format, the manifest hashes, the signature verification and every command's output
  stay unchanged. A fix that altered any of those would be visible to bundle consumers.
- No waiver is added. The expect file stays empty and the finding has to leave the report on its
  own.

## Testing Decisions

- Keep the existing extraction round-trip: it encodes a directory, packs it, and unpacks it
  through the same code path the install uses. It passing unchanged is the evidence that ordinary
  payloads are unaffected.
- Pin the new behavior at the same seam with one escape case: a NAR that plants a symlink and then
  writes through it leaves nothing outside the destination and returns an error. Without that
  case the protection is inferred from the advisory instead of observed.
- The end-to-end proof is the CI `protector:check` job: `unexpected` empty, `violations` empty,
  `.protector/expect.nix` still `violations = [ ]`.

## Out of Scope

- Replacing the NAR library or writing an unpack implementation in this repository.
- The `cargo-deny: no verdict from engine` count in the same report. It marks three unverified
  shards, not a violation, and it belongs to the cargo-deny adapter.
- Touching `.protector/expect.nix` in any way, including re-baselining it.
- Any change to bundle signing, publishing or the update flow.

## Further Notes

- The 0.6.0 release exists on crates.io, so this is a pin bump and not a wait on an upstream fix.
- A previous unexpected finding in the same report (`rustls` RUSTSEC-2026-0346, 2026-10-30) was
  cleared by moving the dependency. This one is the same shape: an advisory outran a floating
  pin that cannot cross a minor boundary.
