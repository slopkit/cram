# shellcheck shell=bash
# Sourced. Realize the static musl cram CLI, runtime, bwrap and proot from the
# cram checkout in $CRAM_SRC and export their paths:
#   CRAM, RUNTIME, CRAM_BWRAP, CRAM_PROOT
# Cram's own CI pushes these outputs to the SlopKit Attic cache, so a release
# substitutes the built binaries instead of recompiling the musl graph.
: "${CRAM_SRC:?CRAM_SRC must name a cram checkout}"
_cram_build() {
  nix --extra-experimental-features 'nix-command flakes' build "$CRAM_SRC#$1" --no-link --print-out-paths
}
CRAM_OUT="$(_cram_build cram)"
CRAM="$CRAM_OUT/bin/cram"
RUNTIME="$CRAM_OUT/bin/cram-runtime"
CRAM_BWRAP="$(_cram_build bwrap)/bin/bwrap"
CRAM_PROOT="$(_cram_build proot)/bin/proot"
export CRAM_OUT CRAM RUNTIME CRAM_BWRAP CRAM_PROOT
unset -f _cram_build
