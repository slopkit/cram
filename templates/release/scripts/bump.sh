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
# The user name keeps the runner's own rules out: they rewrite this project's
# plain URL to a job-token one, which cannot push. With proactiveAuth git asks
# for the password before its first request instead of sending an empty one.
remote="https://oauth2@${CI_SERVER_HOST}/${CI_PROJECT_PATH}.git"
# git asks this helper for the credentials, and it reads the token from the
# environment. A token in the URL would show in `ps` on a shell runner.
export CRAM_GIT_TOKEN="$token"
# shellcheck disable=SC2016 # git's shell expands it
helper='!f() { test "$1" = get || exit 0; echo username=oauth2; echo "password=$CRAM_GIT_TOKEN"; }; f'
# The empty helper drops the job-token one from git-auth.sh.
push() {
  git -c http.proactiveAuth=basic -c "credential.https://${CI_SERVER_HOST}.helper=" \
    -c "credential.https://${CI_SERVER_HOST}.helper=${helper}" \
    push "$remote" "$1"
}
push "HEAD:${CI_DEFAULT_BRANCH:-main}"
push "refs/tags/${tag}"
