# shellboy-services

A local-first collection of recipes for small services that work with Shellboy. A recipe explains what to ask, what files to create, how to run and verify the service, and how to stop or remove it. The repository is separate from Shellboy Core; recipes use documented command-line, environment-variable, file, and standard-input/output interfaces.

## Principles

- Keep services outside Core. Core does not name, embed, or depend on this repository.
- Prefer prebuilt, single-binary shared parts when a reusable runtime or bridge is needed. People should not need a heavy build environment just to use a recipe.
- Keep the boundary boring: CLI arguments, environment variables, files, stdin, and stdout. Avoid product-specific plugins and in-process integration.
- Make each service understandable and writable as plain shell or PowerShell where practical. A recipe may use standard-library scripts; its app page should need no build step.
- Never put credentials in app folders, page code, command arguments, or model-visible output. Ask where secrets belong and arrange for only the service process to read them.
- State permissions, assumptions, and removal steps. Do not silently install tools, start public listeners, or grant write access.

## Using a recipe

A person can follow a recipe directly or ask a Shellboy Thread to follow it. A model should read the recipe's `SKILL.md`-compatible frontmatter and all required sections, ask the listed questions first, then show the proposed files and commands before making changes. It must not invent missing credentials or preferences. The person reviews the plan, runs the commands in the intended Thread, and verifies the result using the recipe's checks. To undo it, follow the recipe's stop/remove/revoke section.

Recipes are instructions, not installers or a registry. They do not grant permission to access an account or make changes on a person's behalf.

## Recipes

- [Kanban CGI](recipes/kanban-cgi/SKILL.md): a static Shellboy app page calls a named service in its owning Thread. The service runs `shellboy-cgi` with side-by-side POSIX shell and PowerShell handlers.
- [Mail sorting](recipes/mail-sorting/SKILL.md): use Himalaya and a receiving trigger for mail review; verify delivery offline before configuring an account.
- [Office documents](recipes/office-documents/SKILL.md): read, convert, and create or edit copies of local Office documents from a shell.

- Terminal agent (see the bundled guide in `shellboy docs`): join a Shellboy team from an existing interactive Claude Code, Codex, or agy terminal.
- [Team administration](recipes/team-admin/SKILL.md): set up separate owners, push-only health reports, and approved owner-to-owner routes.
- [Obsidian](recipes/obsidian/SKILL.md): use the official desktop CLI for vault actions and expose approved Markdown folders to Shellboy Docs.

See [the recipe format](docs/recipe-format.md) before adding a recipe.

For live team discovery and receipt-backed ask admission, see the [transactional directory guide](docs/team-directory.md).

## Build and releases

With Rust 1.99.1 installed, run `cargo +1.99.1 build --release --locked --bins`.
CI checks formatting, Clippy with warnings denied, and locked tests on Linux,
macOS, and Windows. POSIX-only recipe checks run on Linux and macOS; Rust tests
that require POSIX are gated with `#[cfg(unix)]`.

