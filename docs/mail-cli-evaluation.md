# Mail CLI evaluation

Research-only assessment for a personal mail-sorting app assembled from generic services parts. No account was configured or contacted. Source reviewed: public Himalaya checkout `pimalaya/himalaya` at `6837149ea282ceb275b5a1da8e1abdf027064ab7`; public notmuch checkout `notmuch/notmuch` at `0c42eb108af6a1ce91d147cf57eb7c9244acfa05`.

| Need | Himalaya result | Evidence / caveat |
|---|---|---|
| IMAP app password outside the model view | Covered | README IMAP provider examples use `imap.sasl.plain.password.command`; config schema represents it as a `Secret`. Invoke Himalaya without placing the value in arguments or output. |
| List new mail with From, List-Id, List-Unsubscribe, Precedence | Covered with multiple calls, not one envelope-list call | `envelope search` supports IMAP and JSON and returns From, but not arbitrary headers. `message read --json` exposes `listId`, `listUnsubscribe`, and `precedence`. `imap fetch --json --body` returns whole messages as Base64; `imap raw` can request `BODY.PEEK[HEADER.FIELDS (...)]`. These paths need parsing and UID orchestration. |
| Read one message | Covered | `message read <id> --json` returns structured headers and body/parts. |
| Add/remove Gmail label (`X-GM-LABELS`) | Raw IMAP only | `imap raw` sends tagged IMAP bytes and returns JSON events/completions. Gmail advertises `X-GM-EXT-1` in the Gmail IMAP fixture. Gmail `UID STORE` with `+X-GM-LABELS` / `-X-GM-LABELS` is not a portable unified flag operation. |
| Archive (remove INBOX) | Mailbox move available | `message move --to archive` with documented Gmail alias `[Gmail]/All Mail`; verify resulting labels during app acceptance because generic move does not promise Gmail-specific label semantics. |
| List addresses from Sent | Covered | Set Sent alias and use `envelope list --mailbox sent --recipient --json`; recipients are structured. |
| JSON output | Covered | README documents `--json` and JSON command output; schema via `himalaya json-schema`. |
| macOS and Linux | Covered | README documents Homebrew for macOS/Linux and Cargo installation. |

**Decision:** Do not write a new mail CLI. Himalaya supplies IMAP, protected password-command configuration, message reads, JSON, mailbox moves, Sent envelope listing, and a raw IMAP escape hatch for Gmail labels and custom-header fetches. The generic app service must orchestrate listing/header reads and parse raw protocol results; this is glue around an existing CLI. `notmuch` is a local indexed-mail search/tagging tool, not an IMAP account client. Pairing it with `mbsync` adds synchronization and still does not replace live Gmail `X-GM-LABELS`; neither alternative improves this fit.

## Sources

- Himalaya README, Features, Installation, Gmail, Usage: revision `6837149ea282ceb275b5a1da8e1abdf027064ab7`.
- Himalaya raw IMAP: `src/imap/raw.rs`; FETCH: `src/imap/fetch.rs`; STORE flags: `src/imap/flag/store.rs`; Gmail fixture: `cairn/spec/testing/imap-google.md`.
- JSON header mapping incl. List-Id, List-Unsubscribe, Precedence: `src/unified/message/read.rs`, test `list_headers_are_kept_as_found`; password schema: `src/config/imap.rs`, `src/config/sasl.rs`.
- Unified move and envelope JSON: `src/unified/message/mv.rs`, `src/unified/envelope/cli.rs`; Gmail alias in README Gmail example.
- notmuch README, revision `0c42eb108af6a1ce91d147cf57eb7c9244acfa05`.
