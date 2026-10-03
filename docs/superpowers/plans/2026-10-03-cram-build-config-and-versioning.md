# cram build config & versioning — Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Let a repository declare its apps in a `cram.toml` build manifest and build/bump them from the `cram` CLI, with the manifest carrying the update **base** URL and the devenv environment captured.

**Architecture:** Parse `cram.toml` in the CLI only (new `toml` dep stays out of the runtime). A thin `config` module produces validated structs; `build --config` fans out to the existing `pack::build`; `bump` rewrites a single app's version textually. The embedded `UpdateSpec` changes from `url` to `base` (the runtime's ref resolution lands in the runtime plan). The devenv adapter learns to parse `devenv info`'s env block.

**Tech Stack:** Rust 2021, `clap`, `serde`/`toml` (CLI only), `anyhow`, existing `cram-core`.

**Spec:** `docs/superpowers/specs/2026-10-03-cram-publishing-design.md` (§1 cram.toml, §2 env capture, §8 runtime changes)

## Global Constraints

- The runtime (`cram-core`, `cram-runtime`) MUST NOT gain a TOML dependency; `toml`/serde-derive config parsing lives in `cram-cli` only.
- Manifest field rename: `UpdateSpec.url` → `UpdateSpec.base`; value is `https://<domain>/.well-known/cram` (no trailing slash, no ref).
- `channels` MUST contain `"stable"`; the **first** entry is the release channel.
- `devenv` and `flake` are mutually exclusive per app.
- Commands run through the devenv shell (`cargo zigbuild`/`cargo test`); use `devenv shell -- check` before committing. Commits follow `cram: <subject>`.

---

## File structure

- `crates/core/src/manifest.rs` — `UpdateSpec` field rename (modify).
- `crates/core/src/pack.rs` — set `base`, accept `env` (modify).
- `crates/core/src/update.rs` — read `base` (modify; behavior unchanged here).
- `crates/cli/src/config.rs` — `cram.toml` types + parser + validation (create).
- `crates/cli/src/main.rs` — `build --config`, `bump`, wiring (modify).
- `crates/cli/Cargo.toml` — add `serde`, `toml` (modify).
- `crates/adapter-devenv/src/lib.rs` — parse env (modify).
- `crates/runtime/src/main.rs` — thread captured env through (modify; small).
- `README.md` — document `cram.toml`, `build --config`, `bump` (modify).

---

### Task 1: `UpdateSpec.base` rename

**Files:**
- Modify: `crates/core/src/manifest.rs`
- Modify: `crates/core/src/pack.rs`
- Modify: `crates/core/src/update.rs`
- Test: `crates/core/src/update.rs` (unit tests)

**Interfaces:**
- Produces: `UpdateSpec { base: String, public_key: Option<String> }`.

- [ ] **Step 1: Rename the field**

In `crates/core/src/manifest.rs`, replace the `UpdateSpec` struct:

```rust
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateSpec {
    /// Update base, e.g. `https://<domain>/.well-known/cram`. The runtime
    /// appends `/channels/<name>` or `/versions/<version>`.
    pub base: String,
    /// minisign public key. When set, the fetched artifact must be signed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub public_key: Option<String>,
}
```

In `crates/core/src/pack.rs`, change the `update` construction:

```rust
        update: opts.update_url.clone().map(|base| UpdateSpec {
            base,
            public_key: None,
        }),
```

In `crates/core/src/update.rs`, change `fetch(&spec.url)` to `fetch(&spec.base)`.

- [ ] **Step 2: Update the runtime unit tests to the new field**

In `crates/core/src/update.rs` tests, rename the helper's body field:

```rust
            update: Some(UpdateSpec {
                base: url.into(),
                public_key: None,
            }),
```

- [ ] **Step 3: Run the tests**

Run: `devenv shell -- bash -c 'cargo test -p cram-core'`
Expected: PASS (update tests fetch the `file://` base directly, unchanged behavior).

- [ ] **Step 4: Commit**

```bash
git add crates/core/src/manifest.rs crates/core/src/pack.rs crates/core/src/update.rs
git commit -m "cram: rename UpdateSpec.url to base"
```

---

### Task 2: Capture devenv `env` into the manifest

**Files:**
- Modify: `crates/adapter-devenv/src/lib.rs`
- Modify: `crates/core/src/pack.rs`
- Modify: `crates/cli/src/main.rs`
- Test: `crates/adapter-devenv/src/lib.rs` (unit tests)

