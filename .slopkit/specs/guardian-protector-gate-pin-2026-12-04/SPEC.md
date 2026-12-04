---
mr_iid: 51
---
# Pin the protector gate to the stack's published revision

## Problem Statement

`main` fails its own `protector:check` job. Pipeline 19204 on `fdc043f` stops
with:

```
.protector/ has drifted from the stack. Run `protector sync`.
```

The shell in that commit is the render of the pinned CLI. `.protector/stack.nix`
pins the Protector revision `540841b`; the check component downloads the package
version `latest`, which was built from `f27d971a`. The two revisions render the
Execution Shell differently, so the gate rejects the pin's own output. The
committed shell is not wrong relative to the stack; the gate is running a
different renderer.

The same mismatch was already visible before the merge: merge request !49's
merge-request pipeline 19149 failed `protector:check` for this reason while its
push pipeline passed, because only the merge-request pipeline runs the gate.
That made the drift look like something the regeneration introduced, when the
regeneration only exposed it.

The gate has a `version` input for exactly this case: the component docs say
`latest` or a published SHA. `.protector/stack.nix` and the include in
[`.gitlab-ci.yml`](../../../.gitlab-ci.yml) simply never agreed on a revision.

## Solution

The gate downloads the published build of the revision the stack pins. The
stack stays authoritative, the shell stays the render of that revision, and
`protector sync --check` and `protector check` agree on what "current" means.
The Protector project already publishes `540841b1`, so no new release is
needed.

## Delivery shape

- Size: tiny
- Shape: single-task
- Rationale: one CI input plus the note that keeps it in step with the stack.

## User Stories

1. As a maintainer, I want the gate to run the Protector build the stack pins,
   so a shell the pin produced is not reported as drift.
2. As a maintainer, I want main's pipeline to be green without a hand-edited
   generated file, so the protected-branch gate stays meaningful.
3. As a reviewer, I want the pin coupling written down next to the input, so the
   next stack bump moves both sides in one change.

## Implementation Decisions

- The check component is included with `version` set to the published package
  for the stack's pinned revision, `540841b1`.
- The stack pin is the source of truth. When it moves, the include's `version`
  moves in the same change, and only to a version published under
  `packages/generic/protector`.
- Rejected: bumping the stack pin to the `latest` build's revision. That makes
  the two sides agree from the other direction, but a correct regeneration
  needs `protector sync` with the new binary and a fresh lock, which cannot be
  produced in this session, and the pinned revision is the deliberate choice.
- Rejected: reverting the shell to the previous render. It restores green gates
  at the cost of re-creating the drift the pinned CLI reports, and leaves the
  two revisions silently disagreeing.
- No change to the stack pin, the generated shell, `.protector/expect.nix`, or
  any cram source.

## Testing Decisions

The evidence is the project's own pipelines, not a new test: `protector:check`
on a merge-request pipeline and again on the push pipeline after merge. Both
must pass with the gate at `540841b1`, and `.protector/expect.nix` must stay
empty, so a pass cannot come from a suppressed violation.

## Out of Scope

- Publishing a new `latest` package, or changing how the Protector project
  publishes or tags builds.
- Bumping `.protector/stack.nix` or any backend pin, which needs a real
  `protector sync` with the new binary.
- Any change to cram's crates, CLI, or output.

## Further Notes

The coupling is the weak point: the stack pin and the CI `version` are two
strings that must match. Asking the Protector project to publish `latest` from
the same revision a consumer pins would remove it, but that is their call. Until
then, a `protector upgrade` in this repository must also edit the include.
