# shellboy-services

A local-first collection of recipes for small services that work with Shellboy. A recipe explains what to ask, what files to create, how to run and verify the service, and how to stop or remove it. The repository is separate from Shellboy Core; recipes use documented command-line, environment-variable, file, and standard-input/output interfaces.

## What's in this repository

Get the archives from [Services Releases](https://github.com/tya5/shellboy-services/releases) and verify them against `SHA256SUMS` before extracting. **Binary archive** means `shellboy-services-<target>.tar.gz` for your platform; extract it and put the executable you need on your `PATH` (use the `.exe` on Windows). **Recipes archive** means `shellboy-services-recipes.tar.gz`; extract it and follow the linked guide. Recipes are instructions, not installers, and may require a separate executable.

[Install Services and register its Docs source](docs/install.md) to find this
catalogue, the guides, and the recipes with `shellboy docs search` from any
Thread on the selected owner. Each binary also exposes `--version` and links
to its guide in `--help`.

| Name | Purpose | Guide | Release asset |
| --- | --- | --- | --- |
| `shellboy-acp` | Connect Zed or another ACP editor to Shellboy. | [Shellboy in Zed](docs/acp-zed.md) | Binary archive |
| `shellboy-cgi` | Run shell or PowerShell handlers behind named app services. | [CGI limits](#cgi-limits) | Binary archive |
| `shellboy-chat` | Route approved Slack or Teams mentions to Threads and post saved replies. | [Slack](recipes/slack-chat/README.md) / [Teams](recipes/teams-chat/README.md) | Binary archive |
| `shellboy-directory` | Manage the live team directory and its admission policy; live commands require Linux or macOS. | [Transactional directory](docs/team-directory.md) | Binary archive |
| `shellboy-editor` | Use an attached editor for plans and unsaved text in the current Thread. | [Editor channel](recipes/editor/SKILL.md) | Binary archive |
| `shellboy-login` | Sign in locally with OAuth and pass a token to an explicitly chosen client. | [OAuth login helper](#local-oauth-login-helper) | Binary archive |
| `shellboy-mcp` | Discover and call MCP tools from the CLI over stdio or Streamable HTTP. | [MCP servers as CLI tools](#mcp-servers-as-cli-tools) | Binary archive |
| `shellboy-team` | Report owner health and carry approved owner-to-owner asks. | [Health reporting](docs/team-reporting.md) / [Owner-to-owner asks](docs/team-bridge.md) | Binary archive |
| `shellboy-trigger` | Poll a read-only source adapter and deliver new events to a Thread. | [Receiving triggers](#receiving-triggers) | Binary archive |
| Editor channel | Set up an attached editor for plans and unsaved text. | [Recipe](recipes/editor/SKILL.md) | Recipes archive |
| GitHub mention polling | Deliver new GitHub mentions to one Thread using an existing `gh` login. | [Recipe](recipes/github-notifications/SKILL.md) | Recipes archive |
| GitHub OAuth login | Configure `shellboy-login` for a person's own GitHub OAuth App. | [Recipe](recipes/github-oauth-login/SKILL.md) | Recipes archive |
| Kanban CGI | Set up a read-only board backed by a named CGI service in its owning Thread. | [Recipe](recipes/kanban-cgi/SKILL.md) | Recipes archive |
| Mail sorting | Review new IMAP mail with Himalaya and approve sorting separately. | [Recipe](recipes/mail-sorting/SKILL.md) | Recipes archive |
| Obsidian | Use the official Obsidian CLI and expose approved Markdown folders to Shellboy Docs. | [Recipe](recipes/obsidian/SKILL.md) | Recipes archive |
| Office documents | Read, convert, and edit local documents without overwriting originals. | [Recipe](recipes/office-documents/SKILL.md) | Recipes archive |
| Playwright MCP | Use a pinned Playwright MCP server for one-shot calls or as a local Thread service. | [Recipe](recipes/playwright-mcp/SKILL.md) | Recipes archive |
| Slack mentions | Set up approved Slack mention routing over Socket Mode. | [Setup and recovery](recipes/slack-chat/README.md) | Recipes archive |
| Spoken notices | Hear a short local macOS notice when a Thread needs you or reports requested work done. | [Recipe](recipes/spoken-notices/SKILL.md) | Recipes archive |
| Team administration | Set up separate owners, push-only health reports, and approved owner-to-owner routes. | [Recipe](recipes/team-admin/SKILL.md) | Recipes archive |
| Teams mentions | Set up approved Teams mention routing through an Azure Bot HTTPS endpoint. | [Setup and recovery](recipes/teams-chat/README.md) | Recipes archive |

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

To delegate a Thread to a local ACP agent, see the development guide for
[`shellboy-acp-client`](docs/acp-client.md). This is separate from the editor
bridge and is not listed as an available release asset. Stage one probes one
disposable catalogue session, never a Thread session or a prompt; the child
supervisor owns best-effort cleanup.

To join a Shellboy team from an existing interactive terminal, see the terminal agent guide bundled with Core (`shellboy docs get --id shellboy/external-agent`); it is not a Services recipe or release asset.

See [the recipe format](docs/recipe-format.md) before adding a recipe.

For a personal ask between two owners without a directory, see the [Agent Guide in the bridge documentation](docs/team-bridge.md#agent-guide-ask-a-thread-on-another-owner).

For live team discovery and receipt-backed ask admission, see the [transactional directory guide](docs/team-directory.md).

## Build and releases

[Services v0.17.0 release notes](docs/release-v0.17.0.md): the ACP agent
handler pairs with Core v0.35.0 (native IPC 150).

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
[`THIRD-PARTY-NOTICES.html`](docs/third-party-notices.md) and
`THIRD-PARTY-PACKAGES.csv`, the list of the same packages, at its root. Drafts
are not public until a maintainer publishes them. Before tagging `vX.Y.Z`, put
its final notes in `docs/release-vX.Y.Z.md` with the Core pairing. Mark notes
that are not ready with a line beginning `Held:`. The workflow uses the notes
verbatim from the tagged commit; missing, empty, or held notes stop the draft.
GitHub does not generate additional notes.

## CGI limits

`shellboy-cgi` mirrors the app-call boundary in Studio #177: request body and the complete HTTP response (status line, headers, and body) are each bounded at 8 MiB, from `tya5/shellboy-studio/src/apps/host.rs` (`MAX_DATA`). A request deadline is 25 seconds, matching that file's `WAIT`. The server admits at most four active connections, matching `tya5/shellboy-studio/src/apps/mod.rs` (`CALLS`). Studio's browser-side pending-call cap is 64 (`web/ui-core/src/apps.ts`, `MAX_APP_CALLS`), but the host executes only four app calls concurrently. Keep the service-side limit at the host concurrency rather than the larger browser queue.

## Receiving triggers

`shellboy-trigger` is a separate polling binary: a read-only source adapter prints normalized JSON events, the trigger records each event and its operation ID in a cursor file before sending (a failed write prevents the send), and submits it with `shellboy message send --thread ... --text-stdin`. The event's source URL is included in the message. An accepted event is not sent twice unless Core has already forgotten the request. A definite refusal records a new operation ID for the next poll; an unknown outcome keeps its ID. A source adapter reports login expiry as `{"auth_expired":true}`; the trigger makes one notice attempt and stops. Poll errors wait only for the explicitly selected next interval; there is no extra retry loop or queue. See [GitHub mention polling](recipes/github-notifications/SKILL.md) for a `gh`-authenticated, read-only example.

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
