# Studio front operator runbook (existing trusted-proxy setup)

This runbook preserves the concrete Unix-socket and trusted-proxy checks for operators choosing the existing Studio front. It covers socket routing and identity transport, not team authorization. A forwarded identity is not itself proof of membership or permission. The proposed transactional directory remains the sole live authority for those checks; rendered `owners.json` or other staged files must not be used as a fallback.

## Personal backends and protected sockets

1. Create a dedicated front service group. Add only the front service account to it; do not add personal owner accounts or the gateway.
2. Create an admin-controlled parent and one socket directory per person. Give the person permission to create/remove their socket, allow the front group to traverse, and deny other users. On Linux, `PERSON:FRONT_GROUP` with mode `2750` lets a socket inherit the front group. Keep parent directories admin-controlled.
3. Under each person's UID, run the pinned personal Studio beside that person's Core, with that person's owner data and a separate Studio config directory. Use only the explicit personal Unix-socket listener; do not use `--listen`, `--no-auth`, or `--debug`:

   ```sh
   shellboy-studio --team-backend-socket /run/team/alice/studio.sock \
     --data-dir /srv/alice/owner --config-dir /srv/alice/studio-config \
     --allow-host studio.example.test
   ```

4. Start with the socket absent. Require the backend socket to be owned by the person and front group, mode `0660`; Studio removes its socket on clean shutdown. Unix sockets must share the same filesystem/OS namespace. Do not expose a personal backend on TCP.

## Existing front configuration and static routing

The shipped `shellboy-studio --team-config` front uses an operator-owned static route file for socket selection. This is an existing routing input only; it is not proof of membership or relation authorization and must not become a fallback to the proposed transactional directory check.

1. Create a root/admin-owned `owners.json`, readable but not writable by the front. Bind each verified principal to exactly one backend socket and that backend owner's actual UID:

   ```json
   [
     {"identity":"alice-example","backend":{"socket":"/run/team/alice/studio.sock","uid":1001}}
   ]
   ```

   Protect the parent directory and use atomic replacement for changes. Never map a principal to the gateway or front UID.
2. Configure and start the front as a separate service UID with `shellboy-studio --team-config /etc/studio/team.json`. For the existing trusted-proxy mode, use a config of this shape, replacing example values and verifying the actual gateway UID:

   ```json
   {
     "listen_socket": "/run/studio-front/gateway.sock",
     "public_host": "studio.example.test",
     "gateway_url": "https://gateway.example.test/",
     "trusted_proxy": {"uid": 1201, "identity_header": "X-Team-Identity"},
     "owner_routes": "/etc/studio/owners.json"
   }
   ```

   The front socket parent is owned by the front service UID and traversable only by its dedicated gateway peer group (mode `2750` on Linux). Start with an absent socket; the front creates it mode `0660`. The trusted gateway preserves the allowed Host, strips caller-supplied identity headers, and sets its verified principal on each request and upgrade. The front verifies the gateway's Unix peer UID.
3. Do not cache or rewrite owner responses. No front TCP origin listener is needed. These static routing inputs select a backend only; the committed directory revision remains the live authorization authority once the directory service is implemented.

## Verify before assigning a route

- Check each socket's exact owner, group, and mode. Probe the personal backend socket directly as the front service UID with `GET /_team/backend-status` and the allowed Host; require `204` for a connected owner. This backend-only endpoint is not served through the gateway-facing front socket (there it should be `404`).
- As a different personal owner outside the front group, verify the OS refuses `connect` with permission denied. A missing or stopped socket is not evidence of denial.
- Verify the gateway and front identities separately, including that the front observes the expected gateway peer UID. The front must not have access to Core's owner socket or data.
- Through the gateway-facing front socket, query an assigned principal's ordinary route and require its expected backend response. Query an unassigned principal and require `503` Not ready; stop a disposable backend and require `502` Unreachable without routing to another owner. These checks do not replace the directory service's per-request membership/authorization check.
- Never assign a route based only on a successful socket connection or a rendered identity map.
