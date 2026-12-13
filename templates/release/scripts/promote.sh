#!/usr/bin/env bash
# cram:promote: point a channel at an already published version.
#
# CRAM_PROMOTE_VERSION names the version; CRAM_PROMOTE_CHANNEL the channel
# (default: the component's `channel` input, in CRAM_CI_CHANNEL).
set -euo pipefail
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
: "${CRAM_APP:?}" "${CRAM_CONFIG:?}"
version="${CRAM_PROMOTE_VERSION:?set CRAM_PROMOTE_VERSION to a published version}"
channel="${CRAM_PROMOTE_CHANNEL:-${CRAM_CI_CHANNEL:?}}"

# shellcheck source=fetch-tool.sh
. "$here/fetch-tool.sh"
# shellcheck source=release-env.sh
. "$here/release-env.sh"
"$CRAM" promote --config "$CRAM_CONFIG" --app "$CRAM_APP" --version "$version" --channel "$channel"
