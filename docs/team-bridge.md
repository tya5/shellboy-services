# Owner-to-owner asks

Schedule `shellboy-team bridge SENDER.json` under A's owner at
an agreed interval. Set `shellboy` and `data_dir` to absolute local paths,
`recipient` to an approved dedicated name, and `transport` to an argv array
for restricted SSH. Directory-managed routes keep their `bridge-*` names. Set `request_bytes` and `answer_bytes` on both sides to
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

## Personal setup: one direction, no directory

For a personal `mini` route from A to B, choose a dedicated name on A that is
not used by another local handler. Use lowercase ASCII letters, digits and
hyphens; never use `human`. Provision a separate SSH key for this direction,
keep its private key with A's relay, and pin B's SSH host key on A. On B,
authorize that public key only with the fixed command
`/absolute/bin/shellboy-team receive-ask /absolute/private/receive.json` and
OpenSSH's `restrict` option. Do not install a reverse key or receiver binding.
A reply from B uses the same exchange, not reverse permission.

In A's sender JSON, set `recipient` to `mini` and set `transport` to the fixed
SSH argv for that key and pinned host. Use noninteractive SSH and strict host
key checking. In B's receiver JSON, set `thread` to the designated B Thread's
exact ID, `route` to the label identifying A on B, and `state_dir` to a private
directory dedicated to this route. Omit `directory_socket`. For a first check,
run `shellboy-team bridge /absolute/private/send.json` on A; the command makes
one relay pass. To revoke the route, remove B's restricted key authorization
and stop A's relay. Keep the route's handoff state while that key can be used;
do not delete the record to resolve a missing acknowledgement.

## Agent Guide: ask a Thread on another owner

Use a route the person has already provisioned. In your local Thread on A,
run, for example:

```sh
shellboy message ask --to mini --text 'On Mini, use your local shell to report the OS version and free disk space. Reply to this ask.'
```

Save the returned `message_id`. You can finish the Turn while the reply is
pending. The designated Thread on B receives a normal local ask, decides how
to gather the facts on B, and replies to its local ask. The bridge settles
your original ask on A; inspect it with `shellboy message get --message ID`.
Ask for facts, not remote shell access. Do not guess a route, send the request
again because an acknowledgement is missing, or assume that a reply grants
B permission to start new asks on A.

## Offline witness

Set `SHELLBOY_TEST_CORE` to an absolute path to a compatible Core CLI and run
`cargo test --locked --test team_relay -- --ignored`. This starts two
disposable owners and a loopback fake model, invokes the configured receiver
argv directly and checks health acceptance, B owner downtime and recovery,
receipt reconciliation without duplicate admission, both committed replies,
and an over-bound answer leaving A pending. The personal witness uses `mini`,
withholds B Core's admission acknowledgement, and checks the recovered duty,
reverse-target refusal and exact reply to A. No SSH daemon, live model, or
real owner is needed. This does not verify SSH policy or deployment.
