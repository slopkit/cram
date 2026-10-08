# SPEC: expose the running artifact path to the app

## Problem Statement

A cram artifact runs an app by exec'ing the binary from the private store. Once
that exec happens, the app has no way to find its own artifact. `current_exe()`
points into the store, not at the self-extracting file, and the runtime sets no
environment variable for the outer path (`crates/runtime/src/main.rs:build_env`).
So an app that wants to update itself, by running `<artifact> update`, must be
told the artifact path out of band. In practice that means a deploy-supplied
variable, which couples the deployment to the app's update mechanism and breaks
when someone runs the artifact by hand. gawk needs exactly this today, and
carries a `GAWK_LAUNCHER` variable only because cram does not provide the path.

## Solution

The runtime sets `CRAM_SELF` to the absolute path of the running artifact before
it execs the app. An app updates itself with `$CRAM_SELF update`, with no
deploy-supplied path and no guessing. Existing apps that ignore the variable are
unaffected.

## Delivery shape

- Size: tiny
- Shape: single-task
- Rationale: one environment variable, set in one place, proven by one test.

## User Stories

1. As an app author, I want the artifact path in my environment, so that my app
   can run its own `update` without a deployment-supplied variable.
2. As an operator, I want to trigger an update from inside a running app, so
   that I can move to a new release without a redeploy.
3. As a maintainer, I want one documented variable name for this, so that apps
   do not each invent a different one.

## Implementation Decisions

- New environment variable `CRAM_SELF`. Its value is the absolute path of the
  artifact the user invoked, resolved at runtime start.
- The runtime sets it in `build_env` (`crates/runtime/src/main.rs`), so every
  exec'd app inherits it. `exec` does not currently receive the self path, so
  thread it through from `run`, where `current_exe()` is already read.
- The value is `std::env::current_exe()`. On Linux this resolves symlinks, so a
  symlink to the artifact yields the real file, which is the file `update`
  replaces.
- The variable is set only when the runtime launches an app. A bare binary run
  without cram has no `CRAM_SELF`, and apps must treat it as optional.
- Document the variable in the README environment list.

## Testing Decisions

Good tests assert the environment an app actually receives, not the code that
builds it. `build_env` has no unit test yet; the runtime's tests cover
`parse_update_args` and friends. The clean-room artifact run in
`scripts/clean-room-test.sh` is the prior art for an end-to-end proof.

- Unit: a new `build_env` test asserts `CRAM_SELF` equals the self path it is
  given.
- End to end: extend `scripts/clean-room-test.sh` to pack an env-printing binary
  (the container runs the artifact as `/hello`), and assert its output contains
  `CRAM_SELF=/hello`.

## Out of Scope

- Honoring `XDG_CONFIG_HOME` for the install settings file.
- Structured output from `update` (the runtime still prints to stderr).
- A cram library or API for self-update; the artifact's own CLI is the
  interface.

## Further Notes

This is the one cram change gawk's self-update design depends on. With
`CRAM_SELF`, gawk drops its `GAWK_LAUNCHER` variable and reads the artifact path
from the environment cram already provides.
