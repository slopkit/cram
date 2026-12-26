#!/usr/bin/env bash
# Push store paths and their closures to the SlopKit Attic cache.
#
#   attic-push.sh <store-path>...
#
# ATTIC_TOKEN holds a token with push permission; ATTIC_SERVER and ATTIC_CACHE
# override https://cache.slopkit.dev and `slopkit`.
set -euo pipefail

[ "$#" -gt 0 ] || { echo "usage: attic-push.sh <store-path>..." >&2; exit 2; }
token="${ATTIC_TOKEN:-}"
[ -n "$token" ] || { echo "missing ATTIC_TOKEN" >&2; exit 2; }
server="${ATTIC_SERVER:-https://cache.slopkit.dev}"
cache="${ATTIC_CACHE:-slopkit}"

# attic keeps its login under XDG_CONFIG_HOME; a job-local one never leaks the
# token to the next job on the runner. The config is written by hand: `attic
# login` takes the token as an argument, and arguments show in `ps`.
export XDG_CONFIG_HOME="${CI_PROJECT_DIR:-$PWD}/.attic"
(
  umask 077
  mkdir -p "$XDG_CONFIG_HOME/attic"
  printf 'default-server = "%s"\n[servers."%s"]\nendpoint = "%s"\ntoken = "%s"\n' \
    "$cache" "$cache" "$server" "$token" > "$XDG_CONFIG_HOME/attic/config.toml"
)
attic() { nix --extra-experimental-features 'nix-command flakes' run nixpkgs#attic-client -- "$@"; }
attic push "$cache" "$@"
