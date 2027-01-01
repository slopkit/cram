# cram guide

Cram entire environments into a single binary.

`cram` takes a flake output, a binary path, and an optional process manager,
and produces one Linux file that unpacks a Nix-native store into a user-writable
location and runs the app. No Nix is required on the target machine; the runtime
is pure Rust.

## Status

Milestones 1-4 complete: `flake -> manifest -> NAR payload -> polyglot
artifact`, executed against the system store or extracted into a private XDG
store and bound in with `bwrap`/`proot`; ref-graph/TTL GC; signed `update`;
SBOM + notices; GitLab CI.

- [x] Cargo workspace and crates
- [x] Manifest schema
- [x] NAR payload generation (zstd) via Nix at build time
- [x] Polyglot self-extracting container (ELF + appended ZIP + trailer)
- [x] Runtime that reads its own manifest and executes the app
- [x] `build` / `inspect` / `verify`
- [x] Private XDG store extraction + Nix schema v10 store DB (`rusqlite`)
- [x] `bwrap` -> `proot` mechanism ladder with per-path store binds
- [x] Ref-graph/TTL GC with per-app roots + throttled background sweep
- [x] `app update` (in-binary HTTPS, refs/pointers, atomic self-replace)
- [x] SSH signatures + fail-closed verification (`--sign`, `--trusted-key`, `verify --pubkey`)
- [x] CycloneDX SBOM + third-party notices embedded and emitted as sidecars
- [x] Static musl `cram` CLI + launcher (`cargo zigbuild`) for hosts with no Nix
- [x] Bundled static `bwrap`/`proot` embedded and extracted on first run (`nix/mechanisms.nix`)
- [x] Clean-room test: runs in a container with no `/nix/store` (`scripts/clean-room-test.sh`)
- [x] GitLab CI (fmt, clippy, test, gnu CLI + static musl launcher)
- [x] devenv adapter (`cram build --devenv <dir>` resolves the profile)
- [ ] Windows/WSL launcher (milestone 6)

Environment overrides: `CRAM_DATA_HOME`, `CRAM_CHANNEL`, `CRAM_VERSION`,
`CRAM_MECHANISM`, `CRAM_BWRAP`, `CRAM_PROOT`, `CRAM_PRIVATE_STORE`,
`CRAM_SYSTEM_STORE`, `CRAM_UPDATE_URL`, `CRAM_DEBUG`, `CRAM_QUIET`.

The runtime also sets `CRAM_SELF` for the launched app: the absolute path of
the running artifact, so an app can run `$CRAM_SELF update` without being told
where it lives. It is optional (absent on a bare run), and apps that ignore it
behave as before.

## Usage

```console
$ cram build \
    --flake nixpkgs#hello \
    --bin bin/hello \
    --name hello --version 2.12.3 \
    -o hello

$ ./hello
Hello, world!

$ ./hello info          # embedded manifest
$ ./hello notices       # embedded third-party notices
$ ./hello sbom          # embedded CycloneDX SBOM
$ ./hello gc --dry-run  # ref-graph + TTL GC
$ ./hello update        # resolve the tracked ref + replace
$ ./hello channel       # print the tracked ref
$ ./hello channel beta  # track the beta channel
$ cram verify ./hello
$ cram inspect ./hello
```

`build` also accepts `--update-url` (a `file://`, bare path, or `http(s)://`
URL), `--gc-max-age-days`, `--sbom <path>` and `--notices <path>` (sidecar
copies of the always-embedded files). An `http(s)://` URL is the update
**base**: the runtime resolves the tracked ref beneath it. A `file://` URL or
bare path names an artifact directly. On startup an app refreshes its GC root
and, at most once per day, spawns a background sweep of orphaned paths older
than its max age.

`--runtime` selects the launcher ELF the payload is appended to. By default the
tool looks for `cram-runtime` next to the CLI, or
`$CRAM_RUNTIME`.

### devenv

Pack a devenv project's environment instead of a flake. The adapter runs
`devenv info` to find `DEVENV_PROFILE`, realizes it with `devenv shell` if
needed, and hands the profile to the normal packer:

```console
$ cram build --devenv ./my-project --bin bin/mytool \
    --name mytool --version 1.0.0 -o mytool
```

`--flake` and `--devenv` are mutually exclusive.

### cram.toml

A repository build manifest describes every app to package, close to the devenv
environments. `cram.toml` is parsed by the **CLI only**; the runtime never reads
it.

