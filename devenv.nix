{ pkgs, ... }:

{
  # Rust toolchain + the musl std target come from rust-toolchain.toml.
  languages.rust = {
    enable = true;
    toolchainFile = ./rust-toolchain.toml;
  };

  # cargo-zigbuild ships its own zig (wrapped), so no musl-gcc is needed.
  packages = [ pkgs.cargo-zigbuild ];

  scripts.build-static.exec = ''
    cargo zigbuild --release --locked \
      --target x86_64-unknown-linux-musl \
      -p cram-cli -p cram-runtime
  '';

  scripts.check.exec = "cargo fmt --all -- --check && cargo clippy --all-targets --locked -- -D warnings && cargo test --locked";

  enterShell = ''
    echo "cram dev shell: 'check' runs fmt/clippy/test, 'build-static' cross-compiles static musl binaries"
  '';
}
