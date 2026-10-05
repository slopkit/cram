{ pkgs, modulesPath, ... }:

let
  gui = pkgs.runCommand "cram-gui-artifacts" { } ''
    mkdir -p $out/bin
    install -m0755 ${
      builtins.path {
        path = /tmp/gui-xterm;
        name = "gui-xterm";
      }
    } $out/bin/gui-xterm
    install -m0755 ${
      builtins.path {
        path = /tmp/gui-xeyes;
        name = "gui-xeyes";
      }
    } $out/bin/gui-xeyes
    install -m0755 ${
      builtins.path {
        path = /tmp/gui-xclock;
        name = "gui-xclock";
      }
    } $out/bin/gui-xclock
  '';
in
{
  imports = [
    "${modulesPath}/virtualisation/qemu-vm.nix"
    "${modulesPath}/profiles/qemu-guest.nix"
  ];

  boot.loader.grub.enable = false;
  boot.kernelParams = [ "console=ttyS0" ];

  virtualisation = {
    memorySize = 4096;
    cores = 4;
    diskSize = 8192;
    # Own store image (do not share the host /nix/store), so the cram
    # artifacts must extract their embedded closures into the private store.
    useNixStoreImage = true;
    graphics = false;
    qemu.options = [
      "-monitor"
      "unix:/tmp/cram-mon.sock,server,nowait"
      "-vga"
      "std"
      "-serial"
      "file:/tmp/cram-serial.log"
    ];
  };

  fonts.packages = [
    pkgs.dejavu_fonts
    pkgs.xorg.fontmiscmisc
  ];

  services.xserver = {
    enable = true;
    videoDrivers = [ "vesa" ];
    xkb.layout = "us";
    displayManager.lightdm.enable = true;
    displayManager.autoLogin.enable = true;
    displayManager.autoLogin.user = "cram";
    displayManager.defaultSession = "none+twm";
    windowManager.twm.enable = true;
    displayManager.sessionCommands = ''
      export CRAM_MECHANISM=proot
      # Serialize first runs: each artifact extracts into the shared private
      # store, so launch them one at a time.
      ${gui}/bin/gui-xclock -geometry 180x180+820+20 &
      sleep 8
      ${gui}/bin/gui-xeyes -geometry 320x220+20+20 &
      sleep 8
      ${gui}/bin/gui-xterm -geometry 100x26+20+300 -title "cram GUI test" \
        -fa 'DejaVu Sans Mono' -fs 11 -hold \
        -e /bin/sh -c 'echo "=== cram in NixOS VM ==="; uname -a; echo; cat /etc/os-release; echo; echo "This window is nixpkgs#xterm repacked by cram"; echo; echo "xeyes + xclock are separate cram artifacts."; exec sleep 100000' \
        2>/home/cram/xterm.err &
    '';
  };

  users.users.cram = {
    isNormalUser = true;
    home = "/home/cram";
    createHome = true;
    extraGroups = [
      "video"
      "input"
    ];
  };

  security.sudo.enable = true;
  nix.settings.experimental-features = [
    "nix-command"
    "flakes"
  ];
  system.stateVersion = "24.05";
}
