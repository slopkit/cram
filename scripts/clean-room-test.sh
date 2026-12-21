#!/usr/bin/env bash
# Clean-room smoke test: pack hello with a static launcher and bundled
# mechanisms, then run it in a container that has no /nix/store and no
# bwrap/proot. Requires nix, docker (or podman), and cargo-zigbuild
# (provided by `devenv shell`).
set -euo pipefail

IMAGE=${IMAGE:-docker.io/library/alpine:3.20}
RUNNER=${RUNNER:-docker}
ROOT=$(cd "$(dirname "$0")/.." && pwd)
cd "$ROOT"
# A test run never sends usage telemetry.
export DO_NOT_TRACK=1

cargo zigbuild --release --locked \
  --target x86_64-unknown-linux-musl \
  -p cram-cli -p cram-runtime
cargo build --release --locked

nix-build nix/mechanisms.nix -A bwrap -o /tmp/cram-bwrap
nix-build nix/mechanisms.nix -A proot -o /tmp/cram-proot

./target/release/cram build --flake nixpkgs#coreutils --bin bin/env \
  --name hello --version 0.0.0 \
  --runtime target/x86_64-unknown-linux-musl/release/cram-runtime \
  --bwrap /tmp/cram-bwrap/bin/bwrap \
  --proot /tmp/cram-proot/bin/proot \
  -o /tmp/cram-hello

data=$(mktemp -d)
output=$("$RUNNER" run --rm \
  -v /tmp/cram-hello:/hello:ro \
  -v "$data":/data \
  -e CRAM_DATA_HOME=/data \
  -e CRAM_MECHANISM=proot \
  "$IMAGE" /hello)

if ! grep -qx 'CRAM_SELF=/hello' <<<"$output"; then
  echo "clean-room-test: expected CRAM_SELF=/hello in the app environment" >&2
  echo "$output" >&2
  exit 1
fi
echo "clean-room-test: CRAM_SELF=/hello"
