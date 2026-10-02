#!/usr/bin/env bash
# Build the cram CLI and launcher as fully static (musl) binaries so they run on
# hosts with no Nix store and any glibc. On NixOS this uses the nixpkgs musl
# cross toolchain; on Debian-likes install `musl-tools` and it uses musl-gcc.
set -euo pipefail

target=x86_64-unknown-linux-musl
cc_var="CC_x86_64_unknown_linux_musl"
linker_var="CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_LINKER"
packages=(-p cram-cli -p cram-runtime)

# Use the project's pinned toolchain via rustup when available. A bare `cargo`
# on NixOS may not be rustup-aware.
if command -v rustup >/dev/null 2>&1; then
  toolchain=$(rustup show active-toolchain | cut -d' ' -f1)
  rustup target add --toolchain "$toolchain" "$target" >/dev/null
  cargo_cmd=(rustup run "$toolchain" cargo)
else
  rustup target add "$target" >/dev/null
  cargo_cmd=(cargo)
fi

build_with() {
  local cc="$1"
  export "$cc_var=$cc"
  export "$linker_var=$cc"
  "${cargo_cmd[@]}" build --release --locked --target "$target" "${packages[@]}"
}

if command -v musl-gcc >/dev/null 2>&1; then
  build_with musl-gcc
elif command -v nix >/dev/null 2>&1; then
  nix shell --impure --expr '(import <nixpkgs> {}).pkgsCross.musl64.stdenv.cc' -c \
    bash -c "$cc_var=x86_64-unknown-linux-musl-gcc $linker_var=x86_64-unknown-linux-musl-gcc ${cargo_cmd[*]} build --release --locked --target $target ${packages[*]}"
else
  echo "error: need musl-gcc (musl-tools) or nix" >&2
  exit 1
fi

echo "built:"
ls -la "target/$target/release/cram" "target/$target/release/cram-runtime"
