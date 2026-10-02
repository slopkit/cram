//! SBOM (CycloneDX) and third-party notices generated from the closure.
//!
//! Licenses and source locations are not reliably available without
//! re-evaluating nixpkgs, so we emit factual component data (name, version,
//! hash, store path) plus upstream pointers — matching the "link to original
//! sources" policy.

use crate::manifest::Manifest;
use anyhow::Result;
use serde_json::json;

/// Split a store path basename into `(name, version)`.
///
/// Handles `<32-char-hash>-<name>-<version>` by splitting at the first `-`
/// followed by a digit.
pub fn parse_store_name(path: &str) -> (String, String) {
    let base = path.rsplit('/').next().unwrap_or(path);
    let rest = if base.len() > 33 && base.as_bytes().get(32) == Some(&b'-') {
        &base[33..]
    } else {
        base
    };
    let bytes = rest.as_bytes();
    for i in 0..bytes.len() {
        if bytes[i] == b'-' && bytes.get(i + 1).is_some_and(u8::is_ascii_digit) {
            return (rest[..i].to_string(), rest[i + 1..].to_string());
        }
    }
    (rest.to_string(), String::new())
}

/// Convert `sha256-<base64>` to lowercase hex.
fn sri_to_hex(sri: &str) -> Option<String> {
    use base64::Engine as _;
    let encoded = sri.split_once('-')?.1;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(encoded)
        .ok()?;
    Some(hex::encode(bytes))
}

pub fn build_sbom(manifest: &Manifest) -> Result<String> {
    let mut components = Vec::new();
    for entry in &manifest.payload {
        let (name, version) = parse_store_name(&entry.path);
        let hashes = match sri_to_hex(&entry.nar_hash) {
            Some(hex) => json!([{ "alg": "SHA-256", "content": hex }]),
            None => json!([]),
        };
        components.push(json!({
            "type": "library",
            "bom-ref": entry.path,
            "name": name,
            "version": version,
            "hashes": hashes,
            "properties": [
                { "name": "nix:storePath", "value": entry.path },
                { "name": "nix:narSize", "value": entry.nar_size.to_string() },
            ],
        }));
    }
    let document = json!({
        "bomFormat": "CycloneDX",
        "specVersion": "1.5",
        "version": 1,
        "metadata": {
            "component": {
                "type": "application",
                "name": manifest.name,
                "version": manifest.version,
            }
        },
        "components": components,
    });
    Ok(serde_json::to_string_pretty(&document)?)
}

pub fn build_notices(manifest: &Manifest) -> Result<String> {
    let mut out = String::new();
    out.push_str(&format!(
        "THIRD-PARTY NOTICES for {} {}\n\n",
        manifest.name, manifest.version
    ));
    out.push_str(
        "This artifact bundles the following components from nixpkgs. Licenses and\n\
         corresponding source are available from the upstream projects and from\n\
         nixpkgs. Use each store path to locate the exact source derivation.\n\n",
    );
    for entry in &manifest.payload {
        let (name, version) = parse_store_name(&entry.path);
        if version.is_empty() {
            out.push_str(&format!("- {}\n", name));
        } else {
            out.push_str(&format!("- {} {}\n", name, version));
        }
        out.push_str(&format!("    {}\n", entry.path));
    }
    out.push_str(
        "\nUpstream source index: https://github.com/NixOS/nixpkgs\n\
         (resolve the path with `nix-store -q --deriver <path>` then inspect meta.position.)\n",
    );
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_name_and_version() {
        assert_eq!(
            parse_store_name("/nix/store/xl1h9i29pgq2q5cszjhm5wpfxfbbqwyi-hello-2.12.3"),
            ("hello".to_string(), "2.12.3".to_string())
        );
        assert_eq!(
            parse_store_name("/nix/store/bv3lx708clpz3m6zbd5742np4dlry0yj-libunistring-1.4.2"),
            ("libunistring".to_string(), "1.4.2".to_string())
        );
        assert_eq!(
            parse_store_name("/nix/store/00000000000000000000000000000000-source"),
            ("source".to_string(), String::new())
        );
    }
}
