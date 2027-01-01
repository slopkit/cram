{
  description = "cram — pack a flake output into a single self-extracting binary";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
    crane.url = "github:ipetkov/crane";
    rust-overlay = {
      url = "github:oxalica/rust-overlay/a1f0647af3cee99ebb5588c72b326ec46437bd9f";
      inputs.nixpkgs.follows = "nixpkgs";
    };
  };

  outputs =
    {
      self,
      nixpkgs,
      crane,
      rust-overlay,
    }:
    let
      systems = [
        "x86_64-linux"
        "aarch64-linux"
      ];

      mkPackages =
        system:
        let
          pkgs = nixpkgs.legacyPackages.${system};
          # Fully static musl binaries: the CLI runs on the release runner, the
          # runtime is embedded in every artifact and must start where no store
          # or dynamic loader exists.
          staticPkgs = pkgs.pkgsStatic;
          # The Rust of rust-toolchain.toml, not that of nixpkgs, with the standard
          # library for musl on this system.
          craneLib = (crane.mkLib staticPkgs).overrideToolchain (
            p:
            ((rust-overlay.lib.mkRustBin { } p).fromRustupToolchainFile ./rust-toolchain.toml).override {
              targets = [ staticPkgs.stdenv.hostPlatform.rust.rustcTarget ];
            }
          );

          # Rust sources plus the manifests. Everything else (flake.nix, CI,
          # docs) is excluded so unrelated changes do not invalidate the build.
          # .cargo/config.toml holds the compile-time options of the bundled
          # SQLite: without it the launcher is 430 KB larger.
          src = pkgs.lib.fileset.toSource {
            root = ./.;
            fileset = pkgs.lib.fileset.unions [
              (pkgs.lib.fileset.fileFilter (f: f.hasExt "rs") ./.)
              (pkgs.lib.fileset.fileFilter (f: f.name == "Cargo.toml" || f.name == "Cargo.lock") ./.)
              ./.cargo/config.toml
            ];
          };

          commonArgs = {
            pname = "cram";
            version = "0.3.0";
            inherit src;
            doCheck = false;
            # A static-pie binary relocates itself at start. As RELA that is
            # 24 bytes for each of the launcher's 5,685 pointers (136,440 B);
            # RELR packs them into 1,584 B. musl applies RELR since 1.2.4.
            CARGO_BUILD_RUSTFLAGS = "-C link-arg=-Wl,-z,pack-relative-relocs";
            # SQLite, zstd and ring's C code without unwind tables: 81,920 B of
            # the launcher. Rust never unwinds through them (a panic that leaves
            # an `extern "C"` function aborts), so they only served a backtrace
            # that crosses C code.
            TARGET_CFLAGS = "-fno-asynchronous-unwind-tables -fno-unwind-tables";
          };

          cargoArtifacts = craneLib.buildDepsOnly commonArgs;

          # The launcher is built on its own, with the `launcher` profile of
          # Cargo.toml (`panic = "abort"`): a profile holds for a whole build,
          # and the CLI keeps unwinding.
          runtimeArgs = commonArgs // {
            pname = "cram-runtime";
            CARGO_PROFILE = "launcher";
            cargoExtraArgs = "--locked -p cram-runtime";
          };
          runtime = craneLib.buildPackage (
            runtimeArgs // { cargoArtifacts = craneLib.buildDepsOnly runtimeArgs; }
          );

          # A virtual workspace: `cargo build` builds every other member, and
          # crane's install hook places each bin under $out/bin. The launcher
          # is copied next to `cram`, where `cram build` looks for it.
          cram = craneLib.buildPackage (
            commonArgs
            // {
              inherit cargoArtifacts;
              cargoExtraArgs = "--locked --workspace --exclude cram-runtime";
              postInstall = ''
                install -m755 ${runtime}/bin/cram-runtime $out/bin/cram-runtime
              '';
              meta = {
                description = "Pack a flake output into a single self-extracting binary";
                license = pkgs.lib.licenses.asl20;
                mainProgram = "cram";
                platforms = systems;
              };
            }
          );

          mechanisms = import ./nix/mechanisms.nix { pkgs = staticPkgs; };

          # The publish unit: one derivation whose closure is the CLI, the
          # runtime, and both mechanisms, so a single `attic push` seeds the
          # cache with everything a release needs.
          suite = pkgs.buildEnv {
            name = "cram-suite-${commonArgs.version}";
            paths = [
              cram
              mechanisms.bwrap
              mechanisms.proot
            ];
            meta = {
              description = "cram CLI, runtime, bwrap, and proot";
              license = pkgs.lib.licenses.asl20;
              platforms = systems;
            };
          };
        in
        {
          inherit cram;
          inherit (mechanisms) bwrap proot;
          default = suite;
        };
    in
    {
      packages = nixpkgs.lib.genAttrs systems mkPackages;

      # `cram dev` as a devenv process; see the header of the module.
      devenvModules.default = ./nix/devenv-module.nix;

      apps = nixpkgs.lib.genAttrs systems (system: {
        default = {
          type = "app";
          program = "${self.packages.${system}.cram}/bin/cram";
          meta.description = "Run the cram CLI";
        };
      });

      devShells = nixpkgs.lib.genAttrs systems (
        system:
        let
          pkgs = nixpkgs.legacyPackages.${system};
        in
        {
          default = pkgs.mkShell {
            packages = [
              ((rust-overlay.lib.mkRustBin { } pkgs).fromRustupToolchainFile ./rust-toolchain.toml)
            ];
          };
        }
      );
    };
}
