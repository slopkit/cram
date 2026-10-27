# Guardian fix: move the CI job shell into `scripts/ci/` and delete the three gitlab-ci entries

Written 2026-10-27 by the guardian. This is the fix MR, not another spec.

Five specs described this change: `guardian-gitlab-ci-scripts-2026-10-09`,
`guardian-ci-shell-2026-10-11`, `guardian-ci-shell-2026-10-12`,
`guardian-ci-shell-2026-10-13`, and `guardian-ci-shell-fix-2026-10-15`. Each
merged as documentation; the fix never followed. The 2026-10-13 spec said a
fourth spec would be the wrong move. This MR carries the change itself.

The layout is already current: `.protector/stack.nix` and
`.protector/expect.nix` sit under `.protector/`, no legacy root
`protector.*` files exist, and the input revs in `.protector/flake.nix` match
the stack. So today's work is the backlog fix, labelled `kit::protector`.

## Entries removed

All three sit on `.gitlab-ci.yml` and share one cause.

| policy | subject | digest |
| --- | --- | --- |
| `gitlab-ci/shellcheck` | `.gitlab-ci.yml` | `3d37618a1c09694e44c4b9136d7c5de341721508f7433445701d34c9d4e520b3` |
| `gitlab-ci/no_heredocs` | `.gitlab-ci.yml` | `400ca86b5f0be97cbd4875ad6ead8ffec51eb1946cb81b1253d8c08ac5995e04` |
| `gitlab-ci/large_scripts` | `.gitlab-ci.yml` | `b7ccf020b29022e51993529f5a5d8d6ebff69b559f110ad412201aecce4af81a` |

## Rank

1. `gitlab-ci/shellcheck`, security plus medium.
2. `gitlab-ci/no_heredocs`, medium.
3. `gitlab-ci/large_scripts`, medium.

None is a runtime vulnerability; all three are CI config. Shellcheck ranks first
because the `build` job holds `CI_JOB_TOKEN` and `ATTIC_TOKEN` and publishes the
release artifacts. Its shell expanded `$suite` inside a single-quoted `bash -c`
string the backend could not read into, and the 41-line block scalar blinded the
shard exactly where token reach is widest. A bad expansion there can push a
partial or wrong artifact set to the package registry. Items 2 and 3 fall out of
the item 1 fix at no extra cost.

## Fix

Each job's shell moves into `scripts/ci/`, and `.gitlab-ci.yml` keeps one-line
`script:` calls. The scripts follow `scripts/clean-room-test.sh`:
`#!/usr/bin/env bash`, `set -euo pipefail`, every expansion quoted.

- `scripts/ci/check.sh` holds the `check` job body. When `CI_JOB_TOKEN` is set it
  writes the same gitconfig bytes as before to `$HOME/.gitconfig`, exports
  `GIT_CONFIG_GLOBAL`, then runs `nix ... run nixpkgs#devenv -- shell -- check`.
  The printf format string and the `>` overwrite are unchanged.
- `scripts/ci/pack-dist.sh` takes the suite path as `$1`. It stages `cram`,
  `cram-runtime`, `bwrap`, and `proot` from `"$suite"/bin/` under `dist/`,
  writes `SHA256SUMS` over those four, and builds `cram-linux-x86_64.tar.gz`.
  `tar` and `sha256sum` come from the caller's nix shell.
- `scripts/ci/build.sh` holds the `build` job body. It builds with
  `nixb build .#default --no-link --print-out-paths`, calls
  `nixb shell nixpkgs#coreutils nixpkgs#gnutar -c bash scripts/ci/pack-dist.sh "$suite"`,
  runs the release-ref test, uploads to `cram/<ver>/<file>` and
  `cram/latest/<file>`, deletes the stale `latest` set on a non-tag publish,
  then logs in to Attic and pushes the suite. The upload helper and the six file
  names are unchanged.

In `.gitlab-ci.yml`, `check.script` is `- bash scripts/ci/check.sh` and
`build.script` is `- bash scripts/ci/build.sh`. No `|` or `>` block scalar
remains under any `script:` key; `NIX_CONFIG` under `variables:` stays a block
scalar, since the policy reads `script:` only. Stages, jobs, rules, artifact
paths, and upload paths are untouched.

## Acceptance

- `shellcheck scripts/ci/*.sh` is clean and `bash -n` parses all three.
- No block scalar under any `script:` key in `.gitlab-ci.yml`.
- The three entries are deleted from `.protector/expect.nix`, and the
  `protector check` CI job reports no violations.
- A tag pipeline still emits `dist/cram`, `dist/cram-runtime`, `dist/bwrap`,
  `dist/proot`, `dist/SHA256SUMS` covering those four, and
  `dist/cram-linux-x86_64.tar.gz`, and still pushes the suite to Attic. The
  `check` job still writes the same gitconfig bytes and still runs
  `devenv shell -- check`.

No entry gets an exception, a wider allow list, or a rewritten digest. The cause
goes away.

## Testers

Check for regressions in the `check` and `build` jobs: same stages, jobs, rules,
artifacts, and upload paths. The shell moved into `scripts/ci/`; nothing else.
Note that the workspace `protector` binary is an older build that rejects
`backends.gitlab-ci.dependsOn`; read the CI `check` job, not a local run.
