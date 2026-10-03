# cram publishing: `cram.toml`, release component, and `.well-known` update channels

Status: design for review
Date: 2026-10-03

## Summary

Add three pieces on top of the existing `cram build`/runtime:

1. A repository build manifest, `cram.toml`, that points at devenv environments
   (or flakes) and describes every app to package.
2. A reusable GitLab CI/CD Catalog component in `slopkit/cram` that builds,
   signs, publishes, and promotes those apps.
3. A per-app update domain served from the app's SlopKit Push S3 bucket, where
   `/.well-known/cram/...` **pointer objects** map channels and versions to
   published artifacts.

The runtime keeps a single embedded base URL and resolves the ref (channel or
version) from the user's own setting, so one published artifact can be promoted
across channels without rebuilding or drifting.

## Goals

- Define what to build in the repo, close to the devenv environments.
- One artifact per app version, published once, never duplicated per channel.
- Channels (`stable`, `beta`, …) and exact versions both addressable from day
  one; promotion and rollback without a rebuild.
- Domains act as stable update channels; the underlying hosting can change by
  rewriting pointer objects.
- No `curl` dependency: HTTP lives in the runtime binary.
- Signing is mandatory for releases; `--skip-signature` is an explicit manual
  escape hatch.

## Non-goals

- Windows/WSL launcher (still milestone 6).
- Downgrade protection — deliberately **not** implemented; rollback depends on
  always applying what a channel pointer resolves to.
- Running our own HTTP-redirect service. Garage cannot emit redirects; the
  indirection is an application-level pointer object instead.
- Capturing arbitrary devenv configuration beyond the profile and `env`.

## Concepts

- **App**: a named, versioned binary produced from one devenv environment.
- **Artifact**: the self-extracting file produced by `cram build`.
- **Base**: `https://<domain>/.well-known/cram` — the only update location
  embedded in an artifact.
- **Ref**: either a channel name or an exact version.
- **Pointer object**: a small object in the app's S3 bucket whose body is the
  absolute artifact URL.
- **Channel**: a named, movable pointer to an artifact version.

## 1. `cram.toml` (build manifest)

Lives in the consuming repository. Parsed by the `cram` CLI.

```toml
[project]
sign_key      = "CRAM_SIGN_KEY"        # CI file variable: minisign secret key
website       = "slopkit/rig-website"  # GitLab project owning the app domain
website_token = "CRAM_WEBSITE_TOKEN"   # CI variable: pipeline trigger token

[[app]]
name     = "rig-runtime"
version  = "1.2.3"                     # per-app version (source of truth)
domain   = "rig-runtime.slopkit.dev"   # one domain per app
channels = ["stable", "beta"]          # channels this app maintains
devenv   = "."                         # path to a devenv project
bin      = "bin/rig-runtime"           # executable relative to the profile

# optional keys
# flake            = "nixpkgs#hello"   # alternative to `devenv`
# process_manager  = ["devenv", "up"]
# gc_max_age_days  = 30
```

Rules:

- `[[app]]` entries are independent; a repo may build several apps.
- `devenv` and `flake` are mutually exclusive (mirrors `cram build`).
- `version` is per app. `channels` MUST contain at least `stable`, and its
  **first entry is the release channel** — the one a plain release moves.
- `domain` is the app's update host; the published base is
  `https://<domain>/.well-known/cram`.
- Project keys are defaults for apps; an app may override `website`.

Commands:

- `cram build --config cram.toml --app <name>` builds one app.
- `cram build --config cram.toml` builds every app.
- `cram bump <app> <major|minor|patch>` rewrites that app's `version` in place
  and prints the new version.

The embedded update spec becomes:

```json
{ "base": "https://rig-runtime.slopkit.dev/.well-known/cram", "public_key": "RW…" }
```

`UpdateSpec.url` is replaced by `UpdateSpec.base`; the manifest schema stays at
version 1 (project is pre-release).

## 2. Install settings (`$HOME/<app>/cram.json`)

Per-install user settings, read by the runtime. **JSON**, reusing `serde_json`
(already linked for the manifest) so the runtime gains no config parser:

```json
{ "channel": "stable" }
```

(or `{ "version": "1.2.3" }`). The build manifest `cram.toml` stays TOML and is
parsed by the **CLI only**, never by the runtime.

- The ref is the **user's** choice; the artifact is channel-agnostic.
- Default `stable` when the file or key is absent.
- `CRAM_CHANNEL` / `CRAM_VERSION` env vars override the file.
- `app channel [<name>]` reads/sets it; `app update --channel <n>` and
  `app update --version <v>` set it before updating.
- Written under `$HOME/<app>/cram.json`; the schema is extensible (future:
  `gc_max_age_days`, `mechanism`, `base` override).

## 3. Update model

Given base `B` and ref `R`:

- `R = channel` → fetch `B/channels/<R>`
- `R = version` → fetch `B/versions/<R>`

Resolution: fetch the URL.

