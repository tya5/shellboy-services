# Install Shellboy Services

Download the platform archive and `shellboy-services-recipes.tar.gz` from
[Services Releases](https://github.com/tya5/shellboy-services/releases). Verify
both archives against the release's `SHA256SUMS` before extracting them. Put the
executables you intend to use on `PATH` (the Windows binaries end in `.exe`).
`--version` prints the Services build version; `--help` links to the command's
usage guide and the Services repository. Neither flag requires a running owner
or service configuration.

For the unreleased `shellboy-acp-client`, follow the [ACP client source install
guide](acp-client.md) rather than looking for it in a release archive.

## Register Services docs and recipes

Extract the recipes archive into a dedicated, persistent directory. Use the
folder containing `README.md`, `docs/`, and `recipes/` as the single source
root, not the `docs/` subdirectory. A local checkout of this repository works
as the same source root if you use the checkout instead of the archive.

With the intended Shellboy owner running, register that root once with its
approval. Replace the example path with the absolute extraction path (on
Windows, for example, `C:\Users\me\shellboy-services`). Use the same explicit
`--data-dir` before `docs` on every command if selecting a non-default owner.

```sh
shellboy docs source add --name shellboy-services --path "/absolute/path/to/shellboy-services"
shellboy docs search --source shellboy-services --query shellboy-acp
shellboy docs search --source shellboy-services --query shellboy-mcp
shellboy docs search --source shellboy-services --query shellboy-cgi
```

Threads on that owner can find these guides without launching a Services binary
or indexing the folder. If the same name already points to a different folder,
inspect it with `shellboy docs source get --name shellboy-services` and use
`docs source update` only if you intend to move it. Register separately on any
other owner that should expose these guides. Unregistering the source does not
remove the extracted files.
