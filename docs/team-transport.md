# Team transport: one owner per person

Studio #173, step 1.1. Decision proposal only; no deployment or live verification.
Source basis: Core main `44c47da47ed2379a4bf2deb916544a0dc7bf19f3`, its CLI
reference (Message, Message Ask, Reply-expected delegation, Operation Receipts),
and `docs/design/protocol-versions/49.md` and `docs/design/thread-owned-shells.md`.

## Recommendation

Use OpenSSH on the private host network (or over the existing tailnet), with
pinned destination host keys and a dedicated, restricted sender key per
approved route. SSH runs one fixed receiver command inside the destination
person's OS account, container, or VM. That command accepts a bounded structured
request on stdin and invokes the destination's local Shellboy CLI. It is not a
remote shell, a generic CLI proxy, or a way to connect to the owner's socket.
For containers and VMs this requires an explicitly reachable SSH entry into the
destination environment. If that cannot be provisioned, stop and revisit the
transport rather than mounting the owner socket or inventing a fallback.

| Option | Identity and secrets | What happens when the receiver is down |
| --- | --- | --- |
| Core #462 service endpoint over the local network or Tailscale | `service endpoint` is an authenticated **local** lookup of the running execution's loopback port and secret token. It does not publish a cross-owner address or authenticate individual peers. To use this option across owners we'd still need an ingress proxy, separate peer identity and a way to track endpoint rotation. Do not distribute the owner or service tokens. | No endpoint when the execution is down; a proxy would need to surface that and clients must distinguish it from an accepted request. |
| Restricted SSH to the destination's local CLI | SSH verifies the receiver; the receiver maps the accepted key to a configured sender and route, not to a name in the payload. The private key stays with the sending relay, the public key and fixed command with the receiver. No Shellboy or model credentials cross the boundary. | SSH or the local owner can be unavailable independently. Keep the existing local duty open; resume only the same exchange after recovery. Do not treat connection loss as non-delivery. |
| Shared spool with per-owner permissions | Can authenticate local writers if the filesystem enforces distinct writer identities and readers trust only an assigned writer's files. A common writable directory or claimed sender field proves nothing. Container UID mappings and VM shared mounts complicate that boundary; readers must handle atomic publication, replay, quotas and deletion. | Files can wait while the owner is down, but visibility is not admission; the spool adds a second queue to operate and recover. |

## Identity and authority

- A provisioned key authorizes a single route and operation set, e.g. A may
  submit an ask to B's configured Thread and fetch only the reply to that ask;
  each person may submit fixed-schema health facts to the admin collector.
  Do not accept target Thread IDs, data directories, CLI flags or shell commands
  from the peer. Disable shell, PTY, forwarding and agent access on that key.
  Bind the recorded sender to the authenticated route, not the caller's text.
- Keep outbound private keys and pinned host keys in private relay config;
  keep authorized public keys and routes with the receiver under admin-managed
  configuration. Neither is placed in shared artifacts. Protect private keys
  from model shells where the environment has a separate relay identity or
  credential boundary; same-UID file modes alone do not provide that protection.
  Without that isolation, the key authenticates the whole sending environment,
  including anything executing as that user, not an individual Thread or human.
- Each local CLI uses only its own owner's credentials and its configured
  data directory. Use the matching local CLI build; don't forward protocol
  sessions across owners. B's Core records the relay's no-Origin ask as
  `external_cli`. A relay may render a route-derived sender label, but Core
  treats that label as self-asserted. A's Thread identity is verified only by A's
  Core, not inherited by B. Likewise a named reply at A is not cryptographic
  proof that a particular person typed the answer.
- The report route is push-only: the person's reporter reads local status,
  storage status, version and service-failure facts and sends just those facts
  to the configured admin destination. No remote reads, reverse access to the
  person's owner, maintenance commands, or conversation content on that route.
  If reports stop arriving, last-known facts become stale; absence does not
  prove the owner is down. Keep no backlog of old health snapshots.

## One ask and reply

1. A's Thread runs `message ask --to bridge-b --text-stdin` locally with its
   authenticated model Origin. The approved local named recipient represents
   one fixed bridge route. Save A's ask ID; named recipients are local duty
   addresses, not network destinations or authentication principals. A can
   finish the Turn while that duty remains pending.
2. A's relay enumerates only pending asks for its configured named recipient
   using `message list --awaiting --to bridge-b`. It sends A's ask ID and the
   authorized request text over SSH. B's receiver binds the exchange to the
   sender route and this ask, then invokes `message ask --thread` for B's exact
   configured Thread. B now has its own pending duty. Keep the distinct B ask
   ID and verify delivery/admission separately from acceptance.
3. B replies to the exact B ask using `message reply`. Because the caller on B
   was external, B's reply is saved locally, not routed directly back to A.
   On a later bounded check over the **same** SSH route, B's receiver uses
   `message get` and reads only the saved `reply.node_id` via `history read`.
   Return that answer only for the authenticated route and mapped ask. If the
   body does not fit the agreed bound, surface a blocker; do not silently
   return an excerpt as a complete answer. B needs no reverse SSH credential.
4. A's local relay, acting as the named recipient via the authenticated local
   CLI **without** model Origin, confirms the original named ask is still open
   and calls `message reply --message` on A's ask. Only this committed reply
   closes A's duty as answered; A's owner routes the answer to its Thread.
   Never substitute an ordinary `message send` or reply from A's asking model.

The minimal private handoff record is scoped to the route: A ask ID, B ask ID
once known, and the owner operation IDs for ambiguous mutations. Do not copy
Thread histories or persist another copy of message bodies. Save the operation
ID before submission; bind duplicate submissions to the same request, never a
fresh ask after a timeout. Use Core's `operation get` against the original owner
to distinguish retained acceptance from an unresolved result. If the receipt
is missing or expired and admission cannot be established, stop that exchange
for explicit reconciliation rather than risk running it twice. This is not an
exactly-once guarantee across a crash or owner replacement.

If B or its owner is unreachable, A's pending named ask is already the record
of unanswered work. A later configured check or operator action can resume the
same exchange; no SSH process must stay open. A timeout, B's `ignored`, deletion,
or cancellation is not an answer. Surface the blocker separately and let A's
sender withdraw if appropriate; don't close it as replied or retarget it. If A
withdrew its ask, don't deliver a late reply or assume B's independent duty has
been cancelled. If A is down when B replies, B's owner retains the answer for
A's next check, subject to retention and the original mapping remaining intact.

## Not in scope

No Core change is needed for this route: existing local asks, exact reply and
receipt reads, and the local named reply cover both duties. Do not build a shared
Core owner, remote Core API, new message protocol in Core, generic remote CLI,
shared credentials or spool, message bus, cross-owner artifact copy, automatic
retargeting, or automatic administrative repair in the bridge. Studio SSO and
person-to-owner routing are separate; SSO does not authorize machine calls.

Before implementing steps 1.2 and 1.3, decide whether restricted SSH is acceptable
in all intended environments. Then validate the mapped route, outage behavior,
no duplicate admission after an ambiguous disconnect, and both exact replies
using disposable owners. No installed owner, live SSH session, or personal data
was used in preparing this note.
