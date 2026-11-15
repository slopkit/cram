# Static userspace mechanism binaries embedded by `cram build --bwrap/--proot`.
#
# Build with:
#   nix-build nix/mechanisms.nix -A bwrap
#   nix-build nix/mechanisms.nix -A proot
#
# `proot` 5.5.0 fixes the `PTRACE_PEEKDATA` errno handling that corrupted
# memory in multithreaded programs (cargo, lld) under the ptrace-based
# fallback. Alpine still ships only a 5.4.0 static apk, so x86_64 takes
# upstream's static release binary and aarch64 keeps the apk until upstream
# publishes an aarch64 build. Revisit when Alpine moves to 5.5.0.
{
  pkgs ? import <nixpkgs> { },
}:

let
  system = pkgs.stdenv.hostPlatform.system;

  prootApks = {
    aarch64-linux = {
      url = "https://web.archive.org/web/20240412083320/http://dl-cdn.alpinelinux.org/alpine/edge/testing/aarch64/proot-static-5.4.0-r0.apk";
      sha256 = "sha256:0nl3gnbirxkhyralqx01xwg8nxanj1bgz7pkk118nv5wrf26igyd";
    };
  };

  prootStatic =
    pkgs.runCommand "proot-static" { }
      (
        if system == "x86_64-linux" then
          ''
            mkdir -p $out/bin
            cp ${
              pkgs.fetchurl {
                url = "https://github.com/proot-me/proot/releases/download/v5.5.0/proot";
                sha256 = "sha256:db185300a9daabbce86aca7632d8c7fdc4249f6f153171954013b70c5f491ec0";
              }
            } $out/bin/proot
            chmod +x $out/bin/proot
          ''
        else
          ''
            mkdir -p $out/bin
            tar -xf ${
              pkgs.fetchurl {
                inherit (prootApks.${system}) url sha256;
              }
            } -C $out
            mv $out/usr/bin/proot.static $out/bin/proot
            chmod +x $out/bin/proot
          ''
      );

  bwrap = pkgs.pkgsStatic.bubblewrap;
in
{
  inherit bwrap;
  proot = prootStatic;
}
