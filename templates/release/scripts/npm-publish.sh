#!/usr/bin/env bash
# cram:npm-publish: publish the npm package in <dir> to this project's npm
# registry, the SDK that ships next to a cram app.
#
#   npm-publish.sh <dir>
#
# A moved tag re-runs the release, and npm never overwrites a version, so a
# version that is already in the registry is skipped. A package-lock.json in
# <dir> is installed first (its `prepare` script builds the package).
set -euo pipefail
dir="${1:?usage: npm-publish.sh <package dir>}"
cd "$dir"

registry="${CI_API_V4_URL}/projects/${CI_PROJECT_ID}/packages/npm/"
# A user config in the build dir: npm reads a workspace's project .npmrc from
# the workspace root, not from <dir>, and ~ is shared by every job.
export NPM_CONFIG_USERCONFIG="${CI_PROJECT_DIR:-$PWD}/.npmrc-cram-publish"

# shellcheck disable=SC2016 # expanded by the inner bash
nix --extra-experimental-features 'nix-command flakes' shell nixpkgs#nodejs_24 -c bash -euo pipefail -c '
  registry="$1"
  name="$(node -p "require(\"./package.json\").name")"
  version="$(node -p "require(\"./package.json\").version")"
  case "$name" in
    @*/*) printf "%s:registry=%s\n" "${name%%/*}" "$registry" > "$NPM_CONFIG_USERCONFIG" ;;
    *) : > "$NPM_CONFIG_USERCONFIG" ;;
  esac
  printf "//%s:_authToken=%s\n" "${registry#*://}" "$CI_JOB_TOKEN" >> "$NPM_CONFIG_USERCONFIG"
  if npm view "$name@$version" version --registry "$registry" >/dev/null 2>&1; then
    echo "$name@$version is already published; skipping"
    exit 0
  fi
  if [ -f package-lock.json ]; then
    npm ci --no-audit --no-fund
  fi
  npm publish --registry "$registry"
' npm-publish "$registry"
