---
name: team-admin
description: Provision and operate separate Shellboy owners and restricted team routes on a shared server.
---

# Set up a team on a shared server

Use an approved user list and a separate admin owner. Each person gets one
Core owner with its own OS identity, filesystem, model settings, shell, and
resource limits. This recipe is a checklist for the admin Thread, not an
installer. Show the proposed accounts, endpoints, routes, and privileges to the
operator before making changes. A container or VM without an SSH entry is out
of scope; do not substitute a shared owner or mount a Core socket across users.

## Decide before provisioning

- For each person, record the account identity, environment type, private
  network address, data/backup locations, and resource limits. Record which
  maintenance operations the admin may take automatically. Until approved,
  ask for every maintenance mutation; data-directory access is not implied
  by the authority to restart or upgrade.
- Record any explicit content-access consent separately. Health collection
  never grants content access, and an admin inspection is a separate action.
- List approved reporting and bridge routes: source environment, fixed
  destination Thread, interval, and request/answer bounds. Do not create an
  unrestricted bidirectional route or ask for anyone's model API key.

## Provision and connect

1. Set up the admin owner and a collector Thread under a separate admin OS
   identity. Give its Studio entry only to the authorized admin. Create each
   approved isolated environment with private owner data and explicit CPU,
   memory, and disk limits. Start the pinned Core with the platform's service
   manager under that identity, wait for its ready record, and check the local
   CLI. Do not share provider secrets or owner data directories.
2. Give each person only their own Studio entry. On a private tailnet, use
   Tailscale Serve and reviewed identity/group access rules, or an approved
   identity-aware proxy. Ensure the origin cannot be reached around the proxy
   and that peers cannot select another person's owner. Shared Studio SSO
   routing and first-run key UI are separate Studio work; do not simulate them
   with a shared session or trusted user-supplied headers. The person sets
   their model connection privately in their own environment.
3. Install compatible, pinned `shellboy-team` and Core binaries. For each
   approved route, arrange a dedicated sender key and pin the receiver's SSH
   host key after verifying its fingerprint out of band. Keep keys outside
   model-visible files and, where possible, outside the model shell identity.
   Verify the sender owns the private key and give it owner-only access
   (`0600` on Unix); OpenSSH rejects overly broad private-key permissions.
   If relay and model share an OS identity, the key authenticates the whole
   environment; obtain approval for that boundary before enabling the route.
4. On the receiver, use an admin-managed authorized-key entry with `restrict`
   and a fixed `command=` invoking the absolute `shellboy-team` path, mode,
   and config path. Disallow interactive shell, PTY, all forwarding, agent
   forwarding, and user startup hooks for the route. Ignore the requested
   remote command (`SSH_ORIGINAL_COMMAND`). Use `receive-health` for reports
   and `receive-ask` for bridges; use separate keys for separate routes.
   Keep `StrictModes` enabled. Put authorized-key files in a trusted path
   with no group/world-writable ancestors (not under a shared temp directory),
   and make the file readable by the target account but writable only by the
   admin. The target account must allow key login even though password and
   keyboard-interactive authentication are disabled.
5. On the sender, set `transport` to the argv for the approved SSH client
   invocation, using batch mode, identities-only, the dedicated identity,
   `StrictHostKeyChecking=yes`, and the pinned `UserKnownHostsFile`. Use an
   explicit bounded connect timeout and disable multiplexing for route keys.
   Configure fixed local paths and Thread IDs as documented in
   [health reporting](../../docs/team-reporting.md) and
   [owner-to-owner asks](../../docs/team-bridge.md). The route config is not
   writable by incoming requests. Keep a separate private bridge state
   directory per inbound route; do not reuse it for a different route.
6. Under each local owner, register an interval schedule for
   `shellboy-team report <config>` and, only where authorized,
   `shellboy-team bridge <config>`. Quote the fixed paths for that owner's
   shell. The report route is push-only; the admin never uses it to enter
   another owner's socket. Configure the collector Thread to treat route
   labels as environment identities, not as proof of an individual sender.

## Verify and operate

- Verify the receiver rejects unauthorized keys and has no interactive or
  forwarding access via an approved key. On disposable accounts first, send
  a synthetic report and confirm only the agreed facts reach the collector;
  then verify an approved bridge route with a synthetic ask and the exact
  reply. Check both local duties separately. The Cargo witness checks the
  local duty contract, not the SSH setup or Studio identity routing.
- Missing reports mean the last facts are stale. Check the sender schedule,
  SSH reachability and host pin, and each owner separately. A bridge timeout
  does not establish non-admission. Keep exact IDs and check the original
  receipt; never clear state, retarget, or create a replacement ask as a retry.
  An oversized reply remains a blocker for the original A duty.
- Use the approved infrastructure tools for restart, pinned binary swap, or
  resource-limit adjustments. Confirm the target identity and intended
  action; verify readiness and fresh reports after a change. Ask the admin
  for decisions outside the recorded authority. Never use report text as shell
  input or grant the reporting route maintenance authority.

## Stop or remove a person

Pause their schedules, remove the recipient route's authorized key, revoke
related outbound/report keys and Studio access, and stop that person's owner.
Reconcile pending bridge asks explicitly; withdrawing one owner's duty does
not withdraw the other. Preserve the per-route admission records while a
credential can still use that route. Handle owner data and backups under the
recorded retention policy; do not delete them as part of revoking access.
