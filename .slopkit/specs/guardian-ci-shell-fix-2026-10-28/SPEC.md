---
mr_iid: 30
---
# Guardian spec: move the CI shell out of `.gitlab-ci.yml` and delete all three gitlab-ci entries

Written 2026-10-28 by the guardian.

## Why this is the same fix as yesterday

Five specs already describe this change: `guardian-gitlab-ci-scripts-2026-10-09`,
`guardian-ci-shell-2026-10-11`, `guardian-ci-shell-2026-10-12`,
`guardian-ci-shell-2026-10-13`, and `guardian-ci-shell-fix-2026-10-15`. The
2026-10-27 spec said a sixth spec would be the wrong move, then merged as
documentation anyway. `scripts/ci/` still does not exist and all three expect
entries are still in `.protector/expect.nix`. So I wrote this spec to carry the
change itself, with the file contents spelled out. A developer can apply it
without re-deriving anything.

The layout is current, so there is no protector MR today. No legacy root
`protector.stack.nix` or `protector.expect.nix` exists, `.protector/stack.nix`
and `.protector/expect.nix` are in place, and every rev in `.protector/flake.nix`
matches the stack. The three extra revs in the flake are the bundle pack
revisions that `stack.nix` resolves from its `pin` values. Nothing is stale.
No legacy `protector.*` files, nothing to move, nothing to regenerate.

## The backlog

Three entries, one subject, one cause:

| policy | subject | digest |
| --- | --- | --- |
| `gitlab-ci/shellcheck` | `.gitlab-ci.yml` | `3d37618a1c09694e44c4b9136d7c5de341721508f7433445701d34c9d4e520b3` |
| `gitlab-ci/no_heredocs` | `.gitlab-ci.yml` | `400ca86b5f0be97cbd4875ad6ead8ffec51eb1946cb81b1253d8c08ac5995e04` |
| `gitlab-ci/large_scripts` | `.gitlab-ci.yml` | `b7ccf020b29022e51993529f5a5d8d6ebff69b559f110ad412201aecce4af81a` |

That is the whole file. Three entries, one job, one fix.

## Rank

1. `gitlab-ci/shellcheck`, security plus medium.
2. `gitlab-ci/no_heredocs`, medium.
3. `gitlab-ci/large_scripts`, medium.

None is a runtime vulnerability. All three are CI config, and all three share a
cause, so fixing item 1 removes 2 and 3 at no extra cost.

I rank shellcheck first because of where the bad shell sits. The `build` job
holds `CI_JOB_TOKEN` and `ATTIC_TOKEN`, and it publishes the release artifacts.
Its shell expands `$suite` inside a single-quoted `bash -c` string, which
shellcheck cannot follow and a reader cannot follow either. The 41-line block
scalar blinds the shard exactly where token reach is widest. A bad expansion
there uploads a partial or wrong artifact set to the package registry, and
`ATTIC_TOKEN` is next to it. Items 2 and 3 are style rules; item 1 is the one
with a blast radius.

## Fix

Move each job's shell into `scripts/ci/`. `.gitlab-ci.yml` keeps a one-line
`script:` call per job. Follow `scripts/clean-room-test.sh` for style:
`#!/usr/bin/env bash`, `set -euo pipefail`, every expansion quoted.

### `scripts/ci/check.sh`

The `check` job body. When `CI_JOB_TOKEN` is set it writes the same gitconfig
bytes as today to `$HOME/.gitconfig`, exports `GIT_CONFIG_GLOBAL`, then runs
`nix ... run nixpkgs#devenv -- shell -- check`. The printf format string and the
`>` overwrite stay byte-identical.

```bash
#!/usr/bin/env bash
# CI `check` job: authenticate bundle flake fetches, then run the flake check.
set -euo pipefail

# Single line on purpose historically; keep the same gitconfig bytes.
if [ -n "${CI_JOB_TOKEN:-}" ]; then
  printf '[url "https://gitlab-ci-token:%s@%s/"]\n\tinsteadOf = https://%s/\n' \
    "$CI_JOB_TOKEN" "$CI_SERVER_HOST" "$CI_SERVER_HOST" > "$HOME/.gitconfig"
  export GIT_CONFIG_GLOBAL="$HOME/.gitconfig"
fi

nix --extra-experimental-features 'nix-command flakes' run nixpkgs#devenv -- shell -- check
```

### `scripts/ci/pack-dist.sh`

Takes the suite path as `$1`. Stages `cram`, `cram-runtime`, `bwrap`, and
`proot` from `"$suite"/bin/` under `dist/`, writes `SHA256SUMS` over those four,
and builds `cram-linux-x86_64.tar.gz`. `tar` and `sha256sum` come from the
caller's nix shell. `dist/` is already gitignored.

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

The `build` job body. It builds with
`nixb build .#default --no-link --print-out-paths`, calls
`nixb shell nixpkgs#coreutils nixpkgs#gnutar -c bash scripts/ci/pack-dist.sh "$suite"`,
runs the release-ref test, uploads to `cram/<ver>/<file>` and
`cram/latest/<file>`, deletes the stale `latest` set on a non-tag publish, then
logs in to Attic and pushes the suite. The upload helper and the six file names
are unchanged. `nixb` stays a shell function here rather than a separate script,
because it only ever wraps `nix` with the same two flags.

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

Two small changes from the current block scalar, both behavior-preserving:

- `pack-dist.sh` runs as its own script under the same `nix shell` wrapper
  instead of a nested `bash -c` string. Same four files, same `SHA256SUMS`
  order, same tarball name.
- `export XDG_CONFIG_HOME` and `mkdir -p` split onto two lines. Same result.

### `.gitlab-ci.yml`

Only the two `script:` lists change. `check.script` becomes
`- bash scripts/ci/check.sh`. `build.script` becomes `- bash scripts/ci/build.sh`.
No `|` or `>` block scalar remains under any `script:` key. `NIX_CONFIG` under
`variables:` stays a block scalar, since the backend reads `script:` only.
Stages, jobs, rules, artifact paths, and upload paths are untouched.

## Acceptance

- `shellcheck scripts/ci/*.sh` is clean, and `bash -n` parses all three.
- No block scalar under any `script:` key in `.gitlab-ci.yml`.
- The three entries are deleted from `.protector/expect.nix`, and the
  `protector check` CI job reports no violations.
- A tag pipeline still emits `dist/cram`, `dist/cram-runtime`, `dist/bwrap`,
  `dist/proot`, `dist/SHA256SUMS` covering those four, and
  `dist/cram-linux-x86_64.tar.gz`, and still pushes the suite to Attic.
- The `check` job still writes the same gitconfig bytes and still runs
  `devenv shell -- check`.

No entry gets an exception, a wider allow list, or a rewritten digest. The cause
goes away.

## Testers

Check the `check` and `build` jobs for regressions. Stages, jobs, rules,
artifacts, and upload paths must be unchanged. The shell moved into
`scripts/ci/`; that is the only difference.

The workspace `protector` binary is version 0.1.0 and rejects
`backends.gitlab-ci.dependsOn` in `.protector/stack.nix`, so it cannot read this
repo's stack at all. Read the CI `protector check` job result, not a local run.
