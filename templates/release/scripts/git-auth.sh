# shellcheck shell=bash
# Sourced. Let git (and Nix's git fetcher) reach private projects on this
# GitLab with the job token, through a git config private to this job: a
# runner's ~/.gitconfig outlives the job, and an expired token an earlier job
# wrote there would win over this one.
#
# git asks a credential helper, which reads the token from the job's
# environment. A token in a URL would show in `ps` on a shell runner. The url
# rule keeps the runner's own rewrite in the checkout from adding one: git
# takes the longest match.
if [ -n "${CI_JOB_TOKEN:-}" ] && [ -n "${CI_SERVER_HOST:-}" ]; then
  GIT_CONFIG_GLOBAL="$(mktemp)"
  export GIT_CONFIG_GLOBAL
  cat > "$GIT_CONFIG_GLOBAL" <<EOF
[credential "https://${CI_SERVER_HOST}"]
	helper = "!f() { test \$1 = get || exit 0; echo username=gitlab-ci-token; echo password=\$CI_JOB_TOKEN; }; f"
[url "https://${CI_SERVER_HOST}/"]
	insteadOf = https://${CI_SERVER_HOST}/
EOF
fi
