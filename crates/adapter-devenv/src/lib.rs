//! Placeholder adapter: materialize a devenv configuration into a flake the
//! core packer can consume. Implemented in milestone 5.

use anyhow::Result;

/// Evaluate a `devenv.nix`/`devenv.yaml` pair into an installable flake ref.
pub fn flake_from_devenv(_path: &std::path::Path) -> Result<String> {
    anyhow::bail!("devenv adapter is not implemented yet")
}
