# cram runtime update — Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Make a cram artifact resolve its update ref (`channels/<name>` or `versions/<v>`) from the embedded base over HTTPS with no `curl` dependency, and let the user choose the ref.

**Architecture:** Add three small units to `cram-core`: `settings` (per-install `$HOME/<app>/cram.json` ref + env override), `http` (a trait + a rustls/ring + webpki-roots client that also speaks plain HTTP so it is locally testable), and pointer resolution in `update`. `cram-runtime` gains `app update [--channel|--version|--skip-signature]` and `app channel`.

**Tech Stack:** Rust 2021, `rustls 0.23` + `ring` + `webpki-roots`, `serde_json`, existing `cram-core`.

**Spec:** `docs/superpowers/specs/2026-10-03-cram-publishing-design.md` (§2 install settings, §3 update model, §8 runtime changes)

## Global Constraints

- Install config is **JSON** at `$HOME/<app>/cram.json` (`{ "channel": "stable" }` or `{ "version": "1.2.3" }`); the runtime gains no TOML parser.
- The embedded `UpdateSpec.base` is the channel-agnostic base (`https://<domain>/.well-known/cram`).
- Ref resolution: `base + "/channels/<name>"` or `base + "/versions/<v>"`; an HTTP(S) response whose body is not an artifact is treated as a one-line absolute URL pointer and fetched once.
- `file://` and bare paths fetch the artifact **directly** (unchanged).
- No downgrade protection; `--skip-signature` skips authenticity **only** (fingerprint + NAR hashes always enforced).
- TLS cost target: rustls + `ring` + `webpki-roots`, `opt-level = "z"`, TLS1.2+1.3 (runtime ≈3.1 MB → ≈4.1 MB).
- Commits `cram: <subject>`; gate with `devenv shell -- check`.

## File structure

- `crates/core/src/settings.rs` — `Settings`, `Ref`, path/load/save (create).
- `crates/core/src/http.rs` — `HttpClient` trait + `NetHttpClient` (create).
- `crates/core/src/artifact.rs` — `looks_like_artifact` (modify).
- `crates/core/src/update.rs` — base+ref resolution, `UpdateOptions` (modify).
- `crates/runtime/src/main.rs` — `update` flags, `channel`, wire settings (modify).
- `crates/core/Cargo.toml`, root `Cargo.toml` — deps + `opt-level` (modify).

---

### Task 1: `settings` — per-install ref

**Files:** Create `crates/core/src/settings.rs`; modify `crates/core/src/lib.rs`. Test in-file.

**Interfaces:**
- `pub enum Ref { Channel(String), Version(String) }`; `Ref::url(&self, base: &str) -> String`.
- `pub struct Settings { pub channel: Option<String>, pub version: Option<String> }`.
- `pub fn path(app: &str) -> Result<PathBuf>` → `$HOME/<app>/cram.json`.
- `pub fn load(app: &str) -> Result<Settings>` (env `CRAM_CHANNEL`/`CRAM_VERSION` override file).
- `pub fn save(app: &str, s: &Settings) -> Result<()>`.
- `impl Settings { pub fn reference(&self) -> Ref }` → version wins, else channel, else `Channel("stable")`.

- [ ] **Step 1: failing test**