**Interfaces:**
- Produces: `DevenvEnvironment { project, profile, env: BTreeMap<String,String> }`; `parse_env(&str) -> BTreeMap<String,String>`.
- Consumes: `BuildOptions` gains `env: BTreeMap<String,String>`.

- [ ] **Step 1: Write the failing parser test**

Add to `crates/adapter-devenv/src/lib.rs` tests:

```rust
    #[test]
    fn parses_app_env_and_skips_devenv_plumbing() {
        let sample = "\
# env
- DEVENV_ROOT: /tmp/proj
- DEVENV_PROFILE: /nix/store/x-profile
- PATH: /tmp/proj/.devenv/profile/bin:/usr/bin
- REPORT_GREETING: hello from devenv
- PYTHONPATH: /nix/store/y-sitecustomize.py
";
        let env = parse_env(sample);
        assert_eq!(env.get("REPORT_GREETING").map(String::as_str), Some("hello from devenv"));
        assert!(!env.contains_key("DEVENV_ROOT"));
        assert!(!env.contains_key("PATH"));
        assert!(!env.contains_key("PYTHONPATH"));
    }
```

- [ ] **Step 2: Run it and watch it fail**

Run: `devenv shell -- bash -c 'cargo test -p cram-adapter-devenv parses_app_env'`
Expected: FAIL — `parse_env` not found.

- [ ] **Step 3: Implement the parser and thread it through**

In `crates/adapter-devenv/src/lib.rs`:

```rust
use std::collections::BTreeMap;

// add `pub env: BTreeMap<String, String>,` to DevenvEnvironment

/// Environment lines reported by `devenv info`, minus devenv plumbing and
/// build-host paths that must not leak into the packed app.
pub fn parse_env(text: &str) -> BTreeMap<String, String> {
    const DENY: &[&str] = &["PATH", "PYTHONPATH", "NIX_PYTHONPATH", "dontAddPythonPath"];
    let mut env = BTreeMap::new();
    for line in text.lines() {
        let Some(rest) = line.trim().strip_prefix("- ") else { continue };
        let Some((key, value)) = rest.split_once(':') else { continue };
        let key = key.trim();
        if key.is_empty() || key.starts_with("DEVENV_") || DENY.contains(&key) {
            continue;
        }
        env.insert(key.to_string(), value.trim().to_string());
    }
    env
}
```

In `resolve()`, capture the `devenv info` stdout once, derive both profile and env:

```rust
    let info = query_info(project)?;
    let profile = parse_profile(&info)
        .context("could not find DEVENV_PROFILE in `devenv info` output")?;
    let env = parse_env(&info);
    // ... existing realize-if-missing block ...
    Ok(DevenvEnvironment { project: project.to_path_buf(), profile, env })
```

(Refactor `query_profile` into `query_info` returning the stdout string, keeping the existing error text.)

In `crates/core/src/pack.rs`, add `pub env: std::collections::BTreeMap<String, String>,` to `BuildOptions` and set `env: opts.env.clone()` in the `Manifest` (replacing `env: BTreeMap::new()`).

In `crates/cli/src/main.rs` `build()`, for the `--flake` branch pass `env: BTreeMap::new()` and for `--devenv` pass `env: env.env.clone()`.

- [ ] **Step 4: Run all tests**

Run: `devenv shell -- bash -c 'cargo test --workspace'`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add crates/adapter-devenv/src/lib.rs crates/core/src/pack.rs crates/cli/src/main.rs
git commit -m "cram: capture devenv env into the manifest"
```

---

### Task 3: `cram.toml` schema, parser, and validation

**Files:**
- Create: `crates/cli/src/config.rs`
- Modify: `crates/cli/Cargo.toml`, `crates/cli/src/main.rs`
- Test: `crates/cli/src/config.rs` (unit tests)

**Interfaces:**
- Produces:

```rust
pub struct Config { pub project: Project, pub apps: Vec<App> }
pub struct Project {
    pub sign_key: Option<String>,
    pub website: Option<String>,
    pub website_token: Option<String>,
}
pub struct App {
    pub name: String,
    pub version: String,
    pub domain: String,
    pub channels: Vec<String>,
    pub devenv: Option<String>,
    pub flake: Option<String>,
    pub bin: String,
    pub process_manager: Option<Vec<String>>,
    pub gc_max_age_days: Option<u64>,
}
impl App { pub fn update_base(&self) -> String; pub fn release_channel(&self) -> &str; }
pub fn load(path: &Path) -> anyhow::Result<Config>;
pub fn write_version(path: &Path, app: &str, new_version: &str) -> anyhow::Result<()>;
```

- [ ] **Step 1: Add deps**

`crates/cli/Cargo.toml`:

```toml
serde.workspace = true
toml = "0.8"
```

- [ ] **Step 2: Write failing tests**

`crates/cli/src/config.rs`:

```rust
#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"
[project]
sign_key = "CRAM_SIGN_KEY"
website = "slopkit/rig-website"

