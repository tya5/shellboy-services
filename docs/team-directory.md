# Local team directory / ローカルチームディレクトリ

A member can look up the roster and discover whom they may ask. A roster entry
is not permission to send an ask. The receiver checks the current incoming
edge and both members' active state before contacting its own Core. An old
sender view can show a route that the receiver now refuses.

メンバーは名簿と依頼できる相手を確認できます。名簿への掲載は依頼の許可では
ありません。受信側は自身の Core に渡す前に、現在の受信方向の許可と双方の
有効状態を確認します。送信側の表示が古い場合は、表示された経路でも拒否されます。

## Render and place / 生成と配置

Keep `members.json` and `team.toml` in the admin workspace. For a small team
without an identity provider, the admin assigns stable `userName` slugs, not
email addresses. The local member file uses SCIM-shaped user and group records;
it does not expose a SCIM endpoint. Only the display name, active flag and
Shellboy description become visible roster fields. Other source attributes do
not become discovery data.

管理者がローカルのメンバー設定とポリシーを管理します。`userName` にはメール
アドレスではなく固定の識別子を指定します。SCIM 形式の項目を使いますが、SCIM
エンドポイントはありません。名簿には表示名、有効状態、説明のみを公開します。

```json
{
  "schema": 1,
  "users": [
    {"id":"u1","userName":"alice","displayName":"Alice","active":true},
    {"id":"u2","userName":"bob","displayName":"Bob","active":true,
     "urn:shellboy:params:scim:schemas:extension:team:2.0:User":{"description":"Reviews requests"}}
  ],
  "groups": [{"id":"staff","displayName":"Staff","members":[{"value":"u1"}]}]
}
```

```toml
schema = 1
team = "demo"
revision = 1
visibility = "team" # or "related"

[relations.ask]
transport = "restricted-ssh"
request_bytes = 1024
answer_bytes = 1024

[[tuples]]
from = "group:staff"
to = "member:bob"
relation = "ask"

[owners.alice]
shellboy = "/usr/local/bin/shellboy"
data_dir = "/srv/alice/owner"
thread = "10000000-0000-0000-0000-000000000001"
view = "/etc/shellboy-team/alice/view.json"
activity = "/srv/alice/team/activity.jsonl"

[owners.bob]
shellboy = "/usr/local/bin/shellboy"
data_dir = "/srv/bob/owner"
thread = "10000000-0000-0000-0000-000000000002"
view = "/etc/shellboy-team/bob/view.json"
activity = "/srv/bob/team/activity.jsonl"

[[bindings]]
from = "alice"
to = "bob"
ssh_config = "/etc/shellboy-team/alice/ssh-config"
ssh_host = "bob-example"
state_dir = "/srv/bob/team/from-alice"
```

```sh
shellboy-directory render --members members.json --policy team.toml --output staged-1
```

The output must be a new staging directory. Review each member's `view.json`
and its `relay/` and `receiver/` configs. Tuples are directional, additive and
may refer to flat groups. A tuple without a binding has no reachable route.
The `related` view shows only self and peers with a bound edge. `reach` omits
inactive endpoints. Keep `schema = 1`; increase the admin-supplied `revision`
when changing inputs. Render into a fresh directory when updating or upgrading;
review the result and replace each installed view atomically. Do not hand-edit
generated files or publish a partial render. Make installed views and receiver
config readable by the intended account but writable only by the admin;
protect their parent directories too. Keep the activity file and per-route
state private to the receiver. Do not reuse that state for a different route.

生成先には未作成のディレクトリを指定します。許可は片方向で、グループは
入れ子にできません。SSH 設定がない組み合わせは到達先になりません。入力を
更新したら `revision` を上げ、新しい場所で生成・確認してからビューを原子的に
切り替えてください。生成物を手で編集せず、設定と親ディレクトリの書き込みを
管理者に限定します。ログと経路状態は受信側だけに公開してください。

Use the existing [restricted SSH setup](team-transport.md): each route needs
its own sender key, pinned host key, and a receiver key entry restricted to
`shellboy-team receive-ask` with that exact rendered receiver config. The SSH
config alias must select that route's key and pinned host-key file. The
renderer does not write credentials, install `authorized_keys`, or provision
accounts. Bind only a private reachable SSH destination; without SSH, omit the
binding. Standalone route configs remain outside directory enforcement; do not
leave a parallel standalone key installed for a directory-managed pair.

