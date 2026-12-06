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

For discovery from any Thread on your selected owner, [register the extracted
Services docs and recipes as the `shellboy-services` Docs source](../../docs/install.md#register-services-docs-and-recipes).

- Shellboy Core v0.23.0 or later, with the owner Docs registry and guarded
  source removal. Select the intended running local owner by its data directory.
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
   Which running Shellboy owner and data directory may be used to register a Docs source?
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
3. Register the approved Markdown directory as a Docs source. Core saves the
   registration in the selected owner's database; it does not edit any note.
   Use a new source name. Save the exact `result.source.path` returned by Add
   for guarded removal; it may differ from the input path. The `--source` flag
   scopes the Docs lookup, not the CLI or shell's file permissions.

   ```sh
   shellboy --data-dir '/absolute/path/to/owner-data' docs source add --name obsidian-shared --path '/absolute/path/Recipe Test/Shared'
   shellboy --data-dir '/absolute/path/to/owner-data' docs list --source obsidian-shared
   shellboy --data-dir '/absolute/path/to/owner-data' docs search --source obsidian-shared --query 'recipe-canary'
   ```

   For disjoint approved folders, use separate source names and roots. Avoid
   `docs index` and `rag` in this recipe. To read a Docs match, use the result's
   `owner_read` command for the same owner; keep its data-directory argument.
4. **Optional write, only with approval:** In the disposable note, confirm
   `## Scratch` exists once and the inserted line is not present. Check local
   `obsidian help append` with `heading=` on the recorded version. Run
   exactly one append; if the outcome is unclear, inspect the note before any
   further write. Do not fall back to appending outside the heading.

   ```sh
   obsidian 'vault=Recipe Test' append 'path=Shared/Check.md' 'heading=Scratch' 'content=Recipe write check.'
   ```

## Verification

- **Scripted Docs verification:** On macOS 26.3.1 (arm64), a development build
  of Core 0.23.0 (IPC 92, commit `b5acf59f546cd7d717b468621ca8f3c5ede949be`)
  ran with a disposable owner and synthetic Markdown. Source add, list, scoped
  keyword search, and source removal passed. Search returned `obsidian-shared/Check.md`
  from the approved `Shared` folder, not the sibling note containing the same marker.
  After removal the source registry was empty and both notes remained. A separate
  scripted check confirmed that a mismatched path left the source registered
  and the exact saved path removed it.
- **Obsidian desktop: not yet verified.** No official Obsidian CLI version was
  tried. The app was not launched and vault search, note open, and heading
  append were not exercised. The heading example uses syntax documented for
  desktop 1.15.0, not a tested CLI version. The real-machine check is tracked
  in [Services #19](https://github.com/tya5/shellboy-services/issues/19).
- With the disposable vault, check that `version` succeeds and the scoped
  Obsidian and Docs searches both find `Check.md`. Verify the exact path in each
  result; if either fails or exposes an unexpected folder, stop and check the
  selected vault, source root, owner data directory and desktop session.
- If write verification was approved, inspect the note in Obsidian. The new
  line should occur once under `Scratch`, with the rest unchanged. Confirm the
  line is now findable through Docs. Record the actual Obsidian version, Core
  version, OS, and which operations passed or were not tried before reusing the
  recipe on real notes.

## Stop/remove/revoke

Unregister only this recipe's source from the same owner's registry. Substitute
exactly the saved `result.source.path` from Add:

```sh
shellboy --data-dir '/absolute/path/to/owner-data' docs source remove --name obsidian-shared --expected-path '/exact/saved/source/path'
shellboy --data-dir '/absolute/path/to/owner-data' docs source list
```

If Core reports `state: "changed"` with `removed: false`, stop. Do not retry
without the guard or substitute the replacement path. Confirm `removed: true`
and that the source is gone. The vault and any approved note edits remain; do not
remove or revert them without approval. Unregistering does not erase prior
Thread messages, shell output, or excerpts. There is no worker or credential to
revoke. The person may disable the desktop CLI in Obsidian if they no longer
want it enabled; that is optional and affects other CLI users of that app.
