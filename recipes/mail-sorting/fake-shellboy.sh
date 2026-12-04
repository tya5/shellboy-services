#!/bin/sh
set -eu
[ "$1 $2 $3" = 'message send --data-dir' ]
[ "$4" = "$MAIL_FIXTURE_DATA" ]
[ "$5 $6 $7" = '--thread fixture-mail-thread --text-stdin' ]
cat >> "$MAIL_FIXTURE_MESSAGES"
printf '\n' >> "$MAIL_FIXTURE_MESSAGES"