SSH は既存の制限付き設定を使い、経路ごとの鍵、固定ホスト鍵、固定の受信
コマンドを設定します。生成コマンドは鍵や OS アカウントを作りません。SSH の
入口がなければ接続を設定しません。管理対象の組み合わせに、ディレクトリの
検査を受けない従来の鍵を並行して残さないでください。

## Discover and ask / 相手を探して依頼する

```sh
shellboy-team members --view /etc/shellboy-team/alice/view.json
shellboy-team show demo/bob --view /etc/shellboy-team/alice/view.json
shellboy-team reach --relation ask --view /etc/shellboy-team/alice/view.json --json
shellboy-team reach --incoming --view /etc/shellboy-team/bob/view.json
shellboy message ask --to bridge-bob --text 'Please review the example'
```

Use the exact `recipient` returned by outgoing `reach` in the asking model
Thread and schedule the existing `bridge` with Alice's rendered relay config.
A refusal leaves the original ask open; do not route around it. The receiver's
JSONL log records Unix milliseconds, request ID, from/to, relation, body byte
length (zero for an observation), and outcome. It records submissions and
refusals, not successful read-only observations, and never records message
contents. Core admission and log append are separate operations, not an atomic
transaction. If the log cannot be opened, the receiver does not admit an ask;
a later append failure surfaces as a blocked exchange, not proof of non-delivery.

送信側の `reach` が返す `recipient` を依頼元の Thread でそのまま使います。
受信拒否で元の依頼は終了しません。別経路で回避しないでください。受信ログには
時刻、依頼 ID、送受信者、関係、本文のバイト数、結果のみが入り、本文は記録
しません。Core の受理とログへの追記は別操作です。追記失敗は未配達の証明では
ありません。

## Verification / 検証

On 2026-11-30 UTC, the focused `team_relay` suite passed 2/2 on macOS arm64
with checksum-verified Core v0.19.0. It used two disposable owners, a loopback
fake model, and direct invocation of the fixed receiver command. It covered
rendering and discovery, the named ask, receiver refusals with a stale sender,
and the metadata log. No SSH daemon, live owner, live model or Studio login was
tested.

2026-11-30 UTC に macOS arm64 とチェックサム検証済みの Core v0.19.0 で、
一時オーナー 2 つ、ループバックの模擬モデル、固定受信コマンドの直接起動を使い、
`team_relay` の 2 件が成功しました。実際の SSH、稼働中のオーナー、実モデル、
Studio のログインは検証していません。

## Live directory and SCIM / ライブディレクトリと SCIM

`render` still writes a new staging directory; it does not change admission on
its own. The live directory host must run Linux or macOS. Windows members can
still use their PCs as clients, but live commands on Windows return
`unsupported_platform`. To manage live files on one host, run `publish`, `serve`, `disable
MEMBER`, and `enable MEMBER` with the same absolute `--members`, `--policy`,
`--output`, and `--state` paths. Each command takes `--actor LABEL`; for `serve`
this is the configured name of the bearer client, not a request header. Keep
`--state` and inputs in admin-controlled locations outside the generated output.
The state and output directories must exist. Start with no generated files in
the output root when initializing a new state directory. Reserve the output root
for `owners.json` and generated member subtrees; don't place hand-managed routes or
owner data there. On Unix, pre-create reader-facing directories with appropriate
private groups and setgid inheritance: grant Studio read access to `owners.json`
and each receiver/member only the paths it needs. Files are replaced with mode
`0640`; directory-created subdirectories default to `0700`. Readers must not be
able to write any of those directories. Use one state directory per output root
and do not replace its lock file. The local JSON source still works without an
IdP. Do not edit it while `serve` or another directory writer is active.

