#!/bin/sh
set -eu
printf '%s\n' poll >> "${MAIL_FIXTURE_POLLS:?}"
cat <<'JSON'
{"events":[{"id":"fake-inbox:1:42","url":"imap://mail.example.invalid/INBOX/;UIDVALIDITY=1/;UID=42","title":"Mail review: fixture message","summary":"Synthetic mail; suggested action: move to Review. No mailbox change was made."}]}
JSON
