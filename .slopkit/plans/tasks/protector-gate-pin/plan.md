---
title: Run the protector gate at the build the stack pins
status: "status::draft"
kind: task
spec: guardian-protector-gate-pin-2026-12-04
source_mr_iid: 51
split_from_mr_iid: 51
mr_iid: 53
---
# The protector gate runs the build the stack pins

**Outcome:** `protector:check` downloads the published Protector package for the revision `.protector/stack.nix` pins, so a shell rendered by that revision passes the gate on both the merge-request pipeline and the push pipeline.
**Spec:** `.slopkit/specs/guardian-protector-gate-pin-2026-12-04/SPEC.md`.

## Problem and evidence

Pipeline 19204 on `fdc043f` fails `protector:check` with

```
.protector/ has drifted from the stack. Run `protector sync`.
```

The committed shell is the render of the stack's pinned revision `540841b`. The check component include in `.gitlab-ci.yml` sets no `version`, so the job downloads the package tagged `latest`, which was built from `f27d971a`. The two revisions render the Execution Shell differently, so the gate rejects the pin's own output.

The same mismatch showed before the merge: merge request !49's pipeline 19149 failed `protector:check` while its push pipeline passed, because only that job runs the gate. It looked like the regeneration introduced drift; it only exposed it.

## In scope

- The check component include in `.gitlab-ci.yml` downloads the published package for the stack's pinned revision, `540841b1`.
- A comment beside that include names `.protector/stack.nix` as the source of the pin and says a stack bump edits both strings in one change.
- `.protector/expect.nix` stays empty, so a green gate cannot come from a suppressed violation.

## Out of scope

- `.protector/stack.nix`, `.protector/flake.nix`, `.protector/flake.lock` and any backend pin.
- The generated shell, `.protector/expect.nix` contents, and every cram crate, CLI and output.
- How the Protector project publishes or tags builds, including making `latest` follow a consumer's pin.

## Risks and unknowns

- **The package may not exist under that name.** The spec says `540841b1` is published under `packages/generic/protector`, but nothing in this repository proves it. A missing package fails at download, before the gate runs. Check: the job log line naming the version it fetched. Fallback: stop and report; moving the stack pin needs a real `protector sync` and is out of scope.
- **A pass for the wrong reason.** If the gate were still on `latest`, or the report were empty because the job never ran the check, the job could be green while the coupling is broken. Check: the log names `540841b1` and the job's report lists no unexpected findings with `expect.nix` still empty.
- **A short SHA that the component does not accept.** The input takes `latest` or a published SHA. If the component expects the full 40-character revision, the download misses. Check: the fetched URL in the job log. Fallback: use the full revision from the stack pin; the spec only fixes which build, not how its name is spelled.

## Dependencies

None. The work is one CI include plus its comment, and the pinned build is already published as far as the spec knows. Nothing else in flight touches the include.

## Approach

Set the include's `version` input to the published package for `540841b1` and record the coupling in the comment above the include, since the failing string is a name that must match the stack pin by hand. Rejected: bumping the stack pin to the `latest` build's revision. That needs a `protector sync` with the new binary and a fresh lock, and the pinned revision is deliberate. Rejected too: reverting the shell to the previous render, which re-creates the drift the pinned CLI reports.

## Acceptance criteria

- A merge-request pipeline on this change runs `protector:check` against the build named by the include's version, not `latest`, and the job passes.
- After merge, the push pipeline on `main` runs the same job and passes.
- `.protector/expect.nix` lists no violations in both runs.
- The committed shell, `.protector/stack.nix`, and the backend pins are byte-identical to `main` before the change.
- The include carries a comment that names `.protector/stack.nix` as the source of the pin and says the two move together.

## Proof

- The `protector:check` job log on this MR, showing the version it downloaded and a passing gate.
- The `protector:check` job on `main`'s push pipeline after merge, green.
- The change's diff touching only the include block and its comment.