`render` は従来どおり新しいステージング先に書き込み、それだけではアクセスの
可否を変えません。ライブディレクトリを運用するホストには Linux または macOS が
必要です。メンバーは Windows PC をクライアントとして使えますが、Windows 上で
ライブ用コマンドを実行すると `unsupported_platform` が返ります。
同一ホストでライブ出力を管理するには、`publish`、`serve`、
`disable MEMBER`、`enable MEMBER` に同じ絶対パスの `--members`、`--policy`、
`--output`、`--state` を指定します。`--actor LABEL` は監査用の名前で、`serve`
では設定済みクライアントの名前です。リクエストヘッダーは使いません。入力と
状態は出力先の外に置き、管理者だけが変更できるようにします。状態・出力先の
ディレクトリは事前に作成します。新しい状態ディレクトリを使い始めるときは、
出力先に以前の生成ファイルを置かないでください。Unix では読み手用
のグループと setgid を設定して必要なディレクトリを事前に作成し、Studio と各
メンバーに必要な読み取り権限だけを与えます。生成ファイルは `0640`、自動作成
ディレクトリは `0700` です。出力先ごとに状態ディレクトリを一つにし、ロック
ファイルを差し替えないでください。IdP なしでもローカル JSON を使えますが、
`serve` や他の更新処理の実行中には直接編集しないでください。

Point each policy `owners.<member>.view` at `<output>/<member>/view.json`, and
Studio team-front `owner_routes` at `<output>/owners.json`. Each optional
`[studio.<member>]` supplies a verified `identity`, absolute `socket`, and actual
backend `uid`. Use either trusted-gateway strings or exact inline
`{ issuer = "https://idp.example.invalid", subject = "stable-subject" }` values
for an OIDC-aware team front. Use a single mode and, for OIDC, the issuer already
configured on the front. IdP email, SCIM `externalId`, and OS UID do not establish
the Studio identity. Unbound members can be listed but get no login or route.
A policy binding can be dormant: it only renders a route if the current tuple
expansion permits the pair and both members are active.

ポリシーの `owners.<member>.view` には `<output>/<member>/view.json`、Studio
チームフロントの `owner_routes` には `<output>/owners.json` を指定します。
任意の `[studio.<member>]` には検証済みの `identity`、絶対パスの `socket`、
実際のバックエンドの `uid` を指定します。ゲートウェイ認証では文字列、OIDC
対応フロントでは設定済みの発行者と安定した subject の組を使用し、混在させま
せん。メールアドレス、SCIM の `externalId`、OS の UID から Studio の認証 ID
は決まりません。未割り当てのメンバーは表示のみで、ログインや経路は付与され
ません。経路は、ポリシーが現在の組み合わせを許可し、両者が有効な場合だけ
生成します。

A SCIM deactivation or local deny removes the Studio assignment and in/out
routes. A stale receiver still checks the updated view before consulting Core;
Studio consumes the map through its existing file watcher. This does not cancel
already admitted work, shut down an owner, revoke separate token-link sign-in,
or delete data. `disable` overrides both the IdP and the local source. SCIM
`active:true` never clears the deny. Only `enable` clears it, and access returns
only if the source is also active. Live writers share one lock; files are
atomically replaced individually and obsolete generated routes removed. The private
`entitlements.wal` records the original actor and before/after transition along
with the source and policy needed to recover it. The directory syncs this
checksummed record before replacing live files; success means all replacements
also completed. If I/O interrupts publication, the next directory operation
syncs the checkpoint directory before adopting the checkpoint, then replays
every complete pending record in order before doing new work. It reads only the
applied frame and pending tail and retains the earlier audit history. It
copies a malformed suffix no larger than one maximum-sized record to a private
side file named with the log offset, then truncates and reports it. A larger
malformed suffix or an unreadable checkpoint returns `directory_corrupt` with
the file and byte offset. Keep ingress closed and restore the private directory
state from backup before restarting. Back up and protect the private state,
which includes personal data.

SCIM の無効化または管理者による拒否で、Studio の割り当てと双方向の経路を
削除します。古い設定を持つ受信側も、Core に渡す前に更新されたビューを検査
します。Studio は既存のファイル監視でマップを読み直します。受付済みの作業の
停止、所有者プロセスの停止、別途発行したトークンリンクの無効化、データの削除
は行いません。`disable` は IdP とローカル入力の両方に優先します。SCIM の
`active:true` で拒否は解除されず、`enable` を実行し、かつ入力側が有効な場合
だけアクセスが戻ります。更新は一つのロックで直列化し、ファイル単位で原子的
に差し替えた後、不要になった経路を削除します。非公開の
`entitlements.wal` には、操作主体と変更前後の状態、復旧に必要な入力とポリシーを
記録します。チェックサム付きの記録を同期してから生成物を差し替え、すべて完了
してから成功を返します。I/O エラーで中断した場合は、チェックポイントの親
ディレクトリを同期してから適用済みの位置を採用し、未適用の完全な記録を
順に適用してから新しい処理を行います。適用済みの行とその後の末尾だけを
確認し、以前の監査履歴は保持します。最大レコード一件分以下の不正な末尾は、
オフセットを名前に含む非公開ファイルに保存してから切り詰め、その場所を報告します。
それより長い不正な末尾や読み取れないチェックポイントは、ファイル名とバイト位置を
含む `directory_corrupt` エラーになります。入口を閉じたまま、再起動前に非公開の
状態をバックアップから復元してください。状態には個人情報が含まれるため保護してください。

