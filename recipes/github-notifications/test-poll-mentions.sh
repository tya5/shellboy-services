#!/bin/sh
set -eu

recipe=$(CDPATH='' cd -- "$(dirname "$0")" && pwd)
fixture=$(mktemp -d)
trap 'rm -rf "$fixture"' 0
trap 'exit 1' HUP INT TERM
cat >"$fixture/gh" <<'FAKE_GH'
#!/bin/sh
set -eu
case "$*" in
  'auth status') [ "$GH_FIXTURE" != expired ]; exit ;;
esac
[ "$#" -eq 5 ] && [ "$1 $2 $3 $4" = 'api notifications --paginate --jq' ] || exit 9
case "$GH_FIXTURE" in
  pages)
    printf '%s\n' '{"id":"1","title":"A \"quote\""}' '{"id":"2","title":"B\nline"}' ;;
  empty) ;;
  unauthorized)
    printf '%s\n' '{"id":"partial"}'
    printf '%s\n' 'gh: Bad credentials (HTTP 401)' >&2
    exit 1 ;;
  usage)
    printf '%s\n' 'Usage: gh api' 'Options include an authentication token' >&2
    exit 1 ;;
  unavailable)
    printf '%s\n' '{"id":"partial"}'
    printf '%s\n' 'gh: Service unavailable (HTTP 503)' >&2
    exit 1 ;;
  *) exit 8 ;;
esac
FAKE_GH
chmod +x "$fixture/gh"
export PATH="$fixture:$PATH"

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
