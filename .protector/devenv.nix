# Committed by `protector sync`: imports the generated Execution Shell.
# The shell is realized into the Nix store (see ./lock.nix). A fresh clone must
# run `protector sync` once before the `protector` command appears in the shell;
# elsewhere this degrades to an empty module so the shell still evaluates.
let
  lock = import ./lock.nix;
in
if builtins.pathExists (lock.shell + "/devenv.nix") then
  import (lock.shell + "/devenv.nix")
else
  builtins.trace "protector: generated Execution Shell not realized; run `protector sync`" { }
