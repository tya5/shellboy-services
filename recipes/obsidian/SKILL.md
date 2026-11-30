---
name: obsidian
description: Use the official Obsidian CLI for vault actions and register approved Markdown folders as Shellboy Docs sources.
metadata:
  category: local-cli
  platforms: macos,linux,windows
---

## Purpose

Use two local tools for different jobs. The Thread's shell runs `obsidian` to
search, open, or explicitly edit a note in the desktop app. Shellboy Docs reads
Markdown files directly for keyword search and browsing; it can do that without
Obsidian running. Registering a folder neither authorizes edits nor copies the
vault into an index. This is for a local desktop session, not a headless server.

## Not built

No MCP bridge, service, artifact, scheduler, sync setup, credential handling,
semantic indexing, or automatic installation. Docs registration is not an
access-control boundary for the shell or the Obsidian CLI. This recipe does not
configure existing Obsidian plugins or sync; they may react to an approved edit.

## Prerequisites

- Shellboy Core v0.19.0 or later with `docs source` and `docs search`. Use the
  intended local Shellboy configuration, not an unrelated owner's config.
- The official [Obsidian CLI](https://help.obsidian.md/cli), registered from
  **Settings > General > Command line interface** by the person. Obsidian
  [introduced the CLI in desktop 1.12.4](https://obsidian.md/changelog/2026-02-27-desktop-v1.12.4/);
  current official setup calls for installer 1.12.7 or later. The heading write
  example additionally requires desktop [1.15.0 or later](https://obsidian.md/changelog/2026-11-02-desktop-v1.15.0/).
- Obsidian must be running for the CLI operations; an initial command can launch
  it if closed. Use the same desktop account and session, with `obsidian` on
  the intended Thread shell's `PATH`. Do not launch, install, or upgrade it
  without approval. On Windows the registered `.com` redirector carries terminal
  I/O; use the official troubleshooting steps if the command opens only the GUI.
- A disposable local vault for verification, with no sync or plugins needed.

## Questions to ask the person

1. Which Thread, exact vault name or ID, and absolute vault path should be used?
   Which local Shellboy config may be edited to add or remove a Docs source?
2. Which folders and notes are approved to read, and which are off-limits? May
   matching paths, excerpts, or opened note content enter the Thread and its
   model context? Default to a dedicated approved subfolder rather than the
   whole vault. Do not register a parent that includes off-limits descendants.
3. Is use read-only, or may the Thread make a specific change to a specific
   note? Confirm the heading, exact text, and any backup or sync implications
   before a write. Never ask for credentials.
4. May the CLI launch the desktop app if closed, or should the person open it
   first? Is a visible change of active note acceptable for `open`?

## Steps

1. Review these commands and the selected paths with the person. The examples
   use a vault named `Recipe Test`, an approved folder `Shared`, an existing
   note `Shared/Check.md` with `## Scratch`, and a unique search marker
   `recipe-canary` already in its body. Substitute only approved names and
   paths. In PowerShell, replace the absolute paths with Windows paths and
   keep each quoted `key=value` as a single argument.
2. Once the desktop app is open, run the following from the intended Thread.
   Record the OS and the output of `version`. Keep `vault=` first for each vault
   operation; `path=` is relative to that vault, not the shell's cwd. Do not
   fall back to the last active vault or file if a target is rejected.

   ```sh
   obsidian version
   obsidian 'vault=Recipe Test' search 'query=recipe-canary' 'path=Shared' limit=5 format=json
   obsidian 'vault=Recipe Test' open 'path=Shared/Check.md'
   ```

   Run `open` only if the person approved bringing that note into view.
3. Register the approved Markdown directory as a Docs source. This edits the
   selected Shellboy configuration; it does not edit any note. Use a new source
   name, and stop if it is already assigned to another directory. The `--source`
   flag scopes the Docs lookup, not the CLI or shell's file permissions.

   ```sh
   shellboy --config '/absolute/path/config.toml' docs source add --name obsidian-shared --path '/absolute/path/Recipe Test/Shared'
   shellboy --config '/absolute/path/config.toml' docs list --source obsidian-shared
   shellboy --config '/absolute/path/config.toml' docs search --source obsidian-shared --query 'recipe-canary'
   ```

   For disjoint approved folders, use separate source names and roots. Avoid
   `docs index` and `rag` in this recipe. To read a Docs match, use the result's
   `owner_read` command with the same selected configuration.
4. **Optional write, only with approval:** In the disposable note, confirm
   `## Scratch` exists once and the inserted line is not present. Check local
   `obsidian help append` with `heading=` on the recorded version. Run
   exactly one append; if the outcome is unclear, inspect the note before any
   further write. Do not fall back to appending outside the heading.

   ```sh
   obsidian 'vault=Recipe Test' append 'path=Shared/Check.md' 'heading=Scratch' 'content=Recipe write check.'
   ```

## Verification

- **Not tried.** The macOS app bundle located on the authoring host reports
  installer version 1.1.16 and the official CLI was not on `PATH`. No app launch,
  installation, vault access, or end-to-end run was performed. The command
  examples target the official desktop 1.15.0 documentation boundary for heading
  edits, not a tested CLI version.
- With the disposable vault, check that `version` succeeds and the scoped
  Obsidian and Docs searches both find `Check.md`. Verify the exact path in each
  result; if either fails or exposes an unexpected folder, stop and check the
  selected vault, source root, configuration and desktop session.
- If write verification was approved, inspect the note in Obsidian. The new
  line should occur once under `Scratch`, with the rest unchanged. Confirm the
  line is now findable through Docs. Record the actual Obsidian version, Core
  version, OS, and which operations passed or were not tried before reusing the
  recipe on real notes.

## Stop/remove/revoke

Unregister only the source created for this recipe, using the same config:

```sh
shellboy --config '/absolute/path/config.toml' docs source remove --name obsidian-shared
shellboy --config '/absolute/path/config.toml' docs source list
```

Confirm the source is gone. The vault and any approved note edits remain; do not
remove or revert them without approval. Unregistering does not erase prior
Thread messages, shell output, or excerpts. There is no worker or credential to
revoke. The person may disable the desktop CLI in Obsidian if they no longer
want it enabled; that is optional and affects other CLI users of that app.