```toml
[project]
sign_key      = "CRAM_SIGN_KEY"        # env var naming the signing key file, see Signing
# trusted_keys  = ["ssh-ed25519 AAAA…"] # more keys that updates may be signed with
website       = "slopkit/rig-website"  # GitLab project owning the app domain
website_token = "CRAM_WEBSITE_TOKEN"   # env var holding a token with write access to `website`
# website_optional = true              # this app has no update domain on purpose
# website_root  = "public"             # web root inside `website` (CRAM_WEBSITE_ROOT); default "."

[release]                              # optional; every key has an env override
# target = "gitlab"                    # or "pile", "local-dir"  (CRAM_RELEASE_TARGET)
# dir    = ".cram/release"             # local-dir web root      (CRAM_RELEASE_DIR)
# url    = "http://127.0.0.1:8080"     # local-dir served at     (CRAM_RELEASE_URL)

[[app]]
name     = "rig-runtime"
version  = "1.2.3"                     # per-app version (source of truth)
domain   = "rig-runtime.slopkit.dev"   # one domain per app
# update_url = "https://…"             # the whole update address, see Releasing from Pile
channels = ["stable", "beta"]          # channels this app maintains
devenv   = "."                         # path to a devenv project
bin      = "bin/rig-runtime"           # executable relative to the profile

# optional keys
# flake            = "nixpkgs#hello"   # alternative to `devenv`
# process_manager  = ["devenv", "up"]
# gc_max_age_days  = 30
# version_files    = ["Cargo.lock", "crates/*/Cargo.toml", "packages/app/package.json"]
# relocatable      = true              # static `bin` only: run it without bwrap/proot
```

`[[app]]` entries are independent; `devenv` and `flake` are mutually exclusive
(mirrors `cram build`). `channels` MUST contain at least `stable`, and its first
entry is the release channel a plain release moves. `domain` is the app's update
host: the embedded update URL is the **base**
`https://<domain>/.well-known/cram`, or `update_url` when that is set, and resolving the ref (a channel or an exact
version) is the runtime's job, so one artifact can be promoted across channels
without rebuilding.

```console
$ cram build --config cram.toml            # build every app
$ cram build --config cram.toml --app hello
$ cram bump hello patch                     # 1.2.3 -> 1.2.4
```

