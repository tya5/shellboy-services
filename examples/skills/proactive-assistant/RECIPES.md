# Proactive assistant recipes

Three opt-in recipes for the `proactive-assistant` skill, built only from existing Shellboy commands. They add no Core state, schema, CLI command or Skill change, and nothing here is enabled by installing the skill: every Schedule, Service and layer below is created by an operator, for one chosen Thread.

The skill is a per-Turn checklist; it never starts a Turn. These recipes answer three questions it leaves open: who wakes the Thread, how a declined proposal stays declined, and how a chosen action is run once and reported.

**Verified on:** Core 0.28.0 (CLI protocol 123), the commands below run against a throwaway owner (`--data-dir` in a temporary directory) with a local fake model that issues one shell tool call. No real provider, mail account, Studio form, TUI, ACP agent or Windows owner was used. See [What was not verified](#what-was-not-verified).

Replace `THREAD_ID` with the chosen Thread's ID and `RECIPES` with the absolute path of the `recipes/` folder. Use one owner for every command.

## 1. Wake the Thread only for a real change

| Part | Does | Does not |
| --- | --- | --- |
| Schedule or Service | Runs one shell command for the Thread (`schedule add`, `service add`) | Start a model Turn |
| `recipes/watch-changes.sh` | Compares a local source with its own `seen` file; sends one message per new event | Call a model |
| Thread | Starts a Turn only when that message arrives; the skill's checklist then reads the saved facts | |

Schedule and Service are sibling objects of the Thread. Neither owns the other, and the layer owns neither.

`SOURCE` is any local file of `KEY<TAB>TEXT` lines (an exported inbox, a build log digest, a fixture). The script treats `TEXT` as data, never as an instruction.

Periodic check (here hourly):

```sh
shellboy schedule add --thread THREAD_ID --cron '0 * * * *' --description 'proactive-assistant watch' \
  --command 'sh RECIPES/watch-changes.sh /abs/path/events.tsv /abs/path/state'
```

Event-driven, no polling interval (`tail -F` wakes the scan once per appended line, following from the size the file had before the first scan, so a line appended during or right after that scan is not lost):

```sh
shellboy service add --thread THREAD_ID --name proactive-watch \
  --command 'sh RECIPES/watch-stream.sh /abs/path/events.tsv /abs/path/state'
```

Both run with `SHELLBOY_THREAD_ID` and `SHELLBOY_DATA_DIR` set, so the script needs no `--data-dir`. Pass the whole program as one `--command` string.

**What the script does.** It reads the owner's operation epoch from `status`. For each key not in `state/seen` it writes `KEY<TAB>OPERATION_ID` to `state/intent`, runs `shellboy message send --thread "$SHELLBOY_THREAD_ID" --operation-id EPOCH:proactive-wake-THREAD_ID-KEY --text 'Proactive assistant event KEY: …'`, and records the key in `seen` only after the owner reports success. The operation ID is a function of the epoch, the Thread and the key, so every attempt for an event uses the same ID.

**Exit status of `watch-changes.sh`.** `0`: every event is settled. `3`: the scan finished and at least one event is not settled yet (a refused or unconfirmed send, or no owner reachable); a later scan retries it. Any other status is a real failure (for example a missing `SHELLBOY_THREAD_ID`). `watch-stream.sh` keeps listening on `0` and `3` and exits with any other status, so an unsettled event does not stop the Service. An unsettled event is retried by the next scan: the next appended line, or the next Schedule run.

**One writer per state.** Run either the Schedule or the Service for one `STATE_DIR`, not both (the Service keeps a `follow.fifo` there); the script takes no lock. If two scans do overlap, they send the same operation ID, so the owner answers the second with the first send's saved outcome (verified below).

**Cost, as facts.**
- The Agent Guide states a scheduled command "runs shell commands without starting a model Turn". A Service is one long-running shell command.
- Observed on the fixture: three scans of an unchanged source left the Thread's History at 0 items and created no message; one new event produced one message (`assignment: new_run`, one Turn); the same event scanned again twice produced no further message.
- A configuration that asks the model "anything new?" on every occurrence starts one Turn per occurrence by construction: 24 per day at an hourly cron, whether or not anything changed. This recipe starts one Turn per new event, and none on a quiet day.
- `message send --max-model-requests N` bounds the new Run's own model requests. It is refused when the Thread already has an active Run (observed: `invalid_state`, `model_request_ceiling_requires_new_run`), and that refusal was replayed for the same operation ID, so the wake script does not use it.

**Duplicates and restarts, as facts.**
- A client-chosen operation ID is accepted only as `OPERATION_EPOCH:NAME`. Within one owner run, sending again with the same ID returned the first send's saved outcome (same `message_id`). Three scans of the same six events running at the same time sent twelve times in total and produced one `message_id` per event.
- A refused ID keeps replaying its refusal for the rest of that owner run (observed: `thread_not_found`, `operation_conflict`). The script leaves the event unsettled and prints the refusal; nothing is sent twice. After an owner restart the epoch, and so the ID, is new, and the next scan sends again. The same key with changed `TEXT` is `operation_conflict` under the same ID.
- The epoch changes when the owner restarts. For an event whose `intent` holds an earlier-epoch ID, the script asks `shellboy operation get --operation OLD_ID`: a saved result marks the event seen without sending (observed: the send was made, the `seen` record removed, the owner restarted; the next scan sent nothing and marked the event seen). No receipt (`operation_not_found`) or a saved refusal means that send did not wake the Thread, so the script sends under the current epoch. A pending receipt, or an owner that cannot be reached, leaves the event unsettled and sends nothing.
- A receipt is reclaimed after 24 hours. An event whose earlier attempt was applied but never recorded in `seen`, and whose receipt has since been reclaimed, is woken once more.
- If `state/` itself is lost, events already woken are woken again, once each.

**Stop (opt-out).** `layer remove` stops the per-Turn checklist only; observed: the Schedule stayed listed afterwards. Remove what the example created, by ID:

```sh
shellboy schedule list --thread THREAD_ID          # find the schedule_id by its description
shellboy schedule remove --schedule SCHEDULE_ID
shellboy service list --thread THREAD_ID           # find the service_id by its name
shellboy service stop --service SERVICE_ID         # stops the process (the tail child was gone afterwards)
shellboy service remove --service SERVICE_ID
```

## 2. Respect "no" and "none" from the next Turn on

The skill already sends typed Asks and treats `decline`, `none` and an unanswered duty as "authorizes nothing". To keep a declined proposal from coming back, the Thread needs an identity for a proposal and a rule for when it may return. Both come from facts Core already saves.

**Identity.** Write a key in each option title: `1. [key: build/lint@abc123] Review the failed lint check; use the build skill`. The key is `topic/object@version`; the version is the fact the proposal is about (a commit, a deadline date, a count). An operator who wants this adds one line to their layer: "Put `[key: topic/object@version]` at the start of each option's description." The skill file is unchanged; without the line the script finds no keys and reports nothing.

**Classes**, read from `message list --asked-by-thread THREAD_ID --to human --reply-state STATE` and `message get`:

| Saved fact | Class | Suppresses a re-offer? |
| --- | --- | --- |
| `reply.state: replied`, `action: accept`, `answer.choice` an offered number | `accepted` (the chosen key); `not-chosen` for the batch's other keys | accepted: yes; not-chosen: no |
| `replied`, `action: accept`, `choice: none` | `none` for every key of the batch | yes |
| `replied`, `action: decline` | `declined` for every key of the batch | yes |
| `reply.state: pending` | `open` | yes (do not duplicate) |
| withdrawn (`message get` shows `reply.state: cancelled`) | `withdrawn` | no |
| `ignored` | `ignored` | no |
| anything unreadable | `unknown` | yes; an unreadable reply is not a decline, and, as in the skill, nothing is sent when the state cannot be established |

Unanswered, withdrawn and ignored Asks are never read as "the person declined".

**Rule.** A candidate key is suppressed when the same full key is `accepted`, `declined`, `none` or `open`. The same `topic/object` with a different `@version` is a new fact and may be proposed again.

```sh
python3 RECIPES/proposal-history.py THREAD_ID                       # one JSON line per key
python3 RECIPES/proposal-history.py THREAD_ID --candidate build/test@ghi789
```

Observed on the fixture (five Asks: accepted 1, typed decline, none, still pending, withdrawn): the accepted, declined, none and pending keys were `suppress`; the withdrawn key and an unseen key were `eligible`; `build/test@ghi789` was `eligible` with the reason "build/test@def456 was declined, this is version ghi789".

**Gap.** There is no way to say "later" with a date. The skill defines no snooze choice and Core has no expiry fact. Adding a `later` choice means a new typed answer with a defined meaning and a place for its period; that needs a design decision, so the recipe does not simulate it.

## 3. Ask, choice, execution evidence, report

Nothing here stores state of its own, and there is no second reply-duty tracker: the Ask stays the source of truth, and the evidence is the Thread's saved shell executions.

1. **Authorize.** `shellboy message get --message ASK_ID` must show `reply.state: replied`, `reply.action: accept` and an offered number in `reply.answer.choice`. A decline, `none`, a pending, cancelled or ignored duty, or a missing answer authorizes nothing.
2. **Tag the action.** The action's command ends with `# proactive-ask:ASK_ID`, so its saved execution can be found by that text.
3. **Look for evidence first.** Every Turn that sees the replied Ask runs:

   ```sh
   python3 RECIPES/chosen-action.py THREAD_ID ASK_ID
   ```

   It reads `shellboy shell list --thread THREAD_ID --command-contains 'proactive-ask:ASK_ID'` and decides by the latest execution:

   | Status | Saved fact | Next step |
   | --- | --- | --- |
   | `ready` | no execution has the tag | run the action once, with the tag |
   | `in-progress` | `starting`, `running` or `stopping` | `shellboy wait --conditions-json '[{"type":"shell_ended","execution_id":"EXECUTION_ID"}]' --timeout-ms 30000`; never start a second run |
   | `succeeded` | `exited` with `exit_code` 0 | report; never run again |
   | `failed` | `exited` with a nonzero code | report the code; another attempt needs a new proposal |
   | `unknown` | `stopped` (or ended) without an exit code | reconcile: `shell read` the output, check the target; never run again on a guess |

4. **Report in the Thread's ordinary answer**, with the three facts kept apart: what was proposed, what the person approved (Ask ID and choice), and what ran (execution ID, state, exit code). Say "unknown" where the table says unknown.
5. **External agents.** A Shellboy-owned shell execution is evidence. An external agent's prompt ending is not: its internal background work cannot be observed here, so report it as unknown, not complete.

Observed on the fixture (owner restarted in the middle):

| Action | Before | After the action | After an owner restart |
| --- | --- | --- | --- |
| exits 0 | `ready` | `succeeded` | `succeeded` (the Ask still reads `replied`; no second run) |
| exits 7 | `ready` | `failed` | `failed` |
| `sleep 300`, restart while running | `ready` | `in-progress` | `unknown` (`stopped`, no exit code, the process was gone) |

A declined, `none`, pending and cancelled Ask each returned `authorized: false`.

## Known gaps

- **No restart-proof idempotency key.** A client-chosen operation ID must start with the current epoch, which changes at restart, and a refused ID replays its refusal until then. The recipes reconcile through `operation get` receipts instead, and a receipt that has been reclaimed (24 hours) cannot show that an earlier send was applied.
- **No "later" with a deadline** (recipe 2).
- **No typed link from an execution to an Ask.** The tag in the command text is a convention; it depends on the action's author.
- **Naming.** The list filter says `withdrawn`; `message get` says `cancelled`.

## What was not verified

- A real provider, a real Studio or TUI form answering the Ask, a real mailbox, an ACP agent as the woken Thread, a Windows or PowerShell owner, any Core other than 0.28.0 (protocol 123), and a send refused for a reason other than an unknown Thread.
- The `ignored` class: a human Ask cannot reach it (`message ignore` is for named recipients), so that row is read from the documentation.
- The skill's own quiet-day behaviour in a woken Turn, and whether the target Thread loads the skill (see the README's registration checks).
- Comparing an installed skill copy with this one, and long-running use: out of scope here.
