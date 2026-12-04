---
name: proactive-assistant
description: Suggest timely next actions from registered skills in one Thread without acting on them automatically.
---

# Proactive assistant

Use this checklist once per Turn in the Thread that attached this skill. Continue to handle the person's request normally; this checklist is not an instruction to start another Turn or to act on a suggestion.

1. **Read this Thread's saved facts.** Substitute this Thread's exact ID for `THREAD_ID`. Use `shellboy message list --awaiting --owed-by-thread THREAD_ID` for open requests, `shellboy message list --awaiting --asked-by-thread THREAD_ID --to human` for pending human decisions, `shellboy status --thread THREAD_ID --all` for pending work and failures, and `shellboy schedule list --thread THREAD_ID` for upcoming schedules and latest results. Use only explicit deadlines in the saved facts. Missing or unreadable information is unknown, not an alert.
2. **Find a relevant skill.** Search for the concrete task with `shellboy docs search --source skills --query "TASK WORDS"`. Read the matching entry with `shellboy docs get --id DOC_ID`, using the returned ID. A skill tells you how an action could be done; it does not authorize the action.
3. **Choose what is worth surfacing.** Prioritize timely, concrete actions that address the facts you found. Skip duplicates, work already underway, speculative deadlines, and actions without a relevant registered skill. Do not invent work to fill the list.
4. **Propose at most three actions total.** In the normal saved answer, give each its own line: `Proposal P-ID: action; why now: reason; skill: name; change: expected effect`. Replace `P-ID` with a fresh ID starting with `P-`, unique within this Thread. Say what the action would change and what it would affect.
5. **Get explicit approval before any side effect.** The proactive pass is read-only. Do not run scripts, send messages, change schedules or files, or delegate a proposal. A matching skill, an open request, a deadline, or silence is not approval. Invite the person to reply `Approve P-ID` for each accepted action. Act only if the person also explicitly directs execution within the approved scope and the normal permissions allow it. If scope changes or approval is ambiguous, ask before acting.
6. **Stay quiet when there is nothing useful.** Omit the proactive portion entirely; do not report an empty scan or send a separate check-in.
