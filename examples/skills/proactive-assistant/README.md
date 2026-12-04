# Proactive assistant trial

This Markdown-only example helps one chosen Thread notice useful next actions. It does not start new Turns, act before a person chooses an option, or change Core or other skills.

## Attach or remove

Place the `proactive-assistant` folder in the skills source registered with the intended Shellboy owner. Confirm that the skill is visible before attaching it:

```sh
shellboy docs search --source skills --query proactive-assistant
shellboy docs get --id skills/proactive-assistant/SKILL.md
```

Replace `THREAD_ID` with the chosen Thread's ID and run the attach command from the parent directory of the skill folder (or use its absolute `LAYER.md` path). Use the same owner for registration checks, attach, remove, and History reads.

```sh
shellboy layer add --thread THREAD_ID --id proactive --file proactive-assistant/LAYER.md
shellboy layer remove --thread THREAD_ID --id proactive
```

Attach and remove are operator actions, not part of the skill's per-Turn checklist. Removing the layer stops the proactive pass; it does not erase History.

## Count proposals and choices

The skill delivers one human Ask per batch, with up to three numbered options and `none`. The Ask appears in Studio's Inbox and the Thread's question card. Only a clear human reply choosing one of that Ask's options approves an action. Before a new batch is sent, the skill withdraws only its own unanswered proposal Asks, leaving at most the latest batch open. It does not withdraw anything when there is no replacement to send. Withdrawn batches keep their history and count as cancelled, not accepted.

Use the chosen Thread's sent human Asks and their saved reply states, not assistant answer excerpts. Query each current CLI state (follow `--cursor` as needed):

```sh
for state in awaiting replied withdrawn ignored; do
  shellboy message list --asked-by-thread THREAD_ID --to human --reply-state "$state"
done
```

- Read original bodies in bounded pages: when a body cursor is returned, repeat the same node read with `--cursor CURSOR` until you have the text needed. A metadata-only read does not return the body.
- Deduplicate by Ask message ID. Read the original question with `shellboy history read --node MESSAGE_ID --limit-bytes 65536` and count only questions beginning with `Proactive assistant proposals:`. Count one batch per matching Ask; for an option-level count, count its numbered actions and exclude `none`.
- Check `shellboy message get --message MESSAGE_ID` for the saved reply state and linked `reply.node_id`. For a `replied` Ask, read `shellboy history read --node REPLY_NODE_ID --limit-bytes 65536` and count one accepted option only if the reply clearly selects a single numbered action in that question. `none` is a decline; unrelated or ambiguous replies, ignored or withdrawn (cancelled) Asks, and pending Asks do not count as accepted. Report missing or unreadable text as unknown, not as a decline. The CLI calls its cancellation state `withdrawn`.
- Report the measured scope, batch and option totals, and accepted count. Acceptance is not evidence of execution. No new storage is needed.
