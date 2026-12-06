---
name: team-admin
description: Help a non-expert administrator choose and operate a Shellboy team setup.
---

# Choose a Shellboy team setup

For discovery from any Thread on your selected owner, [register the extracted
Services docs and recipes as the `shellboy-services` Docs source](../../docs/install.md#register-services-docs-and-recipes).


You are the admin's agent. Ask the questions below in order, explain the trade-offs in plain words, and record the answers before changing anything. Do not imply that a proposed Shellboy feature exists. **[EXISTS]** means available now; **[PROPOSED]** means planned, not usable yet; **[STANDARD]** means provided by the operating system or vendor, not Shellboy.

The recommended small-team choices are starting points, not permission to make security, legal, or IT decisions. Ask the human to involve IT for company identity, internet access, isolation, secrets, and audit retention.

## Ask in this order

1. Who may sign in, and where does the member list come from?
2. Where will each person's Shellboy run, and who may administer it?
3. How will people reach the service and each other?
4. What data must be protected, backed up, and audited?
5. Should new accounts and environments be created automatically or approved first?

Resolve sign-in and membership before provisioning. Decide isolation and admin power before putting data on a host. Approve contact rules before enabling routes. Do not create accounts, containers, network access, or contact permissions based on an unanswered question.

## Architecture contract: one transactional authority

The proposed `shellboy-directory` is a single-writer service backed by one private SQLite database. Its committed authorization revision is the only live authority for member activity and contact relations. SCIM membership changes and admin policy edits commit transactionally; each live enforcement point (the restricted-SSH receiver, and later the Studio team front) asks the service to check the exact request. A request is admitted against one committed revision; if the service is unavailable, new requests fail closed. Already admitted work finishes under its saved admission.

Rendered views, relay/receiver configuration, Studio identity maps, and account/container plans are for offline staging, review, inspection, and export only. They are never live authorization sources or fallbacks. Do not edit generated files to grant access. Keep Core data and the directory database as separate stores; reconcile operations only from the exact Core receipt for the saved operation ID, never by holding a SQL transaction across a Core call. Revoking a relation does not imply closing an already-open session or revoking an SSH key.

## Choices

### 1. How should people sign in?

Ask: **“How should each person open their Shellboy workspace?”**

- **A. Individual token link / pairing QR [EXISTS]:** Admin hands each person their own Studio entry. Easiest for a small team with no identity service; access is based on possession. Rotate/revoke a person's token if exposed or when they leave. Replace the sign-in method later without changing team membership or contact rules. **Shellboy:** Studio personal entry.
- **B. Reverse-proxy password [EXISTS mapping; proxy is STANDARD]:** Caddy/nginx checks a separate password per person and forwards the verified identity to Studio's trusted-proxy team front. Familiar and independent of an identity provider, but the team must issue, protect, rotate, and revoke passwords. Later replace the proxy login with OIDC; keep the Studio owner mapping. **Shellboy:** Studio team front; proxy is external. For the existing trusted-proxy front's Unix-socket provisioning and verification procedure, see [Studio front operator runbook](studio-provisioning.md).
- **C. Amazon Cognito [STANDARD]:** Managed AWS user sign-in. Adds AWS setup and service cost; useful if the team wants hosted accounts without its own IdP. Later switch identity provider; keep membership and contact policy separate. **Shellboy:** Studio gateway integration is not established; confirm support before selecting.
- **D. Company identity provider via OIDC [STANDARD; gateway verification PROPOSED]:** Entra ID, Okta, or Google Workspace sign-in. Best fit when IT requires company accounts and central offboarding; needs an IT-managed app and gateway configuration. Group claims are not the member directory. Can change providers later, but coordinate user identity mapping with IT. **Shellboy:** Studio gateway verification is proposed.

**Default:** A for a small team without company identity; D for company use. Do not publish a login endpoint until IT approves it. Studio's existing trusted-proxy mapping is not proof that a proxy identity is verified; gateway verification is **[PROPOSED]**.

### 2. Where does the member list come from?

Ask: **“Who keeps the list of people, teams, and who has left?”**

- **A. Local member file [PROPOSED]:** Admin maintains a simple file. Low setup and works without an IdP; the admin must update it when people join, move, or leave. Switch to SCIM later using the same member/group model. **Shellboy:** the proposed directory imports this local SCIM-shaped input into its transactional database; the source file is not a live authorization store.
- **B. SCIM from Entra ID, Okta, or Google Workspace [PROPOSED; IdP endpoint is STANDARD]:** Company identity system sends joiner/mover/leaver changes. Less duplicate work and better offboarding, but IT must configure provisioning and test its timing and group behavior. SCIM supports deactivation; it does not decide who may contact whom. Can return to a file, but reconcile all changes made since the last sync. **Shellboy:** proposed directory implements the SCIM endpoint.

**Default:** A for a small team; B for company use after IT approves the app, groups, and deprovisioning. Google custom SCIM profiles may require beta access and a super administrator. Do not use OIDC group claims as the directory: they can be incomplete or stale.

### 3. How isolated should each person's work be?

Ask: **“What level of separation does your IT policy require between people's data and processes?”**

- **A. Separate OS account per person [EXISTS]:** Each owner has its own account, Core, and data. Straightforward and low extra runtime cost; people still share one host and its administrator. Can move an account and data to a container or VM, but migration needs a planned stop and restore. **Shellboy:** existing per-person Core owner.
- **B. Rootless Podman/Docker container per person [PROPOSED as team layout; runtime is STANDARD]:** Separate container environments, manageable by a non-root admin. Easier to create and limit than a VM, but all containers run under the same host admin UID; this is weaker isolation if that account is compromised. Can move one person to a VM later with more operations work. **Shellboy:** the proposed directory records desired state transactionally; rendered plans are staging output for the external host runtime.
- **C. VM per person [STANDARD]:** Stronger separation and a clearer boundary for IT, at higher compute and maintenance cost. Moving later is possible, but requires moving data and rebuilding the environment. **Shellboy:** Core owner runs inside each VM; VM is external.

**Default:** A for a small team whose policy accepts one shared host; C when company policy requires stronger isolation. Choose B only after IT explicitly accepts the shared-admin boundary. Never substitute a shared owner or shared data directory.

For container installs, choose exec only if IT accepts that all rootless
containers share one host admin UID. Keep runtime access in the fixed admin
host relay; never give members or their containers the runtime socket. See the
container exec transport section of `docs/team-directory.md` for setup and
verification. Restricted SSH remains the alternative for separate host accounts.

コンテナ間の exec 転送は、rootless コンテナがホストの管理者 UID を共有する点を
IT が許容できる場合に選びます。ランタイムは管理者の転送サービスだけが使い、
メンバーやそのコンテナにソケットを渡しません。別々のホストアカウントを使う
場合は制限付き SSH を選べます。

### 4. What can the administrator do?

Ask: **“Should the administrator be able to become root on each person's environment, or only manage it without root?”**

- **A. Root administrator [STANDARD]:** Can install software, inspect or change any owner's files, and manage services. Simple and flexible; this is broad power over everyone's data. Keep access limited and audited. **Shellboy:** OS-level management of existing owners.
- **B. Non-root administrator [STANDARD]:** Uses rootless containers and manages only resources owned by that account. Reduces host-level privilege, but the same UID owns the containers and can access their state; it is not VM-strength separation. Some host changes need a separate IT/root operator. **Shellboy:** proposed container layout plus external runtime.

**Default:** Small team: the named host administrator may use root if everyone understands the trust boundary. Company: follow IT's least-privilege policy; a rootless operator is not a substitute for isolation. Changing this later may require rebuilding service ownership and permissions. Admin access never implies consent to read message content.

### 5. How will people reach the service?

Ask: **“Where should sign-in be reachable from?”**

- **A. ALB + OIDC [STANDARD; Studio gateway verification PROPOSED]:** AWS HTTPS load balancer signs people in through an IdP. Central control and familiar company login; costs more and needs AWS/IT setup. Can change the front door while keeping owner routes. **Shellboy:** Studio team front behind the proposed verified gateway.
- **B. Tailscale [STANDARD]:** Only approved devices/users on the private tailnet can reach it. Avoids a public endpoint; each user/device must be managed in Tailscale. Can add a public OIDC front later. **Shellboy:** Studio remains behind the private network.
- **C. Company VPN [STANDARD]:** Reachable only after connecting to the company network. Uses existing IT controls; VPN access and routing must be arranged. Can change the front door later. **Shellboy:** Studio remains behind the VPN.
- **D. Loopback only [EXISTS for local use]:** Available only on the same machine. Simplest and least exposed, but remote teammates cannot use it. Can add a controlled front door later. **Shellboy:** local Studio listener.

**Default:** Small team: loopback unless remote use is needed; then Tailscale if already approved. Company: A when AWS/IdP is the standard, otherwise C. Do not expose a port or SCIM endpoint publicly without IT approval. OIDC verification at the Studio gateway is **[PROPOSED]**.

### 6. How may one member's agent contact another?

Ask: **“Should permission be granted to a team, or to named people?”**

- **A. Group-based directional relations [PROPOSED]:** For example, “Support may ask Engineering.” Easier to review and follows membership changes; every matching member gets the relation. Remove a person from the group to remove that membership-derived access. **Shellboy:** the proposed directory commits policy changes to its SQLite authority; rendered files are offline output only.
- **B. Individual directional relations [PROPOSED]:** For example, “Alex may ask Sam.” Precise for exceptional cases; more work to review and update when people move. Remove or edit the edge when roles change. **Shellboy:** the proposed directory commits policy changes to its SQLite authority; rendered files are offline output only.

Both deny by default; permission to ask does not grant permission to receive or inspect unrelated data. Relations may have size bounds. The proposed model uses Zanzibar-style tuples and ListObjects/ListUsers-style discovery; no OpenFGA service is required. Existing restricted-SSH relay and fixed receiver command are **[EXISTS]**, but team relation checks and the `shellboy-team` directory are **[PROPOSED]**.

**Default:** Small team and company: group-based for normal work; add individual edges only for an approved exception. Reversible by submitting a policy change and committing a new authorization revision. Keep an audit trail of who approved changes; company IT should approve the groups and bounds.

### 7. Who can see the roster?

Ask: **“Should everyone see the full team list, or only people connected to them?”**

- **A. Whole-team roster [PROPOSED]:** Easier to discover colleagues and route requests; reveals team membership to everyone on the roster. **Shellboy:** proposed `shellboy-team members` query asks the directory service.
- **B. Related members only [PROPOSED]:** Shows only people with an approved relation to the viewer; limits exposure but makes discovery less complete. **Shellboy:** proposed discovery CLI queries the directory service.

**Default:** Small team: whole roster if membership is not sensitive. Company: ask IT/security; choose related-only when membership itself is sensitive. This is a query policy and can be changed without changing relations. Proposed commands are `shellboy-team members`, `show`, and `reach`; do not claim they are available today.

### 8. How should a contact request be transported?

Ask: **“How should the approved request get to the other person's Shellboy?”**

- **A. Restricted SSH [EXISTS]:** Uses a pinned SSH host key, dedicated key, and receiver forced to a fixed command. Works on ordinary hosts; requires safe key handling and network reachability. Revoke a route by removing its key and configuration. **Shellboy:** existing team relay and fixed receiver.
- **B. Container exec [EXISTS in the #17 change; fake runtime verified]:** The admin host relay reads a committed directory binding and runs fixed helper commands inside existing containers. Container creation and orchestration are out of scope. Requires tagged Core v0.20.0 with the exact `message get` named-recipient field; real rootless Podman and Docker have not been verified. Re-approve the trust boundary before changing transports.

  コンテナの exec 転送は #17 で実装済みで、模擬ランタイムで確認しました。コンテナの作成・管理は対象外です。タグ付き Core v0.20.0 が必要で、実機の rootless Podman と Docker は未検証です。

**Default:** Small team and company: A for the current supported relay, subject to IT approval of keys and network access. Use B only after the tagged Core prerequisite is met and IT approves the host executor and its access controls. Never allow an interactive shell or arbitrary remote command. Transport does not decide who may contact whom.

### 9. Where do credentials and secrets live?

Ask: **“What approved system should hold login, SCIM, and route credentials?”**

- **A. OS-protected files [STANDARD]:** Simple for a small host; permissions and backups are the admin's responsibility. Rotate secrets manually. **Shellboy:** reads only the configured credentials; storage is external.
- **B. Cloud secret store [STANDARD]:** AWS Parameter Store/Secrets Manager or the company's Vault. Central access control and rotation support; adds service setup and possibly cost. Change stores by rotating into the new store and updating services; never commit secrets to Git. **Shellboy:** consumes credentials supplied by the host/service.

**Default:** Small local setup: protected files outside model-readable directories. Company: IT's approved secret store. Treat a route key as authority for its whole sending environment. Revoke and replace credentials if exposed.

### 10. What backups and recovery are needed?

Ask: **“How much work or data can the team afford to lose, and how quickly must it recover?”**

- **A. No host backup [STANDARD choice]:** No backup cost or restore work, but a disk failure can lose owner data. Only acceptable for disposable test data. **Shellboy:** no backup feature; data remains on the host.
- **B. Encrypted volume snapshots [STANDARD]:** Scheduled snapshots, such as AWS EBS/DLM. Familiar and restores the host data; snapshots cost storage and do not replace a recovery test. **Shellboy:** back up owner data and versioned policy as separate inputs.
- **C. Snapshots plus a separate protected copy [STANDARD]:** Cross-account/region or company backup platform. Better protection from account/region loss; more cost and IT coordination. **Shellboy:** restore owner data and policy using the host's recovery process.

**Default:** Small team: encrypted scheduled snapshots. Company: meet the documented recovery point/time and residency policy, often with a separate copy. Keep team policy in versioned Git without secrets. Backups can be changed later, but missing historical backups cannot be recreated; test a restore before relying on them.

### 11. What should be logged, and for how long?

Ask: **“Which actions must be reviewed later, who can read the logs, and when should they expire?”**

- **A. Local operational logs [EXISTS/STANDARD]:** Lowest setup; limited central visibility and vulnerable to host loss or tampering. **Shellboy:** existing service logs; keep them distinct from proposed team audit events.
- **B. Central metadata and entitlement logs [PROPOSED for Shellboy; destination STANDARD]:** Record membership/policy changes and who contacted whom, not message contents. Send to CloudWatch or the company SIEM with approved retention. Better investigations; has storage cost and privacy impact. **Shellboy:** proposed entitlement/activity export.
- **C. Longer-term protected archive [STANDARD]:** For example, access-controlled S3 Object Lock or a company archive. Stronger tamper resistance, with added cost and legal retention obligations. **Shellboy:** exports remain metadata-only unless content logging is separately approved.

**Default:** Small team: local logs plus backups. Company: central metadata logs with a retention period set by IT/legal. CloudTrail records AWS account actions, not Shellboy message activity. Do not log message content unless the human and IT explicitly approve it. Retention and destination can change later; deleted or never-collected history cannot be recovered.

### 12. Should account or container creation be automatic?

Ask: **“When the member list changes, should Shellboy prepare an environment, or should an admin approve creation?”**

- **A. Admin-confirmed OS accounts [EXISTS workflow]:** The directory may report desired accounts as staging output, but a person explicitly creates OS accounts. Safer to review; slower for joiners. Can automate later after testing. **Shellboy:** existing per-person owner; proposed directory reports desired state; no live authorization is read from rendered output.
- **B. Automatic rootless containers [PROPOSED workflow]:** Admin's rootless runtime creates containers from approved desired state. Faster joiners and consistent setup; mistakes can create many environments and still share the admin UID. Disable automation and review pending state if unexpected. **Shellboy:** transactionally recorded desired state consumed by an external runtime; rendered output is not live authorization.

**Default:** First slice and small team: explicit admin step for OS accounts. For containers, the approved decision allows automatic creation by the admin's rootless runtime; keep it opt-in and reviewable. Company: admin-confirmed until IT approves automation and lifecycle rules. Deprovisioning must disable access and preserve data; never automatically delete a leaver's data.

## Before making changes

Summarize the choices, defaults accepted or changed, who approved each security-sensitive item, and what is **[EXISTS]**, **[PROPOSED]**, or **[STANDARD]**. Stop for unanswered identity, network exposure, isolation, admin-power, secret, or audit questions. Start with the approved first slice from #2: two members on one host, a local SCIM-shaped input imported into the directory, individual token-link sign-in, and a visible peer relation. The transactional directory, live checks, renderer, and team discovery CLI remain **[PROPOSED]**; do not try to install or invoke them as if implemented. Rendered files are never the live authorization authority.
