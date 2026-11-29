#!/usr/bin/env bash
# shellcheck disable=SC2034  # the scripts that source this file use its variables
# Helpers shared by the release scripts. Source it; do not run it.
#
# After `set_platform <platform>`:
#   EXE       ".exe" on Windows, empty elsewhere
#   ARCHIVE   marsa-<version>-<platform>.tar.gz, or .zip on Windows

# The repository root.
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"

# One sort order everywhere, so the file lists and SHA256SUMS never change order.
export LC_ALL=C

# Every platform Marsa is released for (the keys of recipes/, plus Windows).
PLATFORMS=(darwin-arm64 darwin-x64 linux-x64 linux-arm64 windows-x64)

# The programs every archive must hold.
PROGRAMS=(marsa marsad marsa-shim marsa-helper marsa-gui)
# The tray icon is a second program of marsa-gui (task M5-04). It ships when
# the build made it.
OPTIONAL_PROGRAMS=(marsa-tray)

set_platform() {
  : "${VERSION:?VERSION is required}"
  case "$1" in
    darwin-arm64 | darwin-x64 | linux-x64 | linux-arm64) EXE="" ARCHIVE="marsa-$VERSION-$1.tar.gz" ;;
    windows-x64) EXE=".exe" ARCHIVE="marsa-$VERSION-$1.zip" ;;
    *) echo "unknown platform $1" >&2; exit 1 ;;
  esac
}

# sha256 of a file, as 64 lowercase hex characters.
sha256_of() { (sha256sum "$1" 2> /dev/null || shasum -a 256 "$1") | cut -d' ' -f1; }

# Succeeds if the program has a valid ad-hoc signature (macOS). The output of
# codesign is saved first: `grep -q` would close the pipe early, and the
# SIGPIPE would look like "no match" under `pipefail`.
is_adhoc_signed() {
  local info
  codesign --verify --strict "$1" || return 1
  info="$(codesign --display --verbose=2 "$1" 2>&1)" || return 1
  grep -qx 'Signature=adhoc' <<< "$info"
}

# Succeeds if the Windows program in $1 needs no Visual C++ runtime DLL: no
# vcruntime140*.dll or msvcp140*.dll among its imports. A clean Windows has
# neither, and a program that imports one does not even start (task M5-27).
# The names of imported DLLs are plain ASCII in the file, so a search for
# them in any letter case finds every import.
needs_no_vc_runtime() {
  if grep -aqi -e 'vcruntime140' -e 'msvcp140' "$1"; then
    echo "$1 imports the Visual C++ runtime:" >&2
    grep -aoi -e 'vcruntime140[_0-9a-z]*\.dll' -e 'msvcp140[_0-9a-z]*\.dll' "$1" | sort -u >&2
    return 1
  fi
}

# The names inside an archive, one per line, sorted.
archive_names() {
  case "$1" in
    *.zip) unzip -Z1 "$1" | tr -d '\r' | sort ;;
    *) tar -tzf "$1" | sort ;;
  esac
}

# Reads tools/release/notes/<version>.md into `summary` (its first line) and
# `points` (the "What's new" list). Says why, and fails, when the file is
# missing or has another shape.
read_release_notes() {
  local name="tools/release/notes/$1.md"
  [ -f "$ROOT/$name" ] || {
    echo "missing $name: add it in the pull request that raises the version (first line: one sentence; then the \"What's new\" points)" >&2
    return 1
  }
  summary="$(head -n 1 "$ROOT/$name" | tr -d '\r')"
  # Without the blank lines between the first line and the points.
  points="$(tail -n +2 "$ROOT/$name" | tr -d '\r' | sed '/./,$!d')"
  [[ -n "$summary" && "$summary" != "- "* && "$points" == "- "* ]] || {
    echo "$name must hold one sentence on its first line, then points that start with \"- \"" >&2
    return 1
  }
}
