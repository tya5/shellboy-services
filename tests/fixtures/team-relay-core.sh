#!/bin/sh
set -eu
[ "$1" = --data-dir ]
root=$(dirname -- "$(dirname -- "$2")")
core=$(cat "$root/core-program")
mode=$(cat "$root/mode")
case " $* " in
  *' message ask '*)
    printf '%s\n' "$4" >> "$root/attempts"
    case "$mode" in
      absent) exit 1;;
      held) printf ready > "$root/held"; read -r _ < "$root/resume"; exit 1;;
      admitted) "$core" "$@" >/dev/null; exit 1;;
    esac;;
  *' operation get '*)
    if [ "$mode" = unknown ]; then exit 1; fi;;
esac
exec "$core" "$@"
