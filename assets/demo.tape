# Renders assets/demo.gif. Needs `cram` and `cram-runtime` on PATH
# (nix build .#cram) and Nix for the build step.
# vhs assets/demo.tape
Output assets/demo.gif
Set Shell bash
Set FontSize 16
Set Width 1100
Set Height 440
Set Padding 24
Set TypingSpeed 35ms
Set Theme "Catppuccin Mocha"

Hide
Type "cd $(mktemp -d) && export PS1='$ ' && clear"
Enter
Show

Type "cram build --flake nixpkgs#hello --bin bin/hello --name hello --version 2.12.3 -o hello"
Sleep 300ms
Enter
Wait+Screen@60s /built hello/
Sleep 800ms
Type "du -h hello"
Enter
Sleep 1s
Type "./hello"
Enter
Sleep 1s
Type "./hello info | head -5"
Enter
Sleep 3s
