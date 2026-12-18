#!/bin/sh
# Event-driven variant for a Service: scan once at start, then once per line appended to SOURCE. No polling interval.
#   watch-stream.sh SOURCE STATE_DIR
# The follow starts at the size SOURCE had before the first scan, so a line appended during or after that scan
# still triggers a scan. Run one watcher per STATE_DIR.
set -eu
source=${1:?usage: watch-stream.sh SOURCE STATE_DIR}
state=${2:?usage: watch-stream.sh SOURCE STATE_DIR}
here=$(dirname "$0")
touch "$source"
mkdir -p "$state"
# watch-changes.sh exits 3 when the scan finished with an unsettled event: keep listening. Other statuses are failures.
scan() {
  status=0
  sh "$here/watch-changes.sh" "$source" "$state" || status=$?
  case $status in 0|3) ;; *) exit "$status" ;; esac
}
start=$(wc -c < "$source" | tr -d ' ')
fifo="$state/follow.fifo"
[ -p "$fifo" ] || mkfifo "$fifo"
scan
tail -c "+$((start + 1))" -F "$source" > "$fifo" &
follower=$!
trap 'kill "$follower" 2>/dev/null || true' EXIT
while IFS= read -r _line; do scan; done < "$fifo"
