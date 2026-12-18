# Proactive assistant trial

This example helps one chosen Thread notice useful next actions. The skill itself is Markdown-only. It does not start new Turns, act before a person chooses an option, or change Core or other skills. The optional [recipes](RECIPES.md) add three small scripts for waking the Thread on a real change, remembering a declined proposal, and running a chosen action once.

## Attach or remove

Use a Core build that supports `message ask --schema` and saved typed replies (Core #579). This example does not fall back to text approvals.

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

## Recipes

[RECIPES.md](RECIPES.md) holds three opt-in recipes built from existing commands: wake the Thread through a Thread-owned Schedule or Service only when a script finds a change, respect declined and `none` proposals from saved typed Ask facts, and carry a chosen option to a reported result without running it twice. Creating a Schedule or Service is a separate operator action; installing the skill creates none. `layer remove` does not stop them; RECIPES.md lists how to remove exactly what the recipes created.

## Answer a proposal

Use the CLI; the commands below work without a Studio or TUI form. Replace `ASK_ID` with the original Ask's message ID. Inspect `answer_schema.properties.choice.oneOf` for the saved choices:

```sh
shellboy message get --message ASK_ID
```

Submit one offered value (here `1` is an example), or decline instead:

```sh
shellboy message reply --message ASK_ID --json '{"choice":"1"}'
shellboy message reply --message ASK_ID --decline
```

Run only one reply command. Choosing `none` or declining approves nothing. Plain text does not settle a typed Ask.

## Count proposals and choices

The skill delivers one human Ask per batch, with up to three numbered options and `none`. Only a saved typed acceptance selecting one of that Ask's numbered options approves an action. Before a new batch is sent, the skill withdraws only its own unanswered proposal Asks, leaving at most the latest batch open. It does not withdraw anything when there is no replacement to send. Withdrawn batches keep their history and count as cancelled, not accepted.

Use the chosen Thread's sent human Asks and their saved reply states, not assistant answer excerpts. Query each current CLI state (follow `--cursor` as needed):

```sh
for state in awaiting replied withdrawn ignored; do
  shellboy message list --asked-by-thread THREAD_ID --to human --reply-state "$state"
done
```

- Read original bodies in bounded pages: when a body cursor is returned, repeat the same node read with `--cursor CURSOR` until you have the text needed. A metadata-only read does not return the body.
- Deduplicate by Ask message ID. Read the original question with `shellboy history read --node MESSAGE_ID --limit-bytes 65536` and count only typed Asks beginning with `Proactive assistant proposals:`. Check `shellboy message get --message MESSAGE_ID` for the saved `answer_schema` and `reply` object. Count one batch per matching Ask; for an option-level count, count the numbered entries in `answer_schema.properties.choice.oneOf`, excluding `none`.
- Count one accepted option only when `reply.state` is `replied`, `reply.action` is `accept`, and `reply.answer.choice` is an offered number. A typed decline or an accepted `none` approves nothing. Pending, ignored, and withdrawn (cancelled) Asks do not count as accepted. Missing or unreadable data is unknown, not a decline. Do not parse linked reply text or count pre-typed trial Asks in these totals.
- Report the measured scope, batch and option totals, and accepted count. Acceptance is not evidence of execution. No new storage is needed.
