# Prebuilt mr boxington (`mbx`), the shared Rust compilation cache.
#
# The upstream flake packages mbx with rustPlatform.buildRustPackage against
# its own nixpkgs. As a devenv input that makes a fresh shell evaluate a second
# nixpkgs and build the client before the shell starts. Pin the static release
# the other SlopKit Rust repos and CI install instead: one fixed-output
# download and a tiny extraction, and nothing else to evaluate.
{ pkgs }:
let
  version = "1.30.0";
  releases = {
    x86_64-linux = {
      archive = "mbx-x86_64-unknown-linux-musl.tar.gz";
      hash = "sha256-tSOpMk1Q/UNONV/Hpa9fcVXWKFTdalp0Fz1SZV8WjUU=";
    };
    aarch64-linux = {
      archive = "mbx-aarch64-unknown-linux-musl.tar.gz";
      hash = "sha256-kAhEuYD549r3eNOKGQRigcw14HEIqcghvv72EwhG3x8=";
    };
    aarch64-darwin = {
      archive = "mbx-aarch64-apple-darwin.tar.gz";
      hash = "sha256-1blXIWyLYcLfkcnnqvX+vUXsdCdKYNNxTr4xbtwURUM=";
    };
  };
  release = releases.${pkgs.stdenv.hostPlatform.system} or null;
in
if release == null then
  null
else
  pkgs.runCommand "mbx-${version}"
    {
      nativeBuildInputs = [
        pkgs.gnutar
        pkgs.gzip
      ];
    }
    ''
      mkdir -p $out/bin
      tar -xzf ${
        pkgs.fetchurl {
          url = "https://github.com/jdx/mr-boxington/releases/download/v${version}/${release.archive}";
          inherit (release) hash;
        }
      } -C $out/bin mbx
      chmod 0755 $out/bin/mbx
    ''
