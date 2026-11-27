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

See [the recipe format](docs/recipe-format.md) before adding a recipe.
