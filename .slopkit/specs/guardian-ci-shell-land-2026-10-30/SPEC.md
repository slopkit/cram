---
mr_iid: 34
---
# Guardian spec: land the CI shell extraction and delete the three gitlab-ci entries

Written 2026-10-30 by the guardian.

## Layout

Current. `.protector/stack.nix` and `.protector/expect.nix` exist and no legacy
root `protector.stack.nix` or `protector.expect.nix` does, so there is nothing
to move and nothing to regenerate. This is a backlog spec, not a protector
migration.

A local `protector sync --check` still fails, but not on this repo: the sandbox
binary is the obsolete 0.1.0 build and rejects `backends.gitlab-ci.dependsOn`,
a field the pinned rev `540841b` accepts (`core/src/manifest.rs` parses it at
that rev). Leave `dependsOn` in `stack.nix`. Read the CI `protector check` job
for the real verdict.

## Why this spec carries the fix instead of describing it

Eight specs describe this change. Fifteen branches exist for it. None of them
touched `.gitlab-ci.yml` or `.protector/expect.nix`, because `mr_open_draft`
commits only the SPEC path. So `main` at `cf016a6` still has `scripts/` holding
just `clean-room-test.sh`, a 41-line block scalar in `build.script`, and all
three expect entries with their original digests.

A ninth description repeats that failure. This branch therefore carries the
file changes, not just prose, and the spec is the record of what changed.

## The backlog

| policy | guessed consequence | subject | digest |
| --- | --- | --- | --- |
| `gitlab-ci/shellcheck` | security + medium | `.gitlab-ci.yml` | `3d37618a1c09694e44c4b9136d7c5de341721508f7433445701d34c9d4e520b3` |
| `gitlab-ci/no_heredocs` | medium | `.gitlab-ci.yml` | `400ca86b5f0be97cbd4875ad6ead8ffec51eb1946cb81b1253d8c08ac5995e04` |
| `gitlab-ci/large_scripts` | medium | `.gitlab-ci.yml` | `b7ccf020b29022e51993529f5a5d8d6ebff69b559f110ad412201aecce4af81a` |

One subject, one cause, one fix. Shellcheck ranks first on blast radius, not
rule type: the `build` job holds `CI_JOB_TOKEN` and `ATTIC_TOKEN` and publishes
release artifacts, yet its shell sits inside a block scalar behind a
single-quoted `bash -c` string. Nothing lints it and nothing follows it on
read. A bad expansion there publishes a wrong artifact set with the Attic token
in scope. The other two are style rules over the same block.

## Fix

Each job's shell moves to `scripts/ci/`, one file per job. Each job keeps a
one-line `script:` call. The shell follows `scripts/clean-room-test.sh`:
`#!/usr/bin/env bash`, `set -euo pipefail`, quoted expansions.

- `scripts/ci/check.sh`: the gitconfig `printf` and `>` overwrite are
  byte-identical to the old one-liner, so the written config does not change.
  It then runs the same `devenv shell -- check`.
- `scripts/ci/pack-dist.sh`: takes the suite path as `$1`, stages the four
  binaries, writes `SHA256SUMS` in the same order, builds the same tarball.
- `scripts/ci/build.sh`: builds the suite once, calls `pack-dist.sh` under the
  same `nix shell nixpkgs#coreutils nixpkgs#gnutar` wrapper, then uploads,
  replaces `latest`, and pushes to Attic exactly as before.

`.gitlab-ci.yml` changes only the two `script:` lists:

```yaml
check:
  script:
    - bash scripts/ci/check.sh
build:
  script:
    - bash scripts/ci/build.sh
```

No `|` or `>` block scalar remains under any `script:` key. `NIX_CONFIG` under
`variables:` stays, because the gitlab-ci backend reads `script:` only. Stages,
jobs, rules, tags, cache, artifact paths, and upload URLs are untouched.

`.protector/expect.nix` becomes `{ violations = [ ]; }`. No entry gets a
rewritten digest, a wider allow list, or an exception.

Two behavior-preserving differences from the old block scalar: `pack-dist.sh`
runs as its own script under the same `nix shell` wrapper rather than inside a
nested `bash -c` string, and the `XDG_CONFIG_HOME` export and `mkdir` split
onto two lines.

## Acceptance

- `bash -n` parses all three scripts.
- No block scalar under any `script:` key in `.gitlab-ci.yml`.
- `.protector/expect.nix` lists zero violations and the `protector check` CI
  job is green with no expect entry.
- A tag pipeline still emits `dist/{cram,cram-runtime,bwrap,proot,SHA256SUMS}`
  with `SHA256SUMS` over those four in order, plus
  `dist/cram-linux-x86_64.tar.gz`, and still pushes the suite to Attic.
- The `check` job writes the same gitconfig bytes and still runs
  `devenv shell -- check`.

## Testers

This touches release publishing, so read the `check` and `build` jobs closely.
Compare stages, rules, artifacts, upload paths, `SHA256SUMS` ordering, and the
gitconfig bytes against `cf016a6`. The shell moved into `scripts/ci/`; that is
the only difference.