### SCIM interoperability / SCIM 相互運用性

- `serve --listen 127.0.0.1:PORT` binds loopback only. Put an admin-managed
  HTTPS proxy in front and do not log Authorization headers. Use exactly one
  `--token-file PATH` or `--token-env NAME`; pass the secret through the service
  manager or protected file, not as a command argument. Restart to rotate it.
- Checked against [RFC 7643](https://www.rfc-editor.org/rfc/rfc7643) and
  [RFC 7644](https://www.rfc-editor.org/rfc/rfc7644): `/scim/v2/Users` and
  `/Groups` support create, get, list, put, and patch; pagination is one-based,
  with up to 100 results. Equality filters cover User `userName`, Group
  `displayName`, and each resource's `id` and `externalId`. `active` is a JSON
  boolean. PATCH accepts pathless or attribute add/replace and selected removals,
  including `members[value eq "ID"]`. Membership uses server-assigned or
  preseeded user IDs; groups are flat. Use the Group ID, not display name, in
  policy. User DELETE intentionally deactivates and retains the row (including
  visibility to SCIM); Group DELETE and `/Schemas`, `/ResourceTypes`, Bulk,
  sorting, ETags, projections and complex filters are outside this subset.
- Entra and Okta commonly derive `userName` from an email and send profile
  attributes such as `name` and `emails`. Map a stable lowercase Shellboy slug
  instead, and omit unsupported attributes. Entra-style pathless `active`
  replace and Okta-style exact `userName` lookup are supported; string booleans
  and provider-specific fallback filter or soft-delete behavior beyond this
  contract are not. No live Entra or Okta app has been verified.
- Local evidence (2026-11-30 UTC, macOS arm64): `cargo test --locked --test
  directory_scim` passed 1/1 with a disposable directory, fake bearer, loopback
  HTTP and fixed receiver argv. It does not
  exercise HTTPS deployment, actual SSH, a running Studio front, or a live IdP.

- `serve --listen 127.0.0.1:PORT` はループバック専用です。管理者が HTTPS
  プロキシを用意し、Authorization ヘッダーはログに残さないでください。秘密は
  `--token-file PATH` または `--token-env NAME` のどちらかで読み込みます。
  値をコマンド引数に渡さず、変更時は再起動します。
- RFC 7643/7644 に照らして Users と Groups の作成、取得、一覧、置換、PATCH を
  実装しています。一覧は 1 始まりで最大 100 件です。`eq` はユーザーの
  `userName`、グループの `displayName`、両者の `id` と `externalId` に対応
  します。`active` は JSON の真偽値です。PATCH は属性指定またはパスなしの
  add/replace と、`members[value eq "ID"]` などの限定した削除に対応します。
  グループは入れ子不可で、ポリシーでは表示名ではなく ID を使います。ユーザーの
  DELETE は行を保持して無効化するため、SCIM からも引き続き取得できます。
  グループ削除、スキーマ一覧、Bulk、ソート、ETag、属性射影、複合フィルター
  などには対応しません。
- Entra や Okta ではメールアドレスを `userName` にすることが多く、`name` や
  `emails` も送ります。この実装では安定した小文字のメンバー名を割り当て、未対応
  の属性は送らないでください。パスなしの `active` 置換、`userName` の一致検索
  に対応しますが、文字列の真偽値や製品固有の代替フィルターは扱いません。
  実際の Entra・Okta 環境での動作は未確認です。
- ローカル検証（2026-11-30 UTC、macOS arm64）：`cargo test --locked --test
  directory_scim` は 1/1 件成功。使い捨てデータ、ダミートークン、
  ループバック HTTP、固定引数での受信処理を使用しました。本番
  HTTPS、実際の SSH、稼働中の Studio、ライブ IdP は対象外です。