During development, Services main may pin a commit already on Core main,
never a Core task-branch tip. The Linux and Windows ACP pairing jobs verify
that a commit pin is on Core main, then build it with the toolchain declared
by that Core checkout;
for tag pins they still use checksum-verified release assets. Pairing checks the
exact binary against [ACP's required CLI contract](.github/acp-core-cli-contract.txt),
not a Services-owned native IPC number. A Services release must pin an official published
stable Core `vX.Y.Z` tag in `.github/acp-core-pin.txt`. A commit pin, draft,
prerelease, or Git tag with no published release stops the release before
notices or binaries are built. The guard does not change the pin.

A `v*` tag builds every Cargo binary and creates a draft release with one
`tar.gz` archive per target (Apple Silicon macOS, x86-64 Windows MSVC, and
x86-64 GNU/Linux), a separate recipes and documentation archive, and
`SHA256SUMS` covering all four archives. Verify the archive against that file
before extracting it. Each binary archive and the recipes archive includes
[`THIRD-PARTY-NOTICES.html`](docs/third-party-notices.md) at its root. Drafts
are not public until a maintainer publishes them.

## CGI limits

`shellboy-cgi` mirrors the app-call boundary in Studio #177: request body and the complete HTTP response (status line, headers, and body) are each bounded at 8 MiB, from `tya5/shellboy-studio/src/apps/host.rs` (`MAX_DATA`). A request deadline is 25 seconds, matching that file's `WAIT`. The server admits at most four active connections, matching `tya5/shellboy-studio/src/apps/mod.rs` (`CALLS`). Studio's browser-side pending-call cap is 64 (`web/ui-core/src/apps.ts`, `MAX_APP_CALLS`), but the host executes only four app calls concurrently. Keep the service-side limit at the host concurrency rather than the larger browser queue.

## Receiving triggers

`shellboy-trigger` is a separate polling binary: a read-only source adapter prints normalized JSON events, the trigger records delivered IDs in a cursor file, and each new event is submitted with `shellboy message send --thread ... --text-stdin`. The event's source URL is included in the message. A source adapter reports login expiry as `{"auth_expired":true}`; the trigger makes one notice attempt and stops. Poll errors wait only for the explicitly selected next interval; there is no extra retry loop or queue. See [GitHub mention polling](recipes/github-notifications/SKILL.md) for a `gh`-authenticated, read-only example.

## MCP servers as CLI tools

`shellboy-mcp` supports stdio and Streamable HTTP. For stdio, it starts a configured server for one CLI operation and then terminates it. Stdio configuration pins a server version and an explicit environment-variable allow-list; only allow-listed values are injected into the child server, never shown in status or command output. The bridge prints the exact command argv for each stdio launch. Streamable HTTP uses an existing endpoint and configured request headers; it does not launch a server. Commands list servers, list tool names and one-line descriptions, show an input schema, call a tool with JSON, and report configuration status. See [Playwright MCP](recipes/playwright-mcp/SKILL.md).

For stdio and Streamable HTTP, `shellboy-mcp` requests MCP `2025-11-25` and accepts `2025-06-18`, `2025-03-26`, or `2024-11-05` if the server selects one. HTTP requests after initialization use the selected revision. An unsupported revision stops negotiation before any tool request and reports `mcp_unsupported_protocol_version` with the requested and selected dates.

## Local OAuth login helper

`shellboy-login` is a one-shot local helper for OAuth authorization-code + PKCE on an interactive machine and OAuth device authorization for SSH/headless sessions. Tokens are keyed by issuer in an owner-only file under the user's home directory (or an absolute custom path outside any working tree). It offers `login`, `device`, `status`, `refresh`, and `with-token`; the latter passes the access token only through an explicitly named child environment variable or caller-named absolute file. Status never reveals secret values. The OAuth2 implementation is pinned to `oauth2` crate 5.0.0. See [GitHub OAuth login](recipes/github-oauth-login/SKILL.md).

This helper is independent of `shellboy-mcp`: the bridge does not use it to sign in to Streamable HTTP servers. DCR, CIMD hosting, and a token broker daemon are not implemented.

## Slack mention bridge

`shellboy-chat` routes approved Slack channel mentions to Shellboy Threads and posts saved replies in the original Slack thread. See the [Socket Mode setup and recovery guide](recipes/slack-chat/README.md).

For Teams, see the [Azure Bot HTTPS setup and recovery guide](recipes/teams-chat/README.md).

For the ACP v1 editor bridge, see [Shellboy in Zed](docs/acp-zed.md) /
[Zed で Shellboy を使う](docs/acp-zed.md).

### Services storage

Each binary reports only the state it writes. Sizes are logical bytes of the
selected regular files; no command scans Core history or opens a Team database.

```sh
shellboy-chat storage status --config /path/to/chat.json [--teams]
shellboy-trigger storage status --cursor /path/to/cursor.json
shellboy-team storage status [--state-dir /path/to/state] [--submission-lock-dir /path/to/locks] [--database /path/to/directory.db]
```

Only chat has a removal command:
` shellboy-chat storage remove checkpoints --config /path/to/chat.json --confirm `
(add `--teams` for a Teams binding). Removing the checkpoint resets chat's replay
boundary. The command refuses busy, unfinished, invalid or redirected state and
leaves the lock file in place. Trigger cursors and Team state are
status-only because the binary cannot prove those files are no longer in use.
Nothing is removed automatically by these commands.
