# devenv module for `cram dev`: importing it is the opt-in.
#
# In a project's devenv.yaml:
#
#   inputs:
#     cram:
#       url: git+https://gitlab.techtailors.net/slopkit/cram
#   imports:
#     - cram/nix/devenv-module.nix
#
# It adds a `cram-dev` process that rebuilds and releases the project's apps
# (cram.toml) to a local target whenever tracked files change, and puts
# `$CRAM_DEV_HOME/bin` on PATH so each app resolves to the latest local build
# (falling through to an installed release until the first build exists).
# Nothing else is needed from the stack beyond optional env overrides:
# CRAM_DEV_HOME, CRAM_DEV_KEEP, CRAM_DEV_BWRAP, CRAM_DEV_PROOT.
{
  config,
  lib,
  pkgs,
  inputs ? { },
  ...
}:

let
  cfg = config.cram.dev;
  system = pkgs.stdenv.hostPlatform.system;
  fromInput =
    if inputs ? cram && inputs.cram ? packages && inputs.cram.packages ? ${system} then
      inputs.cram.packages.${system}.cram
    else
      null;
  cram = if cfg.package != null then "${cfg.package}/bin/cram" else "cram";
  appFlags = lib.concatMapStringsSep " " (a: "--app ${lib.escapeShellArg a}") cfg.apps;
in
{
  options.cram.dev = {
    enable = lib.mkOption {
      type = lib.types.bool;
      default = true;
      description = "Run `cram dev` for this project. Set to false to import the module without it.";
    };

    package = lib.mkOption {
      type = lib.types.nullOr lib.types.package;
      default = fromInput;
      defaultText = lib.literalExpression "inputs.cram.packages.<system>.cram, if the cram input is a flake";
      description = "The cram CLI. When null, `cram` is taken from PATH.";
    };

    root = lib.mkOption {
      type = lib.types.str;
      default = toString config.devenv.root;
      defaultText = lib.literalExpression "config.devenv.root";
      description = ''
        Absolute path of the checkout `cram dev` watches, the directory that
        holds cram.toml. Needed only when the module is imported into a
        devenv whose root is not the project (a stack).
      '';
    };

    config = lib.mkOption {
      type = lib.types.str;
      default = "cram.toml";
      description = "cram.toml path, relative to `root`.";
    };

    apps = lib.mkOption {
      type = lib.types.listOf lib.types.str;
      default = [ ];
      description = "Only these apps; empty means every app in cram.toml.";
    };
  };

  config = lib.mkIf cfg.enable {
    # One dev home per devenv project, so each pot thread has its own.
    env.CRAM_DEV_HOME = lib.mkDefault "${toString config.devenv.state}/cram";

    enterShell = ''
      export PATH="$CRAM_DEV_HOME/bin:$PATH"
    '';

    processes.cram-dev = {
      exec = ''
        export PATH="$CRAM_DEV_HOME/bin:$PATH:${pkgs.openssh}/bin" # it signs with ssh-keygen
        cd ${lib.escapeShellArg cfg.root}
        exec ${cram} dev --config ${lib.escapeShellArg cfg.config} ${appFlags}
      '';
      restart.on = "on_failure";
    };
  };
}
