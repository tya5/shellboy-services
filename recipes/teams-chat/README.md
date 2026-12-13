# Teams channel mentions as Shellboy requests

For discovery from any Thread on your selected owner, [register the extracted
Services docs and recipes as the `shellboy-services` Docs source](../../docs/install.md#register-services-docs-and-recipes).

This recipe uses a single-tenant Azure Bot and a public HTTPS messaging endpoint.
It accepts text mentions in mapped team channels that supply a thread-root ID.
It does not use Graph, resource-specific consent, Teams Socket Mode, personal
or group chats, attachments, or interactive invokes.

1. Have the tenant admin approve a **single-tenant** Entra app registration,
   an Azure Bot using that app ID and tenant ID, and the Microsoft Teams channel.
   This route uses an Azure subscription; do not create resources without
   approval. Choose the team/channel IDs and dedicated Shellboy Thread IDs
   with the team owner. Every person who can mention the bot in a mapped
   channel can submit requests to that Thread, and anyone with access to the
   discussion can see its answers. Keep private tools and data out of its reach.
2. Set the Azure Bot messaging endpoint to `https://YOUR_HOST/api/messages`.
   On EC2, terminate TLS at the ALB, forward that path to the bridge's private
   HTTP port, and restrict target ingress to the ALB security group. Use
   `/healthz` for a listener health check (not a Core or Microsoft health check).
   Forward `Authorization` unchanged. Do not expose the origin port publicly
   or treat a proxy identity header as bot authentication. On Windows use an
   approved HTTPS reverse proxy rather than publishing the plain HTTP listener.
3. Substitute your organization and policy links, generate an app package UUID,
   and set `botId` to the Entra client ID in [the template](manifest.json).
   Package it as `manifest.json` with your approved 32x32 outline and 192x192
   color PNGs at the ZIP root. Upload the custom app through the tenant's
   approved catalog process and install it in the selected teams.
4. Save the Entra client secret value in a private file, not the configuration,
   command line, or a Shellboy message. Use a private local state directory and
   protect the config, state and secret with OS ACLs. On Unix, use `0700` on
   private directories and `0600` on files. Configure the exact Microsoft
   Connector `serviceUrl` for the approved tenant and deployment region;
   confirm it through your administrator. Do not point it at the public
   messaging endpoint. An unexpected signed URL fails closed.

Example (paths and IDs are placeholders):

```json
{
  "core": "/opt/shellboy/bin/shellboy",
  "core_config": "/srv/shellboy/config.toml",
  "data_dir": "/srv/shellboy/data",
  "state_dir": "/srv/teams/state",
  "secret_file": "/srv/teams/private/client-secret",
  "listen": "0.0.0.0:8841",
  "app_id": "11111111-1111-1111-1111-111111111111",
  "replay_window_hours": 25,
  "tenant": "22222222-2222-2222-2222-222222222222",
  "service_url": "https://smba.trafficmanager.net/amer/",
  "channels": { "19:YOUR_CHANNEL_ID@thread.tacv2": "YOUR_SHELLBOY_THREAD_ID" }
}
```

Run `shellboy-chat --teams --config /srv/teams/chat.json` from an OS service
manager or use it as the Shellboy service command as in the
[Slack recipe](../slack-chat/README.md). Use an already-running Core owner with `wait --conditions-stdin` support. A service registered under the model's OS account is **not** token
isolation: same-account code can read its files or process state. For untrusted
workloads require separate, ACL-isolated accounts and an approved restricted
route to Core; this slice does not grant cross-account owner access.

The bridge verifies Microsoft's signature, Teams key endorsement, issuer,
audience, time window, service URL and configured activity tenant before routing.
It saves the activity operation ID and the Core receipt before returning 2xx
for an admitted mention. An unsuccessful or timed-out response is not an
assertion that the ask did not happen; a redelivery uses the saved ID. State
contains no message text or bearer tokens. Teams uses the activity's original
`timestamp` to enforce the local `replay_window_hours` policy. It accepts
positive whole hours and defaults to **25**. Microsoft documents the
[15-second Connector response timeout](https://learn.microsoft.com/en-us/azure/bot-service/bot-builder-howto-send-messages?view=azure-bot-service-4.0),
not an outer HTTPS redelivery deadline. A first delivery at or beyond the
cutoff is logged as expired without message content or credentials, and gets
2xx without starting a request. A successful new admission retires expired
completed receipts in the same state write. Unresolved asks and uncertain
posts are not retired.

Restart with the same state and
Connector binding to resume pending replies. The bridge uses one blocking Core
wait for pending asks and stops on reply wait or delivery errors. A token
acquisition failure leaves the reply pending. An ambiguous post needs manual
reconciliation rather than an automatic repost. Follow the Slack recipe's
state retention and Core receipt recovery rules. Removing a route stops new
asks, not recovery of a saved admission on that route. Do not rotate the configured
Connector URL while there is pending work without reconciling the old state.

Reference: [Microsoft HTTPS delivery and Connector authentication](https://learn.microsoft.com/en-us/microsoftteams/platform/agents-in-teams/connect-agent-without-sdk)
and [Teams reply chains](https://learn.microsoft.com/en-us/microsoftteams/platform/bots/how-to/conversations/agent-chat-threads).

Validation: synthetic signed activities, token issuer and Bot Connector only.
Real tenant, Azure resource creation, and EC2/Windows deployment: **not run**.
