#!/usr/bin/env bash
# Puts the platform archives together for one release: checks each archive
# against its .sha256, adds install.sh and install.ps1, writes SHA256SUMS,
# and writes the release notes.
#
#   VERSION=0.1.0 RELEASE_PLATFORMS="darwin-arm64 darwin-x64" collect.sh <dist folder> <notes file>
#
# The folder holds what package.sh wrote for every platform. RELEASE_PLATFORMS
# names the platforms the release holds (default: all five); the archives of
# the others are dropped. Afterwards the folder holds exactly the files of the
# release: those archives, install.sh, install.ps1, and SHA256SUMS.
#
# The pull request that raises the version adds tools/release/notes/<version>.md:
# the first line is one sentence about the release, the rest are the "What's
# new" points, each starting with "- ".
#
# With GITHUB_REPOSITORY (and a GH_TOKEN for gh), the notes link the changes
# since the last published release. GITHUB_SHA and GITHUB_RUN_ID too: they
# name the commit and the workflow run.
set -euo pipefail
# shellcheck source=tools/release/lib.sh
source "$(dirname "${BASH_SOURCE[0]}")/lib.sh"

USAGE="usage: VERSION=<version> collect.sh <dist folder> <notes file>"
DIST="$(cd "${1:?$USAGE}" && pwd)"
NOTES="${2:?$USAGE}"
case "$NOTES" in /*) ;; *) NOTES="$PWD/$NOTES" ;; esac
: "${VERSION:?VERSION is required}"

# The key that signs SHA256SUMS is the key built into Marsa. Read from the
# code, so the notes can never show another one.
key_file="$ROOT/crates/core/src/installer/manifest.rs"
public_key="$(sed -n 's|.*Some("\(RW[A-Za-z0-9+/]\{54\}\)").*|\1|p' "$key_file")"
[ "${#public_key}" -eq 56 ] || { echo "cannot read one minisign public key from $key_file" >&2; exit 1; }

# Read before any file of the folder changes.
read_release_notes "$VERSION" || exit 1

# The platforms of this release, each one known, in the order of PLATFORMS.
read -r -a wanted <<< "${RELEASE_PLATFORMS:-${PLATFORMS[*]}}"
released=()
for platform in "${PLATFORMS[@]}"; do
  if [[ " ${wanted[*]} " == *" $platform "* ]]; then released+=("$platform"); fi
done
for platform in "${wanted[@]}"; do
  [[ " ${PLATFORMS[*]} " == *" $platform "* ]] || { echo "unknown platform in RELEASE_PLATFORMS: $platform" >&2; exit 1; }
done
[ "${#released[@]}" -gt 0 ] || { echo "RELEASE_PLATFORMS names no platform" >&2; exit 1; }

cd "$DIST"
glibc=""
for platform in "${PLATFORMS[@]}"; do
  set_platform "$platform"
  if [[ " ${released[*]} " != *" $platform "* ]]; then
    rm -f "$ARCHIVE" "$ARCHIVE.sha256" "BUILD-INFO-$platform.txt"
    continue
  fi
  [ -f "$ARCHIVE" ] || { echo "missing $ARCHIVE" >&2; exit 1; }
  [ "$(sha256_of "$ARCHIVE")  $ARCHIVE" = "$(cat "$ARCHIVE.sha256")" ] ||
    { echo "$ARCHIVE does not match $ARCHIVE.sha256" >&2; exit 1; }
  if [[ "$platform" == linux-* ]]; then
    needs="$(sed -n 's/^glibc minimum: //p' "BUILD-INFO-$platform.txt")"
    [ -n "$needs" ] || { echo "BUILD-INFO-$platform.txt has no glibc minimum" >&2; exit 1; }
    glibc="$(printf '%s\n' "$glibc" "$needs" | sort -V | tail -n 1)"
  fi
done
# The install scripts ship with the release, and the signed list names them too.
for script in install.sh install.ps1; do
  cp "$ROOT/$script" "$script"
  printf '%s  %s\n' "$(sha256_of "$script")" "$script" > "$script.sha256"
done
cat ./*.sha256 | sort -k2 > SHA256SUMS
rm ./*.sha256 ./BUILD-INFO-*.txt

has() { [[ " ${released[*]} " == *" $1"* ]]; }
# "A", "A and B", or "A, B, and C".
join_and() {
  case "$#" in
    1) printf '%s' "$1" ;;
    2) printf '%s and %s' "$1" "$2" ;;
    *) printf '%s, %s, and %s' "$1" "$2" "$3" ;;
  esac
}
download="https://github.com/XJOC/marsa/releases/download/v$VERSION"

# Homebrew on a Mac: curl downloads the archive, so macOS puts no quarantine
# mark on the programs, and `brew upgrade` updates them. The tap
# XJOC/homebrew-marsa gets the formula of tools/release/formula.sh.
brew="brew install xjoc/marsa/marsa"
# The commands of the install scripts, for the systems in the release.
unix=()
if has darwin-; then unix+=(Mac); fi
if has linux-; then unix+=(Linux); fi
install="The command downloads the right file, checks it, and installs it."
# The systems of the script, before the Mac's name changes below.
script_systems=("${unix[@]}")
if has darwin-; then
  install+="

**Mac** (Terminal), with [Homebrew](https://brew.sh):

\`\`\`sh
$brew
\`\`\`

Homebrew then shows the next steps. \`brew upgrade\` installs a new version."
  # The script stays for a Mac without Homebrew.
  unix[0]="Mac without Homebrew"
fi
if [ "${#unix[@]}" -gt 0 ]; then
  install+="

**${unix[0]}${unix[1]:+, or ${unix[1]}}** (Terminal):

\`\`\`sh
curl -fsSL $download/install.sh | MARSA_VERSION=$VERSION sh
\`\`\`"
  rights="\`sudo\`"
  paths=" On $(join_and "${script_systems[@]}") it edits no shell file."
else
  rights="admin rights"
  paths=""
fi
if has windows-; then
  install+="

**Windows** (PowerShell):

\`\`\`powershell
\$env:MARSA_VERSION = '$VERSION'; irm $download/install.ps1 | iex
\`\`\`"
  if [ "${#unix[@]}" -gt 0 ]; then rights+=" or admin rights"; fi
  paths+=" On Windows it adds Marsa to your user PATH."
fi
install+="

The script installs for your user only, without $rights. It checks the SHA-256 of the archive before it unpacks it, and the signature if \`minisign\` is installed.$paths"

# The previous release: the highest published stable version below this one.
# Drafts, pre-releases, and the runtime releases (php-*, valkey-*) do not
# count. Without an answer from GitHub, the link is left out.
links="[Changelog](https://github.com/XJOC/marsa/blob/main/CHANGELOG.md)"
if [ -n "${GITHUB_REPOSITORY:-}" ]; then
  if tags="$(gh api "repos/$GITHUB_REPOSITORY/releases" --paginate --jq '.[] | select((.draft or .prerelease) | not) | .tag_name')"; then
    base="${VERSION%%-*}"
    previous="$({ sed -n 's/^v\([0-9]*\.[0-9]*\.[0-9]*\)$/\1/p' <<< "$tags"; echo "$base"; } |
      sort -uV | awk -v base="$base" '$0 == base { found = last } { last = $0 } END { print found }')"
    if [ -n "$previous" ]; then
      links+=" · [All changes since $previous](https://github.com/XJOC/marsa/compare/v$previous...v$VERSION)"
    fi
  else
    echo "cannot list the releases: the notes link no changes since the previous one" >&2
  fi
fi

# One line per system in the release, and one for those left out.
requirements="- **All systems:** keep the programs from the archive together in one folder. They find each other by folder."
if has darwin-; then
  requirements+=$'\n'"- **macOS:** the programs are ad-hoc signed, not notarized by Apple."
fi
if has windows-; then
  requirements+=$'\n'"- **Windows (preview):** tested end to end on GitHub runners, not yet by a person. The programs are not code-signed yet, so SmartScreen may warn."
fi
if has linux-; then
  # marsa-tray ships when the build made it, so the first Linux archive says
  # whether its libraries are needed.
  tray=""
  for platform in "${released[@]}"; do
    [[ "$platform" == linux-* ]] || continue
    set_platform "$platform"
    # Saved first: `grep -q` would close the pipe early (see is_adhoc_signed).
    names="$(archive_names "$ARCHIVE")"
    if grep -qx marsa-tray <<< "$names"; then
      tray=" \`marsa-tray\` also needs GTK 3 and AppIndicator: \`sudo apt install libgtk-3-0 libayatana-appindicator3-1\` on Debian and Ubuntu."
    fi
    break
  done
  requirements+=$'\n'"- **Linux (preview):** tested end to end on GitHub runners, not yet by a person. Needs glibc $glibc or newer. \`marsa-gui\` needs a desktop session (X11 or Wayland) with Vulkan or OpenGL.$tray"
fi
left_out=()
for family in macOS:darwin- Linux:linux- Windows:windows-; do
  if ! has "${family#*:}"; then left_out+=("${family%%:*}"); fi
done
if [ "${#left_out[@]}" -gt 0 ]; then
  requirements+=$'\n'"- Not in this release: $(join_and "${left_out[@]}"). The workflow builds them, but they are not released yet."
fi

built="Built from commit ${GITHUB_SHA:-unknown}."
if [ -n "${GITHUB_SHA:-}" ] && [ -n "${GITHUB_REPOSITORY:-}" ] && [ -n "${GITHUB_RUN_ID:-}" ]; then
  repo="${GITHUB_SERVER_URL:-https://github.com}/$GITHUB_REPOSITORY"
  built="Built from commit [${GITHUB_SHA:0:7}]($repo/commit/$GITHUB_SHA) by [this workflow run]($repo/actions/runs/$GITHUB_RUN_ID)."
fi
verify="\`SHA256SUMS\` lists the checksum of every archive and install script. \`SHA256SUMS.minisig\` is its [minisign](https://jedisct1.github.io/minisign/) signature. The trusted comment must start with \`marsa release v$VERSION\`:

\`\`\`sh
minisign -V -P $public_key -m SHA256SUMS
\`\`\`

$built"

# The buttons come from main, so the pages need no other service, and a
# button never changes its address between releases.
buttons="https://raw.githubusercontent.com/XJOC/marsa/main/.github/release-buttons"
# A Mac row of the download table: the Homebrew command, not a button. A
# browser download gets the quarantine mark, and macOS then refuses Marsa.
brew_row() { printf '| %s | Terminal: %s |\n' "$1" "\`$brew\`"; }
# One row of the download table: the computer, the button's text for screen
# readers, and the file of the button.
row() {
  [ -f "$ROOT/.github/release-buttons/$3.svg" ] ||
    { echo "missing .github/release-buttons/$3.svg" >&2; exit 1; }
  printf '| %s | [![%s](%s/%s.svg)](%s/%s) |\n' \
    "$1" "$2" "$buttons" "$3" "$download" "$ARCHIVE"
}
# A folded section. The blank lines let GitHub render the Markdown inside.
section() { printf '<details>\n<summary><b>%s</b></summary>\n\n%s\n\n</details>\n\n' "$1" "$2"; }

{
  printf '%s\n\n' "$summary"
  # GitHub puts "user-content-" before the id of the anchor below. Keep the
  # %2D: for a plain "-", the script of the release page finds the anchor and
  # stops the scroll, so a click moves nothing. The browser reads %2D as "-";
  # the script does not.
  printf '%s\n\n' '**⬇ Download:** the buttons are at the [bottom of this page](#user%2Dcontent%2Ddownload).'
  section "Install with one command" "$install"
  section "What's new in $VERSION" "$points"$'\n\n'"$links"
  section "Requirements" "$requirements"
  section "Verify your download" "$verify"
  printf '<a id="download"></a>\n\n## ⬇ Download\n\n'
  if has darwin-; then
    printf '> **On a Mac?** Run the command in Terminal. Marsa is not signed by Apple yet, so macOS may refuse to open a file you download in a browser; Homebrew downloads it without that problem. The Mac files stay attached below the notes.\n\n'
  fi
  printf '| Your computer | Download |\n| --- | --- |\n'
  # The order of the table, most common computers first.
  for platform in darwin-arm64 darwin-x64 windows-x64 linux-x64 linux-arm64; do
    has "$platform" || continue
    set_platform "$platform"
    case "$platform" in
      darwin-arm64) brew_row "**Mac** with an Apple chip (M1 or newer)" ;;
      darwin-x64) brew_row "**Mac** with an Intel processor" ;;
      windows-x64) row "**Windows** (preview)" "Download for Windows" download-windows ;;
      linux-x64) row "**Linux** on a normal PC (preview)" "Download for Linux" download-linux ;;
      linux-arm64) row "**Linux** on ARM, such as Raspberry Pi 4 or 5 (preview)" "Download for Linux ARM" download-linux-arm ;;
    esac
  done
} > "$NOTES"

cat SHA256SUMS
