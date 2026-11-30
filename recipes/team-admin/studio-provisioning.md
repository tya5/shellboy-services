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

## Front and trusted gateway

1. Run the team front under a separate service UID. Keep its gateway-facing socket in a separate parent owned by the front, with a dedicated gateway peer group; on Linux use mode `2750` for the parent. Start with the socket absent and require the front-created socket to be mode `0660`.
2. Configure the trusted gateway peer UID to the actual gateway service UID (not a user, backend, or front UID). The gateway must preserve the allowed Host, remove incoming copies of the identity header, and set its own verified identity on each request and upgrade. The front verifies the gateway's Unix peer UID.
3. Do not cache or rewrite owner responses. No front TCP origin listener is needed. Do not treat a static mapping/rendered file as the live authorization authority; use the committed directory revision through the live check contract when that service is implemented.

## Verify before assigning a route

- Check each socket's exact owner, group, and mode. As the front service account, send `GET /_team/backend-status` with the allowed Host over the front socket: require `204` for a connected owner; `502` means unreachable.
- As a different personal owner outside the front group, verify the OS refuses `connect` with permission denied. A missing or stopped socket is not evidence of denial.
- Verify the gateway and front identities separately, including that the front observes the expected gateway peer UID. The front must not have access to Core's owner socket or data.
- Query an unassigned principal and require Not ready; verify a disconnected backend reports Unreachable without routing to another owner. These checks do not replace the directory service's per-request membership/authorization check.
- Never assign a route based only on a successful socket connection or a rendered identity map.
