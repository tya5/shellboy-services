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
2. Give each person only their own Studio entry. For a shared Studio front,
   create a dedicated front service group and add only the front service
   account to it, not the personal owner accounts or gateway. Provision one
   protected socket directory per person: the person must be able to create
   and remove their socket, the front group may traverse it, and other
   users have no access. Keep parent directories admin-controlled.
   On Linux, an admin can set the socket directory to `PERSON:FRONT_GROUP`
   and mode `2750` so the socket inherits the front group at creation.
   Start the pinned Studio binary in personal mode under that person's UID,
   beside their Core, with their exact owner data directory and a separate
   Studio config directory. Run it as a user unit or a service of their
   owner. Select Studio's explicit personal Unix-socket listener, with no
   TCP listener; never substitute `--no-auth` on loopback. For example, run
   this under Alice's UID with paths and the allowed Host selected by the admin:

   ```sh
   shellboy-studio --team-backend-socket /run/team/alice/studio.sock \
     --data-dir /srv/alice/owner --config-dir /srv/alice/studio-config \
     --allow-host studio.example.test
   ```

   Start with an absent socket; Studio sets mode `0660` and removes its own
   socket on clean shutdown. Omit `--listen`, `--no-auth`, and `--debug`.
   Require a socket owned by the person and the front group, mode `0660`, before assigning it.
   The person sets their model connection privately. Unix sockets must be
   reachable in the same filesystem/OS namespace. SSH-only VMs do not gain a
   Studio route; do not make the personal backend listen on TCP.

   Start the team front as a separate service UID with
   `shellboy-studio --team-config /etc/studio/team.json`. For a trusted HTTPS
   gateway, the admin writes this config (example UID; verify the actual UID):

   ```json
   {
     "listen_socket": "/run/studio-front/gateway.sock",
     "public_host": "studio.example.test",
     "gateway_url": "https://gateway.example.test/",
     "trusted_proxy": {"uid": 1201, "identity_header": "X-Team-Identity"},
     "owner_routes": "/etc/studio/owners.json"
   }
   ```

   The admin writes `owner_routes` as a JSON array, readable but not writable
   by the front. Protect the containing directory and use atomic replacement
   to update the file. Map verified stable principals to personal sockets and
   the actual backend UID (not the gateway or front UID):

   ```json
   [
     {"identity":"alice-example","backend":{"socket":"/run/team/alice/studio.sock","uid":1001}}
   ]
   ```

   Use a separate gateway-facing parent directory owned by the front service
   UID, with a dedicated gateway peer group and mode `2750` on Linux. Start
   with an absent socket; the front creates it as `0660` and verifies the
   gateway's peer UID. The gateway preserves the allowed Host, strips incoming
   copies of the identity header, and sets its own verified identity on each
   request and upgrade. Do not cache or rewrite owner responses. No front TCP
   origin listener is needed. Verify that an unassigned principal sees Not
   ready, and that a disconnected backend shows Unreachable without routing to
   another owner.

   Once Studio ships the branch-2 OIDC alternative, keep `listen_socket`,
   `public_host`, and `owner_routes`, but **replace** `gateway_url` and
   `trusted_proxy` with:

   ```json
   "oidc": {
     "peer_uid": 1201,
     "issuer": "https://identity.example.test",
     "client_id": "studio",
     "callback": "https://studio.example.test/_team/callback"
   }
   ```

   `peer_uid` is still the HTTPS reverse proxy's UID, not a user's identity.
   Register the exact HTTPS callback for authorization code with S256 PKCE.
   For a confidential client, `client_secret_env` names an environment
   variable set by the service manager; never put the secret in either file.
   In `owner_routes`, replace the string identity with an object containing
   the exact `issuer` and `subject`, not an email or forwarded identity
   header. Exclude callback queries and authentication headers from proxy logs.
   The hosted trial keeps separate pinned builds for trusted gateway and
   OIDC modes. The OIDC job uses a loopback HTTPS fixture, not a real identity
   provider, browser deployment, or live gateway.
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

- For each Studio route, verify the listener is a Unix socket with the
  assigned owner UID, front GID and exact mode `0660`. As the front service
  account, send `GET /_team/backend-status` with the allowed Host over the
  socket and require `204` for a connected owner (`502` means unreachable). As a different personal owner outside the front group, verify
  the OS refuses `connect` with permission denied. A missing or stopped
  socket is not evidence of denial. The front must not have access to Core's
  owner socket or data. Check the gateway and front identities separately.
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
related outbound/report keys, remove their `owner_routes` entry, and stop
their personal Studio backend and Core owner.
Reconcile pending bridge asks explicitly; withdrawing one owner's duty does
not withdraw the other. Preserve the per-route admission records while a
credential can still use that route. Handle owner data and backups under the
recorded retention policy; do not delete them as part of revoking access.

## Local directory without an identity provider

For the directional ask slice, follow [Local team directory](../../docs/team-directory.md).
Render versioned member and policy inputs into staging, check the intended
member views and pair-specific routes, then ask the operator to approve
placement. Use the existing restricted SSH boundary and each person's own
Studio token link; do not expose links in the directory. The receiver checks
its installed view, so never treat a roster entry or a stale outgoing view as
permission. Review the metadata-only activity with the operator, not message
content. SCIM sync, OIDC, container exec and account revocation workflows are
outside this recipe step.

## Directory off-boarding choice / ディレクトリでの無効化の選択

Use the IdP for ordinary off-boarding, or `shellboy-directory disable MEMBER`
for an immediate local deny on this host. Only an authorized local admin can
clear that deny with `enable MEMBER`; an IdP sync cannot undo it. `enable` still
requires an active source record. See the [directory guide](../../docs/team-directory.md)
for live paths and how to verify a stale receiver refusal. This is separate from
revoking token links, locking OS accounts, or stopping owners.

通常は IdP で無効化します。同一ホストですぐに拒否するには管理者が
`shellboy-directory disable MEMBER` を使います。この拒否を解除できるのは
`enable MEMBER` を実行できるローカル管理者だけで、IdP 同期では解除されません。
解除しても入力側が有効でなければアクセスは戻りません。ライブ出力と確認手順は
[ディレクトリガイド](../../docs/team-directory.md)を参照してください。トークンリンクや
OS アカウントの無効化、所有者プロセスの停止とは別の操作です。
