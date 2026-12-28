#!/usr/bin/env bash
# The release of a cram app as a Pile Check (.pile/shared/release.toml): build
# the app on a release tag, publish it as a file package of this repository and
# move the channel, which is a tag on that package.
#
# The tool and the signing are those of the GitLab jobs. Only what a job there
# reads from CI_* comes from PILE_* here.
set -euo pipefail
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
: "${CRAM_APP:?}" "${CRAM_CONFIG:?}" "${CRAM_CI_CHANNEL:?}" "${PILE_BRANCH:?runs in a Pile Check}"

# Without a protected tag there are no secrets, and Pile takes no release.
if [ "${PILE_PROTECTED:-}" != true ]; then
  echo "the tag $PILE_BRANCH is not protected: name its pattern under [rules] protected in .pile/settings.toml" >&2
  exit 1
fi

export CRAM_SRC="${CRAM_SRC:-$(cd "$here/../../.." && pwd)}"
# shellcheck source=fetch-tool.sh
. "$here/fetch-tool.sh"

# `<app>-vX.Y.Z`, `vX.Y.Z` or a bare `X.Y.Z`, and every version file agrees.
"$CRAM" version check --config "$CRAM_CONFIG" "$CRAM_APP" --expect "$PILE_BRANCH"
version="${PILE_BRANCH##*-v}"
version="${version#v}"

sign=()
if [ -n "${CRAM_SIGN_KEY_VAR:-}" ]; then
  key="$(printenv "$CRAM_SIGN_KEY_VAR" || true)"
  if [ -z "$key" ]; then
    echo "sign_key names the secret '$CRAM_SIGN_KEY_VAR', but it has no value" >&2
    exit 1
  fi
  # Pile gives a secret's value, sign-key.sh wants a file. /tmp is this
  # Check's own and goes with it.
  key_file="$(mktemp)"
  printf '%s\n' "$key" > "$key_file"
  # shellcheck source=sign-key.sh
  . "$here/sign-key.sh" "$key_file"
  rm -f "$key_file"
  sign=(--sign "$CRAM_SIGN_FILE")
fi

# From cram's own lock: with the newest nixpkgs a release would depend on what
# happens to build there today.
nix --extra-experimental-features 'nix-command flakes' shell --inputs-from "$CRAM_SRC" nixpkgs#devenv nixpkgs#openssh -c \
  "$CRAM" release --config "$CRAM_CONFIG" --app "$CRAM_APP" --target pile \
  --version "$version" --channel "$CRAM_CI_CHANNEL" \
  --runtime "$RUNTIME" \
  --bwrap "$CRAM_BWRAP" \
  --proot "$CRAM_PROOT" \
  "${sign[@]}" -o "$PWD/${CRAM_APP}-linux-amd64"
echo "version=$version" >> "${PILE_OUTPUT:-/dev/null}"
