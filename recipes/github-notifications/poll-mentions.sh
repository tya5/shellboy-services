#!/bin/sh
set -eu

# Read-only source adapter. The trigger stores no GitHub credential; gh owns auth.
if ! gh auth status >/dev/null 2>&1; then
  printf '{"auth_expired":true}\n'
  exit 0
fi

error_file=$(mktemp)
trap 'rm -f "$error_file"' EXIT HUP INT TERM
if result=$(gh api notifications --paginate --slurp --jq 'add | map(select(.reason == "mention") | {id: .id, url: ("https://github.com/notifications/threads/" + .id), title: .subject.title, summary: (.repository.full_name + ": mention")})' 2>"$error_file"); then
  printf '%s\n' "$result"
  exit 0
fi
if grep -Eiq 'HTTP 401|401 Unauthorized|Bad credentials|authentication token' "$error_file"; then
  printf '{"auth_expired":true}\n'
  exit 0
fi
cat "$error_file" >&2
exit 1
