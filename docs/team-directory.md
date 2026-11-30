# Transactional team directory / トランザクション型チームディレクトリ

The directory host is a Linux or macOS machine with a local filesystem. The
service keeps a private SQLite database. Only the service accesses the database;
all live callers use narrowly scoped local Unix sockets. A roster or offline
render is not permission to send an ask. The recipient's forced receiver checks
the current relationship when it admits new work. If the service is unavailable,
new work fails closed (`directory_unavailable`); there is no file fallback.
Windows can use existing sender transports; live directory commands on Windows
return `unsupported_platform`.

ディレクトリのホストには Linux または macOS とローカルファイルシステムが必要です。
非公開の SQLite データベースに直接アクセスするのはサービスだけです。稼働中の
クライアントは用途を限定したローカル Unix ソケットを使います。名簿やオフライン
生成物は依頼の許可ではありません。受信側は新しい依頼の受理時に現在の関係を確認し、
サービスが利用できなければ `directory_unavailable` を返します。ファイルへの切り替えは
ありません。Windows から既存の送信経路は利用できますが、Windows でライブ用コマンドを
実行すると `unsupported_platform` が返ります。

| Command or state / コマンド・状態 | Owner and behavior / 責任と動作 |
|---|---|
| `shellboy-directory serve --config CONFIG` | Owns the DB and a fixed set of admin, member, directional receiver and Studio resolver sockets. Each socket has a pinned peer UID and role. / DB と管理・メンバー・方向別受信・Studio 解決用ソケットを所有します。ソケットごとに接続元 UID と用途を固定します。 |
| `shellboy-directory publish --socket ADMIN [--members FILE] --policy FILE` | Validates inputs and commits one revision. Import members on first publish. In SCIM mode subsequent publishes may change policy but not overwrite the IdP source. / 入力を検証し、初回はメンバーを取り込みます。SCIM モードでは以後の公開で IdP のメンバー情報を上書きしません。 |
| SCIM `Users` and `Groups` at `/scim/v2` | The configured IdP bearer owns source identity, group membership and `active`. One revision commits source, effective relations and entitlement history before acknowledging a change. An unchanged retry creates no revision or row. / IdP の Bearer トークンで所属・識別子・`active` を更新します。変更は有効な関係と履歴を含めて一度に確定し、同じ状態への再送は記録しません。 |
| SCIM `active:false` or `DELETE /Users/ID` | Keeps data but refuses the next fresh ask and Studio lookup. / データを残し、次の新規依頼と Studio の照会を拒否します。 |
| `shellboy-directory disable MEMBER --socket ADMIN` / `enable MEMBER --socket ADMIN` | Admin emergency deny overrides SCIM `active:true`. Enable removes the deny, not an inactive source flag. / 管理者の拒否を優先します。`enable` は管理者の拒否のみを解除し、IdP の無効状態は変更しません。 |
| Studio resolver | A fresh exact lookup of an already verified identity returns only its active backend socket and UID, explicit denial, or unavailable. Studio still owns authentication and each request’s admission. / 検証済み識別子の照会で、有効なバックエンドのソケットと UID、拒否、または利用不可を返します。認証と各リクエストの受付は Studio が担当します。 |
| `shellboy-directory entitlement-export --socket ADMIN` | Emits committed actor, revision and before/after entitlement records as JSONL. / 確定済みの実行者、リビジョンと変更前後を JSONL で出力します。 |
| `shellboy-team reach --socket MEMBER [--incoming]` | Lists bound peers from the current revision, not from a local view. Outgoing entries include the `bridge-<peer>` recipient. / 現在のリビジョンから経路のある相手を表示し、送信方向では `bridge-<peer>` を示します。 |
| `shellboy-team receive-ask CONFIG`: no saved operation | The service `check` for this fixed route decides whether new work is allowed. A submission saves one Core operation ID and bounds before sending; an allowed observation reports absent. / 固定経路の `check` で新規依頼の可否を判定します。送信前に操作 ID と上限を保存し、許可済みの照会だけなら未受理を返します。 |
| Saved operation, exact receipt proves unadmitted | Use current `check` again and send the original body under the same ID if allowed; never remint. / 現在の許可を確認し、許可されれば同じ ID で元の本文を送ります。ID は作り直しません。 |
| Core accepted, local confirmation missing | Recover with the exact Core receipt under the saved ID. Commit confirmation and one metadata-only activity row together before returning the reply or pending state. / 同じ ID の Core 受理記録から復旧し、確認と本文を含まない活動行を一緒に確定してから回答または保留を返します。 |
| Receipt unknown or expired | Return pending and keep the saved ID. Do not send another ask under a new ID. / 保留を返して保存済み ID を維持し、新しい ID では再送しません。 |
| Confirmed admission | Read the exact saved Core message and use the admission's saved answer bound. Later policy edits affect only new work. / 保存済み Core メッセージと受理時の回答上限を使います。後のポリシー変更は新規依頼にだけ適用します。 |
| `shellboy-directory activity-export --socket ADMIN` | Emits committed metadata rows as JSONL, with no request or answer text. / 確定済みのメタデータを JSONL で出力し、依頼・回答本文は出力しません。 |
| `shellboy-directory render --members FILE --policy FILE --output DIR` | Offline inspection only; no live reads, writes, or gate configuration. / オフライン確認専用で、稼働中の状態や許可判定には使いません。 |