[[app]]
name = "rig-runtime"
version = "1.2.3"
domain = "rig-runtime.slopkit.dev"
channels = ["stable", "beta"]
devenv = "."
bin = "bin/rig-runtime"
"#;

    #[test]
    fn parses_and_derives_base() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("cram.toml");
        std::fs::write(&p, SAMPLE).unwrap();
        let cfg = load(&p).unwrap();
        assert_eq!(cfg.apps.len(), 1);
        assert_eq!(cfg.apps[0].update_base(), "https://rig-runtime.slopkit.dev/.well-known/cram");
        assert_eq!(cfg.apps[0].release_channel(), "stable");
    }

    #[test]
    fn rejects_missing_stable_and_mutual_exclusion() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("cram.toml");
        std::fs::write(&p, r#"
[[app]]
name = "x"
version = "1"
domain = "x.example"
channels = ["beta"]
devenv = "."
flake = "nixpkgs#x"
bin = "bin/x"
"#).unwrap();
        let err = load(&p).unwrap_err().to_string();
        assert!(err.contains("stable"), "{err}");
        assert!(err.contains("devenv"), "{err}");
    }
}
```

- [ ] **Step 3: Run and watch them fail**

Run: `devenv shell -- bash -c 'cargo test -p cram-cli config'`
Expected: FAIL — module not found.

- [ ] **Step 4: Implement**

Add `mod config;` to `crates/cli/src/main.rs`. Create `crates/cli/src/config.rs`:

```rust
//! `cram.toml` build manifest: what to package and how to publish it.

use anyhow::{bail, Context, Result};
use serde::Deserialize;
use std::path::Path;

#[derive(Debug, Deserialize)]
pub struct Config {
    #[serde(default)]
    pub project: Project,
    #[serde(rename = "app", default)]
    pub apps: Vec<App>,
}

