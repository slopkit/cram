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