A managed request transitions as follows. The directory row stores the operation
and authorized metadata; the receiver's OS lock is the only live submission
owner. / ディレクトリは操作 ID と許可されたメタデータを保存し、実行中の送信は
受信側の OS ロックだけが所有します。

| State / 状態 | Transition / 遷移 |
|---|---|
| Prepared / 準備済み | The directory saved one operation ID and the authorized bounds. / ディレクトリが操作 ID と上限を保存済み。 |
| Submitting / 送信中 | The owner holds the request-key lock across the Core call. A second receiver returns pending without reading a receipt or rechecking policy. / Core 呼び出し中は操作ごとのロックを保持し、別の受信処理は照会せず保留を返します。 |
| Admitted / 受理済み | Exact Core receipt; commit admission and activity before replying. Recovery keeps the saved bounds. / Core の正確な記録から受理と活動を一緒に確定し、元の上限を維持します。 |
| Refused / 拒否 | With the lock held and exact absence established, current policy may refuse. If it allows the new submission, replace the prepared metadata but keep the operation ID. / ロックを取得し未受理と確定した依頼は現在の許可で判定します。許可された場合は ID を維持し上限などを更新します。 |

The pinned receiver config and its restricted-SSH binding determine the route;
the Unix listener selects that binding and validates the connecting process UID
using Linux `SO_PEERCRED` or macOS `getpeereid`. A request cannot supply a
`from`, `to`, or UID to select another role. The UID authenticates the local
process as the configured account, not a person, model, or Thread. Each member
owner keeps its own Core and credentials. Operators manage accounts, protected
socket parents, forced commands, per-route keys and pinned host keys outside this
service. Do not point a sender at the directory socket over SSH. Removing an
edge denies the next new check, not an already-authorized in-flight submission;
it does not cancel accepted work, revoke SSH keys, or close open sessions.

固定の受信設定と制限付き SSH 経路で方向を決め、サービスは接続先のソケットと OS が
返す接続元 UID を照合します。依頼から送信元・宛先・UID を申告して権限を選ぶことは
できません。UID はローカルの実行アカウントを識別するもので、人・モデル・Thread の
認証ではありません。Core と資格情報はメンバー間で共有しません。アカウント、ソケットの
親ディレクトリ、強制コマンド、経路ごとの鍵と固定ホスト鍵は運用側で管理します。経路の
削除は次の新規判定から効き、判定済みの処理、SSH 鍵、接続済みのセッションには作用しません。

Not included: changes to sign-in, closing open streams, account or SSH-key
provisioning/removal, remote propagation, static live identity maps, a fallback,
Windows live mode, or access to owner data. / サインインの変更、既存の接続の切断、
アカウントや SSH 鍵の管理、リモート伝播、静的なライブ識別子マップ、代替経路、
Windows のライブ動作、オーナーデータへのアクセスは対象外です。

