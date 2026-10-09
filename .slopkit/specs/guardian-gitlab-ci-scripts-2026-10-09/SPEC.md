# Guardian spec: move the CI shell out of `.gitlab-ci.yml`

Written 2026-10-09 by the guardian. Scope is the three suppressed findings in
`.protector/expect.nix`, all on `.gitlab-ci.yml`:

1. `gitlab-ci/shellcheck`
2. `gitlab-ci/no_heredocs`
3. `gitlab-ci/large_scripts`

They share one cause. The `check` and `build` jobs keep their whole logic inline
in the pipeline file, and the `build` job wraps it in a 41-line `|` block. Move
each job's shell into a script under `scripts/ci/` and leave the pipeline with
one-line invocations. Every entry then goes away, and `cram` builds and
publishes exactly as it does today.

Nothing here changes what the pipeline produces: same artifacts, same uploads,
same Attic push. Refactor only.

## Why these rank where they do

All three are CI-config findings, not product code, so none is a runtime
vulnerability. But the `build` job holds `CI_JOB_TOKEN` and `ATTIC_TOKEN` and
publishes release artifacts, so a shell bug there has real reach. shellcheck
runs on that shell and currently cannot gate it, because the script is buried
in a block the backend treats as opaque. That makes shellcheck the security
relevant one, and it is highest.

Order:

1. `gitlab-ci/shellcheck` (security + medium): unquoted expansions and fragile
   constructs in a token-handling publish path.
2. `gitlab-ci/no_heredocs` (medium): the block scalar that blinds static
   analysis and breaks on any indentation change.
3. `gitlab-ci/large_scripts` (medium): 41 lines of release logic with no local
   linting or dry run.

## 1. `gitlab-ci/shellcheck` on `.gitlab-ci.yml`

Entry: policy `gitlab-ci/shellcheck`, subject `.gitlab-ci.yml`, digest
`3d37618a1c09694e44c4b9136d7c5de341721508f7433445701d34c9d4e520b3`.

The backend extracts shell from the pipeline file and runs shellcheck. The
`build` script expands variables without quoting (`$f`, `$suite`, `$token`),
uses `set -eu` without `-o pipefail`, and runs an inner `bash -c` block whose
single quoted body shellcheck can only see part of. The `check` script packs an
`if`/`printf`/`export` chain onto one line. These are the warnings that the
suppressed entry hides. A wrong expansion in the publish path can send a
partial upload or the wrong object set to the package registry, and no gate
sees it.

Fix: extract the shell, run shellcheck over the extracted files, and fix every
warning. Concretely:

- `scripts/ci/check.sh` for the `check` job: the job-token gitconfig and
  `nix run nixpkgs#devenv -- shell -- check`. Same gitconfig bytes as today.
- `scripts/ci/build.sh` for the `build` job, with helpers so the publish and
  pack steps are readable and independently checkable.

Every new script starts with `#!/usr/bin/env bash` and `set -euo pipefail`,
follows `scripts/clean-room-test.sh` (already shellcheck-clean), and quotes
every expansion. Where a single-quoted literal is deliberate, pass the value as
a positional argument instead of relying on inherited env, so no disable
comment is needed.

Acceptance test:

- `shellcheck scripts/ci/*.sh` is clean.
- The `gitlab-ci/shellcheck` entry is deleted from `.protector/expect.nix`.
- `protector check --dir . --gate ci` reports no `unexpected` findings.

## 2. `gitlab-ci/no_heredocs` on `.gitlab-ci.yml`

Entry: policy `gitlab-ci/no_heredocs`, subject `.gitlab-ci.yml`, digest
`400ca86b5f0be97cbd4875ad6ead8ffec51eb1946cb81b1253d8c08ac5995e04`.

The `build` job writes its script as a YAML literal block (`script: - |`) with
41 indented lines, and nests another multi line block inside it. The backend
forbids block scalars in `script` because they are indentation sensitive and
hide commands from tooling. The `check` job already works around this by
cramming its auth step onto one line, and its comment says so. The `build` job
never got the same treatment.

Fix: no block scalar stays under any `script:` key. Each job's script becomes a
one-line call, for example `- bash scripts/ci/build.sh`. The `NIX_CONFIG`
variable stays a block scalar; it is under `variables`, not `script`, and the
policy does not touch it.

Acceptance test:

- No `|` or `>` block scalar under any `script:` key in `.gitlab-ci.yml`.
- The `gitlab-ci/no_heredocs` entry is deleted.

## 3. `gitlab-ci/large_scripts` on `.gitlab-ci.yml`

Entry: policy `gitlab-ci/large_scripts`, subject `.gitlab-ci.yml`, digest
`b7ccf020b29022e51993529f5a5d8d6ebff69b559f110ad412201aecce4af81a`.

The metrics shard records the `build` script at 41 lines. That is the whole
release path: build the suite, stage `cram`, `cram-runtime`, `bwrap`, `proot`
and `SHA256SUMS` and the tarball, decide release vs. non release, upload to the
generic package registry twice, delete `latest`, then log in to Attic and push.
None of it can run or be linted outside a tag pipeline.

Fix: same extraction as items 1 and 2. `scripts/ci/build.sh` holds the logic,
and small helpers keep each step short. Suggested split, the implementer can
choose the exact boundary:

- `scripts/ci/pack-dist.sh` stages the four binaries, writes `SHA256SUMS`, and
  builds `cram-linux-x86_64.tar.gz`. Takes the suite path as `$1`.
- `scripts/ci/build.sh` builds the suite, calls `pack-dist.sh`, does the
  release-ref check, uploads, and does the Attic login and push.

The artifact names and the upload paths (`cram/<ver>/<file>`,
`cram/latest/<file>`) do not change.

Acceptance test:

- The `build` job's `script` in `.gitlab-ci.yml` is one line.
- The `gitlab-ci/large_scripts` entry is deleted.
- A tag pipeline still produces `dist/cram`, `dist/cram-runtime`,
  `dist/bwrap`, `dist/proot`, `dist/SHA256SUMS` covering those four, and
  `dist/cram-linux-x86_64.tar.gz`, and still pushes the suite to Attic.

## Ordering and process

One `kit::protector` fix MR, all three items together, since they share one
edit to `.gitlab-ci.yml`. Break the inline shell out first, then delete the
three entries, then run `protector check --dir . --gate ci` to confirm no
`unexpected` findings. Run `shellcheck scripts/ci/*.sh` before pushing. Every
item ends the same way: the cause is gone and its `.protector/expect.nix` entry
is deleted. No entry gets an exception, a wider allow list, or a rewritten
digest.
