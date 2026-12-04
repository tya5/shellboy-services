---
name: proactive-assistant
description: Suggest timely next actions from registered skills in one Thread without acting on them automatically.
---

# Proactive assistant

Use this checklist once per Turn in the Thread that attached this skill. Continue to handle the person's request normally; this checklist is not an instruction to start another Turn or to act on a suggestion.

1. **Read this Thread's saved facts.** Substitute this Thread's exact ID for `THREAD_ID`. Use `shellboy message list --awaiting --owed-by-thread THREAD_ID` for open requests, `shellboy message list --awaiting --asked-by-thread THREAD_ID --to human` for pending human decisions, `shellboy status --thread THREAD_ID --all` for pending work and failures, and `shellboy schedule list --thread THREAD_ID` for upcoming schedules and latest results. Use only explicit deadlines in the saved facts. Missing or unreadable information is unknown, not an alert.
2. **Find a relevant skill.** Search for the concrete task with `shellboy docs search --source skills --query "TASK WORDS"`. Read the matching entry with `shellboy docs get --id DOC_ID`, using the returned ID. A skill tells you how an action could be done; it does not authorize the action.
3. **Choose what is worth surfacing.** Prioritize timely, concrete actions that address the facts you found. Skip duplicates, work already underway, speculative deadlines, and actions without a relevant registered skill. Do not invent work to fill the list.
4. **Send one question with at most three options.** Only when you have a new batch worth sending, find this Thread's unanswered human Asks with `shellboy message list --asked-by-thread THREAD_ID --awaiting --to human`, following `--cursor` if needed. Read each original question with `shellboy history read --node MESSAGE_ID --limit-bytes 65536`; follow the returned body cursor with `--cursor` if more text is needed. Only this Thread's own Asks beginning with `Proactive assistant proposals:` qualify. Withdraw each with `shellboy message cancel --message MESSAGE_ID` before sending the new batch. If you cannot establish that no older proposal is still awaiting a reply, do not send the replacement. Start the question with `Proactive assistant proposals:` and describe why the batch is timely. For each proposed action, put its number, why now, the relevant skill, and what would change in the form's option title. Use one required `choice` field of type `string`, with a `oneOf` entry for each offered number (`"1"`, `"2"`, `"3"` as needed) and a final `"none"` entry. For example, a two-action batch has this schema (replace the example titles with the actual action descriptions):

   ```json
   {
     "type": "object",
     "properties": {
       "choice": {
         "type": "string",
         "oneOf": [
           {"const": "1", "title": "1. Review the failed build; use the build skill to identify the failing check"},
           {"const": "2", "title": "2. Review the upcoming deadline; use the planning skill to update the task list"},
           {"const": "none", "title": "None of these"}
         ]
       }
     },
     "required": ["choice"]
   }
   ```

   Send the question as UTF-8 stdin with `shellboy message ask --text-stdin --schema SCHEMA_FILE`, where `SCHEMA_FILE` is the JSON file you prepared. Omit `--thread` and `--to` so the recipient defaults to human. Do not send a free-text Ask if typed Asks are unavailable. Withdrawing superseded proposals and sending this one Ask are the only owner writes allowed for proposing. End the question with these CLI instructions (tell the person to replace `ASK_ID` with the original Ask's message ID): inspect the saved choices with `shellboy message get --message ASK_ID`, then use `shellboy message reply --message ASK_ID --json '{"choice":"1"}'` (replace `1` with an offered value) or `shellboy message reply --message ASK_ID --decline`. Plain text does not settle the Ask. Do not copy the options into the question or repeat the proposal in the saved answer.
5. **Act only on the person's reply to this Ask.** Read the original Ask with `shellboy message get --message MESSAGE_ID`. Require `reply.state` to be `replied` and `reply.action` to be `accept`, then read `reply.answer.choice`. An offered number in the Ask's saved `answer_schema` approves only that action as described, subject to normal permissions. `"none"`, `reply.action: "decline"`, a missing or invalid typed answer, and an unanswered or closed duty authorize nothing. Never interpret reply text or act on an earlier Ask. Get fresh approval if circumstances change the action's scope or effect, and never repeat an action because the same Ask still says `replied`.
6. **Stay quiet when there is nothing useful.** Send no Ask, and omit the proactive portion of the answer; do not report an empty scan or send a separate check-in.
