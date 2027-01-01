---
name: spoken-notices
description: Set up a local macOS Shellboy service that says one short sentence when a conversation needs the person or reports requested work done.
metadata:
  category: service
  platforms: macos
---

## Purpose

When the person says “確認が要るときに声で教えて” (“Tell me aloud when you need my attention”), ask the questions below and show the setup plan before applying it. The service watches one approved Shellboy owner: a pending question for the person, an explicit completion Ask addressed to `voice`, or work that failed or is waiting for recovery. It says, for example, “お知らせです。予約の確認画面から質問が1件あります。” or “There is a question from Booking review.” It does not read the Ask body aloud or log its text. It reads local owner data and macOS screen/session facts, writes a private local ID journal, and passes one sentence to the selected voice command on stdin. The default voice is local; the recipe does not contact an external system.

## Not built

No microphone, speech recognition, spoken answers, phone notices, ordinary completion notices, Studio page, listener port, or new Core API. This is a macOS example, not a Windows or Linux service. Usage-limit recovery waits are never spoken, with or without automatic retry: Core v0.33.0 exposes the quota reset, not a typed decision that this Turn will resume. The presence check is a heuristic, not proof of who is standing near the Mac. Use this only where the approved wording can be heard by others nearby.

## Prerequisites

- Shellboy Core v0.34.0 or later and the running local owner to watch. The service belongs to the Thread that builds it and runs under the Mac login account it watches, with `shellboy` on its service PATH.
- A working Python 3.10+ executable, for example a prebuilt [python.org macOS installer](https://www.python.org/downloads/macos/) or an existing working Python. macOS supplies `/bin/sh`, `/usr/sbin/ioreg` and `/usr/bin/say`; do not assume the `/usr/bin/python3` shim works without Apple's developer tools. No compiler or pip dependencies are needed.
- A private, durable local folder per watched owner, with permission to write settings and state. Do not share a folder between owners. To let Threads discover this recipe, [register Services as a Docs source](../../docs/install.md#register-services-docs-and-recipes).

## Questions to ask the person

1. Which local owner and Mac login account are in scope? This watches the owner rather than just the building Thread. Archived questions still count; archived stopped work does not. Confirm which Thread owns the service and its name (`spoken-notices` by default).
2. Where should the private folder and its settings/marked IDs live? Confirm permission to write there and to register the service. No credentials are needed; do not ask for secrets.
3. Japanese or English? Which voice? Are names safe to say aloud, or should it only say that there is something? Which of questions, requested completions, and stopped work should speak (all on by default)?
4. How long since input still counts as nearby (default five minutes)? Any quiet hours in this Mac's local time (default none)? Explain that locked, away, or quiet notices are held as long as the underlying items remain open and counted once on return.
5. Show the intended files, owner, service command, voice and silent verification. Always list all three notice kinds (waiting questions, requested completions, and stopped work) as on or off in the plan, even for a general request. Leave all three on unless the person says otherwise. Ask for approval before setup and before any test that actually plays sound.

## Steps

1. In the approved owner’s building Thread, use a private folder with mode `0700`. Install `notice.py` there with `settings.json` (mode `0600`). Start with the following settings; `quiet` is empty or `["22:00", "07:00"]` for overnight quiet hours. Use `generic: true` to hide all names and content. Remove unwanted kinds from `enabled`.

   ```json
   {"language":"ja","idle_seconds":300,"quiet":[],"generic":false,
    "enabled":["human","voice","stopped"],"speak":["/usr/bin/say"]}
   ```

   Use a JSON argv array, beginning with an absolute executable. The command reads one UTF-8 sentence on stdin, runs in the private folder and must exit within 30 seconds. Select an installed voice by adding `"-v","VOICE_NAME"` to the `say` array. For silent verification instead use `"speak":["/usr/bin/say","-o","notice.aiff"]` (writes a file, not sound), or the text file sink in the test.

2. Check the chosen absolute interpreter path and `command -v shellboy` in the owner environment. In the building Thread, with its usual Shellboy owner selectors, run the following, substituting the approved paths. `service add` starts it immediately; use the silent setting first. Quote the actual paths for the owner's configured shell; do not interpolate untrusted conversation text into the command.

   ```sh
   shellboy service add --thread "$SHELLBOY_THREAD_ID" --name spoken-notices \
     --cwd '/absolute/private/spoken-notices' \
     --command 'exec "/absolute/path/to/python3" -B notice.py'
   ```

   The managed service inherits its owner's data directory and socket; the script explicitly uses that data directory for CLI reads. It does not select a default profile if that variable is missing. There is no artifact page or callable endpoint.

3. A Thread asked to report requested completion uses `shellboy message ask --to voice --text 'Tests completed; details are in this conversation.'` from its model shell. This is a saved Ask, not a one-way delivery API: the service does not reply to or ignore it. The person can close it from Shellboy; the local mark only controls speech. Never use this path for all finishing Turns.

4. `events wait` wakes on changes; the service pauses at least five seconds between looks, including after read failures. A failed or timed-out read leaves marks alone, logs one generic line per outage, and retries. The service requires this account's unlocked console login and recent keyboard/pointer input (`ioreg`); unreadable presence facts leave it silent. It counts existing open items at startup and groups open unseen items on return. Immediately before marking it rereads the open sets, dropping items already answered or closed. Closure after that read can still race speech. A cursor resync rereads current state, not past closed notices or transient Turn states.

5. The same folder keeps `watch.lock` and `marked.json` (marked IDs only, split by notice kind). A complete read removes marks for IDs no longer listed; an archived failure that becomes visible again, or a Turn that resumes and stops again, can then be spoken once more, while a capped or failed read does not retire marks. The service reads at most ten pages of 100 per list on each pass. If the first read of an enabled list is incomplete, it says “at least N” and marks only the notices it could read. Preserve the journal across service and owner restarts. IDs are flushed before calling the speaker: stopping between those steps can lose a notice but never retries it. A failed speaker emits one generic line, no sentence and no second try. Details remain in Shellboy. The script writes no other notice data; the silent file sink is an explicit test output. Ask before switching from silent verification to audible output, then stop and start the same service after updating settings.

### Other voices

- [VOICEVOX](https://voicevox.hiroshiba.jp/)
- [AivisSpeech](https://aivis-project.com/)

## Verification

- Run `python3 -B recipes/spoken-notices/test-notice.py`. It uses a fake Shellboy owner, fake macOS session and idle facts, and a command that writes stdin to a temporary text file. It never plays sound or opens a microphone. Verify the reported lines and the silent rows; a speaker failure should log only the generic error.
- After approval, use the silent speaker and `shellboy service list --thread THREAD_ID` to confirm the registered service is running on the intended owner. Have an approved test Thread's own model run `shellboy message ask --to human` to create one harmless pending question; running that command outside the model Thread does not create a named Ask. While unlocked and recently active, verify one new output (for `say -o`, check `notice.aiff`), not a reread of the body. If old items are open at startup, expect a count first. Check errors through the service execution's `shell read`, not by dumping its environment.
- Restart the service with its journal intact and verify the earlier question does not produce another output. After a Core restart, check the service list; if the service is not running, explicitly start it by ID, keeping the same folder. Only the maintainer verifies audible delivery at the Mac, after the silent checks.

## Stop/remove/revoke

Use `shellboy service list --thread THREAD_ID` to identify the service, then `shellboy service stop --service SERVICE_ID`. Use `shellboy service remove --service SERVICE_ID` only after confirmation, and verify it is gone from the service list. The script, settings, ID journal, and any silent test file remain locally. Keep the journal if reinstating the service; resetting it makes old open items eligible again. Ask before deleting any files. There are no credentials or artifacts to revoke.
