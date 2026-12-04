//! cram-core: build and inspect self-extracting Nix app artifacts.

pub mod artifact;
pub mod db;
pub mod gc;
pub mod http;
pub mod manifest;
pub mod mechanism;
pub mod nix;
pub mod pack;
pub mod payload;
pub mod roots;
pub mod sbom;
pub mod settings;
pub mod sign;
pub mod store;
pub mod update;
pub mod verify;

pub use manifest::*;
