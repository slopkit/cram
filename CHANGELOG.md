# Changelog

All notable changes to this project are documented here. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Fixed

- Fixed an interrupted first run leaving an empty or partial private store path that every later run trusted, so the app started with an empty path bound and failed later with a misleading missing-library error. The next run now re-extracts such a path.

### Security

- Updated the bundled SQLite to 3.54.1, closing the memory disclosure described in RUSTSEC-2026-0459.

[Unreleased]: https://gitlab.techtailors.net/slopkit/cram/-/commits/main
