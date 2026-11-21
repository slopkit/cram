let
  protector = builtins.getFlake (toString ./.protector);
in
{
  lib,
  pkgs,
  inputs,
  ...
}:

let
  # mr boxington (`mbx`) is packaged by upstream's flake and pinned at v1.30.0
  # in devenv.yaml. A pin fixes the derivation, so the Nix store (or a binary
  # cache) serves it after the first build; the same client on every machine
  # matters because mbx keys each action by the exact client and compiler.
  mbx = inputs.mbx.packages.${pkgs.stdenv.hostPlatform.system}.default or null;
  build = if mbx != null then "mbx" else "cargo";
in
{
  # The Policy Stack lives in Protector's own flake at ./.protector; import its
  # shell module so the generated `protector` wrapper (pinned CLI, adapters,
  # engines from the Attic cache) lands in this shell. Run the local gate with
  # `protector check --gate local`.
  imports = [ protector.devenvModules.default ];

  # Rust toolchain + the musl std target come from rust-toolchain.toml.
  languages.rust = {
    enable = true;
    toolchainFile = ./rust-toolchain.toml;
  };

  # cargo-zigbuild ships its own zig (wrapped), so no musl-gcc is needed.
  packages = [
    pkgs.cargo-zigbuild
    pkgs.gnutar
  ]
  ++ lib.optional (mbx != null) mbx;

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

  # `mbx` restores what another checkout, job, or runner already compiled; CI
  # points it at the shared cache server.
  scripts.check.exec = ''
    cargo fmt --all -- --check
    ${build} clippy --all-targets --locked -- -D warnings
    ${build} test --locked
  '';

  enterShell = ''
    echo "cram dev shell: 'check' runs fmt/clippy/test, 'build-static' cross-compiles static musl binaries, 'dist' packages release artifacts"
  '';
}
