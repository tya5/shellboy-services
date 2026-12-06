---
name: kanban-cgi
description: Set up a read-only kanban board page backed by a named shellboy-cgi service in the same Shellboy Thread.
metadata:
  category: local-service
  platforms: macos,linux,windows
---

## Purpose

Create a portable, static Shellboy app page and a separate local service. The page calls the named `kanban` service in the Thread that owns the artifact. The service's `refresh` handler returns the local board JSON; the page renders it. The service has both POSIX shell and PowerShell handlers for the same route. This sample is read-only and makes no network requests. Use it to learn the artifact-to-service flow, not as a multi-user hosted board.

## Not built

- `shellboy-cgi` is a prebuilt binary in the Services platform archive. Its contract is: `shellboy-cgi FOLDER`; `POST /<name>` runs `FOLDER/handlers/<name>.sh`, `.ps1`, or `.cmd`; the request body is stdin, stdout is the response, and non-zero exit becomes a typed error.
- The Core `service.endpoint` read (#462) and Studio named `shellboy.call(serviceName, path, body)` API (#177) must be present in the installed versions. These capabilities are not added by this recipe.
- No task creation/editing API, external kanban integration, OAuth, credential storage, MCP bridge, installer, registry, public listener, or Core modification is provided.

## Prerequisites

For discovery from any Thread on your selected owner, [register the extracted
Services docs and recipes as the `shellboy-services` Docs source](../../docs/install.md#register-services-docs-and-recipes).

- Shellboy Core with named services and the endpoint lookup from #462, and Studio with the named-service app API from #177.
- A released `shellboy-cgi` binary for the current operating system, available on `PATH`.
- POSIX `sh` on macOS/Linux, or PowerShell on Windows. The recipe registers only the handler for the current platform; keep both files in the service folder so the other platform can use the same recipe.
- A Shellboy Thread in which you can add a service and a `shellboy-app:` artifact. The service and artifact must belong to that same Thread.
- A place outside the artifact folder for the service files. The sample contains only local sample board data and needs no credentials.

## Questions to ask the person

Before creating anything, ask:

1. Which Thread should own both the app artifact and its `kanban` service? Confirm its ID/name in the intended Shellboy session.
2. Where should the service folder and its board data live? The app page is separate and must not contain service credentials or runtime endpoint data.
3. Is a read-only board sufficient? This recipe cannot create, move, or delete cards. Ask before adding any write operations.
4. Should the example sample cards be kept, replaced, or removed? Do not overwrite an existing `board.json`.
5. Which platform and shell will run the service, and is the required `shellboy-cgi` binary installed?
6. What page title should the artifact use? Confirm the service name `kanban` or agree on another name and update the app call to match.

Do not ask for passwords, tokens, or secret values; this recipe does not need them.

## Steps

1. After the person approves the plan, copy `app/index.html` to a new app folder and copy `service/` to a separate service folder. Do not put the service folder inside the app folder. Copy `service/data/board.json` only if the destination does not already contain board data; never overwrite existing data.
2. Keep `handlers/refresh.sh` and `handlers/refresh.ps1` beside one another. The POSIX handler reads `data/board.json` relative to the service folder and writes that JSON to stdout. The PowerShell handler does the same. The request body is unused. Do not add diagnostic output to stdout; CGI stdout is the response.
3. Check that the handler for the current OS is executable/available and that `shellboy-cgi` is on `PATH`. On POSIX, from the service folder, run `chmod +x handlers/refresh.sh` if needed. Do not install or build a missing binary as part of this recipe.
4. From a terminal connected to the chosen Thread, register and start the named service, substituting the absolute service folder path:

   POSIX shell:

   ```sh
   shellboy service add --thread "$SHELLBOY_THREAD_ID" --name kanban --cwd "/absolute/path/to/kanban-service" --command 'shellboy-cgi .'
   ```

   PowerShell:

   ```powershell
   shellboy service add --thread $env:SHELLBOY_THREAD_ID --name kanban --cwd 'C:\path\to\kanban-service' --command 'shellboy-cgi .'
   ```

5. Register the app folder as an artifact of that exact same Thread. Use an absolute path and an agreed title:

   ```sh
   shellboy artifact add --thread "$SHELLBOY_THREAD_ID" --uri "shellboy-app:/absolute/path/to/kanban-app" --title "Kanban"
   ```

   In PowerShell, use `$env:SHELLBOY_THREAD_ID` and a `shellboy-app:C:\path\to\kanban-app` URI. Confirm the exact URI syntax accepted by the installed Core before registering it.
6. Open the artifact in Studio. The page calls `shellboy.call("kanban", "/refresh", {})`; Studio resolves `kanban` in the artifact's owning Thread and forwards the request with the service token. No Thread ID or token is supplied by the page.

## Verification

1. Confirm `shellboy service list --thread "$SHELLBOY_THREAD_ID"` shows the `kanban` service running. On Windows, pass `$env:SHELLBOY_THREAD_ID`.
2. Open the artifact in Studio and press **Load board**. Confirm the sample cards appear and the displayed status reports a successful response.
3. Change `service/data/board.json` only after confirming the chosen copy and preserving a backup if it contains anything valuable. Press **Load board** again and check that the new cards render. This sample reload is an explicit user action; it does not silently poll.
4. Stop the service using its ID from `shellboy service list --thread ...` and `shellboy service stop --service SERVICE_ID`. Press **Load board** again and confirm the page reports the backend error. Start it again only with the person's approval.
5. If the installed `shellboy-cgi` binary or the required Core/Studio API is unavailable, stop here and report the missing prerequisite. Do not claim that the sample has run.

## Stop/remove/revoke

1. Identify the service ID with `shellboy service list --thread "$SHELLBOY_THREAD_ID"`. Stop it with `shellboy service stop --service SERVICE_ID`, then remove it with `shellboy service remove --service SERVICE_ID` after the person confirms. Substitute the PowerShell environment variable on Windows.
2. Identify the artifact ID with `shellboy artifact list --thread "$SHELLBOY_THREAD_ID"`. Remove only the confirmed artifact using `shellboy artifact remove --artifact ARTIFACT_ID`.
3. The copied app folder, service folder, and `data/board.json` remain on disk. Ask before deleting any of them; preserve the board file unless the person requests deletion.
4. No credentials are created by this recipe, so there is nothing to revoke. If a future version adds an external integration, revoke its credentials at their issuing provider separately.
5. Verify removal by listing the Thread's services and artifacts again. Do not remove a service or artifact with a similar name unless its ID is confirmed.
