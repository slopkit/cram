# Consumer Policy Stack. Pins the SlopKit Rust and Nix Policy Bundles, the
# backend adapters that drive them, and the Protector CLI itself. Self-hosted
# GitLab shorthands name the host: `gitlab:<host>/<path>`. A floating rev is
# rejected by design; bump a `rev` here (or run `protector upgrade`) to move.
{
  bundles.slopkit-rust = {
    repo = "gitlab:gitlab.techtailors.net/slopkit/protector-rules";
    subdir = "packs/rust";
    pin = "=0.1.1";
  };
  bundles.slopkit-nix = {
    repo = "gitlab:gitlab.techtailors.net/slopkit/protector-rules";
    subdir = "packs/nix";
    pin = "=0.1.1";
  };

  # The CLI the generated wrapper resolves. Published to Attic by Protector CI.
  protector = {
    url = "gitlab:gitlab.techtailors.net/slopkit/protector";
    rev = "3e85521ef4fa3bc6de408f268cdb474669f707d3";
  };

  backends.clippy = {
    url = "gitlab:gitlab.techtailors.net/slopkit/protector-backends/protector-adapter-clippy";
    rev = "ef80f582fdc7af3f0df611c8ad0972435004a38a";
  };
  backends.rustfmt = {
    url = "gitlab:gitlab.techtailors.net/slopkit/protector-backends/protector-adapter-rustfmt";
    rev = "a8ab640e4412e9a6cb7ff4ac9d10b02547af87f3";
  };
  backends.cargo-deny = {
    url = "gitlab:gitlab.techtailors.net/slopkit/protector-backends/protector-adapter-cargo-deny";
    rev = "58aba5cc33188092f51f37279d21fd38a1d3bc19";
  };
  backends.cargo-machete = {
    url = "gitlab:gitlab.techtailors.net/slopkit/protector-backends/protector-adapter-cargo-machete";
    rev = "316014af6c86bbc848045004f7c30644a3113ddd";
  };
  backends.nixfmt = {
    url = "gitlab:gitlab.techtailors.net/slopkit/protector-backends/protector-adapter-nixfmt";
    rev = "9da53cf3eed22bbc833cbaaf39d3367a3492b59f";
  };
  backends.statix = {
    url = "gitlab:gitlab.techtailors.net/slopkit/protector-backends/protector-adapter-statix";
    rev = "3f948594d1e1a632a38a8522e8e31cce090ddfe4";
  };
  backends.deadnix = {
    url = "gitlab:gitlab.techtailors.net/slopkit/protector-backends/protector-adapter-deadnix";
    rev = "fad8f281fadd39813a5229aebb8c0a8eac9b6434";
  };
}