```rust
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reference_prefers_version_then_channel_then_stable() {
        let s = Settings { channel: None, version: Some("1.2.3".into()) };
        assert_eq!(s.reference(), Ref::Version("1.2.3".into()));
        let s = Settings { channel: Some("beta".into()), version: None };
        assert_eq!(s.reference(), Ref::Channel("beta".into()));
        assert_eq!(Settings::default().reference(), Ref::Channel("stable".into()));
    }
    #[test]
    fn url_segments() {
        assert_eq!(Ref::Channel("stable".into()).url("https://x/.well-known/cram"),
                   "https://x/.well-known/cram/channels/stable");
        assert_eq!(Ref::Version("1.2.3".into()).url("https://x/.well-known/cram"),
                   "https://x/.well-known/cram/versions/1.2.3");
    }
    #[test]
    fn roundtrip_and_env_override() {
        let home = tempfile::tempdir().unwrap();
        std::env::set_var("HOME", home.path());
        save("demo", &Settings { channel: Some("beta".into()), version: None }).unwrap();
        std::env::set_var("CRAM_CHANNEL", "nightly");
        assert_eq!(load("demo").unwrap().channel.as_deref(), Some("nightly"));
        std::env::remove_var("CRAM_CHANNEL");
        assert_eq!(load("demo").unwrap().channel.as_deref(), Some("beta"));
    }
}
```

- [ ] **Step 2: run, expect fail** — `devenv shell -- bash -c 'cargo test -p cram-core settings'`

- [ ] **Step 3: implement** the module and `pub mod settings;` in `lib.rs`. `Ref` derives `Debug, Clone, PartialEq, Eq`. `save` writes pretty JSON, creating `$HOME/<app>/`. `load` returns default when the file is absent.

- [ ] **Step 4: run** the same command; expect PASS.

- [ ] **Step 5: commit** `cram: add per-install update ref settings`.

---

### Task 2: `http` — minimal client (http + https)

**Files:** Create `crates/core/src/http.rs`; modify `crates/core/src/lib.rs`, `crates/core/Cargo.toml`, root `Cargo.toml`.

**Interfaces:**
- `pub trait HttpClient { fn get(&self, url: &str) -> Result<Vec<u8>>; }`
- `pub struct NetHttpClient { config: std::sync::Arc<rustls::ClientConfig> }`; `new()`, `Default`.
- Pure helper `pub fn response_body(head: &[u8], rest: &[u8], url: &str) -> Result<(u16, Option<String>, Vec<u8>)>` returning `(status, location, body)` for tests.

- [ ] **Step 1: deps**

Root `Cargo.toml`:
```toml
rustls = { version = "0.23", default-features = false, features = ["ring", "std", "tls12"] }
webpki-roots = "0.26"
```
Add both to `workspace.dependencies`; `crates/core/Cargo.toml`: `rustls.workspace = true`, `webpki-roots.workspace = true`. Add `[profile.release] opt-level = "z"` to root (keep `lto`, `codegen-units=1`, `strip`).

- [ ] **Step 2: failing test** (pure parser):

```rust
#[test]
fn parses_status_location_and_body() {
    let raw = b"HTTP/1.1 302 Found\r\nLocation: https://x/y\r\nContent-Length: 0\r\n\r\n";
    let (status, loc, body) = response_body(raw, b"", "https://x").unwrap();
    assert_eq!(status, 302);
    assert_eq!(loc.as_deref(), Some("https://x/y"));
    assert!(body.is_empty());
    let raw = b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nhi";
    let (status, _loc, body) = response_body(&raw[..raw.len()-2], b"hi", "https://x").unwrap();
    assert_eq!((status, body.as_slice()), (200, b"hi".as_slice()));
}
```

- [ ] **Step 3: run, expect fail.**

- [ ] **Step 4: implement.** `NetHttpClient` roots from `webpki_roots::TLS_SERVER_ROOTS`; `get` parses `scheme://host[:port]/path`, connects (`TcpStream`, TLS for https via `rustls::StreamOwned`), writes `GET <path> HTTP/1.1\r\nHost: <host>\r\nUser-Agent: cram\r\nConnection: close\r\n\r\n`, reads to EOF, splits headers/body at `\r\n\r\n`, and follows up to 10 redirects on 3xx with a `Location`. Non-2xx returns an error naming the status.

- [ ] **Step 5: run** the parser test; then `devenv shell -- bash -c 'cargo build -p cram-runtime --target x86_64-unknown-linux-musl'` and record the size delta.

