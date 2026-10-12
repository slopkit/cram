# Guardian spec: extract the CI job shell so the three gitlab-ci findings clear

Written 2026-10-12 by the guardian. The backlog has not moved in three days. Two
specs already described this fix, `guardian-gitlab-ci-scripts-2026-10-09` and
`guardian-ci-shell-2026-10-11`. Both merged. No fix MR followed either one. So
this spec supersedes both and does one thing they did not: it pins the per-file
contract tightly enough that a developer can land the change without
re-deciding the design.

The layout is already current. `.protector/stack.nix` exists, there are no
legacy root `protector.*` files, and the generated `.protector/flake.nix`
already carries the `gitlab-ci` backend input from the pinned stack. Today's
work is the backlog, and this is a spec MR, not a `kit::protector` fix MR.

## Entries

All three sit on `.gitlab-ci.yml` and share one cause. The `check` and `build`
jobs keep their shell inline, and `build` wraps 41 lines of release logic in a
`|` block scalar.

| policy | subject | digest |
| --- | --- | --- |
| `gitlab-ci/shellcheck` | `.gitlab-ci.yml` | `3d37618a1c09694e44c4b9136d7c5de341721508f7433445701d34c9d4e520b3` |
| `gitlab-ci/no_heredocs` | `.gitlab-ci.yml` | `400ca86b5f0be97cbd4875ad6ead8ffec51eb1946cb81b1253d8c08ac5995e04` |
| `gitlab-ci/large_scripts` | `.gitlab-ci.yml` | `b7ccf020b29022e51993529f5a5d8d6ebff69b559f110ad412201aecce4af81a` |

## Rank, and why

1. `gitlab-ci/shellcheck`, security + medium.
2. `gitlab-ci/no_heredocs`, medium.
3. `gitlab-ci/large_scripts`, medium.

None of the three is a runtime vulnerability. All three are CI config. I put
shellcheck first because the `build` job holds `CI_JOB_TOKEN` and `ATTIC_TOKEN`
and publishes the release artifacts. Its shell expands `$f`, `$suite`, `$ver`,
and `$token`, and part of the body is a single-quoted `bash -c` string the
backend cannot read into. The shellcheck shard exists to catch exactly that, but
a block scalar blinds it, so the gate is dark where the token reach is largest.
A bad expansion there can push a partial or wrong artifact set to the package
registry, and nothing stops it.

Items 2 and 3 fall out of the item 1 fix for free. Same cause, two policies.

## Fix

Move each job's shell into `scripts/ci/`, then leave one-line `script:` calls in
`.gitlab-ci.yml`. Follow `scripts/clean-room-test.sh` for style:
`#!/usr/bin/env bash`, `set -euo pipefail`, every expansion quoted.

### `scripts/ci/check.sh`

The `check` job body only. When `CI_JOB_TOKEN` is set, write the same
`insteadOf` gitconfig bytes as today to `$HOME/.gitconfig` and export
`GIT_CONFIG_GLOBAL`. Then run
`nix --extra-experimental-features 'nix-command flakes' run nixpkgs#devenv -- shell -- check`.
Replace the existing one-line `if …; then …; fi` with a real multi-line script.
The comment about avoiding a block scalar goes away, because the file is the
escape.

### `scripts/ci/pack-dist.sh`

Takes the suite path as `$1`. Stages `cram`, `cram-runtime`, `bwrap`, and
`proot` under `dist/`, writes `SHA256SUMS` over those four, and builds
`cram-linux-x86_64.tar.gz`. The runner has no `tar` or `sha256sum` on `PATH`, so
`build.sh` still supplies them through `nix shell nixpkgs#coreutils
nixpkgs#gnutar` but calls `bash scripts/ci/pack-dist.sh "$suite"` instead of a
single-quoted inline body. That removes the nested string shellcheck could not
read.

### `scripts/ci/build.sh`

Builds the suite with `nix build .#default --no-link --print-out-paths`, calls
`pack-dist.sh`, tests whether this is a release ref, uploads to
`cram/<ver>/<file>` and `cram/latest/<file>`, deletes the stale `latest` set on
a non-tag publish, then logs in to Attic and pushes the suite. The upload helper
takes the version as `$1` and quotes every expansion. Keep `set -euo pipefail`,
and read `$CI_JOB_TOKEN`, `$ATTIC_TOKEN`, and the URLs from the environment
rather than inventing new parameters. The pipeline file stays the source of
truth for variables.

### `.gitlab-ci.yml`

Each of the two jobs' `script:` becomes one line: `- bash scripts/ci/check.sh`
and `- bash scripts/ci/build.sh`. No `|` or `>` block scalar remains under any
`script:` key. `NIX_CONFIG` under `variables:` stays a block scalar, since the
policy reads `script:` only.

## Acceptance

- `shellcheck scripts/ci/*.sh` is clean.
- No block scalar under any `script:` key in `.gitlab-ci.yml`.
- All three entries are deleted from `.protector/expect.nix`, and
  `protector check --dir . --gate ci` reports no violations.
- A tag pipeline still emits `dist/cram`, `dist/cram-runtime`, `dist/bwrap`,
  `dist/proot`, `dist/SHA256SUMS` covering those four, and
  `dist/cram-linux-x86_64.tar.gz`, and still pushes the suite to Attic. The
  `check` job still writes the same gitconfig bytes and still runs
  `devenv shell -- check`.
- Stages, jobs, rules, artifact paths, and upload paths are unchanged.

No entry gets an exception, a wider allow list, or a rewritten digest. The
cause goes away or the entry stays.

## Verification note

The workspace `protector` is 0.1.0 and rejects `backends.gitlab-ci.dependsOn` in
the stack, so `protector check` cannot run here. The pinned protector in
`.protector/stack.nix` (rev `540841b1`) is authoritative. The `protector check`
CI job on the fix MR is the gate.

## Process

This spec is documentation only. Merge it as such. The fix belongs in a
follow-up `kit::protector` MR that extracts the shell, deletes the three
entries, and passes the `protector check` gate. If that MR does not appear, this
spec joins two others on the shelf and the backlog stays where it is.