- If the body is a CRAM artifact (contains the `CRAM0001` trailer), use it.
- Otherwise treat the body as a single-line absolute URL and fetch that; use
  the result as the artifact (the Garage pointer case).
- `file://` and bare paths still fetch the artifact directly.

Validation (unchanged): name match, payload fingerprint, every NAR hash, and —
when a public key is pinned — a valid signature. There is **no** version
comparison; the resolved artifact is applied. `app update --skip-signature`
skips authenticity only; fingerprint and NAR hashes are always enforced.

## 4. `.well-known` layout

On `https://<domain>` (served from the app's Push/Garage bucket):

```
/.well-known/cram/versions/<version>   -> <absolute artifact url>   (one line)
/.well-known/cram/channels/<channel>   -> <absolute artifact url>   (one line)
```

A release writes `versions/<v>` and moves `channels/<first entry of channels>`;
a promotion rewrites one `channels/<name>` object. Changing hosting = rewriting
these objects.

## 5. Publishing

- Artifacts go to the **consuming project's own public generic registry**:
  `packages/generic/<app>/<version>/<app>-<os>-<arch>` plus `.sha256`,
  `.sbom.json`, `.notices`, and `<app>.pub`.
- Uploaded **once** per version; channels never get a second copy.
- `linux-amd64` only for v0, but names carry `<os>-<arch>` so a matrix is
  additive.
- Signing: minisign secret from the `sign_key` CI file variable; the public key
  is embedded in the artifact and published as `<app>.pub`.

## 6. CI component

Published from `slopkit/cram` as `slopkit/cram/release@<version>` (the repo is
made a CI/CD Catalog resource and gets a `release:` job on semver tags, like
`slopkit/push`). Jobs:

- **`release`** — on tag `<app>-v<version>`: parses app + version, builds with
  `cram build --config … --app … --sign … --update-url <base>`, uploads to the
  registry, then triggers the website project to write the pointers.
- **`promote`** — manual; requires `CRAM_PROMOTE_APP`, `CRAM_PROMOTE_VERSION`,
  `CRAM_PROMOTE_CHANNEL` (fails if any is missing). Constructs the artifact URL
  from the registry convention and triggers the website project. No build —
  this is also the rollback path.
- **`bump`** — manual; runs `cram bump`, commits `[skip ci]`, tags
  `<app>-v<version>`.

Component inputs: `config` (default `cram.toml`), `cram_ref` (component version
to run), `sign_key` (default from `cram.toml`/`$CRAM_SIGN_KEY`).

### Website integration (implementation in cram, Push agnostic)

The app repo's job knows about Push; Push does not know about cram.

- The cram template checks out the website project (token from `website_token`),
  writes the `public/.well-known/cram/...` pointer files, commits and pushes.
- The push triggers the website project's existing **Push deploy** pipeline
  (or the job triggers it explicitly via the API); that pipeline uploads the
  files to the Garage bucket. The website `deploy.nix` lists the
  `.well-known/cram` directory in `staticPaths`.
- Promotions become auditable commits in the website repo.
- No change to `slopkit/push`.

## 7. Versioning

- Per-app `version` in `cram.toml`; per-app tag `<app>-v<version>`.
- `cram bump` updates one app; the `bump` job commits and tags.
- The tag triggers `release`, which publishes and moves the default channel.

## 8. Runtime changes

- Replace the `curl` subprocess with **`rustls` + `ring` + `webpki-roots`** and
  a minimal hand-rolled HTTP/1.1 `GET` (no HTTP crate): roots compiled in for a
  static musl build, `opt-level = "z"`, TLS1.2+1.3. Measured cost ≈ +0.98 MB
  (runtime ≈3.1 MB → ≈4.1 MB). Follow 3xx manually. Keep `file://` and
  bare-path support.
- `UpdateSpec.base`; `app update [--channel <n>] [--version <v>]
  [--skip-signature]`; `app channel [<name>]`.
- Ref resolution + pointer following as in §3.
- devenv adapter: parse the `env` block from `devenv info` into `manifest.env`
  (fixes the current silent drop).

## 9. Testing

- Unit: `cram.toml` parsing (valid/invalid, mutual exclusion, channel rules);
  `cram bump`; install-settings ref read/write/env override; pointer
  resolution (artifact body vs URL body vs error); `--skip-signature`
  semantics; devenv env parsing.
- Integration: build → publish layout → pointer file contents; promote
  rewrites exactly one pointer; update from a `file://` pointer and from a
  local HTTP server serving a pointer → artifact chain.
- CI: the component's `release`/`promote` jobs against a scratch project.

## Risks / open items

- Cross-project checkout/token scope for the website repo; needs a token with
  write access, and concurrent releases must push atomically (retry on
  non-fast-forward).
- `rustls`/`ring` static-musl build size (+~1 MB) and bundled cert roots.
- A single website project serving several app domains must isolate
  `/.well-known/cram` per domain; v0 assumes one app per domain.
