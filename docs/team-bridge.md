# Owner-to-owner asks

Schedule `shellboy-team bridge SENDER.json` under A's owner at
an agreed interval. Set `shellboy` and `data_dir` to absolute local paths,
`recipient` to an approved `bridge-*` name, and `transport` to an argv array
for restricted SSH. Set `request_bytes` and `answer_bytes` on both sides to
matching positive values up to 8192. A's Thread asks this named recipient,
not the human inbox, and can finish its Turn while it waits.

B's fixed command runs `shellboy-team receive-ask RECEIVER.json`.
Its config contains the local `shellboy`, `data_dir`, destination `thread`,
a provisioned sender `route` label and a private, existing `state_dir` used
only by that route, plus the same bounds. Preserve the mapping while the key
can still be used: dropping it would discard the duplicate-admission fence.
Neither SSH argv nor route configuration may be selected from message content.

The receiver admits a local Thread ask and observes only its saved answer.
If interrupted after admission but before saving the B message ID, it reads
the original operation receipt; an unresolved receipt needs reconciliation,
not another ask. A relay errors with the A ask ID on stderr if an exchange
cannot advance. An oversized answer is never truncated and does not close A's
duty. Check the original ask before withdrawing; withdrawal does not cancel B.
See [the transport decision](team-transport.md) for the trust boundary.

## Offline witness

Set `SHELLBOY_TEST_CORE` to an absolute path to a compatible Core CLI and run
`cargo test --locked --test team_relay -- --ignored`. This starts two
disposable owners and a loopback fake model, invokes the configured receiver
argv directly and checks health acceptance, B owner downtime and recovery,
receipt reconciliation without duplicate admission, both committed replies,
and an over-bound answer leaving A pending. No SSH daemon, live model or real
owner is needed. This does not verify SSH policy or deployment.
