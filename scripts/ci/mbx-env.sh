# shellcheck shell=bash
# Sourced. Point mr boxington (`mbx`) at the shared Rust compile cache:
#
#   . scripts/ci/mbx-env.sh <namespace>
#
# A protected branch has this project's MBX_CACHE_WRITE_TOKEN and writes; a
# merge request inherits the read-only `slopkit` group MBX_CACHE_TOKEN. A
# pipeline with neither builds with the local cache only.
_mbx_namespace="${1:?usage: . mbx-env.sh <namespace>}"
if [ -n "${MBX_CACHE_WRITE_TOKEN:-}" ]; then
  export MBX_REMOTE_TOKEN="$MBX_CACHE_WRITE_TOKEN" MBX_REMOTE_MODE="read-write"
elif [ -n "${MBX_CACHE_TOKEN:-}" ]; then
  export MBX_REMOTE_TOKEN="$MBX_CACHE_TOKEN" MBX_REMOTE_MODE="read-only"
fi
if [ -n "${MBX_REMOTE_TOKEN:-}" ]; then
  export MBX_REMOTE_URL="${MBX_REMOTE_URL:-https://mbx-cache.techtailors.net}"
  export MBX_REMOTE_NAMESPACE="$_mbx_namespace"
  echo "mbx: remote cache $MBX_REMOTE_URL ($MBX_REMOTE_MODE, $MBX_REMOTE_NAMESPACE)"
else
  echo "mbx: no cache token in this pipeline; local cache only"
fi
# Cargo keeps the workspace `target/` that the job cache carries; the compile
# cache is the only thing shared.
export MBX_TARGET_VIEWS="${MBX_TARGET_VIEWS:-0}"
unset _mbx_namespace
