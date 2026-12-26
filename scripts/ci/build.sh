#!/usr/bin/env bash
# CI `build` job: build the suite once, export binaries, publish, push to Attic.
# Uploads retry: GitLab's package API drops requests while the host is busy.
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

# curl reads the header from a file descriptor: an argument would show the token
# in the shared runner's process list.
job_token_header() { printf 'JOB-TOKEN: %s\n' "${CI_JOB_TOKEN:?}"; }

upload() {
  ver=$1
  for f in cram cram-runtime bwrap proot SHA256SUMS cram-linux-x86_64.tar.gz; do
    echo "publishing cram/${ver}/${f}"
    curl --fail --silent --show-error --retry 5 --retry-all-errors --header @<(job_token_header) \
      --upload-file "dist/$f" "${base}/${ver}/${f}"
  done
}

upload "${CI_COMMIT_TAG:-$CI_COMMIT_SHORT_SHA}"

if [ -z "${CI_COMMIT_TAG:-}" ]; then
  for f in cram cram-runtime bwrap proot SHA256SUMS cram-linux-x86_64.tar.gz; do
    curl --silent --show-error --output /dev/null --request DELETE \
      --header @<(job_token_header) "${base}/latest/${f}" || true
  done
  upload latest
fi

bash templates/release/scripts/attic-push.sh "$suite"
