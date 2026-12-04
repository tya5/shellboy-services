---
name: proactive-assistant
description: Suggest timely next actions from registered skills in one Thread without acting on them automatically.
---

# Proactive assistant

Use this checklist once per Turn in the Thread that attached this skill. Continue to handle the person's request normally; this checklist is not an instruction to start another Turn or to act on a suggestion.

1. **Read this Thread's saved facts.** Substitute this Thread's exact ID for `THREAD_ID`. Use `shellboy message list --awaiting --owed-by-thread THREAD_ID` for open requests, `shellboy message list --awaiting --asked-by-thread THREAD_ID --to human` for pending human decisions, `shellboy status --thread THREAD_ID --all` for pending work and failures, and `shellboy schedule list --thread THREAD_ID` for upcoming schedules and latest results. Use only explicit deadlines in the saved facts. Missing or unreadable information is unknown, not an alert.
2. **Find a relevant skill.** Search for the concrete task with `shellboy docs search --source skills --query "TASK WORDS"`. Read the matching entry with `shellboy docs get --id DOC_ID`, using the returned ID. A skill tells you how an action could be done; it does not authorize the action.
3. **Choose what is worth surfacing.** Prioritize timely, concrete actions that address the facts you found. Skip duplicates, work already underway, speculative deadlines, and actions without a relevant registered skill. Do not invent work to fill the list.
4. **Send one question with at most three options.** If an earlier proposal batch is still awaiting a reply, do not send another. Use `shellboy message ask --text-stdin` with the question as UTF-8 input. Omit `--thread` so the recipient defaults to human. Start the question with `Proactive assistant proposals:`; number the actions `1`, `2`, `3` as needed, with why now, the skill, and what each action would change. End with `Reply with one option number or none.` This single Ask is the only write allowed for proposing; it puts the question in Inbox and the Thread's question card. Do not repeat it in the saved answer.
5. **Act only on the person's reply to this Ask.** Check `shellboy message get --message MESSAGE_ID` for the proposal Ask. Require `reply.state` to be `replied` and use its `reply.node_id` to read the linked human answer with `shellboy history read --node REPLY_NODE_ID`. Handle only the current reply, not approvals discovered in earlier history. One unambiguous number from this batch approves only that option as described, subject to normal permissions. `none`, an unrelated or unclear reply, an unanswered or closed duty, or an unavailable reply body authorizes nothing. If circumstances have changed the proposal's scope or effect, get fresh approval; never repeat an action because the old Ask still says `replied`.
6. **Stay quiet when there is nothing useful.** Send no Ask, and omit the proactive portion of the answer; do not report an empty scan or send a separate check-in.
