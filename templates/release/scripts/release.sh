#!/usr/bin/env bash
# cram:release: build the app on a release tag, upload it to the generic
# package registry and move the version and channel pointers.
#
# Exit 42 means published, but no channel pointer was written.
# Writes cram-release.env (a dotenv report) with CRAM_RELEASE_VERSION,
# CRAM_RELEASE_ARTIFACT and CRAM_RELEASE_PACKAGE_URL for later jobs.
set -euo pipefail
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
: "${CRAM_APP:?}" "${CRAM_CONFIG:?}" "${CRAM_CI_CHANNEL:?}" "${CI_COMMIT_TAG:?cram:release runs on tags}"

# `<app>-vX.Y.Z`, `vX.Y.Z` or a bare `X.Y.Z` all carry the version.
version="${CI_COMMIT_TAG##*-v}"
version="${version#v}"
artifact="${CRAM_APP}-linux-amd64"
{
  echo "CRAM_RELEASE_VERSION=$version"
  echo "CRAM_RELEASE_ARTIFACT=$artifact"
  echo "CRAM_RELEASE_PACKAGE_URL=${CI_API_V4_URL}/projects/${CI_PROJECT_ID}/packages/generic/${CRAM_APP}/${version}/${artifact}"
} > "${CI_PROJECT_DIR:-.}/cram-release.env"

# shellcheck source=fetch-tool.sh
. "$here/fetch-tool.sh"

# The tag must agree with cram.toml and every `version_files` entry; a product
# that forgot to bump one fails here, before anything is built.
"$CRAM" version check --config "$CRAM_CONFIG" "$CRAM_APP" --expect "$CI_COMMIT_TAG"

# shellcheck source=release-env.sh
. "$here/release-env.sh"

sign=()
if [ -n "${CRAM_SIGN_KEY_VAR:-}" ]; then
  sign_path="$(printenv "$CRAM_SIGN_KEY_VAR" || true)"
  if [ -z "$sign_path" ]; then
    echo "sign_key names CI variable '$CRAM_SIGN_KEY_VAR', but it is not set" >&2
    exit 1
  fi
  # shellcheck source=sign-key.sh
  . "$here/sign-key.sh" "$sign_path"
  sign=(--sign "$CRAM_SIGN_FILE")
fi

nix --extra-experimental-features 'nix-command flakes' shell nixpkgs#devenv nixpkgs#openssh -c \
  "$CRAM" release --config "$CRAM_CONFIG" --app "$CRAM_APP" \
  --version "$version" --channel "$CRAM_CI_CHANNEL" \
  --runtime "$RUNTIME" \
  --bwrap "$CRAM_BWRAP" \
  --proot "$CRAM_PROOT" \
  "${sign[@]}" -o "${CI_PROJECT_DIR:-.}/$artifact"
