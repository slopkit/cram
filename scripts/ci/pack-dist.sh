#!/usr/bin/env bash
# Stage the release binaries from the built suite and pack the tarball.
# $1 is the suite store path printed by `nix build .#default`.
set -euo pipefail

suite=$1

mkdir -p dist
cp "$suite"/bin/cram "$suite"/bin/cram-runtime \
   "$suite"/bin/bwrap "$suite"/bin/proot dist/
( cd dist && sha256sum cram cram-runtime bwrap proot > SHA256SUMS )
( cd dist && tar -czf cram-linux-x86_64.tar.gz \
    cram cram-runtime bwrap proot )