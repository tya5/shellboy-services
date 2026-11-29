#!/bin/sh
set -eu

# Read-only source adapter. The trigger stores no GitHub credential; gh owns auth.
if ! command -v gh >/dev/null 2>&1; then
  printf '%s\n' 'poll-mentions: gh is not on PATH' >&2
  exit 1
fi
if ! gh auth status >/dev/null 2>&1; then
  printf '{"auth_expired":true}\n'
  exit 0
fi

error_file=$(mktemp)
trap 'rm -f "$error_file"' 0
trap 'exit 1' HUP INT TERM
# gh applies its expression per page. @json emits one compact, escaped item per line.
if result=$(gh api notifications --paginate --jq '.[] | select(.reason == "mention") | {id: .id, url: ("https://github.com/notifications/threads/" + .id), title: .subject.title, summary: (.repository.full_name + ": mention")} | @json' 2>"$error_file"); then
  printf '['
  separator=
  while IFS= read -r item; do
    if [ -n "$item" ]; then
      printf '%s%s' "$separator" "$item"
      separator=,
    fi
  done <<EOF_ITEMS
$result
EOF_ITEMS
  printf ']\n'
  exit 0
fi
if grep -Eq '^gh: .*\(HTTP 401\)$' "$error_file"; then
  printf '{"auth_expired":true}\n'
  exit 0
fi
cat "$error_file" >&2
exit 1
