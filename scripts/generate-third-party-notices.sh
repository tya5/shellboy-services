#!/bin/sh
set -eu

if [ "$#" -ne 1 ]; then
    echo "Usage: $0 OUTPUT.html" >&2
    exit 2
fi

version=0.9.3
rust=1.99.1
tool_dir=$(mktemp -d)
trap 'rm -rf "$tool_dir"' EXIT
# This exact crates.io source is patched to retain selected requirements and per-package provenance.
source_archive="$tool_dir/cargo-about.crate"
curl -fsSL "https://static.crates.io/crates/cargo-about/cargo-about-$version.crate" -o "$source_archive"
printf '%s  %s\n' f2309e4e7cd6fbb25c4c8d68e69c728936dec58a0cb7940dcb382d5be32aa52b "$source_archive" | shasum -a 256 -c -
tar -xzf "$source_archive" -C "$tool_dir"
source_dir="$tool_dir/cargo-about-$version"
patch_file="$PWD/scripts/cargo-about-provenance.patch"
(cd "$source_dir" && git apply --unidiff-zero "$patch_file")
cargo "+$rust" install --locked --features cli --path "$source_dir" --root "$tool_dir"
output=$1
set --
matrix=.github/services-release-targets.json
targets=$(jq -er '[.include[].target] | unique[]' "$matrix")
for target in $targets; do
    set -- "$@" --target "$target"
done
[ "$#" -gt 0 ]
cargo "+$rust" fetch --locked
python3 -B scripts/locked-rust-packages.py "$matrix" "$tool_dir/locked.json"
PATH="$tool_dir/bin:$PATH" cargo "+$rust" about generate --frozen --fail \
    "$@" --format json --output-file "$tool_dir/licenses.json"
python3 -B scripts/complete-third-party-notices.py "$tool_dir/licenses.json" "$tool_dir/locked.json" "$output"
