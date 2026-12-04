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

**Outcome:** a maintainer running the pinned CLI's drift check against this branch sees the shell and lock it would render from the unchanged stack — or, when the branch already matches, the check is clean and the branch carries no `.protector/` change at all.
**Spec:** `.slopkit/specs/guardian-protector-sync-2026-12-03/SPEC.md`.

## Problem and evidence

The spec records `protector sync --check` at the pinned rev (`540841b`) answering:

```
.protector/ has drifted from the stack. Run `protector sync`.
```

and attributes the drift to a missing `inputs.nixpkgs.follows = "nixpkgs"` on the protector input and the backend adapters.

That diagnosis is now stale for `main`. The committed shell already carries `follows` on all eleven inputs, and it got there through commit `3815ce5` ("protector: regenerate execution shell from the pinned stack"), which was part of the merged spec branch `!49` (`fdc043f`, merged 2026-12-04 06:09). The guardian's green pipeline on `61715aa` covers that commit. This MR was split from `!49` one minute after that merge, so the premise of the split did not survive it.

What is left is not a known defect but an unverified claim: that the tree on `main` is still the render of its stack. Two things can still make it false:

- The shell could have been hand-edited since, or the renderer could emit something the committed file does not (input order, the `dependsOn` wiring in `outputs`, a trailing newline).
- `nixpkgs` (`github:cachix/devenv-nixpkgs/rolling`) and `devenv` are floating, and `sync` runs `nix flake update`. The lock's `devenv` node was last resolved 2026-12-02, so a fresh render today may resolve newer revisions and legitimately produce a lock diff.

The cost of leaving this unverified is exactly what the spec names: the gate's own "is this file current?" answer cannot be trusted, and a stale shell can sit there claiming to be generated.

## In scope

- `.protector/` holds exactly what the pinned CLI produces from `.protector/stack.nix`, including the lock entries its own `nix flake update` resolves.
- `.protector/stack.nix` is not edited and no pin in it moves.
- `.protector/expect.nix` stays `violations = [ ];`.
- When the committed tree already matches the render, the outcome is no `.protector/` change and a clean check, reported as such.

## Out of scope

- Any bump of the protector CLI or a backend pin.
- Any change to cram's crates, CLI, tests, or user-visible behaviour.
- Hand-editing the generated files to imitate a render, including re-typing `follows` lines or editing lock nodes by hand. If the render and the committed tree disagree, the render's output is the answer.
- Rewriting the merged spec's problem statement. Its "no `follows`" text describes the pre-`3815ce5` state and is not re-litigated here.

## Risks and unknowns

- **The drift does not reproduce.** Most likely outcome given `3815ce5`. The right response is a clean check and an empty `.protector/` diff, reported with the check output — not a manufactured change. Acceptance then holds on the unchanged tree.
- **The check is run with the wrong binary.** The image's `/bin/protector` predates the pinned rev and rejects `backends.gitlab-ci.dependsOn`, failing before it compares anything; a failure from it is not evidence of drift. The check must come from the pinned CLI — in practice the CI `check` job, which downloads the published binary and syncs the shell.
- **Floating-input churn.** If a fresh render resolves newer `nixpkgs`/`devenv`, the lock diff is larger than any `follows` line. That diff is the render's output and must be kept: reverting it recreates drift on the next run. The check for scope creep is per node: every changed lock node is an input the renderer updates or a rev already pinned in `stack.nix`, and no input gains or loses a `follows`.
- **Lock tampering under cover of "generated".** The lock is the integrity record for third-party flakes. A node pointing at a different owner, repo, or rev than `stack.nix` and the renderer account for would be a supply-chain change smuggled in as regeneration. The proof is a per-node read of the diff against `stack.nix`, and it is the one thing a green pipeline does not catch.
- **Recurrence.** If the check goes red again on `main` the day after a clean pass, the drift is the floating inputs and the task is mis-scoped; report it against the spec rather than looping regenerations here.

## Dependencies

None. The evidence exists on `main` and on this branch; no other MR has to land first.

## Approach

Treat the pinned renderer as the only author: run its sync against the checkout, let it write the shell and lock, and commit that output verbatim. Rejected alternative: hand-writing the missing `follows` lines the spec describes — it would leave the lock inconsistent with the shell, and `--check` compares against the render, not against a plausible-looking file. Since regeneration may already be done, the first useful result is the check's own answer; only a reported drift justifies a diff.

## Acceptance criteria

- A maintainer running the pinned CLI's drift check against the branch gets a clean answer, or finds the branch holding exactly that run's output when it reports drift.
- `.protector/stack.nix` and `.protector/expect.nix` are unchanged from `main`.
- No file outside `.protector/` differs from `main`.
- Every input in the committed shell follows the root `nixpkgs`, and every lock node the render touched resolves to an owner, repo, and rev that `stack.nix` or the renderer accounts for.
- When the committed tree already matched the render, the branch carries no `.protector/` change and the clean check is reported instead.

## Proof

- The MR's `check` job (the protector component, which downloads the published binary and syncs the shell) on the branch head, with its verdict pasted or linked; this is the drift answer a reviewer can reproduce.
- `git diff origin/main --stat -- .protector/` on the branch: only `flake.nix` and `flake.lock`, or nothing.
- `git diff origin/main -- .protector/stack.nix .protector/expect.nix`: empty.
- For any lock movement, the changed nodes named with the input they belong to, so a reviewer can see none came from a hand edit.
- The full pipeline green, which is the only other check this change needs.

## Open decisions

None.
