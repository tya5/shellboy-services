#!/bin/sh
set -eu
[ "${ANTHROPIC_API_KEY-unset}" = unset ]
[ "${CLAUDE_CODE_OAUTH_TOKEN-unset}" = unset ]
[ "${SHELLBOY_THREAD_ID-unset}" = scoped-fixture ]
[ "$#" = 4 ]
[ "$1" = '-p' ]
[ "$4" = '--model=sonnet' ]
cat >input
printf '%s %s\n' "$2" "$3" >>invocations
case "$2" in
  --session-id) [ ! -f session ]; printf '%s' "$3" >session ;;
  --resume) [ "$(cat session)" = "$3" ] ;;
  *) exit 96 ;;
esac
case "$(cat input)" in
  'success
second line')
    printf 'success\nsecond line\n\n' | cmp -s - input
    printf '\346\250\241\346\223\254 answer'
    ;;
  failure) printf 'partial answer\n'; exit 1 ;;
  oversized) head -c 1048577 /dev/zero ;;
  invalid-utf8) printf '\377' ;;
  *) exit 97 ;;
esac
