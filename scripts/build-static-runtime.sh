#!/usr/bin/env bash
# Build the cram launcher as a fully static (musl) binary so it runs on hosts
# with no Nix store. On NixOS this uses the nixpkgs musl cross toolchain; on
# Debian-likes install `musl-tools` and it uses musl-gcc.
set -euo pipefail

target=x86_64-unknown-linux-musl
cc_var="CC_x86_64_unknown_linux_musl"
linker_var="CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_LINKER"

rustup target add "$target" >/dev/null

build_with() {
  local cc="$1"
  export "$cc_var=$cc"
  export "$linker_var=$cc"
  cargo build -p cram-runtime --release --locked --target "$target"
}

if command -v musl-gcc >/dev/null 2>&1; then
  build_with musl-gcc
elif command -v nix >/dev/null 2>&1; then
  nix shell --impure --expr '(import <nixpkgs> {}).pkgsCross.musl64.stdenv.cc' -c \
    bash -c "$cc_var=x86_64-unknown-linux-musl-gcc $linker_var=x86_64-unknown-linux-musl-gcc cargo build -p cram-runtime --release --locked --target $target"
else
  echo "error: need musl-gcc (musl-tools) or nix" >&2
  exit 1
fi

bin="target/$target/release/cram-runtime"
echo "built $bin"
if command -v file >/dev/null 2>&1; then file "$bin"; fi
