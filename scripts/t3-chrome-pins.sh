#!/usr/bin/env bash
# Print the rows of images/box/browser.tsv for one T3 runtime: the Chrome that T3 pins for its built-in browser (#561),
# read from the runtime's own bundle, where T3 keeps the version and each platform's size and sha256 of its download.
#
#   scripts/t3-chrome-pins.sh <runtime>   e.g. ~/.t3/runtime/versions/0.1.18/t3
#
# One row a platform: <t3 version> TAB <chrome version> TAB <platform> TAB <bytes> TAB <sha256>, for linux64 and
# linux-arm64. The T3 version is the runtime directory's name. Exit 1 when the bundle holds no such pins, as a T3 that
# keeps them otherwise would: then read its code by hand.
set -euo pipefail
runtime=${1:-}
[ -f "$runtime" ] || { echo "usage: scripts/t3-chrome-pins.sh <T3 runtime binary, ~/.t3/runtime/versions/<v>/t3>" >&2; exit 1; }
version=$(basename "$(dirname "$runtime")")
# The backquotes are T3's own, in its JavaScript: nothing here is a shell expansion.
# shellcheck disable=SC2016
LC_ALL=C grep -aoE '`[0-9]+(\.[0-9]+){3}`,[A-Za-z_$][A-Za-z0-9_$]*=\{linux64:\{bytes:0x[0-9a-f]+,sha256:`[0-9a-f]{64}`\},"linux-arm64":\{bytes:0x[0-9a-f]+,sha256:`[0-9a-f]{64}`\}' "$runtime" |
  sed -n 1p | python3 -c '
import re, sys
s = sys.stdin.read()
if not s:
    sys.exit("t3-chrome-pins: " + sys.argv[1] + " holds no Chrome pins in the form this script knows")
chrome = re.match(r"`([0-9.]+)`", s).group(1)
for platform, size, sha in re.findall(r"\"?(linux64|linux-arm64)\"?:\{bytes:0x([0-9a-f]+),sha256:`([0-9a-f]{64})`", s):
    print(sys.argv[2], chrome, platform, int(size, 16), sha, sep="\t")
' "$runtime" "$version"
