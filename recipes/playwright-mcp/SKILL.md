---
name: playwright-mcp
description: Use pinned Playwright MCP through shellboy-mcp for one-shot calls or run it as a persistent Thread service over local Streamable HTTP.
metadata:
  category: mcp-cli
  platforms: macos,linux,windows
---

## Purpose

Use the pinned Playwright MCP package in either of two explicit modes. The `shellboy-mcp` CLI starts a fresh stdio process for each list/schema/call operation. For work that must preserve browser state, run Playwright MCP's HTTP server as a long-running Shellboy Thread service and connect with an MCP client that supports Streamable HTTP. The service shares one browser context among its HTTP clients while it runs; a service restart ends that live context. Neither mode adds browser support to Shellboy Core.

## Not built

- No OAuth, remote MCP, daemon/broker, server registry, or credential store.
- `shellboy-mcp` supports one-shot Streamable HTTP calls, but opens a new MCP session per invocation. For the stateful Thread-service workflow, use a client that keeps a session across calls.
- The Playwright HTTP server does not publish or validate Shellboy's named-service endpoint token. Do not register it as a named service or expose it through `shellboy.call`; use its loopback URL only with a local MCP client. Every local process that can reach the port can use the server.
- No automatic browser profile selection, account login, permission grants, or approvals for consequential actions.
- No `@latest` package selector. This recipe pins `@playwright/mcp@0.0.40`; review and deliberately update the pin if a newer version is needed.

## Prerequisites

For discovery from any Thread on your selected owner, [register the extracted
Services docs and recipes as the `shellboy-services` Docs source](../../docs/install.md#register-services-docs-and-recipes).

- The built `shellboy-mcp` binary on `PATH`.
- Node.js 20 or newer and npm with `npx` available; the first invocation may fetch the explicitly pinned package. Keep `PATH` allow-listed so the isolated child environment can locate `npx` and `node`.
- A person-selected browser choice and target website. Do not point it at a sensitive account without explicit approval.
- A private configuration-file location. It contains no secret by default. Set it to owner-only permissions (POSIX `chmod 600`).
- If a server ever needs a static secret, the person must place it in the environment of the bridge service and list only that variable name under `env_allow`; never put secret values in this JSON file or command arguments.

## Questions to ask the person

1. Which browser should Playwright use, and is a fresh browser instance per call acceptable? Explain that state does not carry over between CLI calls.
2. Which sites and data may the browser read? Confirm the exact domain and whether downloads are allowed.
3. Should browser actions be read-only? Require explicit approval before any submit, purchase, delete, or other consequential action.
4. Does the task need browser state to survive between tool calls? If so, choose the HTTP Thread-service mode below. Explain that state lasts only for that service execution and does not survive a restart.
5. Is the person comfortable with any local process being able to connect to the loopback MCP server? The package does not validate Shellboy's service endpoint token; do not use this mode on a shared/untrusted machine.
6. Which local port should the service use? Check that it is unused before starting the service.
7. Are any additional environment variables required? Ask for variable names and where the person will set them, not secret values. Allow-list only `PATH` and the minimum additional names.
8. Where should the config file live, and who can read it?

## Steps

1. After the person approves, write a private config file such as `playwright-mcp.json`:

   ```json
   {
     "servers": [
       {
         "name": "playwright",
         "version": "0.0.40",
         "command": ["npx", "--yes", "@playwright/mcp@0.0.40"],
         "env_allow": ["PATH"]
       }
     ]
   }
   ```

   Do not add `@latest`. `env_allow` is an allow-list of variable names read from the bridge process environment; values are injected only into the child MCP server process. `PATH` is needed for `npx` and its `node` child. The bridge prints the command argv but never prints environment values.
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
6. For persistent browser state, first create the service working directory and check the chosen loopback port is unused. In a test Thread, register the pinned server as a background service (replace `18766` with the approved free port):

   ```sh
   shellboy service add --thread "$SHELLBOY_THREAD_ID" --cwd "/absolute/path/to/playwright-service" --command 'npx --yes @playwright/mcp@0.0.40 --port 18766 --host 127.0.0.1 --headless --shared-browser-context'
   ```

   The process prints the local `/mcp` URL in its saved output. Configure the person's local MCP client to use `http://127.0.0.1:18766/mcp` as a Streamable HTTP server. Keep the port bound to loopback: this package does not authenticate HTTP clients. Do not use `shellboy service endpoint` or an app page for it; the package does not publish Shellboy's endpoint token.
7. Do not install browser binaries silently. If Playwright reports that its browser is missing, show the exact install command and ask the person before running it.

## Verification

1. Confirm `list-servers` shows exactly the approved `playwright` pin and `status` lists only approved environment variable names as present/missing.
2. Use `list-tools` and `schema` to inspect the selected operation before any call.
3. First call a harmless read-only page such as `https://example.com`; confirm the bridge prints its exact argv and returns MCP tool output.
4. Confirm a separate call starts a separate server process and does not claim to preserve the previous browser state.
5. For stateful mode, `shellboy service list --thread "$SHELLBOY_THREAD_ID"` must show the Playwright service running. Connect with the chosen local MCP client's Streamable HTTP URL, call a read-only navigation to the approved site, then call `browser_snapshot` in the same client session and confirm the page state remains. The test in this recipe used `https://example.com` only as a harmless public example; do not substitute an account URL without approval.
6. Confirm the service is bound to `127.0.0.1` and the selected port is reachable only on this machine. Do not interpret the package's host/origin allow-list as authentication.

## Stop/remove/revoke

1. In stdio mode, `shellboy-mcp` is one-shot and does not leave a bridge daemon running. Each MCP server child is terminated after its operation. In stateful mode, stop the Thread service with `shellboy service stop --service SERVICE_ID`; verify its latest execution is stopped and the loopback port no longer accepts connections.
2. Remove the private configuration file only after confirmation. It contains server command metadata, not secrets.
3. Remove any additional environment allow-list entries and unset the corresponding variables in the bridge environment after the person's approval. This recipe does not create OAuth credentials to revoke.
4. If `npx` cached the pinned package, explain that the npm cache remains; ask before clearing shared caches.
5. Verify no `shellboy-mcp`-launched MCP process or Thread service remains and do not delete browser profiles or cookies as part of cleanup.

## Real-server trial (2026-11-30, macOS)

Pinned versions and observed results for Playwright MCP, Chrome DevTools MCP, and Context7 are in [REAL-SERVER-TRIAL.md](REAL-SERVER-TRIAL.md). The trial used public pages only; Windows and Linux were not tried. It found that concurrent one-shot and HTTP Playwright modes can contend for the default browser profile; stop one mode before using the other.
