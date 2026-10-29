---
mr_iid: 32
---
# Guardian spec: move the CI shell into `scripts/ci/` and delete all three gitlab-ci entries

Written 2026-10-29 by the guardian.

## Layout

Current. `.protector/stack.nix` and `.protector/expect.nix` exist, no legacy root
`protector.stack.nix` or `protector.expect.nix` does, and every rev in
`.protector/flake.nix` matches the stack. Nothing to move, nothing to
regenerate, no protector MR.

A local `protector sync --check` cannot confirm this: the sandbox binary is the
obsolete 0.1.0 build and rejects `backends.gitlab-ci.dependsOn`, a field the
pinned rev `540841b` accepts. Read the CI `protector check` job instead of a
local run. Do not delete `dependsOn` to make the local binary happy; the stack
is correct.

## This is the same fix as the last four specs

`guardian-gitlab-ci-scripts-2026-10-09`, `guardian-ci-shell-2026-10-11`,
`-10-12`, `-10-13`, `guardian-ci-shell-fix-2026-10-15`, `-10-27`, and
`-10-28` all describe one change. Each merged; none of them moved a file.
`main` at `a7518c5` still has `scripts/` with only `clean-room-test.sh`, the
two block scalars in `.gitlab-ci.yml`, and all three expect entries with the
same digests. A seventh description helps nobody, which is why this spec
carries the file contents ready to apply.

## The backlog

Three entries, one subject, one cause:

| policy | guess | subject | digest |
| --- | --- | --- | --- |
| `gitlab-ci/shellcheck` | security + medium | `.gitlab-ci.yml` | `3d37618a1c09694e44c4b9136d7c5de341721508f7433445701d34c9d4e520b3` |
| `gitlab-ci/no_heredocs` | medium | `.gitlab-ci.yml` | `400ca86b5f0be97cbd4875ad6ead8ffec51eb1946cb81b1253d8c08ac5995e04` |
| `gitlab-ci/large_scripts` | medium | `.gitlab-ci.yml` | `b7ccf020b29022e51993529f5a5d8d6ebff69b559f110ad412201aecce4af81a` |

Rank: shellcheck first, then no_heredocs, then large_scripts. Shellcheck leads
on blast radius, not on rule type. The `build` job holds `CI_JOB_TOKEN` and
`ATTIC_TOKEN` and publishes the release. Its shell lives inside a 41-line
block scalar behind a single-quoted `bash -c` string, so no linter follows it
and no reader does either. A bad expansion there publishes a wrong artifact
set with the Attic token in scope. The other two are style rules, and all three
share one fix.

## Consequence today

The gate is red on `main` for these three entries, so every MR inherits a red
`protector check` and nobody can merge a fix MR against a green pipeline. The
entries stay suppressed, and the suppressed shell keeps reading as trusted CI.

## Fix

Move each job's shell into `scripts/ci/`, one file per job, and give each job a
one-line `script:` call. Style follows `scripts/clean-room-test.sh`:
`#!/usr/bin/env bash`, `set -euo pipefail`, quoted expansions.

### `scripts/ci/check.sh`

```bash
#!/usr/bin/env bash
# CI `check` job: authenticate bundle flake fetches, then run the flake check.
set -euo pipefail

if [ -n "${CI_JOB_TOKEN:-}" ]; then
  printf '[url "https://gitlab-ci-token:%s@%s/"]\n\tinsteadOf = https://%s/\n' \
    "$CI_JOB_TOKEN" "$CI_SERVER_HOST" "$CI_SERVER_HOST" > "$HOME/.gitconfig"
  export GIT_CONFIG_GLOBAL="$HOME/.gitconfig"
fi

nix --extra-experimental-features 'nix-command flakes' run nixpkgs#devenv -- shell -- check
```

The printf format string and the `>` overwrite are byte-identical to the
current job, so the gitconfig content does not change.

### `scripts/ci/pack-dist.sh`

Takes the suite path as `$1`. Stages the four binaries, writes `SHA256SUMS` in
the same order, builds the same tarball name.

```bash
#!/usr/bin/env bash
# Stage the release binaries from the built suite and pack the tarball.
# $1 is the suite store path printed by `nix build .#default`.
set -euo pipefail

suite=$1

