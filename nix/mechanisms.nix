# Static userspace mechanism binaries embedded by `cram build --bwrap/--proot`.
#
# Build with:
#   nix-build nix/mechanisms.nix -A bwrap
#   nix-build nix/mechanisms.nix -A proot
#
# `proot` is built from the pinned Alpine static apk because nixpkgs' static
# proot does not build under musl (talloc). This mirrors nix-portable.
{
  pkgs ? import <nixpkgs> { },
}:

let
  prootApks = {
    x86_64-linux = {
      url = "https://web.archive.org/web/20240412082958/http://dl-cdn.alpinelinux.org/alpine/edge/testing/x86_64/proot-static-5.4.0-r0.apk";
      sha256 = "sha256:0ljxc4waa5i1j7hcqli4z7hhpkvjr5k3xwq1qyhlm2lldmv9izqy";
    };
    aarch64-linux = {
      url = "https://web.archive.org/web/20240412083320/http://dl-cdn.alpinelinux.org/alpine/edge/testing/aarch64/proot-static-5.4.0-r0.apk";
      sha256 = "sha256:0nl3gnbirxkhyralqx01xwg8nxanj1bgz7pkk118nv5wrf26igyd";
    };
  };

  proot = pkgs.runCommand "proot-static" { } ''
    mkdir -p $out/bin
    tar -xf ${
      pkgs.fetchurl {
        inherit (prootApks.${pkgs.stdenv.hostPlatform.system}) url sha256;
      }
    } -C $out
    mv $out/usr/bin/proot.static $out/bin/proot
    chmod +x $out/bin/proot
  '';

  bwrap = pkgs.pkgsStatic.bubblewrap;
in
{
  inherit bwrap proot;
}
