# Guardian spec: pull the CI shell out of `.gitlab-ci.yml`

Written 2026-10-11 by the guardian. The expect backlog holds three suppressed
findings, all on `.gitlab-ci.yml`, all from one cause.

The 2026-10-09 spec at
`.slopkit/specs/guardian-gitlab-ci-scripts-2026-10-09/SPEC.md` proposed the same
extraction and merged, but no fix MR followed. `scripts/ci/` does not exist,
`.gitlab-ci.yml` still runs its shell inline, and `.protector/expect.nix` still
carries all three entries. This spec supersedes that one and is the current plan.

Nothing here changes what the pipeline produces. Same stages, same jobs, same
rules, same artifacts, same upload paths, same Attic push.

## Entries

| policy | subject | digest |
| --- | --- | --- |
| `gitlab-ci/shellcheck` | `.gitlab-ci.yml` | `3d37618a1c09694e44c4b9136d7c5de341721508f7433445701d34c9d4e520b3` |
| `gitlab-ci/no_heredocs` | `.gitlab-ci.yml` | `400ca86b5f0be97cbd4875ad6ead8ffec51eb1946cb81b1253d8c08ac5995e04` |
| `gitlab-ci/large_scripts` | `.gitlab-ci.yml` | `b7ccf020b29022e51993529f5a5d8d6ebff69b559f110ad412201aecce4af81a` |

Rank:

1. `gitlab-ci/shellcheck` (security + medium)
2. `gitlab-ci/no_heredocs` (medium)
3. `gitlab-ci/large_scripts` (medium)

shellcheck goes first because the `build` job holds `CI_JOB_TOKEN` and
`ATTIC_TOKEN` and publishes the release artifacts. Its shell expands `$f`,
`$suite`, and `$token` without quotes, runs `set -eu` without `pipefail`, and
buried part of the body in a nested `bash -c` string. The shellcheck shard
exists to catch those, but it cannot read shell inside a block scalar, so the
gate is blind exactly where the reach is largest. A bad expansion there can
upload a partial or wrong artifact set to the package registry and nothing
stops it.

Items 2 and 3 are the same cause under two policies. The `build` job writes its
script as a 41 line `|` block (the count comes from
`.protector/metrics/gitlab-ci/`). The backend forbids block scalars under
`script:` because they are indentation sensitive and hide commands from
tooling. The `check` job already dodges this by cramming its auth step onto one
line, and its comment admits it.

## Fix

Move each job's shell into `scripts/ci/`, then leave one-line `script:` calls in
the pipeline file.

### `scripts/ci/check.sh`

Holds the `check` job body. Writes the same `insteadOf` gitconfig bytes as today
when `CI_JOB_TOKEN` is set, exports `GIT_CONFIG_GLOBAL`, then runs
`nix --extra-experimental-features 'nix-command flakes' run nixpkgs#devenv -- shell -- check`.
No block scalar in the pipeline file.

### `scripts/ci/pack-dist.sh`

Takes the suite path as `$1`. Stages `cram`, `cram-runtime`, `bwrap`, and
`proot`, writes `SHA256SUMS` over those four, and builds
`cram-linux-x86_64.tar.gz`. The shell runner has no `tar` or `sha256sum` on
`PATH`, so `build.sh` still wraps the call in
`nix shell nixpkgs#coreutils nixpkgs#gnutar`, but it invokes
`bash scripts/ci/pack-dist.sh "$suite"` instead of a single-quoted inline body.
That removes the nested string shellcheck could not see.

### `scripts/ci/build.sh`

Builds the suite with `nix build .#default --no-link --print-out-paths`, calls
`pack-dist.sh`, checks whether this is a release ref, uploads to
`cram/<ver>/<file>` and `cram/latest/<file>`, and does the Attic login and push.
The upload helper takes the version as `$1` and quotes every expansion.

Style for all three: follow `scripts/clean-room-test.sh`. Start with
`#!/usr/bin/env bash` and `set -euo pipefail`, quote every expansion, and pass
deliberate literals as positional arguments rather than as inherited env.

## Acceptance

- `shellcheck scripts/ci/*.sh` is clean.
- No `|` or `>` block scalar sits under any `script:` key in `.gitlab-ci.yml`.
  The `NIX_CONFIG` block under `variables:` is untouched, since the policy only
  reads `script:`.
- `protector check --dir . --gate ci` reports no violations, and all three
  entries are deleted from `.protector/expect.nix`.
- A tag pipeline still emits `dist/cram`, `dist/cram-runtime`, `dist/bwrap`,
  `dist/proot`, `dist/SHA256SUMS` covering those four, and
  `dist/cram-linux-x86_64.tar.gz`, and still pushes the suite to Attic.
- The `check` job still writes the same gitconfig bytes and still runs
  `devenv shell -- check`.

No entry gets an exception, a wider allow list, or a rewritten digest. The
cause goes away or the entry stays.

## Verification note

The workspace `protector` is 0.1.0 and rejects `backends.gitlab-ci.dependsOn`
in the stack, so `protector check` cannot run here. The pinned protector in
`.protector/stack.nix` (rev `540841b1`) is authoritative, and the `protector
check` CI job on the fix MR is the gate.

## Process

One `kit::protector` fix MR, all three items together, since they share one edit
to `.gitlab-ci.yml`. Extract the shell, delete the three entries, run
`protector check --dir . --gate ci`, and confirm no unexpected findings remain.
Run `shellcheck scripts/ci/*.sh` before pushing.
