---
name: github-notifications
description: Poll GitHub mention notifications using the person's existing gh login and deliver new mentions to one Shellboy Thread.
metadata:
  category: receiving-trigger
  platforms: macos,linux
---

## Purpose

Run the read-only receiving-trigger binary against GitHub notifications using `gh`'s existing login. It filters mention notifications, normalizes each to an ID, title, summary, and source URL, persists delivered IDs in a cursor file, and sends each new item to the chosen Shellboy Thread. A successful poll only reads notifications; it does not mark them read, subscribe, comment, or change GitHub data.

## Not built

- No webhook server, OAuth flow, credential store, retries/backoff loop beyond the next required poll interval, durable queue, or write access to GitHub.
- The trigger sends only to the configured Thread. It does not approve or act on a notification.
- The recipe does not create a GitHub token. If `gh` login expires, the trigger sends one expiry notice and exits; it does not keep trying or relogin.
- This shell source adapter is for POSIX shell (macOS/Linux). Windows requires an equivalent reviewed source adapter; do not improvise one silently.

## Prerequisites

For discovery from any Thread on your selected owner, [register the extracted
Services docs and recipes as the `shellboy-services` Docs source](../../docs/install.md#register-services-docs-and-recipes).

- A built `shellboy-trigger` binary on `PATH`.
- `gh` installed and already authenticated as the intended GitHub account (`gh auth status` succeeds).
- A Shellboy owner reachable by `shellboy message send`, and the exact recipient Thread ID.
- POSIX `sh`, `mktemp`, and `grep`.
- A person-selected poll interval in positive seconds; this recipe has no interval default.
- A durable local path for the cursor file. Back it up with the service config if preserving deduplication across reinstalls matters.

## Questions to ask the person

1. Which existing GitHub `gh` account should be used? Ask them to confirm `gh auth status`; do not request a token.
2. Which Shellboy Thread ID should receive mention notifications?
3. What polling interval in seconds do they choose? Require an explicit positive value.
4. Where should the cursor file live, and should previously seen mentions be included on first run?
5. Are mention notifications appropriate for this Thread, including repository names and titles? The source URL is included in each message.
6. What should the person do after the trigger stops on expired login? They must renew `gh` auth themselves and explicitly restart the service.

## Steps

1. After approval, install/copy `poll-mentions.sh` into a private service folder and make it executable. Keep the script and cursor outside any app artifact. Do not add a credential to the folder.
2. Test the existing login: `gh auth status`. Confirm the account with the person before proceeding.
3. Choose a positive interval and cursor path explicitly. Register the trigger in the intended Thread. Replace each placeholder with the person's chosen values:

   ```sh
   shellboy service add --thread THREAD_ID --cwd /absolute/path/to/github-notifications --command 'shellboy-trigger --interval-seconds INTERVAL --source /absolute/path/to/github-notifications/poll-mentions.sh --thread THREAD_ID --data-dir /absolute/path/to/shellboy-data --cursor /absolute/path/to/github-notifications/cursor.json'
   ```

   The required interval flag has no default. `--data-dir` must refer to the Shellboy owner which can send to that Thread. The source program runs `gh auth status` and the read-only `gh api notifications` endpoint; it never receives a token as an argument or prints credentials.
4. Starting from an empty cursor delivers all matching current mention notifications. If the person wants a baseline without sending existing mentions, first run a reviewed baseline procedure before service start; do not silently prefill or reset a cursor.

## Verification

1. Confirm `shellboy service list --thread THREAD_ID` shows the trigger running.
2. Check that a new mention message includes its title and `https://github.com/notifications/threads/<id>` source URL. The trigger sends one message per newly observed ID.
3. Run the source adapter once manually only with the person's approval; confirm it prints JSON and makes no write request. Do not paste private notification data into an unrelated Thread.
4. Simulate an expired login only in a test account if the person approves. Confirm one expiry notice is delivered and the service exits; do not revoke the person's real login to test this.
5. If polling or message delivery fails, the trigger logs the error and waits exactly the selected interval before its next poll. It does not perform an immediate retry or queue failed messages.

Offline regression check: `sh recipes/github-notifications/test-poll-mentions.sh`
uses a fake `gh` on `PATH`. It verifies that mentions from multiple pages form
one JSON array, that failed authentication or HTTP 401 reports expiry, and that
usage errors and other API failures exit nonzero with stderr and no partial
JSON. No live account or service is used in this check.

## Stop/remove/revoke

1. Stop the service using the service ID shown by `shellboy service list --thread THREAD_ID`, then remove it only after confirmation.
2. The cursor file remains and records delivered notification IDs. Ask before deleting it; deleting it causes prior mentions to be eligible again.
3. No credentials are created by the recipe. If the person chooses to log out, they must run `gh auth logout` themselves and confirm the selected account; this can affect other tools and is not part of service removal.
4. Verify the service is stopped and removed from the Thread's service list. Do not modify GitHub notifications during cleanup.
