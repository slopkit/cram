#!/usr/bin/env bash
# CI `check` job: authenticate bundle flake fetches, then run the flake check.
set -euo pipefail

# shellcheck source=templates/release/scripts/git-auth.sh
. templates/release/scripts/git-auth.sh

nix --extra-experimental-features 'nix-command flakes' run nixpkgs#devenv -- shell -- check