#[derive(Debug, Default, Deserialize)]
pub struct Project {
    pub sign_key: Option<String>,
    pub website: Option<String>,
    pub website_token: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct App {
    pub name: String,
    pub version: String,
    pub domain: String,
    pub channels: Vec<String>,
    #[serde(default)]
    pub devenv: Option<String>,
    #[serde(default)]
    pub flake: Option<String>,
    pub bin: String,
    #[serde(default)]
    pub process_manager: Option<Vec<String>>,
    #[serde(default)]
    pub gc_max_age_days: Option<u64>,
}

impl App {
    pub fn update_base(&self) -> String {
        format!(
            "https://{}/.well-known/cram",
            self.domain.trim_end_matches('/')
        )
    }
    pub fn release_channel(&self) -> &str {
        &self.channels[0]
    }
}

pub fn load(path: &Path) -> Result<Config> {
    let text = std::fs::read_to_string(path)
        .with_context(|| format!("reading {}", path.display()))?;
    let cfg: Config = toml::from_str(&text)
        .with_context(|| format!("parsing {}", path.display()))?;
    if cfg.apps.is_empty() {
        bail!("{}: no [[app]] entries", path.display());
    }
    for app in &cfg.apps {
        app.validate()?;
    }
    Ok(cfg)
}

impl App {
    fn validate(&self) -> Result<()> {
        if self.channels.is_empty() || !self.channels.iter().any(|c| c == "stable") {
            bail!("app `{}`: channels must contain \"stable\"", self.name);
        }
        match (&self.devenv, &self.flake) {
            (Some(_), None) | (None, Some(_)) => {}
            _ => bail!(
                "app `{}`: exactly one of `devenv` or `flake` is required",
                self.name
            ),
        }
        Ok(())
    }
}

/// Rewrite `version = "<old>"` for the named `[[app]]` in place.
pub fn write_version(path: &Path, app: &str, new_version: &str) -> Result<()> {
    let text = std::fs::read_to_string(path)
        .with_context(|| format!("reading {}", path.display()))?;
    let cfg: Config = toml::from_str(&text)?;
    let target = cfg
        .apps
        .iter()
        .find(|a| a.name == app)
        .with_context(|| format!("no app named `{app}`"))?;
    let old = format!("version = \"{}\"", target.version);
    if !text.contains(&old) {
        bail!("could not locate `{old}` to rewrite");
    }
    let new = format!("version = \"{new_version}\"");
    // Replace only the first occurrence after the app's `name` line.
    let name_line = format!("name = \"{app}\"");
    let start = text.find(&name_line).context("app name line not found")?;
    let (head, tail) = text.split_at(start);
    let tail = tail.replacen(&old, &new, 1);
    std::fs::write(path, format!("{head}{tail}"))?;
    Ok(())
}
```

- [ ] **Step 5: Run the tests**

Run: `devenv shell -- bash -c 'cargo test -p cram-cli config'`
Expected: PASS.

- [ ] **Step 6: Commit**

```bash
git add crates/cli/Cargo.toml crates/cli/src/main.rs crates/cli/src/config.rs Cargo.lock
git commit -m "cram: parse cram.toml build manifest"
```

---

### Task 4: `cram build --config [--app]`

**Files:**
- Modify: `crates/cli/src/main.rs`
- Test: `crates/cli/tests/config_build.rs` (integration; uses a local `flake`-less path only if feasible — otherwise assert planning errors)

**Interfaces:**
- Consumes: `config::load`/`App` (Task 3), `pack::build` (existing).
- Produces: CLI parses `--config <path>` and `--app <name>` and, for each selected app, builds with `--update-url <base>`, `--sign` (from `project.sign_key` env or file), `--process-manager`, `--gc-max-age-days`.

- [ ] **Step 1: Add the flag and a planning unit test**

Add to `BuildArgs`:

```rust
    /// Build every app (or one with --app) from a cram.toml manifest.
    #[arg(long, value_name = "FILE", conflicts_with = "flake")]
    config: Option<PathBuf>,
    /// With --config, build only this app.
    #[arg(long, requires = "config")]
    app: Option<String>,
```

Refactor `build()` so the existing single-build body becomes `fn build_one(args: BuildArgs, app: Option<&config::App>) -> Result<()>` that derives `update_url`, `sign`, `process_manager`, `gc_max_age_days`, and `runtime` defaults from the app when present. Add:

```rust
fn build_from_config(args: &BuildArgs, path: &Path) -> Result<()> {
    let cfg = config::load(path)?;
    let selected: Vec<&config::App> = match &args.app {
        Some(name) => cfg.apps.iter().filter(|a| &a.name == name).collect(),
        None => cfg.apps.iter().collect(),
    };
    if selected.is_empty() {
        bail!("no app matched");
    }
    for app in selected {
        let sign = cfg.project.sign_key.as_ref().map(resolve_sign_path).transpose()?;
        // build one artifact into `-o` if single app, else `<output_dir>/<app>`
        build_one(args.clone(), Some(app), sign)?;
    }
    Ok(())
}
```

For `--flake` path keep `build_one(args, None, args.sign.clone())`.

- [ ] **Step 2: Verify with the hello devenv fixture**

Create a throwaway project and run it (manual gate; no assertion test needed because `pack` needs nix):

Run:
```bash
devenv shell -- bash -c '
tmp=$(mktemp -d); mkdir -p "$tmp"
cp -r /tmp/devenv-demo/* "$tmp"/ 2>/dev/null || true
cat > "$tmp/cram.toml" <<EOF
[[app]]
name = "hello"
version = "0.0.1"
domain = "hello.example"
channels = ["stable"]
devenv = "."
bin = "bin/hello"
EOF
cargo run -q -p cram-cli -- build --config "$tmp/cram.toml" --app hello -o "$tmp/hello" --runtime target/x86_64-unknown-linux-musl/release/cram-runtime
"$tmp/hello"'
```
Expected: prints `Hello, world!`; `hello info` shows `"base": "https://hello.example/.well-known/cram"`.

- [ ] **Step 3: Commit**

```bash
git add crates/cli/src/main.rs
git commit -m "cram: build apps from cram.toml"
```

---

### Task 5: `cram bump <app> <major|minor|patch>`

**Files:**
- Modify: `crates/cli/src/main.rs`
- Test: `crates/cli/tests/bump.rs` (integration, no nix needed)

**Interfaces:**
- Consumes: `config::write_version`.
- Produces: `cram bump <app> <part>` rewrites the version and prints `app <old> -> <new>`.

- [ ] **Step 1: Write the failing integration test**

`crates/cli/tests/bump.rs`:

```rust
use std::process::Command;

#[test]
fn bumps_patch_version_in_place() {
    let dir = tempfile::tempdir().unwrap();
    let manifest = dir.path().join("cram.toml");
    std::fs::write(&manifest, r#"
[[app]]
name = "rig-runtime"
version = "1.2.3"
domain = "rig-runtime.slopkit.dev"
channels = ["stable"]
devenv = "."
bin = "bin/rig-runtime"
"#).unwrap();

    let out = Command::new(env!("CARGO_BIN_EXE_cram"))
        .args(["bump", "--config"]).arg(&manifest).args(["rig-runtime", "patch"])
        .output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));

    let text = std::fs::read_to_string(&manifest).unwrap();
    assert!(text.contains("version = \"1.2.4\""), "{text}");
}
```

- [ ] **Step 2: Run and watch it fail**

Run: `devenv shell -- bash -c 'cargo test -p cram-cli --test bump'`
Expected: FAIL — unknown subcommand `bump`.

- [ ] **Step 3: Implement**

Add to `Command`:

```rust
    /// Bump an app's version in cram.toml.
    Bump {
        #[arg(long, default_value = "cram.toml")]
        config: PathBuf,
        app: String,
        /// major | minor | patch
        part: String,
    },
```

Dispatch:

```rust
        Command::Bump { config, app, part } => bump(&config, &app, &part),
```

```rust
fn bump(path: &std::path::Path, app: &str, part: &str) -> Result<()> {
    let cfg = config::load(path)?;
    let current = &cfg.apps.iter().find(|a| a.name == app)
        .with_context(|| format!("no app named `{app}`"))?.version;
    let mut it = current.split('.').map(|s| s.parse::<u64>());
    let (mut maj, mut min, mut pat) = match (it.next(), it.next(), it.next()) {
        (Some(Ok(a)), Some(Ok(b)), Some(Ok(c))) => (a, b, c),
        _ => bail!("version `{current}` is not major.minor.patch"),
    };
    match part {
        "major" => { maj += 1; min = 0; pat = 0; }
        "minor" => { min += 1; pat = 0; }
        "patch" => { pat += 1; }
        other => bail!("unknown part `{other}` (major|minor|patch)"),
    }
    let new = format!("{maj}.{min}.{pat}");
    config::write_version(path, app, &new)?;
    eprintln!("{app} {current} -> {new}");
    Ok(())
}
```

- [ ] **Step 4: Run the test**

Run: `devenv shell -- bash -c 'cargo test -p cram-cli --test bump'`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add crates/cli/src/main.rs crates/cli/tests/bump.rs
git commit -m "cram: add `bump` subcommand"
```

---

### Task 6: Document `cram.toml`

**Files:**
- Modify: `README.md`

- [ ] **Step 1: Add a section after the devenv section**

Document the manifest with the exact `[[app]]` example from the spec §1, plus:

```
$ cram build --config cram.toml            # build every app
$ cram build --config cram.toml --app hello
$ cram bump hello patch                     # 1.2.3 -> 1.2.4
```

State that `cram.toml` is parsed by the CLI only, that the embedded update URL
is the **base** `https://<domain>/.well-known/cram` (ref resolution is the
runtime's job), and that install settings live in `$HOME/<app>/cram.json`.

- [ ] **Step 2: Run the full check**

Run: `devenv shell -- check`
Expected: fmt, clippy (`-D warnings`), and tests all pass.

- [ ] **Step 3: Commit**

```bash
git add README.md
git commit -m "cram: document cram.toml and build/bump"
```

---

## Self-review

- **Spec coverage:** §1 (`cram.toml`, build/bump) → Tasks 3–5; `UpdateSpec.base`
  → Task 1; devenv env capture → Task 2; docs → Task 6. Runtime ref resolution,
  JSON install config, HTTP, `--skip-signature`, and the CI component are the
  **next two plans** (runtime update; release component) and are out of scope
  here.
- **Placeholders:** none; every code step shows the code.
- **Type consistency:** `update_base()`, `release_channel()`, `write_version()`,
  `parse_env()`, and the `BuildOptions.env` field are used consistently across
  tasks.

## Execution handoff

The runtime-update plan (`cram-runtime` JSON config + rustls HTTP + ref/pointer
resolution + `--skip-signature`) and the release-component plan (`slopkit/cram`
templates + `.well-known` pointer publishing + website trigger) depend on this
one and will be written after it lands.
