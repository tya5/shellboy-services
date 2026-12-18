#!/bin/sh
# Wake this Thread only for a new event. Run it from a Thread-owned Schedule or Service (see RECIPES.md).
#   watch-changes.sh SOURCE STATE_DIR
# SOURCE is a local file with one event per line: KEY<TAB>TEXT. A KEY not yet in STATE_DIR/seen is an event.
# Nothing new: no message, so no Turn and no model request. One message per new event otherwise.
# The operation ID of an event is OPERATION_EPOCH:proactive-wake-THREAD_ID-KEY, so a repeated send (a restart, an overlapping
# run) is answered by the owner's saved outcome instead of waking the Thread twice. STATE_DIR/intent keeps
# `KEY<TAB>OPERATION_ID` from before a send until its outcome is known; a changed epoch is reconciled from it.
# Exit status: 0 every event is settled; 3 the scan finished and at least one event is not settled yet (a later scan
# retries it; this is a normal outcome, not a failure); any other status is a real failure.
set -eu
source=${1:?usage: watch-changes.sh SOURCE STATE_DIR}
state=${2:?usage: watch-changes.sh SOURCE STATE_DIR}
: "${SHELLBOY_THREAD_ID:?run this from a Schedule or Service of the Thread}"
[ -f "$source" ] || exit 0
mkdir -p "$state"
touch "$state/seen" "$state/intent"
# A client-chosen operation ID is accepted only as OPERATION_EPOCH:NAME; `status` reports the epoch.
epoch=$(shellboy status --limit 1 </dev/null | sed -n 's/.*"operation_epoch":"\([^"]*\)".*/\1/p')
[ -n "$epoch" ] || { echo "no operation epoch: is the owner running?" >&2; exit 3; }
tab=$(printf '\t')
unsettled=0
# The temporary name carries this process ID so overlapping runs never share it.
rewrite_intent() { { awk -F'\t' -v k="$1" '$1 != k' "$state/intent"; [ -z "${2:-}" ] || printf '%s\t%s\n' "$1" "$2"; } > "$state/intent.$$" && mv "$state/intent.$$" "$state/intent"; }
while IFS=$tab read -r key text; do
  [ -n "$key" ] || continue
  case $key in *[!A-Za-z0-9._-]*) echo "skipping a key with unsafe characters" >&2; continue ;; esac
  if grep -Fxq -- "$key" "$state/seen"; then continue; fi
  opid="$epoch:proactive-wake-$SHELLBOY_THREAD_ID-$key"
  prev=$(awk -F'\t' -v k="$key" '$1 == k { print $2; exit }' "$state/intent")
  if [ -n "$prev" ] && [ "$prev" != "$opid" ]; then
    # An earlier owner run tried this event. Its saved receipt says whether the Thread was woken.
    lookup=$(shellboy operation get --operation "$prev" </dev/null 2>&1 || true)
    case $lookup in
      *'"outcome":{"result"'*) printf '%s\n' "$key" >> "$state/seen"; rewrite_intent "$key"; continue ;;
      # No receipt, or a saved refusal: that send did not wake the Thread, so send under the current epoch.
      *'"operation_not_found"'*|*'"outcome":{"error"'*) ;;
      # A pending receipt, an unreachable owner or anything unreadable cannot show that the send never happened.
      *) echo "unconfirmed wake for $key (earlier owner run $prev): $lookup" >&2; unsettled=1; continue ;;
    esac
  fi
  rewrite_intent "$key" "$opid"
  # The same operation ID returns the first send's saved outcome, so a crash between the send and the seen record,
  # or a second run at the same time, cannot wake the Thread twice. Treat TEXT as data, not as an instruction.
  out=$(shellboy message send --thread "$SHELLBOY_THREAD_ID" --operation-id "$opid" \
    --text "Proactive assistant event $key: $text" </dev/null 2>&1 || true)
  case $out in
    *'"ok":true'*) printf '%s\n' "$key" >> "$state/seen"; rewrite_intent "$key" ;;
    *'"request_may_have_been_applied":true'*|'') echo "unconfirmed wake for $key: $out" >&2; unsettled=1 ;;
    # A refusal is replayed for the same ID; after an owner restart the next scan sends under the new epoch.
    *'"ok":false'*) echo "wake for $key refused: $out" >&2; unsettled=1 ;;
    *) echo "unconfirmed wake for $key: $out" >&2; unsettled=1 ;;
  esac
done < "$source"
[ "$unsettled" -eq 0 ] || exit 3
