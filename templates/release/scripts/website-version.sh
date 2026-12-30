#!/usr/bin/env bash
# cram:website-version: report the pages of an app's website that still name an
# older version than the one released.
#
#   website-version.sh <name> <version> [<site url>...]
#
# Without a URL it is `https://<domain>` of the app CRAM_APP in CRAM_CONFIG.
# Reads every page in the site's sitemap, or its home page without one. A page
# is out of date when the newest version it gives <name> ("pot 0.7.0",
# "pot-v0.7.0", "pot/0.7.0") is older than <version>. An older version beside
# the current one is fine: that is how a page tells its history.
#
# <version> may be a tag: `<app>-vX.Y.Z`, `vX.Y.Z` or a bare `X.Y.Z`.
# Exit 3: a page names an older version. Exit 1: a page could not be read.
set -euo pipefail
set -f # URLs may hold a `?`

[ "$#" -ge 2 ] || { echo "usage: website-version.sh <name> <version> [<site url>...]" >&2; exit 2; }
name="$1"
released="${2##*-v}"
released="${released#v}"
shift 2

if [ "$#" = 0 ]; then
  : "${CRAM_APP:?}" "${CRAM_CONFIG:?}"
  # shellcheck disable=SC2016 # a Nix expression, not shell
  domain="$(CRAM_APP="$CRAM_APP" CRAM_CONFIG="$CRAM_CONFIG" \
    nix --extra-experimental-features 'nix-command flakes' eval --impure --raw --expr '
      let
        cfg = builtins.fromTOML (builtins.readFile (builtins.toPath "${builtins.getEnv "PWD"}/${builtins.getEnv "CRAM_CONFIG"}"));
        match = builtins.filter (a: a.name == builtins.getEnv "CRAM_APP") cfg.app;
      in
        if match == [ ] then "" else ((builtins.head match).domain or "")
    ')"
  if [ -z "$domain" ]; then
    echo "app $CRAM_APP has no domain in $CRAM_CONFIG; set website_url to its website"
    exit 0
  fi
  set -- "https://$domain"
fi

page="$(mktemp)"
trap 'rm -f "$page"' EXIT

# Writes the body to $page. 1: there is no such page. Anything else but an
# answer ends the job: a site that is down has not been checked.
fetch() {
  local status
  if ! status="$(curl -sSL --max-time 30 --retry 3 --retry-delay 2 -o "$page" -w '%{http_code}' "$1")"; then
    echo "cannot read $1" >&2
    exit 1
  fi
  case "$status" in
    2??) ;;
    404) return 1 ;;
    *) echo "cannot read $1: HTTP $status" >&2; exit 1 ;;
  esac
}

locations() { perl -0777 -ne 'print "$1\n" while m{<loc>\s*([^<\s]+)\s*</loc>}g' "$page"; }

# The versions the visible text of $page gives the app, one per line.
versions() {
  NAME="$name" perl -0777 -ne '
    s/<!--.*?-->//gs;
    s/<(script|style)\b.*?<\/\1>//gis;
    s/<[^>]*>/ /g;
    my $name = quotemeta $ENV{NAME};
    print "$1\n" while /(?<![\w-])$name(?:-v|[\s\/:@]+(?:version\s+)?v?)(\d+\.\d+\.\d+)(?!\.?\d)/gi;
  ' "$page"
}

newest() { sort -V | tail -n 1; }

older=0
named=0
for site in "$@"; do
  site="${site%/}"
  pages=""
  if fetch "$site/sitemap-index.xml" || fetch "$site/sitemap.xml"; then
    for location in $(locations); do
      case "$location" in
        *.xml) if fetch "$location"; then pages+="$(locations)"$'\n'; fi ;;
        *) pages+="$location"$'\n' ;;
      esac
    done
  fi
  for url in ${pages:-"$site/"}; do
    fetch "$url" || continue
    version="$(versions | newest)"
    [ -n "$version" ] || continue
    named=1
    if [ "$(printf '%s\n%s\n' "$version" "$released" | newest)" != "$version" ]; then
      echo "OLD  $url names $name $version, released is $released"
      older=1
    else
      echo "ok   $url names $name $version"
    fi
  done
done

if [ "$older" = 1 ]; then
  echo "The website describes an older $name than the one released. Compare its text with the changelog, publish it, then run this job again." >&2
  exit 3
fi
[ "$named" = 1 ] || echo "No page of $* names a version of $name; nothing to compare."
