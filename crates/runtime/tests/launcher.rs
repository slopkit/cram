//! What `cram build` reads out of the launcher binary itself.

use cram_core::artifact::launcher_reads_zstd_mechanisms;

/// `cram build` compresses the bundled mechanisms only for a launcher that
/// names the compressed members. If the names ever stop reaching the binary,
/// every artifact would quietly carry the mechanisms uncompressed again.
#[test]
fn launcher_names_the_compressed_mechanism_members() {
    let launcher = std::fs::read(env!("CARGO_BIN_EXE_cram-runtime")).unwrap();
    assert!(launcher_reads_zstd_mechanisms(&launcher));
}
