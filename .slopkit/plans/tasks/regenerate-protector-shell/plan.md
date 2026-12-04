---
title: Regenerate the protector execution shell from the pinned stack
status: "status::draft"
kind: task
spec: guardian-protector-sync-2026-12-03
source_mr_iid: 49
split_from_mr_iid: 49
mr_iid: 50
---
The committed execution shell must be the render of `.protector/stack.nix` by the pinned protector CLI (`540841b`). Regenerating it is the whole change; nothing else in the repository moves.

**Outcome:** `protector sync --check`, run with the pinned CLI against `main`, reports no drift, and the only diff in this MR is the generated shell and its lock file.
**Spec:** `.slopkit/specs/guardian-protector-sync-2026-12-03/SPEC.md`.

## Problem and evidence

The spec records `protector sync --check` at the pinned rev answering:

```
.protector/ has drifted from the stack. Run `protector sync`.
```

The claim is that the committed shell predates the renderer that emits `inputs.nixpkgs.follows = "nixpkgs"` on the protector input and on every backend adapter, so the shell and the stack it claims to come from disagree, and the gate's own "is this file current?" answer cannot be trusted.

A read of the committed tree on `main` today shows `follows` on the protector input and on every adapter input already. That does not settle the question either way: drift also depends on the versions `nix flake update` resolves for the floating `nixpkgs` and `devenv` inputs, which only the pinned renderer can pin down. The check below is what decides.

## In scope

- `.protector/` holds exactly the files the pinned CLI produces from `.protector/stack.nix`, including the lock entries the render's own `nix flake update` resolves.
- `.protector/stack.nix` is not edited, and no pin in it moves.
- `.protector/expect.nix` stays `violations = [ ];`.

## Out of scope

- Any bump of the protector CLI or a backend pin.
- Any change to cram's crates, CLI, tests, or output.
- Hand-editing the generated files to look like a render. If the render and the spec disagree, report it; do not patch the output.

## Risks and unknowns

- **The drift may not reproduce.** If the committed tree is already what the pinned CLI produces, `protector sync` writes nothing and `--check` passes with no diff. That is a real outcome of this task: report it with the check output rather than manufacturing a change or re-editing the files. The acceptance criteria then hold on the unchanged tree.
- **The local binary is the wrong version.** The image's `protector` predates the pinned rev and rejects `backends.gitlab-ci.dependsOn`, so it fails before it can compare anything. Use the CLI built from `540841b`. A failed run from the image binary is not evidence of drift.
- **Floating-input churn.** The render updates `nixpkgs` and `devenv` as part of `sync`, so the lock diff will be larger than the `follows` lines. That is expected and must be kept — reverting it recreates drift. The check for scope creep: every changed lock node traces to the render, none comes from a hand edit.

## Dependencies

None. The work is one command against the pinned CLI and can start immediately.

## Approach

Run the pinned `protector sync` against the checkout and commit its output, including the lock rewrite. Do not run a bare `nix flake update` outside the shell: the point is that the lock is what the renderer produces, not what today's nix happens to resolve.

## Acceptance criteria

- `protector sync --check`, with the pinned CLI, exits clean on the branch.
- The committed `.protector/` tree is byte-identical to a fresh render of the unchanged `stack.nix`.
- `stack.nix` and `expect.nix` are unchanged by the branch.
- No file outside `.protector/` differs from `main`.

## Proof

- The `protector sync --check` output from the pinned CLI on the branch, pasted into the MR.
- The MR diff, showing only `.protector/flake.nix` and `.protector/flake.lock` (or nothing, if the tree already matched) and naming `nixpkgs`/`devenv` lock movement as render output.
- The project pipeline green, which is the only other check this change needs.

## Open decisions

None.
