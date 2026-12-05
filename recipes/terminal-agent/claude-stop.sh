#!/bin/sh
# Claude Code owns the continuation flag; Core owns every Ask settlement.
warn() { jq -nc --arg message "$1" '{systemMessage:$message}'; }
name=${SHELLBOY_TERMINAL_INBOX-}
[ -n "$name" ] || exit 0
active=$(jq -er 'select(.hook_event_name == "Stop") | .stop_hook_active | select(type == "boolean") | tostring') || exit 0

# Read the named cut before mutating it, so our own ignores cannot invalidate pagination.
ids=
cursor=
while :; do
    set -- message list --reply-state awaiting "--to=$name" --limit 200
    [ -z "$cursor" ] || set -- "$@" "--cursor=$cursor"
    if ! page=$(shellboy "$@") || ! jq -e '
        .ok == true and (.result.items | type == "array") and
        all(.result.items[]; .message_id | type == "string" and test("^[A-Za-z0-9_-]+\\z")) and
        (.result.next_cursor | . == null or (type == "string" and length > 0))
    ' >/dev/null 2>&1 <<EOF_PAGE
$page
EOF_PAGE
    then
        warn 'Shellboy could not read your complete named inbox. Check it manually.'
        exit 0
    fi
    page_ids=$(printf '%s\n' "$page" | jq -r '.result.items[].message_id')
    ids="$ids $page_ids"
    next=$(printf '%s\n' "$page" | jq -r '.result.next_cursor // empty')
    [ -n "$next" ] || break
    if [ "$next" = "$cursor" ]; then
        warn 'Shellboy could not advance the named inbox cursor. Check it manually.'
        exit 0
    fi
    cursor=$next
done
# IDs are validated tokens, not shell syntax. Normalize whitespace with positional arguments.
set -f
set -- $ids
[ "$#" -gt 0 ] || exit 0
if [ "$active" = false ]; then
    jq -nc --arg ids "$*" '{decision:"block",reason:("You have asks: " + $ids + ". Read the complete asks and reply with shellboy message reply.")}'
    exit 0
fi
failed=false
for id do
    if ! result=$(shellboy message ignore "--message=$id") ||
        ! printf '%s\n' "$result" | jq -e '.ok == true' >/dev/null 2>&1; then
        failed=true
    fi
done
if [ "$failed" = true ]; then
    warn 'Shellboy could not confirm every ignore. Check the exact asks manually; no operation was retried.'
fi
