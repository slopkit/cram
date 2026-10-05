{ pkgs, ... }:

{
  # Protector comes from `imports: [./.protector]` in devenv.yaml: the
  # generated shell exposes a `protector` wrapper that resolves the pinned CLI,
  # adapters, and engines from the Attic cache. Run the local gate with
  # `protector check --gate local`.

  # Rust toolchain + the musl std target come from rust-toolchain.toml.
  languages.rust = {
    enable = true;
    toolchainFile = ./rust-toolchain.toml;
  };

  # cargo-zigbuild ships its own zig (wrapped), so no musl-gcc is needed.
  packages = [
    pkgs.cargo-zigbuild
    pkgs.gnutar
  ];

  scripts.build-static.exec = ''
    cargo zigbuild --release --locked \
      --target x86_64-unknown-linux-musl \
      -p cram-cli -p cram-runtime
  '';

  scripts.dist.exec = ''
    build-static
    mkdir -p dist
    cp target/x86_64-unknown-linux-musl/release/cram \
       target/x86_64-unknown-linux-musl/release/cram-runtime dist/
    (cd dist && sha256sum cram cram-runtime > SHA256SUMS)
    (cd dist && tar -czf cram-linux-x86_64.tar.gz cram cram-runtime)
  '';

  scripts.check.exec = "cargo fmt --all -- --check && cargo clippy --all-targets --locked -- -D warnings && cargo test --locked";

  enterShell = ''
    echo "cram dev shell: 'check' runs fmt/clippy/test, 'build-static' cross-compiles static musl binaries, 'dist' packages release artifacts"
  '';
}
