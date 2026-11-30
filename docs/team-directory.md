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

Current directory checks apply to new work. An already-confirmed Core
admission can finish under its saved answer bound even after the edge changes.
The receiver atomically replaces one private admission file per route. It saves
the Core operation epoch and a request-derived ID before submitting. On recovery,
an exact Core receipt distinguishes an existing admission from fresh work. If
unadmitted, the sender supplies the original body and current routing applies.
An earlier epoch is never replaced with a new one. Accepted activity is synced
before confirmation and reply lookup. The JSONL log is at-least-once: a missing or incomplete confirmation
can cause another accepted row for the same request ID, but cannot refuse an
already-confirmed ask. The receiver never reads the log for decisions. Run
`shellboy-team activity-export PATH` locally against a private activity JSONL
file to get one row per request ID: the first accepted row wins, otherwise the
last recorded outcome wins. Each append starts and ends with a newline so an
interrupted row cannot swallow the next one. The export ignores blank separator
lines and reports how many malformed rows it skipped, without changing the raw log. Use the raw log to inspect individual refusals,
not to count logical admissions. If neither a usable receipt nor a mapping
remains, the receiver refuses to guess.

現在のディレクトリは新しい依頼に適用します。Core がすでに受理した依頼は、経路が
変わっても受理時の回答上限で処理します。受信側は経路ごとに非公開の状態ファイルを
一つ持ち、原子的に差し替えます。Core に送る前に操作エポックと依頼から導いた ID を
保存し、復旧時には Core の正確な受理記録を調べます。未受理なら送信側が元の本文を
再送し、現在の経路設定を適用します。古いエポックを新しいエポックに置き換えることは
ありません。受理行を同期してから、確認を保存し、回答を取得します。確認記録がないか途中で切れた場合、同じ依頼 ID の
受理行を再度追記しますが、受理済みの依頼は拒否しません。受信側は判定のために
ログを読みません。非公開の活動ログに対してローカルで `shellboy-team activity-export PATH`
を実行すると、依頼 ID ごとに一行を出力します。最初の受理行を優先し、受理がなければ
最後の結果を返します。各行の前後に改行を入れるため、途中で切れた行が次の行と
つながることはありません。エクスポートは空行を無視し、除外した不正な行の件数を
報告します。元のログは変更しません。個々の拒否は元のログで確認できます。対応関係も Core の受理記録も取得できない場合は、推測せず拒否します。