## Configure and verify / 設定と確認

Use absolute paths. Put the database in a service-owned `0700` directory. Put
sockets in service-owned directories that peers may traverse but cannot write.
Configure a separate admin/service account; do not give its UID to a member.
The following paths and numeric UIDs are examples, not installation commands.

絶対パスを使います。DB はサービス所有の `0700` ディレクトリに置きます。ソケットの
親はサービスが所有し、接続元に通過は許可しても書き込みは許可しません。管理用の UID は
メンバーに割り当てません。以下のパスと UID は例です。

```json
{
  "database": "/srv/team-private/directory.sqlite",
  "sockets": [
    {"path":"/run/team/admin.sock","uid":1001,"role":{"kind":"admin"}},
    {"path":"/run/team/alice.sock","uid":1002,"role":{"kind":"member","member":"alice"}},
    {"path":"/run/team/alice-to-bob.sock","uid":1003,"role":{"kind":"receiver","from":"alice","to":"bob"}}
  ]
}
```

Use SCIM-shaped `users` (`id`, `userName`, `displayName`, `active`) and flat
`groups` (`id`, `members` with `value` referencing a user `id`) in `members.json`
with `schema: 1`. A policy can grant an `ask` to a member or flat group, but a
configured receiver socket for the direction must also exist. For example:

`members.json` は `schema: 1` とし、`users` の `id`、`userName`、`displayName`、
`active` と、`groups` の `id`、`members` を指定します。`members` の `value` は
ユーザーの `id` を参照します。ポリシーで許可しても、その方向の受信用ソケットが
設定されていない経路は表示・受理されません。

```toml
schema = 1
team = "demo"
[[tuples]]
from = "member:alice"
to = "member:bob"
relation = "ask"
[relations.ask]
transport = "restricted-ssh"
request_bytes = 1024
answer_bytes = 1024
```

In the pinned receiver config, set `directory_socket` to the directional
socket, `route` to the fixed sender label, and `thread` to the recipient's
exact Thread ID. Keep `shellboy`, `data_dir`, `request_bytes` and `answer_bytes`
as in the [bridge guide](team-bridge.md); omit `state_dir`. Set
`submission_lock_dir` to one fixed absolute, receiver-owned `0700` directory
per directional binding. All invocations of that binding must use the same
lock directory. The lock files do not hold request data; do not remove them
while any receiver for that binding can run, since that would create two lock
identities. Keep the existing
sender transport argv and forced receiver binding. A separate standalone route
without `directory_socket` is unchanged; it is not a fallback. Stop the service
before removing its socket files; after an unclean stop, verify the old process
is gone before removing stale socket files for restart. Do not remove the DB.

固定の受信設定では `directory_socket` に方向別ソケット、`route` に固定の送信元ラベル、
`thread` に受信先の正確な Thread ID を指定します。`shellboy`、`data_dir`、
`request_bytes`、`answer_bytes` は既存の設定と同じで、`state_dir` は省きます。
`submission_lock_dir` は方向別に固定した受信者所有の `0700` ディレクトリを絶対パスで
指定します。その経路の受信処理が動き得る間はロックファイルを削除しません。
送信側のコマンドと受信側の強制コマンドは変更しません。`directory_socket` のない
独立経路は従来どおりで、代替経路にはなりません。ソケットを削除する前にサービスを停止し、
異常終了後は古いプロセスがいないことを確認してから再起動用にソケットを削除します。
DB は削除しません。

## SCIM and Studio resolver / SCIM と Studio の照会

Enable SCIM in `serve`'s JSON config, for example with
`"scim":{"listen":"127.0.0.1:8383","token_env":"DIRECTORY_SCIM_TOKEN","actor":"idp-test"}`.
Select exactly one of `token_env` or an absolute, protected `token_file`. Use
loopback behind an administrator-owned HTTPS proxy; never expose the listener
or log the bearer. Publish the initial member/group source and policy before
sending SCIM requests. In SCIM mode, omit `--members` for later policy updates.
Without SCIM, the administrator continues to publish members and policy locally.
The administrator owns route and owner-socket assignments; creating a SCIM User
alone does not provision an owner, SSH key, account, or route.

