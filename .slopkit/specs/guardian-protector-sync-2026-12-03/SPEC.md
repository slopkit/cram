---
mr_iid: 49
---
# Regenerate the protector execution shell from the pinned stack

## Problem Statement

The committed execution shell no longer matches what the pinned protector CLI
renders from `.protector/stack.nix`. Running `protector sync --check` with the
pinned rev (`540841b`) reports:

```
.protector/ has drifted from the stack. Run `protector sync`.
```

The committed `.protector/flake.nix` lacks the `inputs.nixpkgs.follows =
"nixpkgs";` line on the protector CLI and on every backend adapter. The pinned
renderer emits it for all of them, so the committed shell and the stack it
claims to come from disagree. The committed `.protector/flake.lock` carries the
matching defect: each adapter keeps its own private nixpkgs copy instead of
following the root input.

That drift means the gate's own "is this file current?" answer is unreliable,
and a hand-edited or stale shell can survive indefinitely while claiming to be
generated. The five direct inputs to this shell are all pinned; only the
generated wrapper is wrong.

## Solution

Commit the output of `protector sync` run with the pinned CLI. The execution
shell and its lock file become exactly what the pinned renderer produces, and
`protector sync --check` passes on `main`.

## Delivery shape

- Size: tiny
- Shape: single-task
- Rationale: one command's output replaces two committed generated files.

## User Stories

1. As a maintainer, I want `protector sync --check` to pass on `main`, so the
   committed shell is known to be the render of the committed stack.
2. As a reviewer, I want the regenerated files to be the only diff, so I can
   trust that nothing else changed under cover of "generated".
3. As an agent running the protector gate, I want the shell to follow the root
   nixpkgs input, so the toolchain resolves one nixpkgs instead of one per
   adapter.

## Implementation Decisions

- The regenerated shell adds `inputs.nixpkgs.follows = "nixpkgs"` to the
  protector input and to each adapter input, which is what the pinned renderer
  emits.
- `nix flake update` inside the shell also advances the floating nixpkgs and
  devenv inputs, because that is part of `protector sync`. Those bumps are kept:
  they are the lock the pinned CLI produces, and reverting them would recreate
  drift.
- `stack.nix` is unchanged. No pin moves.
- No source file, test, or user-visible cram behaviour changes.

## Testing Decisions

The proof is the pinned CLI's own drift check (`protector sync --check`) run
against the committed tree, plus the project's normal pipeline. Anything
stronger would test the renderer, which lives in the protector repository.

## Out of Scope

- Bumping the protector CLI or any backend pin.
- Adding, removing, or silencing an entry in `.protector/expect.nix`. That file
  is empty before and after this change.
- Any change to cram's crates, CLI, or output.

## Further Notes

The local `protector` binary on the guardian image is older than the pinned
rev and rejects the stack's `backends.gitlab-ci.dependsOn` field. The check
above was run with the CLI built from the pinned rev, which parses the stack.
Anyone reproducing this must use the pinned CLI, not the image's default.