mkdir -p dist
cp "$suite"/bin/cram "$suite"/bin/cram-runtime \
   "$suite"/bin/bwrap "$suite"/bin/proot dist/
( cd dist && sha256sum cram cram-runtime bwrap proot > SHA256SUMS )
( cd dist && tar -czf cram-linux-x86_64.tar.gz \
    cram cram-runtime bwrap proot )
```

### `scripts/ci/build.sh`

```bash
#!/usr/bin/env bash
# CI `build` job: build the suite once, export binaries, publish, push to Attic.
set -euo pipefail

nixb() { nix --extra-experimental-features 'nix-command flakes' "$@"; }

suite="$(nixb build .#default --no-link --print-out-paths)"
echo "suite: $suite"
export suite

# The shell runner has no tar/sha256sum on PATH.
nixb shell nixpkgs#coreutils nixpkgs#gnutar -c bash scripts/ci/pack-dist.sh "$suite"

if [ "${CI_COMMIT_BRANCH:-}" != "${CI_DEFAULT_BRANCH:-}" ] && [ -z "${CI_COMMIT_TAG:-}" ]; then
  echo "not a release ref; binaries built, publish skipped"
  exit 0
fi

base="${CI_API_V4_URL}/projects/${CI_PROJECT_ID}/packages/generic/cram"
upload() {
  ver=$1
  for f in cram cram-runtime bwrap proot SHA256SUMS cram-linux-x86_64.tar.gz; do
    echo "publishing cram/${ver}/${f}"
    curl --fail --silent --show-error --header "JOB-TOKEN: ${CI_JOB_TOKEN}" \
      --upload-file "dist/$f" "${base}/${ver}/${f}"
  done
}

upload "${CI_COMMIT_TAG:-$CI_COMMIT_SHORT_SHA}"

if [ -z "${CI_COMMIT_TAG:-}" ]; then
  for f in cram cram-runtime bwrap proot SHA256SUMS cram-linux-x86_64.tar.gz; do
    curl --silent --show-error --output /dev/null --request DELETE \
      --header "JOB-TOKEN: ${CI_JOB_TOKEN}" "${base}/latest/${f}" || true
  done
  upload latest
fi

token="$(printenv ATTIC_TOKEN || true)"
test -n "$token" || { echo "missing ATTIC_TOKEN" >&2; exit 2; }
export XDG_CONFIG_HOME="$CI_PROJECT_DIR/.attic"
mkdir -p "$XDG_CONFIG_HOME"
nixb run nixpkgs#attic-client -- login slopkit https://cache.slopkit.dev "$token"
nixb run nixpkgs#attic-client -- push slopkit "$suite"
```

Two behavior-preserving differences from today's block scalar: `pack-dist.sh`
runs as its own script under the same `nix shell` wrapper instead of a nested
`bash -c` string, and the `XDG_CONFIG_HOME` export and `mkdir` split onto two
lines.

### `.gitlab-ci.yml`

Only two `script:` lists change:

- `check.script` becomes `- bash scripts/ci/check.sh`
- `build.script` becomes `- bash scripts/ci/build.sh`

No `|` or `>` block scalar remains under any `script:` key. `NIX_CONFIG` under
`variables:` stays, because the backend reads `script:` only. Stages, jobs,
rules, tags, cache, artifact paths, and upload paths are untouched.

### `.protector/expect.nix`

Delete all three entries. The file keeps its `{ violations = [ ]; }` shape. No
entry gets a rewritten digest, a wider allow list, or a `--expect` flag.

## Acceptance

- `shellcheck scripts/ci/*.sh` is clean and `bash -n` parses all three.
- No block scalar under any `script:` key in `.gitlab-ci.yml`.
- `.protector/expect.nix` lists zero violations; the `protector check` CI job
  is green with no expect entry.
- A tag pipeline still emits `dist/cram`, `dist/cram-runtime`, `dist/bwrap`,
  `dist/proot`, `dist/SHA256SUMS` over those four, and
  `dist/cram-linux-x86_64.tar.gz`, and still pushes the suite to Attic.
- The `check` job writes the same gitconfig bytes and still runs
  `devenv shell -- check`.

## Testers

Check the `check` and `build` jobs for regressions: stages, jobs, rules,
artifacts, upload paths, and the gitconfig bytes must be unchanged. The shell
moved into `scripts/ci/`; that is the only difference.
