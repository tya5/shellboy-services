# Real MCP server trial (2026-11-30)

This is an observation record, not a change to the Playwright recipe's behavior. Tested on macOS (Apple Silicon); Windows and Linux were not tried. No accounts, personal data, secrets, or private pages were used. Browser calls were limited to `https://example.com`. A temporary owner-only config/profile was used. Chrome DevTools usage statistics and update checks were disabled for its run; its browser profile was isolated.

## Server-list check

Ran `shellboy-mcp --config <temporary-trial-config> list-servers`. It returned exactly the three configured pins:

```text
playwright	0.0.40
chrome-devtools	1.14.0
context7	4.9.1
```

This records the required configuration/listing check separately from the per-server `list-tools` and schema calls below. The trial config and owner-only profile were temporary; the printed result contains server names and versions only.

## Pinned servers

- `@playwright/mcp@0.0.40` (the recipe's pin): `list-tools`, `schema browser_navigate`, and one-shot navigation/read of Example Domain all worked. Its one-shot initialize response selected MCP `2025-06-18` when the bridge requested `2025-11-25`. Recipe HTTP mode also worked: a Streamable HTTP client listed tools, navigated to the same page, and `browser_snapshot` saw the title and page text in the same session. The HTTP server negotiated `2025-06-18` from requested `2025-11-25`. The HTTP tool-list/schema check for `browser_navigate` was not recorded and is **unverified**; the recorded `schema browser_navigate` check was the separate one-shot stdio trial.
- `chrome-devtools-mcp@1.14.0`: `list-tools` and `schema` worked. With an isolated headless Chrome and public Example Domain, `new_page`, `list_console_messages`, and `list_network_requests` worked (no console messages; two successful GETs). Negotiated MCP `2025-11-25` after the bridge was updated to request it. Server warns that tools which read/write local files are restricted to OS temp because the client does not advertise roots; this trial did not need those tools. Usage stats were disabled with `CI=1`; no-performance-CrUX was also set.
- `@upstash/context7-mcp@4.9.1`: `list-tools`, `schema` for `resolve-library-id`/`query-docs`, React library resolution, and public `useState` docs query all worked without an API key. No rate limit observed in these calls. Negotiated MCP `2025-11-25`.

## Compatibility finding

Before the bridge fix, shellboy-mcp hard-coded `2024-11-05`: all three servers accepted it, but Chrome DevTools MCP could use `2025-11-25` when a conforming client requested it. Separate issue: shellboy-services #9. shellboy-mcp now requests `2025-11-25`, validates and reports the selected version, and accepts the `2025-06-18`, `2025-03-26`, and `2024-11-05` fallback versions. After the fix, Chrome DevTools and Context7 selected `2025-11-25`; Playwright selected `2025-06-18` and continued to work. Focused `cargo test --test mcp` passed (2 tests), including a witness for requesting `2025-11-25` and accepting a `2024-11-05` fallback. `cargo fmt --check` could not run: rustfmt is not installed for the pinned stable toolchain.

## HTTP mode boundary

`shellboy-mcp` remains stdio-only; the Thread-service HTTP trial used an external Streamable HTTP client, as the recipe specifies. The service listened on `127.0.0.1:18766`, preserved the page between navigation and snapshot calls, and was stopped; the port no longer accepted connections. Running HTTP and one-shot Playwright concurrently with the default browser profile made the one-shot call report that the browser was already in use; after stopping HTTP, the one-shot call succeeded. Do not run both modes concurrently with the same default Playwright profile.
