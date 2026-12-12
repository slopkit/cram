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

**Outcome:** `protector:check` downloads the published Protector package for the revision `.protector/stack.nix` pins, so a shell rendered by that revision passes the gate on the merge-request pipeline and on `main`.
**Spec:** `.slopkit/specs/guardian-protector-gate-pin-2026-12-04/SPEC.md`.

## Problem and evidence

Pipeline [19204](https://gitlab.techtailors.net/slopkit/cram/-/pipelines/19204) on `fdc043f` (push to `main`) fails, and only at the gate: `check` and `build` pass, `protector:check` (job 96687) stops with

```
.protector/ has drifted from the stack. Run `protector sync`.
```

Its log names the binary it fetched:

```
Downloading Protector suite from .../packages/generic/protector/latest/protector-suite-linux-amd64.tar.gz
```

The committed shell is the render of the revision `stack.nix` pins, `540841b1…`, and `.protector/flake.nix` carries that same `rev`. The check component in `.gitlab-ci.yml` sets no `version`, so the job takes the component's default, `latest`, which today is built from `f27d971a` — a later revision that renders the Execution Shell differently. The gate therefore rejects the pin's own output and reports it as drift, which the fix must not answer by re-rendering the shell.

This has nothing to do with the regeneration that landed: merge request !49's pipeline 19149 (merge-request event, `61715aa`) failed the same way, while its branch push pipeline 19152 on the identical commit passed — because the component's rules run the gate only on `merge_request_event` and on the default branch. A green feature-branch push says nothing about the gate; only the merge-request pipeline, and `main` after merge, can prove this change.

Verified before planning, so the plan does not rest on the spec's assertion:

- The published package exists: project `slopkit/protector`, package 983, version `540841b1`, built by successful pipeline 14935 at sha `540841b1c31f9de49eaa2fc2df5af5ff42e7235b` — the exact revision in `stack.nix`.
- The component's `version` input on `main` takes `latest` or a published SHA and interpolates it straight into the generic-package URL. Published versions are short SHAs, so `540841b1` is the spelling to use; a long name is not required.

## In scope

- The gate job fetches the Protector build published for `stack.nix`'s pinned revision, `540841b1`, instead of `latest`.
- A note beside that include says `stack.nix` is the source of the pin and that a stack bump edits both places in one change.
- `.protector/expect.nix` stays empty, so a green gate cannot come from a suppressed violation.

## Out of scope

- `.protector/stack.nix`, `.protector/flake.nix`, `.protector/flake.lock`, the generated shell, the metric and proof artifacts, and any backend pin.
- Making the include read the pin from `stack.nix` at runtime; that needs a job of our own and the spec rejects it.
- How the Protector project publishes or tags builds, including making `latest` follow a consumer's pin.
- Any cram crate, CLI, or output.

## Risks and unknowns

- **It passes for the wrong reason.** A green job could come from an `expect.nix` suppression or a gate that never ran the drift check. Check: `expect.nix` is byte-identical to `main` in the diff, and the job passes without an added suppression in its report. Fallback: stop; a suppressed gate is worse than a red one.
- **The suite download falls back.** If the suite tarball is absent for the version, the component silently downloads the host-only `protector-linux-amd64` instead. The binary is still the pinned build, but the adapters then come from the shell, so the run proves less than it looks. Check: the log shows the suite URL for `540841b1` and no `falling back to host-only package` line.
- **The coupling decays.** The next `protector upgrade` moves `stack.nix` and can leave the include at `540841b1`, bringing this failure back and making it read as drift. The note beside the include is the only guard in this change. Check: the note names `stack.nix` as the source and says the two strings move together.
- **Regenerated artifacts leak into the diff.** Running the pinned build locally rewrites metric and proof files, which are tracked. Committing that churn hides whether the shell itself changed. Check: the diff beyond the include block is empty.

## Dependencies

None. The package is already published and the component input exists on protector `main` today, so the change can start and finish in one MR.

## Approach

Pin the include's `version` to the published build of the stack's revision, and put the coupling note where the next person edits the include, since the two values have to be matched by hand. Rejected: bumping the stack pin to the `latest` build's revision, which needs a real `protector sync` with the new binary and a fresh lock and discards a deliberate pin. Rejected too: reverting the shell to the previous render, which buys a green gate by re-creating the drift the pinned CLI reports. Also rejected: threading the pin from `stack.nix` into the job, which would enforce the coupling properly but costs a custom job the spec does not want.

## Acceptance criteria

- A merge-request pipeline on this change runs the gate at the revision `stack.nix` pins and the `protector:check` job passes, with no suppression added.
- A push pipeline on `main` after merge runs the same job and passes.
- The gate's binary is the published build of the pinned revision, not `latest` and not a build of a different revision.
- `.protector/expect.nix` lists no violations, and the committed shell, `stack.nix`, `flake.nix`, `flake.lock`, and backend pins are byte-identical to `main`.
- The check include carries a note naming `.protector/stack.nix` as the source of the pin and saying a stack bump edits both.

## Proof

- The `protector:check` job on this MR's merge-request pipeline: log line `Downloading Protector suite from …/packages/generic/protector/540841b1/protector-suite-linux-amd64.tar.gz`, no host-only fallback line, `.protector/ is current` with `unexpected` and `violations` empty, job success. The binary's `--version` prints the surface version (`0.1.0`), not the build revision, so the package URL line is what names the revision. A branch push pipeline does not count; the gate does not run there.
- Package provenance, already checked: package 983 at version `540841b1` was built by successful pipeline 14935 at sha `540841b1c31f…`, so the URL names the pin's own build.
- The red baseline to beat: job 96687 in pipeline 19204 downloaded `…/protector/latest/…` and failed with the drift error.
- `main`'s push pipeline after merge, green, with the same version line in its log.
- The diff, showing the include block and its note as the only change.
