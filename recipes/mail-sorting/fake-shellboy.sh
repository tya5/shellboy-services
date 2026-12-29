#!/bin/sh
set -eu
[ "$#" -ge 2 ]
[ "$1" = '--data-dir' ]
[ "$2" = "$MAIL_FIXTURE_DATA" ]
shift 2
if [ "$*" = 'status --limit 1' ]; then
    printf '%s\n' '{"ok":true,"result":{"operation_epoch":"mail-fixture.0"}}'
    exit 0
fi
[ "$#" -eq 7 ]
[ "$1" = '--operation-id' ]
[ -n "$2" ]
shift 2
[ "$*" = 'message send --thread fixture-mail-thread --text-stdin' ]
cat >> "$MAIL_FIXTURE_MESSAGES"
printf '\n' >> "$MAIL_FIXTURE_MESSAGES"
printf '%s\n' '{"ok":true,"result":{"message_id":"fixture-mail-message","thread_id":"fixture-mail-thread"}}'