`serve` の JSON で `scim` を設定し、`token_env` またはアクセスを保護した絶対パスの
`token_file` の片方だけを指定します。ループバックで待ち受け、管理者が管理する HTTPS
プロキシを利用してください。初回はメンバー・グループとポリシーを公開し、以後 SCIM
でメンバー情報を更新する場合はポリシー公開で `--members` を省きます。SCIM を使わない
場合は従来どおりローカルファイルを公開します。User の作成では OS アカウント、SSH 鍵、
受信経路やオーナーは作成されません。

The subset follows [RFC 7643](https://www.rfc-editor.org/rfc/rfc7643) and
[RFC 7644](https://www.rfc-editor.org/rfc/rfc7644) for User/Group schema
identifiers, resource responses, lists, and supported PATCH forms. It uses
stable lowercase `userName` slugs and flat groups of user IDs. Reads, creates,
PUT and PATCH are supported; User DELETE deactivates without deleting. Duplicate
POST returns a uniqueness conflict, not a second entitlement entry; retrying an
unchanged PATCH/PUT or deactivation does not write an entitlement row.

No Group DELETE, nested groups, bulk, arbitrary filters, password attributes, or full
schema discovery. Entra and Okta can send unsupported attributes, discovery
requests, group removals or filter forms; those profiles have not been tested
against a live provider. Use a local scripted client to verify the subset.

RFC 7643/7644 の一部に対応します。`userName` は固定の小文字名で、グループはユーザー
ID のみを含みます。取得・作成・PUT・PATCH が利用でき、User DELETE は削除せず無効化します。
同じ POST は重複を返し、変更のない再送は権限履歴を増やしません。グループ削除、入れ子、
一括処理、任意のフィルター、パスワード、完全なスキーマ検出は対象外です。Entra・Okta の
実環境や、未対応の属性・フィルターを使うクライアントは未検証です。

`entitlement-export` emits one JSONL row per changed subject, with `subject`,
`before` and `after` (`null` for an absent subject). Subjects identify a member,
group, policy relation, or Studio assignment. Rows from one change share its
actor and revision. A policy-only change does not repeat unchanged member or
group records. The change and all its rows commit together before acknowledgement.

`entitlement-export` は変更対象ごとに `subject`、`before`、`after` を含む
JSONL を一行出力します。対象が存在しない側は `null` です。対象はメンバー、
グループ、ポリシーの関係、Studio の割り当てです。一度の変更に含まれる行は
実行者とリビジョンを共有します。ポリシーだけの変更では、変更のないメンバーや
グループを再出力しません。変更と履歴は応答前にまとめて確定します。

For Studio, add a dedicated `{"kind":"resolver"}` socket role with the front
process's UID. Publish exact backend assignments in policy:

```toml
[[studio_owners]]
member = 'alice'
principal = 'verified-alice'
backend = { socket = '/run/studio-alice/backend.sock', uid = 1202 }
```

Alternatively set `issuer` and `subject` instead of `principal`. The already
verified identity must match exactly. The assignment is effective only while the
corresponding source member exists and is active with no admin deny. The
[Studio resolver contract](https://github.com/tya5/shellboy-studio/issues/232#issuecomment-7280492323)
uses one bounded JSON request and reply per Unix connection. Studio owns
sign-in and backend routing, and rechecks every new owner-bound request. The
Services fixture exercises the live resolver protocol, not the Studio front.
Combined Studio evidence belongs to #15 and Studio #232 after integration.

Studio 用には接続を許可するフロントの UID と `resolver` 用ソケットを指定します。
ポリシーで `principal`、または `issuer` と `subject` をバックエンドに割り当てます。
識別子は完全一致とし、現在有効で管理者に拒否されていないメンバーだけを許可します。
Studio は認証と転送を担当し、新しいリクエストごとに確認します。Services のテストは
ソケットを直接検証するもので、Studio と組み合わせた検証は別途行います。

## Container exec transport / コンテナの exec 転送

The admin publishes an explicit `[[bindings]]` entry for each exec direction. Set
`from` and `to` to member slugs, `transport = "exec"`, `runtime` to the absolute
Podman or Docker executable, and `sender` and `receiver` to inline tables with
`container` (the full 64-character lowercase container ID), `binary`, and `config`
(absolute paths inside that container). Use distinct container IDs. The fixture
uses no real runtime. `render` includes the binding for review, but the relay
reads only the committed directory revision. This is not a member runtime API.

| State | Command and result |
|---|---|
| Binding published with matching directory sockets | The admin host service runs `shellboy-team exec-bridge RELAY_SOCKET` for the fixed direction. A dedicated `exec_relay` socket role pins `from`, `to`, and the admin service's peer UID, which must match the admin socket's configured UID. |
| Exact named ask is pending | Sender helper checks the current `message get` receipt before reading or replying; discovery only enumerates candidates. |
| Fresh ask or accepted reply | Fixed receiver helper uses the directional directory socket and the same admission path as SSH. Revoking the edge or member blocks the next fresh admission; it does not retract accepted work. |
| Binding missing, directory unavailable, or exact recipient not confirmed | No fallback; the bridge does not authorize a read or a reply from discovery. |

Keep the helpers and their configs at fixed paths on an admin-owned read-only
mount. Put the directional receiver socket in its own protected, service-owned
parent directory and bind-mount that directory read-only in the destination
container. Mount the directory, not the socket file, so the replacement socket
is visible after the directory service restarts. Keep the mounted directory
itself in place across restarts. Point `directory_socket` at the socket inside
that mount and configure the expected host-side peer UID. Use the existing
private receiver submission lock directory. Do not mount the relay socket or
container runtime socket into member containers. The relay invokes only
`exec -i -- CONTAINER BINARY MODE CONFIG` with framed stdin. `MODE` is
`exec-sender` in the source and `receive-exec-ask` in the destination: no shell, PTY,
or caller-supplied argv. Use Core v0.20.0 for `message get` named recipients;
there is no compatibility fallback. Real rootless Podman and Docker were not run.

管理者は方向ごとに `[[bindings]]` を公開します。`from` と `to` はメンバー名、
`transport = "exec"`、`runtime` はランタイムの絶対パスです。`sender` と
`receiver` に別々の完全なコンテナ ID と、コンテナ内の実行ファイルと設定の絶対
パスを指定します。`render` は確認用です。転送は確定済みのディレクトリだけを読みます。

| 状態 | コマンドと結果 |
|---|---|
| バインドを公開済み | 管理者サービスが `shellboy-team exec-bridge RELAY_SOCKET` を実行します。方向と接続元 UID は `exec_relay` ソケット設定で固定します。 |
| 宛先付きの依頼が保留中 | 読み取りと返信の前に `message get` でその依頼を確認します。一覧は候補の列挙にだけ使います。 |
| 新しい依頼または受付済みの返信 | 受信側は SSH と同じ経路でディレクトリに照会します。取り消しは次の新規受付から有効で、受付済みの作業は取り消しません。 |
| バインドやディレクトリが利用できない、または宛先を確認できない | 代替経路はありません。一覧から読み取りや返信を許可しません。 |

ヘルパーと設定は管理者所有の読み取り専用マウントに置きます。宛先のコンテナに
は方向専用の受信ソケットを置く、サービス所有の保護された親ディレクトリだけを
読み取り専用でマウントします。ソケットファイル自体ではなく親ディレクトリを
マウントし、サービスを再起動してもそのディレクトリは維持してください。再作成
されたソケットがコンテナから見えるようになります。`directory_socket` には
マウント内のソケットを指定し、ホスト側で見える UID を設定します。転送用や
ランタイム用のソケットはメンバーのコンテナに渡しません。
シェルも PTY も使いません。宛先の確認には Core v0.20.0 が必要です。実機の
rootless Podman と Docker は未検証です。
