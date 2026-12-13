# shellcheck shell=bash
# Sourced. Let git (and Nix's git fetcher) reach private projects on this
# GitLab with the job token, through a git config private to this job: a
# runner's ~/.gitconfig outlives the job, and an expired token an earlier job
# wrote there would win over this one.
if [ -n "${CI_JOB_TOKEN:-}" ] && [ -n "${CI_SERVER_HOST:-}" ]; then
  GIT_CONFIG_GLOBAL="$(mktemp)"
  export GIT_CONFIG_GLOBAL
  git config --file "$GIT_CONFIG_GLOBAL" \
    "url.https://gitlab-ci-token:${CI_JOB_TOKEN}@${CI_SERVER_HOST}/.insteadOf" \
    "https://${CI_SERVER_HOST}/"
fi
