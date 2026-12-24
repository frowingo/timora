#!/usr/bin/env bash
# Writes the patched copy of tiberius: the published crate, checked against the
# checksum in the crates.io index, plus vendor/tiberius.patch.
#
#   scripts/vendor-tiberius.sh VERSION [DIRECTORY]    default: vendor/tiberius
#
# See docs/decisions/0005-patched-tiberius.md.
set -euo pipefail

version=${1:?Which version?}
root=$(cd "$(dirname "$0")/.." && pwd)
target=${2:-$root/vendor/tiberius}
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

curl -sSfL --retry 3 https://index.crates.io/ti/be/tiberius -o "$work/index"
checksum=$(python3 - "$version" "$work/index" <<'PYTHON'
import json, sys
releases = map(json.loads, open(sys.argv[2]))
print(next(r["cksum"] for r in releases if r["vers"] == sys.argv[1]))
PYTHON
)
curl -sSfL --retry 3 -o "$work/crate" \
  "https://static.crates.io/crates/tiberius/tiberius-$version.crate"
echo "$checksum  $work/crate" | shasum -a 256 -c - >/dev/null
tar -xzf "$work/crate" -C "$work"

cd "$work/tiberius-$version"
patch --batch --forward --fuzz=0 -p1 <"$root/vendor/tiberius.patch"

# The examples and integration tests are not copied, so Cargo must not look
# for them.
awk '/^\[/ { skip = /^\[\[(example|test|bench)\]\]/ } !skip' Cargo.toml >"$work/manifest"

mkdir -p "$target"
rm -rf "$target/src"
cp -R src LICENSE-APACHE.txt LICENSE-MIT.txt "$target/"
cp "$work/manifest" "$target/Cargo.toml"
echo "Wrote tiberius $version to $target."
