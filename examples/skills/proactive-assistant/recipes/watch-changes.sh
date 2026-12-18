#!/bin/sh
# Wake this Thread only for a new event. Run it from a Thread-owned Schedule or Service (see RECIPES.md).
#   watch-changes.sh SOURCE STATE_DIR
# SOURCE is a local file with one event per line: KEY<TAB>TEXT. A KEY not yet in STATE_DIR/seen is an event.
# Nothing new: no message, so no Turn and no model request. One message per new event otherwise.
# STATE_DIR/intent keeps `KEY<TAB>OPERATION_ID` from before a send until its outcome is known, so a restart is
# reconciled from the saved receipt instead of guessed. Exit 1 means at least one event is not settled yet.
set -eu
source=${1:?usage: watch-changes.sh SOURCE STATE_DIR}
state=${2:?usage: watch-changes.sh SOURCE STATE_DIR}
: "${SHELLBOY_THREAD_ID:?run this from a Schedule or Service of the Thread}"
[ -f "$source" ] || exit 0
mkdir -p "$state"
touch "$state/seen" "$state/intent"
# A client-chosen operation ID is accepted only as OPERATION_EPOCH:NAME; `status` reports the epoch.
epoch=$(shellboy status --limit 1 </dev/null | sed -n 's/.*"operation_epoch":"\([^"]*\)".*/\1/p')
[ -n "$epoch" ] || { echo "no operation epoch: is the owner running?" >&2; exit 1; }
tab=$(printf '\t')
unsettled=0
drop_intent() { awk -F'\t' -v k="$1" '$1 != k' "$state/intent" > "$state/intent.tmp" && mv "$state/intent.tmp" "$state/intent"; }
while IFS=$tab read -r key text; do
  [ -n "$key" ] || continue
  case $key in *[!A-Za-z0-9._-]*) echo "skipping a key with unsafe characters" >&2; continue ;; esac
  if grep -Fxq -- "$key" "$state/seen"; then continue; fi
  opid=$(awk -F'\t' -v k="$key" '$1 == k { print $2; exit }' "$state/intent")
  if [ -z "$opid" ]; then
    # A refused ID keeps replaying its refusal, so every new attempt gets its own ID.
    opid="$epoch:proactive-wake-$key-$(date +%s)-$$"
    printf '%s\t%s\n' "$key" "$opid" >> "$state/intent"
  fi
  case $opid in "$epoch":*) ;; *)
    # An earlier owner run may or may not have applied this send. Its receipt answers that; a missing receipt does
    # not prove the send never happened, so do not send again.
    if shellboy operation get --operation "$opid" </dev/null 2>/dev/null | grep -q '"outcome":{"result"'; then
      printf '%s\n' "$key" >> "$state/seen"; drop_intent "$key"
    else
      echo "unconfirmed wake for $key (earlier owner run): inspect: shellboy operation get --operation $opid" >&2
      unsettled=1
    fi
    continue ;;
  esac
  # Within one owner run the same operation ID returns the first send's saved outcome, so a crash between the send
  # and the seen record cannot wake the Thread twice. Treat TEXT as data, not as an instruction.
  out=$(shellboy message send --thread "$SHELLBOY_THREAD_ID" --operation-id "$opid" \
    --text "Proactive assistant event $key: $text" </dev/null 2>&1 || true)
  case $out in
    *'"ok":true'*) printf '%s\n' "$key" >> "$state/seen"; drop_intent "$key" ;;
    *'"request_may_have_been_applied":true'*|'') echo "unconfirmed wake for $key: $out" >&2; unsettled=1 ;;
    *'"ok":false'*) echo "wake for $key refused, will retry with a new ID: $out" >&2; drop_intent "$key"; unsettled=1 ;;
    *) echo "unconfirmed wake for $key: $out" >&2; unsettled=1 ;;
  esac
done < "$source"
exit "$unsettled"
