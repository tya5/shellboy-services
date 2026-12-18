#!/bin/sh
# Event-driven variant for a Service: scan once at start, then once per line appended to SOURCE. No polling interval.
#   watch-stream.sh SOURCE STATE_DIR
set -eu
source=${1:?usage: watch-stream.sh SOURCE STATE_DIR}
state=${2:?usage: watch-stream.sh SOURCE STATE_DIR}
here=$(dirname "$0")
touch "$source"
sh "$here/watch-changes.sh" "$source" "$state"
tail -n 0 -F "$source" | while IFS= read -r _line; do
  sh "$here/watch-changes.sh" "$source" "$state"
done
