#!/bin/sh
set -eu

recipe=$(CDPATH='' cd -- "$(dirname "$0")" && pwd)
fixture=$(mktemp -d)
trap 'rm -rf "$fixture"' 0
trap 'exit 1' HUP INT TERM
export PATH="$recipe/tests:$PATH"

check() {
  status=0
  GH_FIXTURE=$1 sh "$recipe/poll-mentions.sh" >"$fixture/stdout" 2>"$fixture/stderr" || status=$?
  if [ "$status" -ne "$2" ] || [ "$(cat "$fixture/stdout")" != "$3" ] || [ "$(cat "$fixture/stderr")" != "$4" ]; then
    printf 'unexpected poll result: %s (exit %s)\n' "$1" "$status" >&2
    cat "$fixture/stdout" "$fixture/stderr" >&2
    exit 1
  fi
  printf 'passed: %s\n' "$1"
}

check pages 0 '[{"id":"1","title":"A \"quote\""},{"id":"2","title":"B\nline"}]' ''
check empty 0 '[]' ''
check expired 0 '{"auth_expired":true}' ''
check unauthorized 0 '{"auth_expired":true}' ''
check usage 1 '' 'Usage: gh api
Options include an authentication token'
check unavailable 1 '' 'gh: Service unavailable (HTTP 503)'
