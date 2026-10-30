#!/usr/bin/env bash
# CI `check` job: authenticate bundle flake fetches, then run the flake check.
set -euo pipefail

if [ -n "${CI_JOB_TOKEN:-}" ]; then
  printf '[url "https://gitlab-ci-token:%s@%s/"]\n\tinsteadOf = https://%s/\n' \
    "$CI_JOB_TOKEN" "$CI_SERVER_HOST" "$CI_SERVER_HOST" > "$HOME/.gitconfig"
  export GIT_CONFIG_GLOBAL="$HOME/.gitconfig"
fi

nix --extra-experimental-features 'nix-command flakes' run nixpkgs#devenv -- shell -- check