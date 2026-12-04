# Proactive assistant trial

This Markdown-only example helps one chosen Thread notice useful next actions. It does not start new Turns, run proposals automatically, or change Core or other skills.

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

## Count proposals and approvals

Like the skill-usage tally, use a bounded window from the selected Thread's saved History. No new storage or index is needed:

```sh
shellboy history window --thread THREAD_ID --before 170 --after 0
```

- Count each distinct `P-ID` on a `Proposal P-ID:` line in a saved final assistant answer once. Skip tool calls, commentary, examples and quoted text. If the window excerpt is ambiguous or clipped, read the original answer using its node ID: `shellboy history read --node NODE_ID --end-message-only`.
- Count a proposal as accepted only when a later human message in the same Thread explicitly approves that exact ID (for example, `Approve P-ID`). Ignore repeated approvals, quoted approvals, assent without a clear match, and references to proposals outside the measured window. An approval is not evidence that execution occurred.
- Report the window and both counts together. Use the same window rule for comparisons, and report unreadable History as unknown, not zero.
