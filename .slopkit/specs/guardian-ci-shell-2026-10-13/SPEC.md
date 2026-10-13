# Guardian spec: move the CI shell into scripts/ci and clear the three gitlab-ci entries

Written 2026-10-13 by the guardian. This supersedes three earlier specs that
described the same fix and never produced a fix MR:
`guardian-gitlab-ci-scripts-2026-10-09`, `guardian-ci-shell-2026-10-11`, and
`guardian-ci-shell-2026-10-12`. It also corrects a wrong claim in the 2026-10-12
spec about how the check gate resolves protector. The per-file contract below is
the whole design. An implementer should not have to re-decide any of it.

Nothing here changes what the pipeline does. Same stages, same jobs, same rules,
same artifacts, same upload paths, same Attic push.

## Entries

All three sit on `.gitlab-ci.yml` and come from one cause. The `check` and
`build` jobs keep their shell inline, and `build` wraps 41 lines of release
logic in a `|` block scalar.

| policy | subject | digest |
| --- | --- | --- |
| `gitlab-ci/shellcheck` | `.gitlab-ci.yml` | `3d37618a1c09694e44c4b9136d7c5de341721508f7433445701d34c9d4e520b3` |
| `gitlab-ci/no_heredocs` | `.gitlab-ci.yml` | `400ca86b5f0be97cbd4875ad6ead8ffec51eb1946cb81b1253d8c08ac5995e04` |
| `gitlab-ci/large_scripts` | `.gitlab-ci.yml` | `b7ccf020b29022e51993529f5a5d8d6ebff69b559f110ad412201aecce4af81a` |

## Rank

1. `gitlab-ci/shellcheck`, security plus medium.
2. `gitlab-ci/no_heredocs`, medium.
3. `gitlab-ci/large_scripts`, medium.

None of the three is a runtime vulnerability. All three are CI config. I put
shellcheck first because the `build` job holds `CI_JOB_TOKEN` and `ATTIC_TOKEN`
and publishes the release artifacts. Its shell expands `$f`, `$suite`, `$ver`,
and `$token`, and part of the body is a single-quoted `bash -c` string the
backend cannot read into. The shellcheck shard exists to catch exactly that, but
the block scalar blinds it, so the gate is dark where the token reach is
largest. A bad expansion there can push a partial or wrong artifact set to the
package registry, and nothing stops it.

Items 2 and 3 fall out of the item 1 fix for free. Same cause, two policies.

## Fix

Move each job's shell into `scripts/ci/`, then leave one-line `script:` calls in
`.gitlab-ci.yml`. Follow `scripts/clean-room-test.sh` for style:
`#!/usr/bin/env bash`, `set -euo pipefail`, every expansion quoted. Invoke the
scripts as `bash scripts/ci/*.sh`, so no exec bit is required.

### `scripts/ci/check.sh`

The `check` job body only. When `CI_JOB_TOKEN` is set, write the same
`printf` format string and the same bytes as today to `$HOME/.gitconfig`, keep
the format string single-quoted so `\t` and `\n` survive, and export
`GIT_CONFIG_GLOBAL`. Then run
`nix --extra-experimental-features 'nix-command flakes' run nixpkgs#devenv -- shell -- check`.
The existing one-line `if ...; then ...; fi` becomes a real multi-line script.
The comment about avoiding a block scalar goes away, because the file is the
escape.

### `scripts/ci/pack-dist.sh`

Takes the suite path as `$1`. Stages `cram`, `cram-runtime`, `bwrap`, and
`proot` from `"$suite"/bin/` under `dist/`, writes `SHA256SUMS` over those four,
and builds `cram-linux-x86_64.tar.gz`. The runner has no `tar` or `sha256sum` on
`PATH`, so `build.sh` supplies them through
`nixb shell nixpkgs#coreutils nixpkgs#gnutar -- bash scripts/ci/pack-dist.sh "$suite"`.
That call replaces the single-quoted inline body, which is what removes the
nested string shellcheck could not read.

### `scripts/ci/build.sh`

Redefine the helper exactly as today:
`nixb() { nix --extra-experimental-features 'nix-command flakes' "$@"; }`.
Then build with `nixb build .#default --no-link --print-out-paths` and
`echo "suite: $suite"`. Pack dist before the release-ref test. Packing runs on
every non-schedule pipeline, so `artifacts.paths: [dist/]` still carries the
binaries and the tarball on non-release branches. The release-ref test stays
after packing: if `CI_COMMIT_BRANCH` is not `CI_DEFAULT_BRANCH` and there is no
`CI_COMMIT_TAG`, print the message and exit 0.

The upload helper takes the version as `$1`, iterates the six file names, and
runs
`curl --fail --silent --show-error --header "JOB-TOKEN: ${CI_JOB_TOKEN}" --upload-file "dist/$f" "${base}/${ver}/${f}"`
with `base="${CI_API_V4_URL}/projects/${CI_PROJECT_ID}/packages/generic/cram"`.
Upload `"${CI_COMMIT_TAG:-$CI_COMMIT_SHORT_SHA}"`. On a non-tag build, delete
`"${base}/latest/$f"` first with `--request DELETE` and `|| true`, then upload
`latest`. Quote every expansion. A `files=(...)` array is fine as long as the
six names and their order do not change.

For Attic, read `token="$(printenv ATTIC_TOKEN || true)"`, fail with exit 2 and
the same message when it is empty, set
`export XDG_CONFIG_HOME="$CI_PROJECT_DIR/.attic"`, `mkdir -p "$XDG_CONFIG_HOME"`,
then
`nixb run nixpkgs#attic-client -- login slopkit https://cache.slopkit.dev "$token"`
and `... -- push slopkit "$suite"`.

### `.gitlab-ci.yml`

The `check` job's `script:` becomes one line, `- bash scripts/ci/check.sh`, and
the inline line and its comment go. The `build` job's `script:` becomes
`- bash scripts/ci/build.sh`, and its `artifacts` (`name`, `expire_in`,
`paths: [dist/]`) and `rules` stay as they are. No `|` or `>` block scalar
remains under any `script:` key. `NIX_CONFIG` under `variables:` stays a block
scalar, since the policy reads `script:` only.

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

No entry gets an exception, a wider allow list, or a rewritten digest. The cause
goes away or the entry stays.

## Verification note, corrected

The 2026-10-12 spec said the workspace protector rejects the stack, so
`protector check` cannot run locally and the pinned CLI is authoritative. That
reading is wrong and it matters, because acting on it could break the gate.

The field `backends.gitlab-ci.dependsOn` in `.protector/stack.nix` is valid. It
was added upstream in `c93b7c7` on 2026-10-05, after tag `v0.5.6`. The
`protector` binary the CI `check` component downloads
(`.../protector/latest/...`) resolves to pipeline `f27d971a` from 2026-10-09.
I downloaded that exact binary and ran it against the stack: it parses the stack
and only stops on a missing `nix` in this sandbox. The `/bin/protector` in the
agent workspace is an obsolete build that shares the `0.1.0` version string, and
it is not the gate.

So do not remove `dependsOn` to make a local run pass. The stack is correct. Run
the gate in CI, or point `--map` at a local protector built from the pinned rev.

## Process

This spec is documentation only. Merge it as such. The fix belongs in a
follow-up `kit::protector` MR that extracts the shell, deletes the three entries,
and passes the `protector check` gate. Three specs have now merged without a fix
MR. If a fourth day passes the same way, the correct move is to open the fix MR
directly, not to write a fifth spec.