`cram bump <app> <major|minor|patch>` rewrites that app's `version` in place and
prints the new version. The install's tracked update ref lives separately, in
`$HOME/<app>/cram.json` (see [Update refs](#update-refs)).

#### Running without a sandbox: `relocatable`

By default the runtime makes the payload appear at `/nix/store`, through
`bwrap`, or `proot` where user namespaces are unavailable. Everything the app
starts inherits that. Under `proot` that includes its ptrace tracer, which breaks
an app that traces its own children (a debugger, or jetlag's `run`).

`relocatable = true` runs `bin` from wherever its store path really is (the
system `/nix/store` copy, or the private store copy) with no mechanism at all.
It suits a static executable whose store references are optional data, such as
a `CGO_ENABLED=0` Go binary whose zoneinfo and MIME lookups fall back to the
host's files. `cram build` refuses it for a script or a dynamically linked ELF,
since their interpreter and libraries are store paths. Soft references cannot be
told apart from hard ones, so whether the app works without them is the
author's call. `services` still runs under a mechanism.

Such an app never starts `bwrap` or `proot`, so `cram build` leaves both out of
its artifact, which is then 0.53 MB smaller. An app that also has a
`process_manager` keeps them, for `services`.

#### Keeping other files in step: `version_files`

A product usually states its version in more places than `cram.toml`: crate
manifests, `Cargo.lock`, `package.json`, a Nix expression. List them per app and
`cram bump` rewrites them together with `cram.toml`:

```toml
[[app]]
name = "hunt"
version = "0.1.0"
# ...
version_files = [
  "Cargo.lock",
  "crates/*/Cargo.toml",          # globs: `*`, `?` and `**`
  "packages/hunt/package.json",
  "packages/hunt/package-lock.json",
  "nix/package.nix",
]
```

Entries are paths or globs relative to the directory holding `cram.toml`. A
literal path that is not a file, and a glob that matches nothing, are errors. `**`
does not descend into hidden directories, `node_modules` or `target`, and
`cram.toml` itself is skipped if a glob catches it. How a file is rewritten
depends on its name:

| File | What changes |
| --- | --- |
| `Cargo.lock` | `version = "<old>"` of `[[package]]` entries with **no `source`** (workspace and path packages), and the `"name <old>"` references to them. Registry packages that share the version are never touched. |
| `package-lock.json`, `npm-shrinkwrap.json` | The top-level `"version"`, `packages[""]`, and `packages` entries outside `node_modules/` whose version is `<old>`. Every other byte is preserved. |
| anything else | `<old>` where it is a whole quoted string (`"0.1.0"` or `'0.1.0'`) on a line that contains `version` in any case: `Cargo.toml` (`version = "…"` and `{ path = …, version = "…" }`), `package.json`, `version = "…";` in Nix, `pyproject.toml`. |

The bump is all or nothing: every rewrite is computed first, and if any file does
not carry the current version, `cram bump` lists each offender and writes nothing.
Files are then staged and renamed into place, keeping their permissions.

`cram version check [--config cram.toml] <app> [--expect <version>]` verifies that
`cram.toml` and every `version_files` entry carry the app's version, and, with
`--expect`, that it equals the given version. `--expect` takes a bare `1.2.3`,
`v1.2.3` or `<app>-v1.2.3`, so `--expect "$CI_COMMIT_TAG"` works as is. Each file
that disagrees is printed and the exit status is non-zero, so a product needs no
hand-written version-check job. The check looks for the version, not for stale
copies of an older one, so run `cargo metadata --locked` (or your build) as well
if a path dependency's `version` could lag.

```console
$ cram bump hunt minor
hunt 0.1.0 -> 0.2.0
updated cram.toml and 7 version file(s)
$ cram version check hunt --expect hunt-v0.2.0
ok: hunt 0.2.0
```

### Releasing

`cram release` builds an app (or takes `--artifact`), publishes it to a
**target**, and points the version and channel pointers at it. `cram promote`
moves a channel to an already released version without rebuilding.

```console
$ cram release --app pot                                   # CI: gitlab target
$ cram release --app pot --target local-dir --dir .cram/release --channel dev
$ cram release --app pot --dry-run                         # print the plan only
$ cram promote --app pot --version 0.5.0 --channel beta
```

- **`gitlab`** (default). Uploads `<app>-linux-amd64` to the project's generic
  package registry (`CI_API_V4_URL`, `CI_PROJECT_ID`, `CI_JOB_TOKEN` or
  `CRAM_GITLAB_TOKEN`) and commits `.well-known/cram/versions/<version>` and
  `.well-known/cram/channels/<channel>` into the website project: `website` in
  `[project]` or `CRAM_WEBSITE_PROJECT`, with the token named by
  `website_token` or in `CRAM_WEBSITE_TOKEN`. The pointers land below
  `website_root` (`CRAM_WEBSITE_ROOT`), the directory the site serves as its web
  root: `.` by default, `public` for a site built with Astro. It shells out to
  `curl` and `git`.
  With no website project, the release exits 42 ("published, but no channel
  moved") unless `website_optional` / `CRAM_WEBSITE_OPTIONAL=true`.
- **`pile`**. Uploads `<app>-linux-amd64` and its signature as a file package to
  [Pile](https://gitlab.techtailors.net/slopkit/pile) and moves the channel, see
  [Releasing from Pile](#releasing-from-pile).
- **`local-dir`**. Mirrors the same layout into a directory that stands in for
  the update domain's web root, plus `artifacts/<app>/<version>/`. With a
  `url`, pointers are URL pointers like production; without one they hold the
  artifact itself, which the runtime also accepts.

The version defaults to `--version`, then the tag in `CI_COMMIT_TAG`
(`<app>-v<version>`, `v<version>` or a bare `<version>`), then the artifact's, then `cram.toml`'s. The built artifact is
always stamped with the released version, and a prebuilt `--artifact` whose
name or version disagrees is refused.

#### Releasing from CI

The `slopkit/cram/release` component runs the whole flow. With `push_token` set
to a CI variable that can push to the project, run a pipeline on the default
branch with `CRAM_BUMP_PART=minor` (or `major`, `patch`): the manual `cram:bump`
job runs `cram bump`, commits `cram.toml` and every `version_files` entry,
tags the commit and pushes both. The tag pipeline's `cram:release` job then runs
`cram version check --expect "$CI_COMMIT_TAG"` and fails on drift before it builds
anything.

```yaml
include:
  - component: $CI_SERVER_FQDN/slopkit/cram/release@main
    inputs:
      app: hunt
      push_token: HUNT_PUSH_TOKEN
      tag_format: "{version}"        # bare 0.2.0 tags; default "{app}-v{version}"
```

`tag_format` is the tag `cram:bump` pushes, with `{app}` and `{version}`
substituted (it must contain `{version}`). `cram:release` accepts any of
`<app>-vX.Y.Z`, `vX.Y.Z` and `X.Y.Z`, whatever the format.

Optional jobs, off by default:

```yaml
    inputs:
      app: hunt
      gitlab_release: true             # cram:gitlab-release links the binary
      release_description: |          # \` keeps a backtick literal
        The \`hunt\` CLI, version $CI_COMMIT_TAG.
      npm_package: packages/hunt       # cram:npm-publish, the SDK next to the app
      git_job_token: true              # fetch private projects with the job token
```

- `cram:gitlab-release` creates the GitLab Release for the tag after
  `cram:release` (and `cram:npm-publish`, when there is one), with a link to
  the uploaded binary. `cram:release` hands it `CRAM_RELEASE_VERSION`,
  `CRAM_RELEASE_ARTIFACT` and `CRAM_RELEASE_PACKAGE_URL` as a dotenv report, which the
  description may use. Escape backticks: the runner passes it through a shell.
- `cram:npm-publish` publishes the package in `npm_package` to the project's
  npm registry, installing it first when it has a `package-lock.json`. A
  version that is already published is skipped, so a re-run tag passes.
- `cram:website-version` runs after every release with a `website_project`. It
  reads the pages in the website's sitemap and turns orange when one still names
  an older version of the app, with the pages in its log. It does not stop the
  release: a page can name the new version only once the release is out. Update
  the site, then run the job again. It reads `https://<domain>`; for a website
  elsewhere, or a second one, set `website_url`, and `website_name` when the site
  calls the app something else:

  ```yaml
      website_url: https://hunt.example.com https://docs.example.com
      website_name: Hunt
  ```
- `git_job_token` lets the build fetch flake inputs from private projects on
  the same GitLab.

Every job clones slopkit/cram at `cram_ref` and runs the scripts in
`templates/release/scripts/` from that checkout, so the scripts and the CLI
they drive come from one commit. A project job that needs the CLI itself runs
`- !reference [.cram:fetch-tool, script]`, which exports `CRAM`, `RUNTIME`,
`CRAM_BWRAP` and `CRAM_PROOT`.

#### Releasing from Pile

In Pile an app is a file package with the app's name. A version is fixed for
ever, a channel is a tag on the package, and Pile answers installed copies
itself. No website project and no pointer files are needed.

```toml
[release]
target = "pile"

[[app]]
name       = "hunt"
update_url = "https://pile.example.com/pkg/acme/files/hunt/.well-known/cram"
# ...
```

`update_url` is `<Pile>/pkg/<organisation>/files/<app>/.well-known/cram`. It takes
the place of `domain`.

The target reads `PILE_URL`, `PILE_ORG` and `PILE_TOKEN` (or a file named by
`PILE_TOKEN_FILE`), which every step in Pile has. By hand, use a token that was made
with `release`, and set `PILE_REPO` to the repository for the first release. The
token is only sent to `PILE_URL`, and without HTTPS only to this computer or
inside of a Check.

```console
$ cram release --app hunt --target pile
$ cram promote --app hunt --version 0.5.0 --channel beta --target pile
```

- Installed copies ask without a token, so the package has to be public. A new
  one is not: the first release ends with exit code 42 and says so. An admin makes
  it public in Pile. Then release again; the same file twice is no error.
- A release in Pile comes from a protected branch or tag, or from a token that
  may release. Pile refuses another file under a version that is out.
- Every upload is tried again when the server is away, for up to a minute.

**In a Workflow.** Pile's Workflows are written for
[Crank](https://code.slopkit.dev/slopkit/crank), and [crank/](../crank) has the
release as a step, published as `@slopkit/cram`:

```ts
// .pile/main.ts
import { on } from "@slopkit/crank";
import { tag } from "@slopkit/crank/pile";
import { release } from "@slopkit/cram";
import { secrets } from "./org.ts";

export const publish = on(tag("v*")).step({
  release: release({ app: "hunt", url: "https://hunt.slopkit.dev", cram: "0.3.0" }, { use: { key: secrets.CRAM_RELEASE_KEY } }),
});
```

```toml
# .pile/settings.toml
[rules]
protected = ["v*"]
```

`cram` is the tag of cram that builds the app. The step runs on the tag, compares
it with every `version_files` entry, builds, signs with `key` and releases. It
needs a Machine that builds with Nix, and the repository `cram` in the same
Organisation. Declare the secret in `secretspec.toml` for the profile
`production`; its value is the key itself, an SSH private key or an armored gpg
secret key without a passphrase, not a file. Make the tag in Pile, on a commit of
`main`: `pile repo tag v0.5.0`. Pushing a protected tag with git is refused. There
is no `cram:bump`: run `cram bump` in a Thread and land it.

#### Moving an app from its domain to Pile

Copies that people have installed ask the address they were built with, and
nothing but an update can change that. So the move is one release that is
published in both places and asks the new one:

1. Import the older versions into Pile, if people may still go back to them, and
   make the package public.
2. Set `update_url` in `cram.toml`. Keep `domain` and `[project] website`. Bump
   the version.
3. Release it in Pile, and keep the file and its signature:

   ```console
   $ cram release --app hunt --target pile -o hunt-linux-amd64
   ```

4. Release that same file on the old address. It is signed with the same key as
   always, which is why old copies take it:

   ```console
   $ cram release --app hunt --target gitlab --artifact hunt-linux-amd64
   ```

   Outside of GitLab CI this needs `CI_API_V4_URL`, `CI_PROJECT_ID`,
   `CI_SERVER_HOST`, `CRAM_GITLAB_TOKEN` and the website token.
5. Set `[release] target = "pile"`. This was the last release on the old address.

In step 4 cram asks the new address first, as an installed copy would: without a
token, with the signature checked. It refuses to go on unless Pile has this very
file under this version and a release on the channel. A copy that moved to an
address without an answer could not be reached again.

Leave the old address as it is, with the pointers of the last release and the
file in GitLab's registry. A copy that wakes up a year later updates to that
release first and to the newest one with the next `update`. Each channel moves on
its own: release or promote the last version to `beta` as well, first in Pile.
To take the move back before copies were moved, promote an older version on the
old address. Copies that did move only follow Pile.

### Local development loop

`cram dev` is `cram release --target local-dir` on every change, plus a local
server and a PATH shim, so an app built from your working tree is what runs in
your shell, with the real release and `update` path underneath.

```console
$ cram dev                      # inside the project that has cram.toml
$ cram dev --once               # build and release once, no watching or server
$ export PATH="$CRAM_DEV_HOME/bin:$PATH"
$ pot --version                 # the latest local build
```

- It watches git-tracked files (polled, debounced, one build at a time; edits
  made during a build coalesce into one follow-up) and releases
  `<version>-dev.N` to the `dev` channel, signed with a development key that
  is created on first use. The last 5 versions are kept (`CRAM_DEV_KEEP`).
  Dev builds use the host's `bwrap`/`proot`; `--bwrap`/`--proot` or
  `CRAM_DEV_BWRAP`/`CRAM_DEV_PROOT` embed them.
- State is under `$CRAM_DEV_HOME` (default `$XDG_DATA_HOME/cram/dev/<hash of
  the project path>`, so checkouts never collide): `bin/<app>` shims,
  `keys/`, and per app `target/` (the served release target), `current`,
  `build.log`, `status.json`.
- The `bin/<app>` shim runs the latest build with `CRAM_CHANNEL=dev` and
  `CRAM_UPDATE_URL` pointing at the local server, so `<app> update` exercises
  the production update path against the local release. Until a build has been
  attempted there is no shim, so PATH falls through to an installed release.
- A failed build unpublishes the `dev` channel and leaves the shim failing
  loudly with the log path, instead of running a stale build. `status.json`
  holds `state` (`building`, `ok`, `failed`), the version and the error.
- `cram serve <dir>` serves any `local-dir` target over HTTP on loopback.
  The target also keeps `release.json` (version, artifact, sha256, url) for
  installer scripts.

In a devenv project, import `nix/devenv-module.nix` (also
`devenvModules.default`): it runs `cram dev` as the `cram-dev` process, sets
`CRAM_DEV_HOME` under the devenv state, and prepends its `bin` to PATH. Importing
it is the opt-in; `cram.dev.enable = false` turns it off, and `cram.dev.root` is
the checkout to watch when the devenv root is not the project (a stack).

### Signing

Cram signs with SSH keys, through `ssh-keygen` (OpenSSH). The
key must be Ed25519:

```console
$ ssh-keygen -t ed25519 -N "" -C releases -f release_key
$ cram build --flake nixpkgs#hello --bin bin/hello \
    --name hello --version 1.0.0 --sign release_key \
    --update-url https://example.com/hello -o hello
$ ls hello*
hello  hello.sig
$ cram verify ./hello --pubkey release_key.pub
```

`hello.sig` is the signature of the whole file: launcher, manifest, payload and
bundled mechanisms. Publish it next to the app; `cram release` does. The app pins
the public key, and its `update` fetches `<artifact URL>.sig` and refuses an
update whose signature is missing or made with another key. Anyone can check a
download without Cram:

```console
$ echo "releases $(cat release_key.pub)" > allowed_signers
$ ssh-keygen -Y verify -f allowed_signers -I releases -n cram-release -s hello.sig < hello
```

The signature says who made a release, not that it is the newest one: a server
can still offer an older signed release.

Apart from the signature, each embedded NAR is checked against its manifest hash
on extraction, on `verify`, and before `update`. Unpacking a NAR also refuses
entries that would land outside its destination, so a payload cannot write
through a symlink planted earlier in the same archive.

**In CI**, `sign_key` names a protected file variable with the private key. It may
also hold a gpg key (`gpg --armor --export-secret-keys`), so that one key signs
your apps and an apt repository. Make it with the `auth` usage, or SSH cannot use
it:

```console
$ gpg --quick-generate-key "Example releases" ed25519/cert,sign,auth - never
$ gpg --export-ssh-key "Example releases" > release_key.pub
```

On your own machine, `--sign` also takes a public key file whose private half is
in the running ssh-agent (or gpg-agent).

**Changing the key.** An installed app accepts only the keys it was built with, so
release once with the old key and the new one listed as trusted, then switch:

```toml
[project]
trusted_keys = ["ssh-ed25519 AAAA…"]
```

Without a `cram.toml`, pass `--trusted-key`. People who skip that release have to
reinstall, and so does everyone if you lose the only key: keep a copy of it. `cram
release` refuses to publish an unsigned app when `trusted_keys` is set, and any app
whose signature does not match its own keys.

#### Update refs

An installed app tracks which update it follows in `$HOME/<app>/cram.json`:

```json
{ "channel": "stable" }
```

or an exact version:

```json
{ "version": "1.2.3" }
```

`CRAM_CHANNEL` and `CRAM_VERSION` override the file at load time; a version
wins over a channel, and a missing file means the `stable` channel.
`CRAM_UPDATE_URL` replaces the base below at run time, so the exact artifact
that ships to production can be pointed at a local release target; the pinned
signing key still applies. An update whose fingerprint equals the running
artifact's is a no-op. The artifact
embeds the **base** `https://<domain>/.well-known/cram`. `app update` resolves
the tracked ref beneath that base, fetching `<base>/channels/<name>` or
`<base>/versions/<version>`. When the response is not itself an artifact, its
trimmed body is treated as a one-line URL pointer to the real artifact and
followed once. The runtime speaks HTTPS itself (reqwest on rustls); there is
no `curl` dependency, and the static runtime is ~3.8 MB. It trusts the host's
CA store, not a bundled one: on Linux that is the system CA bundle
(`ca-certificates`, or `SSL_CERT_FILE`/`SSL_CERT_DIR`), which every desktop
distribution ships. On a host without one, `update` fails with "No CA
certificates were loaded from the system".

```console
$ ./hello channel            # print the tracked ref (channel or version)
$ ./hello channel beta       # pin the beta channel
$ ./hello update             # update to the tracked ref
$ ./hello update --channel beta
$ ./hello update --version 1.2.3
$ ./hello update --skip-signature
```

`--channel`/`--version` select and persist a ref before updating; each clears
the other, so the last one wins. `--skip-signature` skips only the
signature check; the fingerprint and every NAR hash are still verified.

### SBOM and notices

Every artifact embeds `sbom.cdx.json` (CycloneDX 1.5) and
`THIRD_PARTY_NOTICES`, generated from the closure. Follow the
[link-to-original-sources policy](../README.md): licenses and source are resolved
upstream from each store path.

### Static binaries and bundled mechanisms

For the app to start on a host with no Nix store, the launcher must be static.
`cargo zigbuild` builds static musl `cram` (the CLI) and `cram-runtime` (the
launcher), both runnable on any Linux. In the devenv shell this is the
`build-static` command; elsewhere install
[`cargo-zigbuild`](https://github.com/rust-cross/cargo-zigbuild) (`pip install
cargo-zigbuild` also installs `zig`):

```console
$ build-static          # devenv shell; equivalent to:
$ cargo zigbuild --release --locked --target x86_64-unknown-linux-musl \
    -p cram-cli -p cram-runtime
# -> target/x86_64-unknown-linux-musl/release/{cram,cram-runtime}  (statically linked)
```

`zig` is used only as the C compiler/linker, so the `rusqlite`/`zstd` C
dependencies cross-compile without a `musl-gcc` toolchain.

The `dist` devenv command runs `build-static` and packages `dist/` for local
use; it needs `zig`.

The repository is also a Nix flake, and that is what CI and consumers use. The
flake builds the launcher apart from the CLI: with the `launcher` profile of
`Cargo.toml` (a panic ends it without unwinding), with packed relocations and
without unwind tables in its C code, 479,152 bytes less than without. The
launcher of `build-static` has none of that and works the same.
`nix build .#cram` builds the static musl `cram` and `cram-runtime`, `.#bwrap` /
`.#proot` the mechanisms, and `.#default` bundles all four. CI does a single
`nix build .#default`, then exports `dist/` (`cram`, `cram-runtime`, `bwrap`,
`proot`, `SHA256SUMS`, `cram-linux-x86_64.tar.gz`) and caches the store paths in
the SlopKit Attic cache. So a consumer can either `nix build` the flake
(substituting from Attic) or download the binaries directly from the package
registry:

```console
$ nix build .#cram           # or: import the flake and let Attic substitute
$ curl -LO https://gitlab.techtailors.net/slopkit/cram/-/packages/generic/cram/latest/cram
```

On the default branch the binaries are published under both the commit SHA and
`latest`; a tag publishes under its version.

#### Building or installing an app through Nix

Every `cram.toml` app points at a flake output (for example `flake = ".#gawk"`),
and that output is an ordinary Nix package. Add the SlopKit Attic cache so Nix
substitutes it instead of compiling:

```ini
# nix.conf
substituters = https://cache.nixos.org https://cache.slopkit.dev/slopkit
trusted-public-keys = cache.nixos.org-1:6NCHdD59X431o0gWypbMrAURkbJ16ZPMQFGspcDShjY= slopkit:dfZ4b/kTj11uHKYX9P0rESOJe7xUdfWnwP/Kw9Jnvm4=
```

The `slopkit/cram/release` component caches that output on the default branch
(`cram:cache`), so a tag release, or any Nix user, builds or installs the app
without recompiling it:

```console
$ nix build \
    --option substituters https://cache.slopkit.dev/slopkit \
    --option trusted-public-keys slopkit:dfZ4b/kTj11uHKYX9P0rESOJe7xUdfWnwP/Kw9Jnvm4= \
    "git+https://gitlab.techtailors.net/slopkit/gawk#gawk"

$ nix profile install "git+https://gitlab.techtailors.net/slopkit/gawk#gawk"
```

That is the same store closure `cram build` embeds, so the app runs identically
whether installed through Nix or run from the cram artifact. Cram itself is
consumed the same way with `#cram`.

The artifact also embeds static `bwrap` and `proot` so it works where neither is
installed, unless the app is
[`relocatable`](#running-without-a-sandbox-relocatable) and has no process
manager. Build them with `nix-build nix/mechanisms.nix -A bwrap|proot` (or
`nix build .#bwrap .#proot`), then:

```console
$ cram build --flake nixpkgs#hello --bin bin/hello --name hello --version 1.0.0 \
    --runtime target/x86_64-unknown-linux-musl/release/cram-runtime \
    --bwrap /tmp/result-bwrap/bin/bwrap --proot /tmp/result-proot/bin/proot \
    -o hello
```

The artifact holds them zstd-compressed, as `mechanism/bwrap.zst` and
`mechanism/proot.zst`: 0.53 MB together. A launcher from cram 0.2.0 or older
reads only the uncompressed `mechanism/bwrap` and `mechanism/proot`, so for
such a `--runtime` `cram build` stores them that way and says so. Every
launcher since reads both forms.

On first run the launcher extracts these to `$XDG_DATA_HOME/cram/bin` and
prefers an existing system binary, then the bundled one. A binary that does not
match the checksum stored with it is an error, and is not installed. A newer
artifact replaces an older extraction, so a bundled mechanism upgrade takes
effect. The mechanism ladder is `bwrap` (unprivileged user namespaces) then
`proot` (pure userspace); `direct` runs the app without a sandbox when no bind
is needed.

`bwrap` gets a tmpfs overlay over the system `/nix/store` when one exists, so
the per-path store binds can create their mount points in a store that is
root-owned. The probe uses the same layout: a host that refuses the overlay
falls back to `proot` instead of failing on the first bind.

Under either of them the launcher stays as the app's parent. It passes on
`SIGHUP`, `SIGINT`, `SIGQUIT`, `SIGTERM`, `SIGUSR1` and `SIGUSR2`, and exits with
the app's exit code. `SIGKILL` cannot be passed on: it ends the launcher, and the
app runs on. With `direct` the app replaces the launcher and gets every signal
itself.

The bundled `proot` is 5.5.0 on x86_64, from upstream's static release, because
5.4.0 corrupts memory in multithreaded programs (`cargo`, `lld`) under the
ptrace fallback. aarch64 keeps the 5.4.0 Alpine apk until upstream publishes an
aarch64 static build. Both mechanisms are built without symbols; upstream's
`proot` release also carries debug info, which `nix/mechanisms.nix` strips.

### Clean-room test

`scripts/clean-room-test.sh` packs `hello` with the static launcher and bundled
mechanisms, then runs it in an Alpine container that has **no `/nix/store`** and
no bwrap/proot, asserting the private store extraction + proot bind path works.

### CI

`.gitlab-ci.yml` runs the full check (`cargo fmt`, `clippy -D warnings`, `test`)
through devenv, then builds the flake's `default` suite with a single `nix
build`. On the default branch and on tags it also publishes the binaries to the
`cram` package registry and pushes the suite's store paths to the SlopKit Attic
cache, so consumers substitute instead of compiling.

Cram is also released as a Cram file, by its own release component:
`.gitlab-ci.yml` includes `templates/release/template.yml` from this checkout
for the app `cram` in `cram.toml` (`.#cram`, relocatable). Releasing is the
same as for any product: run a pipeline on `main` with `CRAM_BUMP_PART`, play
`cram:bump`, and it bumps `cram.toml`, `Cargo.toml`, `Cargo.lock` and
`flake.nix`, then pushes a bare `X.Y.Z` tag. That tag publishes the CI/CD
Catalog component, and its `cram:release` job, built from the tag
(`cram_ref: $CI_COMMIT_REF_NAME`), uploads `cram/<version>/cram-linux-amd64` and
commits the pointers to `public/.well-known/cram/` in `slopkit/cram-website`.
`https://cram.slopkit.dev/install.sh` installs from them. The jobs need
`CRAM_WEBSITE_TOKEN` (write access to `slopkit/cram-website`) and
`CRAM_PUSH_TOKEN` (write access to this project) as CI/CD variables.

The check job compiles through [mr boxington](https://mr-boxington.jdx.dev/)
(`mbx`), which restores compiler outputs from the shared cache server on omega
(`https://mbx-cache.techtailors.net`, namespace `slopkit/cram`). The client is
upstream's flake, pinned at `v1.30.0` in `devenv.yaml` and `devenv.lock` and
built from source once per store, so `check` runs the same `mbx` locally; the
`nix build` is not wrapped, since crane compiles inside the Nix sandbox and its
paths are already in Attic.

### Private store

On a host without a system `/nix/store`, the launcher extracts the closure into
`$XDG_DATA_HOME/cram/store` and registers every path in
`$XDG_DATA_HOME/cram/var/nix/db/db.sqlite`. A path counts as complete only once
the store DB registers it with its manifest hash. An interrupted first run can
leave an empty or partial directory behind, so the next run unpacks that path
again, into a temporary directory beside the target which it then renames into
place, instead of binding an empty path into the app.

On a host **with** a system store, the launcher binds the missing payload paths
into it one by one and leaves the app free to use the host store. That is the
normal case for a single packed application.

An app that carries Nix itself needs more: devenv links `libnix` and opens the
store in process, so it must be able to write. When there is no system store
(no `/nix/store`), the launcher instead binds the **whole** private store at
`/nix/store` and its state at `/nix/var/nix`, and sets `NIX_REMOTE=local`,
`sandbox = false`, an empty `build-users-group`, `NIX_LOG_DIR`, and
`NIX_SSL_CERT_FILE` from the host's certificate bundle. Build logs go to
`$XDG_DATA_HOME/cram/var/log/nix`, because the default `/nix/var/log/nix` sits
outside both binds. Cram does not overwrite a `NIX_SSL_CERT_FILE` the host
already sets, and appends any existing `NIX_CONFIG` after its own settings.
The embedded Nix then evaluates and builds into the private store like a
single-user installation. `bwrap` cannot mount a `/nix/store` that does not
exist, so this mode uses `proot` on such a host.

`CRAM_PRIVATE_STORE=1` forces this mode and `CRAM_SYSTEM_STORE=1` forces the
per-path system mode, for testing or for hosts with an unusual layout. In
private mode the launcher's background GC stays off: Nix builds paths that
cram's roots do not cover, and the sweep would eventually delete a live
environment.

### GC

Each installed app records its closure in `$XDG_DATA_HOME/cram/roots/
<name>.roots`. `app gc` marks every registered app's transitive references live
and deletes only unreachable paths older than the app's `--gc-max-age-days`.

In private-store mode a manual `app gc` still has the same hazard: it plans
from the same roots, which do not list the paths an embedded Nix builds, so it
treats them as unreachable and deletes them once they pass
`--gc-max-age-days`. Only the launcher's background sweep is disabled.

## Artifact format

```
[ launcher ELF ][ ZIP archive ][ zip_len: u64 LE ][ "CRAM0001" ]
```

Trailing bytes after an ELF are ignored by the loader, so the file is both
directly executable and read as an archive. The ZIP contains `manifest.json`,
one zstd-compressed NAR per store path (`payload/<store path>.nar.zst`),
`sbom.cdx.json`, `THIRD_PARTY_NOTICES`, and `mechanism/bwrap.zst` and
`mechanism/proot.zst` for an app that can run under one.

## Workspace

```
crates/core              manifest, NAR payload, container, packer
crates/runtime           self-reading launcher binary
crates/cli               cram CLI
crates/adapter-devenv    devenv -> flake adapter (stub)
crates/windows-launcher  WSL launcher (stub)
```

## Development

The workspace pins its toolchain in `rust-toolchain.toml` (including the
`x86_64-unknown-linux-musl` target used by `build-static`).

`Cargo.toml` sets `rust-version = "1.99"` while `rust-toolchain.toml` pins
1.99.1, and the gap is deliberate. The protector's clippy adapter
(`backends.clippy` in `.protector/stack.nix`) still runs rustc 1.99.0. Cargo
refuses a crate whose `rust-version` is newer than its compiler, so raising the
minimum to 1.99.1 needs a newer clippy adapter first. The `rust-overlay` pin in
`devenv.lock` must know the pinned release too, or `devenv shell` stops with
`Stable 1.99.1 is not available`; `devenv update rust-overlay` moves the lock.

A [devenv](https://devenv.sh) shell provides the toolchain, cargo-zigbuild, and
the pinned `mbx` client:

```console
$ devenv shell          # or: direnv allow
$ check                 # cargo fmt, clippy -D warnings, test
$ cargo test
$ build-static          # static musl binaries
```

`check` runs clippy and the tests through `mbx`, the same client CI uses, so a
dependency another checkout or job already compiled is restored instead of
rebuilt. `mbx` only contacts the shared cache when `MBX_REMOTE_URL`,
`MBX_REMOTE_NAMESPACE`, and `MBX_REMOTE_TOKEN` are set. CI takes the token from
a masked variable and sets the URL and namespace itself in `.gitlab-ci.yml`; a
shell without them builds with a local cache instead.

### Protector

Policy lives in `.protector/stack.nix`: it pins the `slopkit/protector-rules`
`rust`, `nix`, and `gitlab` packs, the backend adapters, and the
`slopkit/protector` CLI. The `gitlab` pack runs `shellcheck` and `gitlab-ci`
against `.gitlab-ci.yml`. `devenv.yaml` imports the generated `./.protector`,
whose `protector` wrapper resolves the pinned CLI, adapters, and engines from
the Attic cache (nothing is built locally). `.gitlab-ci.yml` includes the
`slopkit/protector/check` component, which runs the same gate in CI; its `check`
job writes a temporary `gitconfig` from `CI_JOB_TOKEN` so Nix can fetch the
bundle flakes.

`.protector/expect.nix` records findings we have not fixed yet, and it is empty:
the gate on the default branch reports nothing unexpected. When we accept a
finding instead of fixing it, `protector check --write-expect` records it, and
the commit message says why.

```console
$ protector check --gate local        # enforce the stack; overlaps are waived
$ protector check --write-expect      # re-record the baseline after a fix
$ protector sync                      # regenerate .protector/ after editing the stack
```

Without devenv, install `cargo-zigbuild` yourself. If your default toolchain is
a broken `nightly`, run Cargo through rustup:

```console
$ rustup run stable cargo test
```
