# shellcheck shell=bash
# Sourced. `cram release` and `cram promote` read their target from the
# environment: the registry and token come from GitLab's own CI variables, the
# website project from the component inputs (CRAM_WEBSITE_PROJECT,
# CRAM_WEBSITE_ROOT, CRAM_WEBSITE_OPTIONAL), and the website token from the CI
# variable that CRAM_WEBSITE_TOKEN_VAR names.
export CRAM_RELEASE_TARGET=gitlab
export CRAM_WEBSITE_PROJECT CRAM_WEBSITE_ROOT CRAM_WEBSITE_OPTIONAL
if [ -n "${CRAM_WEBSITE_TOKEN_VAR:-}" ]; then
  CRAM_WEBSITE_TOKEN="$(printenv "$CRAM_WEBSITE_TOKEN_VAR" || true)"
  if [ -z "$CRAM_WEBSITE_TOKEN" ]; then
    echo "website_token names CI variable '$CRAM_WEBSITE_TOKEN_VAR', but it is not set" >&2
    exit 1
  fi
  export CRAM_WEBSITE_TOKEN
fi
