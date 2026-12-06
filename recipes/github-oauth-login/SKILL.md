---
name: github-oauth-login
description: Configure shellboy-login for a person's own GitHub OAuth App without exposing its token.
metadata:
  category: authentication
  platforms: macos,linux,windows
---

## Purpose

Use the prebuilt `shellboy-login` helper for local GitHub OAuth App authorization with authorization code + PKCE, private local token storage, on-demand refresh, and explicit environment/file handoff to a caller. GitHub documents OAuth App authorization and device flow. This recipe does not configure an app or create credentials for the person.

## Not built

- No dynamic client registration (DCR), client-initiated metadata hosting (CIMD), remote MCP, token broker daemon, or automatic application registration.
- No client secret embedded in the binary, repository, arguments, or token store. If the person's GitHub OAuth App requires one, they set it in their local environment and the helper reads only the variable named by `--client-secret-env`.
- No organization approval, scope escalation, or writing on the person's behalf without approval.
- No automatic keychain integration; the default is an owner-only file outside the working tree.

## Prerequisites

For discovery from any Thread on your selected owner, [register the extracted
Services docs and recipes as the `shellboy-services` Docs source](../../docs/install.md#register-services-docs-and-recipes).

- A trusted, prebuilt `shellboy-login` executable from the approved release.
- A person-owned GitHub OAuth App and its client ID. Verify current endpoint and callback requirements in GitHub's official [OAuth App authorization guide](https://docs.github.com/en/apps/oauth-apps/building-oauth-apps/authorizing-oauth-apps) and [device-flow guide](https://docs.github.com/en/apps/oauth-apps/building-oauth-apps/authorizing-oauth-apps#device-flow).
- For confidential app exchanges, a client secret set in a private environment variable before launching the helper.
- A private token-store path outside the working tree, or the helper's default under the user's home directory.


## Questions to ask the person

1. Which GitHub account should authorize, and are they using GitHub.com or a GitHub Enterprise host with its own authorization endpoints?
2. Do they already own a GitHub OAuth App? Ask for its client ID and authorization/token endpoints, not the client-secret value in chat.
3. Which minimal OAuth scopes does the task need? Explain that GitHub OAuth App scopes are broad and the person should grant only the requested scopes.
4. Is this a local interactive machine or an SSH/headless session? Use loopback PKCE for local interactive login and the provider's enabled device flow for headless access.
5. If device flow is needed, has the person enabled it for this OAuth App and confirmed that GitHub permits the requested scopes?
6. If the app requires a client secret, which environment-variable name will the person set privately? The helper never shows its value.
7. Where should the private token file live outside the working tree, and which named environment variable or caller-chosen absolute file should receive the token?
8. Which process is allowed to receive the token, and for how long? Confirm that command-line arguments, logs, and chat are not acceptable handoff channels.

## Steps

1. After approval, set the app's client secret in the current shell only if required; do not put its value in the command line:

   ```sh
   export GITHUB_OAUTH_CLIENT_SECRET='(set privately in your shell)'
   ```

2. Start interactive loopback login with the person's app endpoints and least-privilege scopes (replace values with those verified against GitHub's current documentation):

   ```sh
   shellboy-login \
     --issuer https://github.com \
     --client-id "$GITHUB_OAUTH_CLIENT_ID" \
     --client-secret-env GITHUB_OAUTH_CLIENT_SECRET \
     --authorize-url https://github.com/login/oauth/authorize \
     --token-url https://github.com/login/oauth/access_token \
     --scope read:user \
     login
   ```

   The helper binds only to `127.0.0.1` on a dynamically chosen local port, generates random OAuth state and an S256 PKCE verifier/challenge, and listens for a single callback for up to five minutes. Confirm the app's registered callback supports the loopback redirect it requests. The helper exchanges the code over HTTPS and does not print the resulting token.
3. For a person-approved headless workflow, use `device` only when the OAuth App has device authorization enabled and the provider documents it:

   ```sh
   shellboy-login \
     --issuer https://github.com \
     --client-id "$GITHUB_OAUTH_CLIENT_ID" \
     --authorize-url https://github.com/login/oauth/authorize \
     --token-url https://github.com/login/oauth/access_token \
     --device-url https://github.com/login/device/code \
     --scope read:user \
     device
   ```

   Approve the shown user code on GitHub yourself. Treat it as a short-lived authorization credential; never send it back to the agent. Device flow polls only at the interval provided by the server (including the OAuth `slow_down` rule).
4. Check the status before granting a token to a process:

   ```sh
   shellboy-login --issuer https://github.com --client-id "$GITHUB_OAUTH_CLIENT_ID" \
     --authorize-url https://github.com/login/oauth/authorize \
     --token-url https://github.com/login/oauth/access_token status
   ```

   Status reveals only issuer and `valid`, `expired`, or `missing`; it never prints access or refresh token values.
5. Hand the token directly to one approved child process through a named environment variable; an expired token is refreshed on demand:

   ```sh
   shellboy-login --issuer https://github.com --client-id "$GITHUB_OAUTH_CLIENT_ID" \
     --authorize-url https://github.com/login/oauth/authorize \
     --token-url https://github.com/login/oauth/access_token \
     with-token --env GITHUB_TOKEN -- approved-tool --approved-arguments
   ```

   The helper never puts the token into a command argument, shell expansion, stdout, or its status output. A caller-named `--token-file /absolute/path` is also available; protect and remove that file after the caller finishes.
6. Keep the issuer key and endpoint settings consistent across commands so each provider's tokens remain stored under its issuer.

## Verification

1. Run `status`; confirm it displays only the issuer and token state.
2. Confirm the token store exists outside the working tree and has owner-only permissions (Unix mode `0600`; parent directory `0700`).
3. Confirm the chosen approved child receives the token through only its named environment variable or caller-named file. Do not ask the person to paste a token into chat or logs.
4. If OAuth authorization returns an `iss` parameter, configure `--expected-iss` with its exact expected issuer; the helper rejects missing or mismatched issuer values. If a resource is requested and the provider returns a resource indicator, the helper rejects a mismatch.
5. Confirm no operation printed client secret, access token, or refresh token.

## Stop/remove/revoke

1. Stop the child process that received the token. The login helper itself is one-shot and starts no broker.
2. Ask the person to revoke the GitHub OAuth App grant from GitHub's application settings when access is no longer needed; removing the local copy alone does not revoke provider authorization.
3. With approval, delete the user's token-store file and any caller-named handoff file; unset the client-secret environment variable.
4. Verify the token store and handoff file are removed without deleting unrelated files, shell history, or browser data.
