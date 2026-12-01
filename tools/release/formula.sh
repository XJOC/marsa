#!/usr/bin/env bash
# Writes the Homebrew formula of one published release to standard output:
# Formula/marsa.rb of the tap XJOC/homebrew-marsa.
#
#   tools/release/formula.sh <version> > marsa.rb
#
# It downloads SHA256SUMS and SHA256SUMS.minisig of v<version>, checks the
# signature with the key built into Marsa and the trusted comment
# "marsa release v<version>", and only then takes the SHA-256 of the two
# macOS archives from it. It needs `minisign` (brew install minisign).
# With SUMS_DIR set, it reads the two files from that folder instead.
#
# The formula runs every program from <prefix>/opt/marsa/libexec, through
# small scripts in bin, never through symlinks: each program finds the others
# in its own folder, macOS reports the path a program was started by, and the
# opt folder stays the same after `brew upgrade`. `marsa setup` also refuses
# to run a marsa-helper that is a symlink.
set -euo pipefail
# shellcheck source=tools/release/lib.sh
source "$(dirname "${BASH_SOURCE[0]}")/lib.sh"

VERSION="${1:?usage: formula.sh <version>}"
VERSION="${VERSION#v}"
[[ "$VERSION" =~ ^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.]+)?$ ]] ||
  { echo "not a version: $VERSION" >&2; exit 1; }
command -v minisign > /dev/null || { echo "minisign is needed: brew install minisign" >&2; exit 1; }

# The key that signs SHA256SUMS is the key built into Marsa, read from the
# code as collect.sh does.
key_file="$ROOT/crates/core/src/installer/manifest.rs"
public_key="$(sed -n 's|.*Some("\(RW[A-Za-z0-9+/]\{54\}\)").*|\1|p' "$key_file")"
[ "${#public_key}" -eq 56 ] || { echo "cannot read one minisign public key from $key_file" >&2; exit 1; }

download="https://github.com/XJOC/marsa/releases/download/v$VERSION"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
for file in SHA256SUMS SHA256SUMS.minisig; do
  if [ -n "${SUMS_DIR:-}" ]; then
    cp "$SUMS_DIR/$file" "$work/$file"
  else
    curl -q --proto '=https' --tlsv1.2 -fsSL --retry 3 -o "$work/$file" "$download/$file" ||
      { echo "cannot download $file of v$VERSION: is the release published?" >&2; exit 1; }
  fi
done

# -Q prints the trusted comment, only after the file and the comment verify.
comment="$(minisign -Q -V -P "$public_key" -x "$work/SHA256SUMS.minisig" -m "$work/SHA256SUMS")" ||
  { echo "SHA256SUMS of v$VERSION does not verify with Marsa's key" >&2; exit 1; }
case "$comment" in
  "marsa release v$VERSION" | "marsa release v$VERSION "*) ;;
  *) echo "SHA256SUMS is signed, but not as the release v$VERSION: $comment" >&2; exit 1 ;;
esac

# The SHA-256 of one archive: exactly one line, 64 hex characters.
sum_of() {
  local sum
  sum="$(awk -v name="$1" '$2 == name { print $1 }' "$work/SHA256SUMS")"
  [[ "$sum" =~ ^[0-9a-f]{64}$ ]] || { echo "SHA256SUMS does not list $1 exactly once" >&2; exit 1; }
  printf '%s' "$sum"
}
set_platform darwin-arm64
arm_archive="$ARCHIVE" arm_sum="$(sum_of "$ARCHIVE")"
set_platform darwin-x64
intel_archive="$ARCHIVE" intel_sum="$(sum_of "$ARCHIVE")"

# Every program in libexec; the ones a user starts get a script in bin.
programs="${PROGRAMS[*]} ${OPTIONAL_PROGRAMS[*]}"

cat << EOF
# Written by tools/release/formula.sh of XJOC/marsa from the signed SHA256SUMS
# of v$VERSION. Do not edit it by hand: run the script again.
class Marsa < Formula
  desc "Local PHP and Node development: runtimes, .test sites with HTTPS, databases"
  homepage "https://github.com/XJOC/marsa"
  version "$VERSION"
  license "Apache-2.0"

  on_macos do
    on_arm do
      url "$download/$arm_archive"
      sha256 "$arm_sum"
    end
    on_intel do
      url "$download/$intel_archive"
      sha256 "$intel_sum"
    end
  end

  depends_on :macos

  def install
    # marsa-tray ships when the build made it.
    programs = %w[$programs].select { |name| File.exist?(name) }
    libexec.install programs
    # Scripts that run the programs from opt, not symlinks: each program finds
    # the others in its own folder, and that folder must stay the same after
    # brew upgrade. marsa setup refuses to run a marsa-helper that is a link.
    users = %w[marsa marsa-gui marsa-tray] & programs
    bin.write_exec_script users.map { |name| opt_libexec/name }
  end

  def caveats
    <<~EOS
      Marsa keeps its runtimes, sites, and shims (php, node, composer) in
        ~/Library/Application Support/dev.marsa.Marsa

      Put its shims first in your PATH: add this line at the end of ~/.zshrc,
      then open a new terminal.
        export PATH="\$HOME/Library/Application Support/dev.marsa.Marsa/shims:\$PATH"

      Then:
        marsa install php 8.4
        marsa setup     # HTTPS and .test names; asks for your password once

      After brew upgrade marsa: quit the Marsa window and the menu-bar icon,
      then open them again. The next marsa command starts the new daemon.

      Before brew uninstall marsa, run: marsa uninstall --all
      It removes what marsa setup changed (.test names, HTTPS trust, the
      port redirect) and Marsa's start at login.
    EOS
  end

  test do
    assert_match "marsa #{version}", shell_output("#{bin}/marsa --version")
  end
end
EOF
