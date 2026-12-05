//! `cram bump` and `cram version check`: keep an app's version in cram.toml
//! and in every file its `version_files` name in step.

use crate::{config, manifest_base_dir, release, version_files};
use anyhow::{bail, Context, Result};
use std::path::Path;

fn find_app<'a>(cfg: &'a config::Config, app: &str) -> Result<&'a config::App> {
    cfg.apps
        .iter()
        .find(|a| a.name == app)
        .with_context(|| format!("no app named `{app}`"))
}

/// `current` advanced by `part` (`major`, `minor` or `patch`).
pub fn next_version(current: &str, part: &str) -> Result<String> {
    let mut it = current.split('.').map(|s| s.parse::<u64>());
    let (mut maj, mut min, mut pat) = match (it.next(), it.next(), it.next()) {
        (Some(Ok(a)), Some(Ok(b)), Some(Ok(c))) => (a, b, c),
        _ => bail!("version `{current}` is not major.minor.patch"),
    };
    if it.next().is_some() {
        bail!("version `{current}` has more than three components (major.minor.patch)");
    }
    match part {
        "major" => {
            maj += 1;
            min = 0;
            pat = 0;
        }
        "minor" => {
            min += 1;
            pat = 0;
        }
        "patch" => pat += 1,
        other => bail!("unknown part `{other}` (major|minor|patch)"),
    }
    Ok(format!("{maj}.{min}.{pat}"))
}

/// Bump `app` in `path` and in its `version_files`. Every rewrite is computed
/// before anything is written, so a file that does not carry the current
/// version leaves the whole tree untouched.
pub fn bump(path: &Path, app: &str, part: &str) -> Result<()> {
    let cfg = config::load(path)?;
    let entry = find_app(&cfg, app)?;
    let current = entry.version.as_str();
    let new = next_version(current, part)?;

    let manifest_text =
        std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    let mut rewrites = vec![version_files::Rewrite {
        path: path.to_path_buf(),
        new_text: config::rewrite_version(&manifest_text, path, app, &new)?,
        old_text: manifest_text,
    }];
    let base = manifest_base_dir(path);
    rewrites.extend(version_files::plan(
        &base,
        path,
        &entry.version_files,
        current,
        &new,
    )?);
    version_files::apply(&rewrites)?;

    eprintln!("{app} {current} -> {new}");
    if rewrites.len() > 1 {
        eprintln!(
            "updated {} and {} version file(s)",
            path.display(),
            rewrites.len() - 1
        );
    }
    Ok(())
}

/// Fail when cram.toml or any `version_files` entry of `app` disagrees with
/// the app's version, or with `expect` (a tag such as `1.2.3`, `v1.2.3` or
/// `<app>-v1.2.3`) when given.
pub fn check(path: &Path, app: &str, expect: Option<&str>) -> Result<()> {
    let cfg = config::load(path)?;
    let entry = find_app(&cfg, app)?;
    let wanted = match expect {
        Some(tag) => release::version_from_tag(tag)
            .with_context(|| format!("`{tag}` is not a version or a version tag"))?,
        None => entry.version.as_str(),
    };

    let mut drifted = Vec::new();
    if entry.version != wanted {
        drifted.push(format!(
            "{}: app `{app}` is at version {}, expected {wanted}",
            path.display(),
            entry.version
        ));
    }
    drifted.extend(version_files::drift(
        &manifest_base_dir(path),
        path,
        &entry.version_files,
        wanted,
    )?);

    if drifted.is_empty() {
        eprintln!("ok: {app} {wanted}");
        Ok(())
    } else {
        for line in &drifted {
            eprintln!("{line}");
        }
        bail!("{} file(s) disagree with version {wanted}", drifted.len())
    }
}
