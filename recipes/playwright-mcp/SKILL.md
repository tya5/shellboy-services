---
name: playwright-mcp
description: Use a pinned Playwright MCP stdio server for one-shot browser tool calls through shellboy-mcp.
metadata:
  category: mcp-cli
  platforms: macos,linux,windows
---

## Purpose

Configure the local `shellboy-mcp` CLI to start the pinned Playwright MCP package as a fresh stdio process for each list/schema/call operation. The bridge prints the exact command, passes only explicitly allow-listed environment variables, and exposes the server's tools without adding browser support to Shellboy Core. A new server per call means browser state is not preserved across separate bridge commands.

## Not built

- No OAuth, remote MCP, daemon/broker, server registry, or credential store.
- No persistent browser session from one CLI call to the next. A stateful browser should run as a Shellboy service and be called over HTTP only if that server provides a compatible HTTP endpoint; this recipe does not create that conversion.
- No automatic browser profile selection, account login, permission grants, or approvals for consequential actions.
- No `@latest` package selector. This recipe pins `@playwright/mcp@0.0.40`; review and deliberately update the pin if a newer version is needed.

## Prerequisites

- The built `shellboy-mcp` binary on `PATH`.
- Node.js/npm with `npx` available; the first invocation may fetch the explicitly pinned package.
- A person-selected browser choice and target website. Do not point it at a sensitive account without explicit approval.
- A private configuration-file location. It contains no secret by default.
- If a server ever needs a static secret, the person must place it in the environment of the bridge service and list only that variable name under `env_allow`; never put secret values in this JSON file or command arguments.

## Questions to ask the person

1. Which browser should Playwright use, and is a fresh browser instance per call acceptable? Explain that state does not carry over between CLI calls.
2. Which sites and data may the browser read? Confirm the exact domain and whether downloads are allowed.
3. Should browser actions be read-only? Require explicit approval before any submit, purchase, delete, or other consequential action.
4. Does the person's task actually require persistent state? If yes, stop and choose a Shellboy service approach only when an HTTP-compatible endpoint is available; do not pretend this stdio recipe preserves state.
5. Are any environment variables required? Ask for variable names and where the person will set them, not secret values. Allow-list the minimum names.
6. Where should the config file live, and who can read it?

## Steps

1. After the person approves, write a private config file such as `playwright-mcp.json`:

   ```json
   {
     "servers": [
       {
         "name": "playwright",
         "version": "0.0.40",
         "command": ["npx", "--yes", "@playwright/mcp@0.0.40"],
         "env_allow": []
       }
     ]
   }
   ```

   Do not add `@latest`. `env_allow` is an allow-list of variable names read from the bridge process environment; values are injected only into the child MCP server process. The bridge prints the command argv but never prints environment values.
2. List the configured server and check status without starting it:

   ```sh
   shellboy-mcp --config /absolute/path/playwright-mcp.json list-servers
   shellboy-mcp --config /absolute/path/playwright-mcp.json status
   ```

3. Inspect tools and a selected tool's input schema before calling anything:

   ```sh
   shellboy-mcp --config /absolute/path/playwright-mcp.json list-tools playwright
   shellboy-mcp --config /absolute/path/playwright-mcp.json schema playwright browser_navigate
   ```

4. Review the printed exact command and requested tool arguments with the person. Make one explicit call using JSON arguments, for example:

   ```sh
   shellboy-mcp --config /absolute/path/playwright-mcp.json call playwright browser_navigate '{"url":"https://example.com"}'
   ```

   The server starts for this call and exits afterward. Do not put secret values in JSON arguments. Each call starts a new process, including the next call to navigate or inspect.
5. Keep commands and allowed environment names minimal. Do not place browser profile cookies or login state in the config file or copy them into the app folder.

## Verification

1. Confirm `list-servers` shows exactly the approved `playwright` pin and `status` lists only approved environment variable names as present/missing.
2. Use `list-tools` and `schema` to inspect the selected operation before any call.
3. First call a harmless read-only page such as `https://example.com`; confirm the bridge prints its exact argv and returns MCP tool output.
4. Confirm a separate call starts a separate server process and does not claim to preserve the previous browser state.
5. If the requested workflow needs persistent browser state, stop; do not silently switch to a long-running process or broader environment access.

## Stop/remove/revoke

1. `shellboy-mcp` is a one-shot CLI and does not leave a bridge daemon running. Each MCP server child is terminated after its operation.
2. Remove the private configuration file only after confirmation. It contains server command metadata, not secrets.
3. Remove any environment allow-list entries and unset the corresponding variables in the service environment after the person's approval. This recipe does not create OAuth credentials to revoke.
4. If `npx` cached the pinned package, explain that the npm cache remains; ask before clearing shared caches.
5. Verify no `shellboy-mcp`-launched MCP process remains and do not delete browser profiles or cookies as part of cleanup.
