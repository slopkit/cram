#!/usr/bin/env bash
# cram:bump: bump the app's version (CRAM_BUMP_PART=major|minor|patch) in
# cram.toml and every `version_files` entry, commit, tag and push both with
# the token in the CI variable CRAM_PUSH_TOKEN_VAR names.
#
# CRAM_TAG_FORMAT is the tag to push, with `{app}` and `{version}` substituted.
set -euo pipefail
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
: "${CRAM_APP:?}" "${CRAM_CONFIG:?}" "${CRAM_TAG_FORMAT:?}"
part="${CRAM_BUMP_PART:?set CRAM_BUMP_PART to major|minor|patch}"

[ -n "${CRAM_PUSH_TOKEN_VAR:-}" ] || { echo "push_token input is required for cram:bump" >&2; exit 1; }
token="$(printenv "$CRAM_PUSH_TOKEN_VAR" || true)"
[ -n "$token" ] || { echo "push_token names CI variable '$CRAM_PUSH_TOKEN_VAR', but it is not set" >&2; exit 1; }
case "$CRAM_TAG_FORMAT" in
  *'{version}'*) ;;
  *) echo "tag_format '$CRAM_TAG_FORMAT' must contain {version}" >&2; exit 1 ;;
esac

# shellcheck source=fetch-tool.sh
. "$here/fetch-tool.sh"
out="$("$CRAM" bump --config "$CRAM_CONFIG" "$CRAM_APP" "$part" 2>&1)"
version="$(printf '%s' "$out" | sed -n 's/.* -> //p')"
[ -n "$version" ] || { echo "bump could not read the new version from: $out" >&2; exit 1; }

tag="${CRAM_TAG_FORMAT//\{app\}/$CRAM_APP}"
tag="${tag//\{version\}/$version}"

git config user.email "cram@${CI_SERVER_HOST}"
git config user.name "cram bump"
# cram.toml and every `version_files` entry are tracked files that `cram bump`
# rewrote; `-u` stages them without the CI scratch dirs.
git add -u
git commit -m "${CRAM_APP} ${version}"
git tag "$tag"
remote="https://oauth2:${token}@${CI_SERVER_HOST}/${CI_PROJECT_PATH}.git"
git push "$remote" "HEAD:${CI_DEFAULT_BRANCH:-main}"
git push "$remote" "refs/tags/${tag}"
