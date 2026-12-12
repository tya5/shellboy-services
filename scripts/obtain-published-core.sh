#!/bin/sh
# The caller validates the pin and selects the supported platform.
set -eu
pin=$1
target=$2
ext=$3
name=shellboy
case "$ext" in
  zip) name=shellboy.exe ;;
  tar.gz) ;;
  *) exit 2 ;;
esac
archive=shellboy-$pin-$target.$ext
core_dir=$(mktemp -d)
(
  cd "$core_dir"
  gh release download "$pin" -R tya5/shellboy -p "$archive" -p SHA256SUMS >&2
  awk -v name="$archive" '$2 == name {print; n++} END {if (n != 1) exit 1}' SHA256SUMS > package.sha256
  sha256sum --strict -c package.sha256 >&2
  case "$ext" in
    zip) python -B -m zipfile -e "$archive" . >&2 ;;
    tar.gz) tar -xzf "$archive" >&2 ;;
  esac
)
binary=$core_dir/${archive%.$ext}/$name
test -f "$binary"
printf '%s\n' "$binary"
