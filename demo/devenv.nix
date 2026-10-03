{ pkgs, ... }:

let
  demo = pkgs.rustPlatform.buildRustPackage {
    pname = "demo";
    version = "0.1.0";
    src = pkgs.lib.fileset.toSource {
      root = ./.;
      fileset = pkgs.lib.fileset.unions [
        ./Cargo.toml
        ./Cargo.lock
        ./src
      ];
    };
    cargoLock.lockFile = ./Cargo.lock;
  };
in
{
  packages = [
    demo
    pkgs.galculator
    pkgs.xfce.thunar
  ];
}
