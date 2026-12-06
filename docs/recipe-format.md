# Recipe Format

When adding or removing a recipe, bridge, or binary, update the root README's [What's in this repository](../README.md#whats-in-this-repository) table. It is the single catalogue; keep setup details in the linked guides.

Recipes live in their own directory and begin with `SKILL.md`. Keep the frontmatter compatible with the common Agent Skills shape: a short `name`, a one-line `description`, and optional `metadata`. Do not require a proprietary loader.

```yaml
---
name: example-recipe
description: A concise description of what the recipe sets up and when to use it.
metadata:
  category: service
---
```

Use these sections, in this order, with these exact headings:

## Purpose
Describe the result, intended user, boundaries, and when not to use it. State whether it reads, writes, or contacts external systems.

## Not built
List adjacent capabilities intentionally omitted: for example binaries not yet available, authentication, public networking, installers, or registry integration. Never imply an unbuilt component exists.

## Prerequisites
List supported platforms, required prebuilt tools and versions where known, Shellboy/Core/Studio capabilities, account or folder requirements, and any safety or backup assumptions. Distinguish requirements from optional choices.

## Questions to ask the person
Ask before changing files or running commands. Cover ownership/account or data scope, read/write permissions, service and Thread names, data location, credential handling, approval before consequential writes, and notification preferences when relevant. Do not ask for secret values in conversation.

## Steps
Give an ordered, reviewable sequence. Identify which files belong to the app and which to the service. Show platform-specific commands when needed. Use placeholders safely, keep secrets out of arguments and app files, and ask the person to approve the plan before applying it. Explain how the artifact page calls a named service of the same owning Thread.

## Verification
Provide checks that establish the service is running, the page can call it, expected data is returned, and errors are visible. Include a harmless test before any consequential operation. Do not report checks as completed unless observed.

## Stop/remove/revoke
Explain how to stop and remove the service and artifact, what local data remains, how to revoke credentials at their source, and how to verify cleanup. Do not delete user data without explicit confirmation.

Recipes must work as written or label any step that depends on a not-yet-built component. Prefer plain shell/PowerShell scripts, files, stdin/stdout, environment variables, and CLIs over custom build systems. See the root README for repository principles.
