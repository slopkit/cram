# Cram

[![AI:X, written by AI](https://img.shields.io/badge/AI-EXECUTE-grey?style=flat&logoSize=auto&labelColor=13171f)](https://wito.dev/blog/my-ai-philosophy)

Cram packs a Nix flake output or a devenv environment into one Linux executable that runs on machines without Nix.

[![Cram: a whole environment in one file](https://cram.slopkit.dev/og-image.png)](https://cram.slopkit.dev/)

![cram build packs nixpkgs#hello into one file, which then runs](assets/demo.gif)

## Install

Cram runs on Linux. The machine that builds a file needs Nix; the machine that runs it does not. Cram is itself released as a Cram file:

```console
$ curl -fsSL https://cram.slopkit.dev/install.sh | sh
$ cram --version
cram 0.1.0
```

The script installs the newest stable release to `~/.local/bin/cram` and checks its SHA-256. `cram update` replaces it with a later release.

To build it from source instead:

```console
$ git clone https://github.com/slopkit/cram.git
$ cd cram
$ nix build .#cram
$ export PATH="$PWD/result/bin:$PATH"
```

`result/bin/` holds the static `cram` CLI and its launcher, `cram-runtime`. Keep them in one directory: `cram build` looks for the launcher next to the CLI.

## Pack an app

```console
$ cram build \
    --flake nixpkgs#hello \
    --bin bin/hello \
    --name hello --version 2.12.3 \
    -o hello
built hello 2.12.3 -> hello (5 store paths, 2486 bytes manifest)

$ ./hello
Hello, world!
```

`hello` holds the launcher, a manifest, every store path the program needs, a CycloneDX SBOM and third-party notices. Copy it to another Linux machine and run it there. `cram inspect ./hello` prints the manifest. To pack a devenv project instead, pass `--devenv <dir>` in place of `--flake`.

## Telemetry

The `cram` CLI sends anonymous usage telemetry to [analytics.slopkit.dev](https://analytics.slopkit.dev), one event per command. The first command that sends it prints a notice.

- Collected: an anonymous installation ID, the command name (such as `build` or `release`), exit code, duration, cram version, OS and architecture, and whether it ran in CI.
- Never collected: arguments, paths, file contents, environment variables, tokens or secrets, user identity.

Turn it off with `cram analytics off`, or set `DO_NOT_TRACK=1` or `SLOPKIT_ANALYTICS=off`. `cram analytics` prints the current setting. Apps packed with cram, and the `cram-runtime` launcher inside them, send nothing.

## Documentation

- [Pack your first app](https://cram.slopkit.dev/start/): the walkthrough, including running on hosts without `bwrap` or `proot`.
- [docs/guide.md](docs/guide.md): `cram.toml`, releases and signed updates, CI, the private store, garbage collection, the artifact format and development.

## Status

Pre-alpha. Building, running, signed updates and garbage collection work on Linux; a Windows/WSL launcher is not built yet.

## License

[EUPL-1.2](LICENSE)
