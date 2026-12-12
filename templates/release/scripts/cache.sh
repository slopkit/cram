#!/usr/bin/env bash
# cram:cache: realize the app's flake output and push its closure to Attic, so
# tag releases substitute the app instead of recompiling it. An app declared
# with `devenv` (no flake) has nothing to cache.
#
# Reads CRAM_APP and CRAM_CONFIG.
set -euo pipefail
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
: "${CRAM_APP:?}" "${CRAM_CONFIG:?}"

# shellcheck disable=SC2016 # a Nix expression, not shell
installable="$(CRAM_APP="$CRAM_APP" CRAM_CONFIG="$CRAM_CONFIG" \
  nix --extra-experimental-features 'nix-command flakes' eval --impure --raw --expr '
    let
      cfg = builtins.fromTOML (builtins.readFile (builtins.toPath "${builtins.getEnv "PWD"}/${builtins.getEnv "CRAM_CONFIG"}"));
      match = builtins.filter (a: a.name == builtins.getEnv "CRAM_APP") cfg.app;
    in
      if match == [ ] then "" else ((builtins.head match).flake or "")
  ')"
if [ -z "$installable" ]; then
  echo "app $CRAM_APP has no flake in $CRAM_CONFIG; nothing to cache"
  exit 0
fi

out="$(nix --extra-experimental-features 'nix-command flakes' build --no-link --print-out-paths "$installable")"
echo "realized $installable -> $out"
bash "$here/attic-push.sh" "$out"
