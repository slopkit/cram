# shellcheck shell=bash
# Sourced. Turns the key file $1 into CRAM_SIGN_FILE, a key `cram --sign` takes:
#   - an SSH private key without a passphrase
#   - an armored gpg secret key without a passphrase (`gpg --armor
#     --export-secret-keys`) that may authenticate. gpg-agent then signs as the
#     ssh-agent, so one gpg key can sign apps and, say, an apt repository.
# Everything lives in a private directory that is removed on exit.
_cram_key_dir="$(mktemp -d /tmp/cram-key.XXXXXX)" # short: a socket goes in it
# gpg from cram's own lock: the newest nixpkgs takes a question to GitHub, which
# refuses it when the runner's address has asked too often.
_cram_gpg() { nix --extra-experimental-features 'nix-command flakes' shell --inputs-from "${CRAM_SRC:?}" nixpkgs#gnupg -c "$@"; }
_cram_key_cleanup() {
  if [ -e "$_cram_key_dir/gpg-agent.conf" ]; then
    _cram_gpg gpgconf --homedir "$_cram_key_dir" --kill gpg-agent || true
  fi
  rm -rf "$_cram_key_dir"
}
trap _cram_key_cleanup EXIT

if grep -q 'BEGIN PGP PRIVATE KEY BLOCK' "$1"; then
  echo enable-ssh-support > "$_cram_key_dir/gpg-agent.conf"
  _cram_gpg gpg --homedir "$_cram_key_dir" --batch --quiet --import "$1"
  _cram_keys="$(_cram_gpg gpg --homedir "$_cram_key_dir" --batch --list-secret-keys --with-colons --with-keygrip)"
  # The agent offers only the keys listed here.
  awk -F: '$1 == "grp" { print $10 }' <<< "$_cram_keys" > "$_cram_key_dir/sshcontrol"
  _cram_fingerprint="$(awk -F: '$1 == "fpr" { print $10; exit }' <<< "$_cram_keys")"
  CRAM_SIGN_FILE="$_cram_key_dir/key.pub"
  _cram_gpg gpg --homedir "$_cram_key_dir" --batch --export-ssh-key "$_cram_fingerprint" > "$CRAM_SIGN_FILE"
  _cram_gpg gpg-connect-agent --homedir "$_cram_key_dir" /bye
  SSH_AUTH_SOCK="$(_cram_gpg gpgconf --homedir "$_cram_key_dir" --list-dirs agent-ssh-socket)"
  export SSH_AUTH_SOCK
else
  # ssh-keygen refuses a key that others can read, as GitLab's file variables are.
  CRAM_SIGN_FILE="$_cram_key_dir/key"
  install -m 600 "$1" "$CRAM_SIGN_FILE"
fi
