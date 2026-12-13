# Path picker process contract (version 1)

Run `shellboy-path-picker` with no arguments. Write one UTF-8 JSON object to
stdin and close stdin. The request, including any whitespace, is at most 32 KiB:

```json
{"version":1,"path":null,"hidden":false}
```

`path` is an absolute local path or `null` (omitting it also selects the local
home: `USERPROFILE` on Windows, `HOME` elsewhere). The supplied or default path
must fit the 4,096-byte native `OsStr` length check before canonicalization.
`hidden` is required. Unknown fields, unsupported versions and multiple JSON
values are rejected. With `hidden: false`, the command rejects a requested path
with a dot-prefixed component before or after canonicalization, and skips such
names in the listing.

Stdout is one JSON object followed by a newline, at most 8 MiB including the
newline. A successfully delivered reply exits zero, even on a typed error.
Nonzero exit (or absent, malformed or mismatched stdout) is a process failure.

- Success: `{"version":1,"status":"ok","result":{...}}`. `result` has `directory`
  (canonical directory path), `ancestors` (root to parent, each with `name` and
  `path`), `home` (path or null), `file` (exact selected file or null), `entries`,
  and `listing_status`. A row contains `name`, `path`, `folder`, `bytes` (file
  size or null) and `modified` (Unix seconds or null). Attachment kind is not
  part of the reply.
- `listing_status` is `complete`, `truncated`, or `unavailable`. The scan
  examines at most 200 entries, including skipped entries, plus one probe for
  truncation. Row order follows filesystem enumeration. An exact file is
  resolved separately and remains available if its parent listing is
  truncated or unavailable.
- Error: `{"version":1,"status":"error","code":"...","message":"..."}`.
  Codes are `invalid_request`, `unsupported_version`, `path_unavailable`, and
  `response_too_large`. A response exceeding the byte bound produces one
  error object, not partial JSON or an apparently empty listing.

This one-shot helper reads filesystem metadata on its own machine. It does not
open file contents, write files, recurse, listen, or call Core. The caller owns
authorization, executable selection, and child lifetime; this protocol carries
no owner identity or credentials.