- [ ] **Step 6: commit** `cram: add minimal http client (rustls + ring)`.

---

### Task 3: `update` — base + ref resolution

**Files:** Modify `crates/core/src/artifact.rs`, `crates/core/src/update.rs`. Tests in `update.rs`.

**Interfaces:**
- `pub fn looks_like_artifact(bytes: &[u8]) -> bool` in `artifact.rs` (last bytes == the trailer magic).
- `pub struct UpdateOptions { pub reference: Option<settings::Ref>, pub skip_signature: bool }` (Default: `None`, `false`).
- `pub fn run(self_path: &Path, manifest: &Manifest, opts: &UpdateOptions) -> Result<()>` (existing callers pass `&Default::default()`).
- `fn fetch_update(base: &str, reference: &Ref) -> Result<Vec<u8>>`.

- [ ] **Step 1: failing test** — a local plain-HTTP server (Task 2's client speaks http) serving a pointer chain:

```rust
#[test]
fn follows_pointer_chain_over_http() {
    // serve /channels/stable -> "http://127.0.0.1:PORT/real"
    // serve /real -> artifact bytes
    // manifest base = "http://127.0.0.1:PORT"
    // run(self_path, &manifest, &UpdateOptions{ reference: Some(Ref::Channel("stable".into())), ..Default::default() })
    // assert self_path replaced
}
#[test]
fn skips_signature_only_when_asked() {
    // pinned public_key + unsigned artifact: Default opts -> Err; skip_signature: true -> Ok
}
```

- [ ] **Step 2: run, expect fail.**

- [ ] **Step 3: implement.** `fetch_update`: for `http(s)` base, GET `reference.url(base)`; if `looks_like_artifact` use it; else trim the body as a URL and GET it once. For non-http base, call the existing direct `fetch(base)`. `run` loads `Settings` for the default ref when `opts.reference` is `None` and skips signature verification when `opts.skip_signature`.

- [ ] **Step 4: run** `cargo test -p cram-core`; all pass (existing file:// tests unchanged because a non-http base fetches directly).

- [ ] **Step 5: commit** `cram: resolve update refs from the base`.

---

### Task 4: runtime CLI — flags, settings, wiring

**Files:** Modify `crates/runtime/src/main.rs`.

**Interfaces:** `app update [--channel <name>] [--version <v>] [--skip-signature]`; `app channel [<name>]`.

- [ ] **Step 1: implement.** In `run()`, parse `update` args (simple manual parse is fine): build `UpdateOptions`; when `--channel`/`--version` given, persist via `settings::save(&manifest.name, …)` before calling `update::run`. Add `channel` subcommand: no arg prints the current `reference()`, one arg saves it.

- [ ] **Step 2: gate** — `devenv shell -- bash -c 'cargo fmt --all -- --check && cargo clippy --all-targets --locked -- -D warnings && cargo test --locked'`.

- [ ] **Step 3: commit** `cram: add update ref flags and channel command`.

---

### Task 5: docs + size

**Files:** Modify `README.md`.

- [ ] **Step 1:** document `$HOME/<app>/cram.json`, `app update [--channel|--version|--skip-signature]`, `app channel`, and the pointer/ref model; note the in-binary HTTPS (no `curl`) and the ~1 MB runtime growth.

- [ ] **Step 2:** `devenv shell -- check`; then `devenv shell -- build-static` and record `ls -la target/x86_64-unknown-linux-musl/release/cram-runtime`.

- [ ] **Step 3: commit** `cram: document runtime update refs`.

---

## Self-review

- Spec §2 → Task 1; §3 → Tasks 2–3; §8 → Tasks 2–4; docs → Task 5. The release component (`.well-known` publishing) is the next plan.
- `Ref`, `Settings::reference`, `HttpClient`, `looks_like_artifact`, `UpdateOptions` are used consistently.
- Local-HTTP testing avoids a TLS test harness while exercising the real client and resolver.
