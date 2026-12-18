# Shellboy in Zed / Zed で Shellboy を使う

To delegate a Shellboy Thread to an external ACP agent instead, use the
[ACP client development guide](acp-client.md). This page covers the editor bridge.

The ACP bridge creates a Shellboy Thread in the open project's directory and
runs prompts through the existing local owner. Live provisional text is sent as
`agent_thought_chunk` (collapsible progress in supporting editors); provider
reasoning is not forwarded. The saved assistant answer is sent separately as
`agent_message_chunk`, and shell calls and output stay in tool updates.
ACP cancellation interrupts the prompt's
exact Turn, not the Run. The Thread and saved History remain after the client
closes. The Zed display and Stop button are not yet verified in the editor.

ACP ブリッジはプロジェクトのディレクトリに Thread を作成し、既存のローカル
オーナーで依頼を処理します。保存前のテキストは `agent_thought_chunk` として送り、
対応するエディターでは進捗として折りたためます。モデルの推論は送りません。
保存された回答は `agent_message_chunk`、シェルの呼び出しと出力はツール更新で送ります。
キャンセルは対象の Turn を中断しますが Run は停止しません。終了後も Thread と
履歴は残ります。Zed での表示と停止ボタンの動作は未確認です。

## Core CLI dependency

Every child uses the selected `--data-dir` and the exact `--require-cli-contract`.
This is the CLI surface ACP consumes; the native IPC number in a successful
receipt is not an ACP admission check.

| CLI commands | Inputs and results ACP depends on |
| --- | --- |
| `status --limit 1` | Owner readiness; distinguish `app_not_running`, contract refusal, and native owner mismatch. |
| `thread create --cwd`, `thread list --cwd --limit 32`, `thread get --thread` | Thread IDs, cwd, names and timestamps for session selection; list cursor and current model. |
| `model list --thread`, `thread set --thread THREAD --model=CONNECTION/MODEL`, `config get` | Model names and confirmed model selection; loaded `limits.draft_bytes` to bound editor references. |
| `layer add` / `layer remove` | Exact Thread, owner and layer ID; accepted add supplies `layer.registration_id`, and remove targets that registration and confirms `removed`. |
| `message send --thread --sender-label` | `--text-stdin` carries text-only prompts; `--stdin-json` carries the exact text and original attachment `name`, `media_type` and `data` together. The owner admits or refuses the entire prompt; use its typed attachment refusal or the admitted message and Turn IDs to follow or cancel the prompt. |
| `message get --message`, `message cancel --message`, `turn get --turn`, `turn interrupt --turn` | Exact pending message and Turn identity, admission/cancellation status, Turn lifecycle and saved end-message node. An already-ended Turn can refuse interruption with `invalid_state`. |
| `message list --asked-by-thread --to human --awaiting`, `message reply --message --text-stdin` | Page cursor, exact Ask state and ID; reply uses `--operation-id` to correlate settlement with the original write. |
| `events wait --thread --timeout-ms 30000` | Resume with `--change-cursor`. Prompt watch adds `--text --output`; consumes `changed`, `text` and `resync_required` for reconciliation, with `live_text` deltas/gaps, `attempt_ends` (including `not_adopted`), and `output` hints scoped to the Thread. The Ask watch uses change hints without text/output. |
| `usage get --attempt`, `shell get --execution`, `shell read --execution --limit-bytes 16384` | Attempt's Thread/Turn, shell execution identity and state, output text, `raw_bytes`, `output_complete` and cursor for bounded continuation. |
| `history window --thread --before 63 --after 0`, `history read --node` | Window rows, node/order and Turn provenance, user/assistant excerpts and execution IDs. Replay uses `--excerpt-chars 2048`. Saved end messages use `--end-message-only --limit-bytes` (65536 live, 8192 replay); Ask bodies use `--limit-bytes 65536`. |

ACP consumes the JSON `ok`/`result`/`error` receipt and typed error facts.
A definite refusal, including version mismatch with
`request_may_have_been_applied: false`, is not a lost or malformed receipt.
An uncertain write is not treated as successful, rolled back, or retried.

## Configure / 設定

For a prebuilt `shellboy-acp` and searchable guides, follow [Install Services
and register its Docs source](install.md).

ビルド済みの `shellboy-acp` の入手とガイドの検索設定については、[Services の
インストールと Docs ソースの登録](install.md)を参照してください。

Build this revision with `cargo build --locked --bin shellboy-acp`. The configured
Core executable must support [the required CLI contract](../.github/acp-core-cli-contract.txt),
which it reports with `shellboy protocol cli-contract`. ACP checks it during
initialization and on every command. Core still requires the executable and the
owner for the selected data directory to match on native IPC. The
[Core pin](../.github/acp-core-pin.txt) identifies the exact test build, not a
runtime version requirement. For released builds, see the [release notes](https://github.com/tya5/shellboy-services/releases) for the minimum Core release.
If the matching owner is not running, start it explicitly:

```sh
/absolute/path/to/shellboy serve --data-dir "/absolute/path/to/owner data"
```

Edit Zed's `settings.json` directly and merge this entry into `agent_servers`.
In the reported Zed 1.30.2 setup, the **Add Custom Agent** form split the data
directory path at a space and kept literal quote characters. Put each argument
in its own JSON string, keeping the whole path in one string without extra
quotes inside it. Use absolute paths; Zed may not see your terminal's `PATH`.
Set `command` to `shellboy-acp`, not `shellboy`; the Core binary goes after
`--shellboy` in `args`. If `"disable_ai": true` hides the Agent Panel, change
it to `"disable_ai": false`.

このリビジョンは `cargo build --locked --bin shellboy-acp` でビルドします。
指定する Core 実行ファイルは [必要な CLI 契約](../.github/acp-core-cli-contract.txt)
に対応している必要があります。番号は `shellboy protocol cli-contract` で確認できます。
ACP は初期化時とコマンド実行ごとに契約を確認します。Core 実行ファイルと指定した
データディレクトリのオーナーのネイティブ IPC は、引き続き一致が必要です。
[Core のピン](../.github/acp-core-pin.txt) はテスト対象を示し、実行時のバージョンを
固定するものではありません。リリースを使う場合は、[リリースノート](https://github.com/tya5/shellboy-services/releases)で必要な最小 Core リリースを確認してください。
対応するオーナーが起動していない場合は、次のコマンドで起動します。

```sh
/absolute/path/to/shellboy serve --data-dir "/absolute/path/to/owner data"
```

Zed の `settings.json` を直接編集し、`agent_servers` に次の項目を追加して、実際の
絶対パスに置き換えてください。Zed 1.30.2 での報告では、**Add Custom Agent**
フォームがデータディレクトリのパスを空白で分割し、引用符も文字として残しました。
引数は 1 つずつ別の JSON 文字列にし、空白を含むパス全体を 1 つの文字列に
収めてください。文字列の中に引用符を追加しないでください。`command` に指定する
のは `shellboy` ではなく `shellboy-acp` です。Core の実行ファイルは `args` の
`--shellboy` の直後に指定してください。`"disable_ai": true` でエージェントパネルが
表示されない場合は、`"disable_ai": false` に変更してください。

```json
{
  "agent_servers": {
    "Shellboy": {
      "type": "custom",
      "command": "/absolute/path/to/shellboy-acp",
      "args": ["--shellboy", "/absolute/path/to/shellboy", "--data-dir", "/absolute/path/to/owner data"]
    }
  }
}
```

Open a local project, choose **Shellboy** as the external agent, and start a
new conversation. For unsaved text, use the editor buffer commands below.
If the owner is unavailable, start it
explicitly rather than switching data directories. The bridge does not start
or stop the owner. It does not add a command approval layer or expose editor
terminals to the owner. It does not forward MCP servers.

Text selections and `@file` context are part of the saved Thread message. A
text resource includes its content and path (with its line range, when present);
a file reference includes only the path for the Thread to read. If embedded
content exceeds the owner's message limit, the bridge replaces embedded blocks
with references and notes the substitution. Standalone audio blocks are not supported.

Paste images or include binary embedded resources in a prompt. The bridge passes
text and original attachment data together to Core through the CLI. Core checks
its native attachment limits and admits the entire prompt or refuses it; the
bridge does not store attachments, convert them, or send the text on its own.
ACP History replay remains text-only. Binary resources use the generic display
name `resource.bin`; their URI is not a local file to read.

The ACP bridge has an independent 64 MiB limit on each encoded JSON-RPC input
line, including base64, escaped text, and metadata. A larger frame is rejected
and closes the ACP connection before any Core call, even if Core is configured
to accept those attachments by another client. Within the frame limit, Core
alone applies its loaded attachment limits.

Images saved by older bridges stay at `shellboy-acp/images` in local application
data (`~/Library/Application Support` on macOS, `%LOCALAPPDATA%` on Windows, or
`$XDG_DATA_HOME` / `~/.local/share` on Linux). You can still remove them manually;
Threads referring to removed files can no longer send those files.

選択したテキストや `@file` のコンテキストは Thread のメッセージに保存されます。
テキストリソースには内容とパスが含まれ、ファイル参照にはパスだけが含まれます。
上限を超えるテキストリソースは参照に置き換え、その旨を記載します。
単独の音声ブロックには対応していません。

画像やバイナリリソースを含むプロンプトは、本文と元の添付データを一緒に
CLI 経由で Core に渡します。Core が上限を適用し、全体を受け付けるか拒否します。
ブリッジは添付を保存・変換せず、本文だけの再送もしません。履歴再生はテキストのみです。
バイナリリソースの表示名は `resource.bin` です。ACP の入力上限は、本文や
base64、メタデータを含む JSON-RPC の 1 行あたり 64 MiB です。超過すると
Core を呼び出さず接続を閉じます。
旧版が `shellboy-acp/images` に保存した画像はそのまま残ります。手動で削除すると、
その画像を参照する Thread からは送信できなくなります。

ACP session listing returns unarchived Threads whose saved working directory
matches the project, including Threads created outside Zed. Reopening with
`session/load` sends text excerpts from the latest 64 History rows (up to
2,048 characters per excerpt); older rows and full text remain available
in Shellboy. `session/resume` attaches without replay and streams subsequent
prompts. Closing the ACP session drops its watch without interrupting the Turn or
stopping the Run. If the bridge received Stop before Close, it still sends one
interrupt for that prompt's exact Turn. The Thread remains available.

ローカルプロジェクトで外部エージェントの **Shellboy** を選びます。未保存のテキストは
後述のエディターバッファコマンドで扱えます。セッション一覧には、
保存済みの作業ディレクトリが一致する未アーカイブの Thread が表示されます。
`session/load` は履歴の末尾 64 項目からテキストの抜粋を送信し、`session/resume`
は履歴を再生せずに続きの依頼を処理します。古い履歴や全文は Shellboy で確認
できます。セッションを閉じると監視だけを終了します。先に停止の通知が届いて
いた場合は、その依頼の Turn に中断を一度だけ送ります。終了だけでは Turn や
Run を停止せず、Thread は残ります。

## Choose a model / モデルを選ぶ

Zed's model selector shows the models Core lists for that Thread's connection
and the model currently saved in the Thread. Choosing a listed model saves it
in Core for the next prompt. The selector rejects values outside the current
list; this does not restrict model IDs you set directly through Core's CLI.
If the catalogue is unavailable, the selector is omitted without blocking the
session or undoing a saved selection. Reopen the session to read the list again.

Zed のモデル選択欄には、その Thread の接続先について Core が返したモデル一覧と、
Thread に保存されている現在のモデルが表示されます。一覧から選ぶと Core に保存され、
次のプロンプトから使われます。一覧にない値は選択欄では指定できませんが、Core の CLI
から直接指定できるモデル ID は制限されません。一覧を取得できない場合は選択欄を表示しませんが、
セッションは利用でき、保存済みの選択は取り消されません。一覧を再取得するにはセッションを開き直します。

## Answering questions / 質問への回答

When the current Turn asks the human a question, a client that advertises ACP
form elicitation can answer it in the editor. Accepting the form sends a reply
to the exact saved question, not a new prompt. Declining leaves it pending in
Shellboy. Use these forms for non-sensitive answers only. Without form support,
the bridge points to Shellboy in a notice, or in the thought stream if the client
does not support notices. Bridge diagnostics are not part of the saved answer.
If another client answers first, the bridge requests form
dismissal; whether the widget closes depends on the editor. Stop still targets
only the exact Turn, and it does not wait for the editor to dismiss the form.
If a reply was already dispatched before Stop, Core may still save it.

現在の Turn が人間宛てに質問したとき、ACP のフォーム入力に対応するエディターで
回答できます。フォームから送信するのは保存済みの質問への回答で、新しい依頼では
ありません。フォームを閉じた場合や未対応のエディターでは Shellboy で回答して
ください。フォーム未対応の場合、案内は通知（通知も未対応なら進捗表示）に出ます。
ブリッジの案内は保存された回答には含まれません。機密情報の入力には使わないでください。
他のクライアントで回答すると、
ブリッジはフォームの終了を通知します。実際に閉じるかはエディターによります。
停止は対象の Turn だけを中断し、フォームの終了を待ちません。停止前に送信済みの
回答は Core に保存されることがあります。

| Event / 操作 | Question stage / 質問処理 |
| --- | --- |
| Turn ends / Turn が終了 | Retires the form and queues any dismissal before the prompt returns. / フォームを終了し、必要な終了通知を送信キューに入れてから依頼の結果を返します。 |
| Question read fails / 質問の読み取りが失敗 | Closes the form without affecting the Turn. An unanswered question stays eligible on the next hint; a decline or a dispatched reply prevents another form for that question in the same prompt. / Turn に影響を与えずフォームを終了します。未回答の質問は次の変更通知で再表示の対象になり、辞退した質問や回答の送信を開始した質問は、同じ依頼中に再表示しません。 |
| Question watch fails / 質問の監視が失敗 | Closes the form without affecting the Turn. The next relevant Core event received by the display observer re-arms the question watch; there is no retry timer. / Turn に影響を与えずフォームを終了します。表示処理が次の関連する Core イベントを受信すると、質問の監視を再開します。再試行タイマーはありません。 |

## Bridge structure / ブリッジの構造

The shared ACP dispatcher only reads, routes, and writes ACP messages; it never
awaits Core. Each session owns its state and claims Cancel synchronously before
handling the next frame. Every Core call (including interrupts, reads, and
replies) is an effect spawned by its owner, with the result returned to that
owner. Close drops observation without discarding an already claimed Cancel.

共通の ACP ディスパッチャーはメッセージの読み取り・振り分け・書き出しだけを
行い、Core の応答を待ちません。各セッションが状態を持ち、次のメッセージを
処理する前にキャンセルを引き受けます。中断・読み取り・返信などの Core 呼び出し
は、所有者が別タスクで実行し、結果を受け取ります。終了では監視だけを止め、
受領済みのキャンセルは取り消しません。

| Current / 現在 | Event / 操作 | Next / 次の状態 |
| --- | --- | --- |
| `Absent` | Load or Resume / 読み込み・再開 | `Opening(g)`, with a new generation / 新しい世代番号 |
| `Opening(g)` | Current effect succeeds / 現在の処理が成功 | `Open(g)` |
| `Opening(g)` | Current effect fails / 現在の処理が失敗 | `Absent` |
| `Open(g)` | Load or Resume with no active prompt / 依頼の処理中でないときに読み込み・再開 | `Opening(new g)` |
| Any / すべて | Close / 終了 | `Absent` immediately / 直ちに移行 |
| Any / すべて | Effect from an old generation / 古い世代の結果 | Discard its result; do not change the current session / 結果を破棄し、現在のセッションは変更しない |

A newly created Core Thread starts in `Open(g)` when creation succeeds. A Cancel
already claimed for an exact Turn still runs after Close; it cannot alter the
new session. / 新規 Thread は作成に成功した時点で `Open(g)` になります。対象の
Turn に対して受領済みのキャンセルは終了後も実行され、新しいセッションには影響しません。

## Editor channel / エディターチャネル

When a session opens with a working editor channel and a supported editor
operation, the bridge registers a short instruction layer on that Thread under
`shellboy-acp`. It applies to fresh Turns on that Thread. When the session
closes, the bridge tries to remove only the registration it confirmed; a registration that is already gone counts as removed, while a different saved registration under the same ID is a retirement failure. Registration refusals and unconfirmed registrations are reported on the
bridge's stderr. A retirement failure on Close is returned in the ACP Close
response; on disconnect, the bridge reports the error on stderr and exits
with a nonzero status. An unconfirmed registration is not treated as absent
or automatically removed.
The instruction is not proof that the editor is still attached; check with
`shellboy-editor ping` before relying on it.

セッションを開いたとき、エディターチャネルが利用でき、対応するエディター操作がある場合、
ブリッジはその Thread に `shellboy-acp` 名義の短い指示レイヤーを登録します。指示はその Thread
の新しい Turn に適用されます。セッションを閉じると、ブリッジは登録を確認できたレイヤーだけを
削除しようとします。登録が拒否された場合や登録結果を確認できない場合は、ブリッジの標準エラー出力に
報告されます。Close 時の削除エラーは ACP の Close 応答で返されます。切断時に削除エラーが
起きた場合は、ブリッジが標準エラー出力に報告し、非ゼロの終了ステータスで終了します。
登録を確認できなくても、未登録とみなしたり自動で削除したりしません。この指示があってもエディターが接続中とは限りません。利用する前に
`shellboy-editor ping` で確認してください。

Run `shellboy-editor ping` from a Thread's shell. While a local ACP session
owns that Thread's editor channel, it returns `{"ok":true}`. If no channel
is available, the command exits nonzero with `error.code: "no_editor"`; use
ordinary files instead.

For a model-facing quick start on when to use `ping`, `plan`, `read`, and
`write`, see the [editor channel recipe](../recipes/editor/SKILL.md). It is
opt-in; installing it does not inject instructions into prompts automatically.

The practical flow is: check `ping` in the current Thread; use `plan` for work
with several steps; use `read` when unsaved editor text matters; use `write`
only when the person is working in that editor and wants the change there.
Honor confirmation if the editor asks.
Without an editor (`no_editor`), use ordinary file tools for saved text. Each
text payload is limited to 1 MiB of UTF-8. Editor-mediated writes are subject
to editor confirmation.

On Windows the bridge claims a local named pipe for the current user SID and
Thread UUID. Its access list grants access only to that user. On Unix the
bridge owns a socket under `/tmp/shellboy-editor-UID` until the ACP
session closes. The directory must be owned by the effective UID with mode
`0700`. The CLI routes by Core's `SHELLBOY_THREAD_ID`; that value identifies a
route, not a trusted caller. If another ACP session already owns the channel, a
second session opens without taking it over and receives one notice. On Unix,
Close removes the socket and releases the claim lock; the empty lock file is
reused. On Windows, Close releases the pipe handles.

Each exchange uses one newline-terminated JSON request and one newline-terminated
JSON reply. Each control frame is at most 4,096 bytes including its newline.
The client keeps its
write half open while waiting for the reply; EOF cancels a pending request.
The two-second watchdog bounds request intake and frame writes, and bounds
reply reads once the first byte arrives. It does not limit dispatch or the
wait for a reply to begin.

A session accepts up to four simultaneous one-request connections, so an
exact-ID terminal Stop can reach the bridge during an unrelated foreground
wait. The cap leaves room for one unresolved buffer operation and one short
control request alongside them. At capacity the new connection closes
without dispatch or a reply (`no_editor` before the full send, or the
operation's existing uncertain-reply result after send). Close joins socket
work before draining the session's terminals.

Thread のシェルで `shellboy-editor ping` を実行します。ローカルの ACP セッションが
その Thread のチャネルを所有していれば `{"ok":true}` を返します。利用できない場合は
`error.code: "no_editor"` と非ゼロの終了コードを返すため、通常のファイル操作を
使ってください。

`ping`、`plan`、`read`、`write` をいつ使うかは、モデル向けの
[エディターチャネルレシピ](../recipes/editor/SKILL.md)を参照してください。
このレシピは利用者が明示的に導入するもので、自動的にプロンプトへ指示を追加する
ものではありません。

基本の流れは、現在の Thread で `ping` を確認し、複数手順の作業では `plan` を使い、
未保存のテキストが重要な場合に `read` を使うことです。`write` は利用者がその
エディターで作業しており、その変更を希望している場合に限ります。
エディターが確認を求めた場合は従ってください。
`no_editor` の場合は保存済みテキストに通常のファイル操作を使います。テキストの上限は
UTF-8 で 1 MiB です。書き込みには
エディター側の確認が適用されます。

Windows では現在のユーザー SID と Thread UUID ごとにローカル名前付きパイプを確保し、
アクセスをそのユーザーだけに許可します。Unix ソケットは `/tmp/shellboy-editor-UID` にあり、ACP セッションを閉じるまでブリッジが
所有します。ディレクトリは実効 UID の所有で、モードは `0700` が必要です。Core が渡す
`SHELLBOY_THREAD_ID` は接続先を選ぶ値で、呼び出し元を認証するものではありません。
すでにチャネルがある場合、2 つ目のセッションはチャネルを引き継がずに開き、そのことを
一度だけ通知します。Unix ではセッションを閉じるとソケットを削除してロックを解放し、
空のロックファイルは次回再利用します。Windows ではパイプのハンドルを閉じます。

要求と応答はそれぞれ改行で終わる JSON 1 件です。制御フレームは改行を含めて
各 4,096 バイトが上限です。本文には別の上限があります。クライアントは応答を待つ間は
書き込み側を閉じません。EOF を受け取ると
処理中の要求を中止します。要求の読み取りとフレームの書き込みには 2 秒の上限が
あります。応答の読み取りは先頭のバイトを受け取ってから 2 秒が上限です。要求の処理や
応答が始まるまでの待ち時間には、この上限は適用されません。

1 セッションあたり、要求 1 件の接続を同時に 4 本まで受け付けます。別のターミナルの
終了を待っている最中でも、ID を指定して停止できます。残りの 2 本はバッファー操作
1 件と短い制御要求 1 件のためです。上限に達すると新しい接続は処理も応答もせずに
閉じます。送信完了前は `no_editor`、送信完了後は操作ごとの既存の応答不明結果を
返します。セッションを閉じると、接続の処理を終了してからターミナルを片付けます。

### Publish plans from a Thread / Thread から計画を表示する

When an editor is attached, use `shellboy-editor plan` from the Thread shell
at the start of planned work and whenever steps change. Send the whole list on
stdin, including completed steps you still want shown. Each call replaces the
previous list; send `[]` to clear it. Keep the request within the editor
channel's 4,096-byte frame limit, including its JSON envelope. Success means the
bridge wrote the ACP update, not that the editor displayed it. On `no_editor`
or `not_published`, continue without this update. `publication_unknown` means
there was no conclusive reply and the update may still appear. Do not retry it
automatically.

```sh
shellboy-editor plan <<'JSON'
[{"content":"Inspect the tests","priority":"high","status":"in_progress"},
 {"content":"Verify the change","priority":"medium","status":"pending"}]
JSON
```

Use priorities `high`, `medium`, or `low`, and statuses `pending`,
`in_progress`, or `completed`. Plans are not recorded in Core History and
cannot be edited by the client through this command.

エディターが接続されている場合は、計画のある作業を始めるときと手順が変わったときに、
Thread のシェルで `shellboy-editor plan` を実行してください。表示を続けたい完了済みの
項目も含めて、一覧全体を標準入力へ渡します。毎回一覧全体を置き換え、`[]` で消去します。
JSON の外枠も含めて、チャネルの上限である 4,096 バイト以内に収めてください。
成功はブリッジが ACP 更新を書き出したことを示し、エディターでの表示までは保証しません。
`no_editor` または `not_published` の場合は、この更新なしで作業を続けてください。
`publication_unknown` の場合は結果を確認できず、更新が表示される可能性があります。
同じ更新を自動で再試行しないでください。
優先度は `high`、`medium`、`low`、状態は `pending`、`in_progress`、`completed` です。
計画は Core の履歴に保存されず、このコマンドでクライアントから編集することもできません。
## Agent guide: editor buffers / エージェント向け: エディターバッファ

From the Thread shell, prefer `shellboy-editor read PATH [--line N --limit M]`
when the editor may contain unsaved changes. Successful reads put the exact
text in the JSON `content` field. Use `shellboy-editor write PATH` with the
complete UTF-8 replacement on stdin when changes should appear in the editor.
The editor decides whether to ask for confirmation and whether to accept a write.
A refusal is not permission to bypass that confirmation with a disk write.
`reply_unknown` means the editor may have received the operation; do not
automatically repeat a write.

Relative paths start at the shell's current directory; the resolved file (or
existing parent for a new file) must be inside the session project. The commands
never fall back to disk. On `no_editor` or `unsupported_capability`, use ordinary
filesystem tools for saved text; do not assume that unsaved edits are visible.
Each text payload is limited to 1 MiB of UTF-8, before JSON escaping. On
`buffer_too_large`, page reads with `--line` and `--limit`; writes are not chunked.
Waiting for the editor has no deadline. While a write awaits confirmation,
later buffer calls and `ping` for the same Thread wait until the operation
settles or the caller disconnects. Stop can interrupt the shell's wait; it
does not undo a write the editor already accepted. After a disconnect, new
buffer calls for that session return `editor_busy` until the editor replies.
Closing the session discards that outstanding reply registration.

Thread のシェルから、未保存の変更がある可能性がある場合は `shellboy-editor read PATH`
（必要に応じて `--line N --limit M`）を使います。成功時は JSON の `content` に正確な
テキストが入ります。エディター上に変更を反映するには、`shellboy-editor write PATH` の
標準入力に置換後の UTF-8 テキスト全体を渡します。エディターが確認を求めた場合は従って
ください。書き込みの許否はエディターが決めます。拒否された書き込みをディスク操作で
迂回しないでください。
`reply_unknown` は操作が届いている可能性を示すため、書き込みを自動再試行しないで
ください。

相対パスはシェルの現在のディレクトリを基準にします。実体のパス（新規ファイルは
既存の親ディレクトリ）はセッションのプロジェクト内に限ります。自動でディスク操作に
切り替わることはありません。`no_editor` や `unsupported_capability` の場合は通常の
ファイル操作で保存済みの内容を扱い、未保存の変更は見えないものとして扱ってください。
上限は JSON エスケープ前の UTF-8 で 1 MiB です。`buffer_too_large` の場合、読み込みは
`--line` と `--limit` で分け、書き込みは分割しません。エディターの応答待ちに期限は
ありません。書き込みの確認中は、同じ Thread の後続のバッファ操作と `ping` も、
確認が済むか呼び出し元が切断するまで待ちます。停止はシェルの待機を中断しますが、
エディターが受理済みの書き込みは取り消しません。切断後、エディターが応答するまで、
同じセッションの新しいバッファ操作は `editor_busy` を返します。セッションを閉じると、
その応答の待ち受けは解除されます。

## Changed files / 変更したファイル

When a prompt's Turn ends, a Git worktree can show one **Changed files** tool
item. Follow a file location to open the file. The bridge compares the working
tree with its prompt-start snapshot, not with live editor buffers. Edits by
other processes or overlapping prompts can appear; the report does not say
who made a change. Modified tracked text and new text files can show diffs.
Binary or oversized files and modifications to already-untracked files show
locations only. Deletions are named in the report. If the item cannot fit all
locations, it says that additional changed files were omitted. No item is sent outside a
Git worktree, when Git or a usable baseline is unavailable, or when no changes
are found. There is no live diff, per-shell attribution, or revert action.

Git の作業ツリーでは、依頼の Turn が終わると **Changed files** (変更したファイル)
が 1 件表示されることがあります。ファイルの場所から対象を開けます。比較するのは、
依頼開始時と終了時の作業ツリーです。エディターの未保存内容は含みません。他の
プロセスや同時に処理された依頼による変更も表示されることがあり、誰が変更したかは
示しません。追跡済みテキストの変更や新規テキストは差分を表示できます。バイナリや
上限を超えるファイル、開始時から未追跡だったファイルの変更は場所だけを示します。
削除したファイルは名前を示します。すべての場所が上限内に収まらない場合は、
一部のファイルを省略したことを示します。Git の作業ツリーでない場合、Git や比較元を
利用できない場合、変更がない場合は表示しません。途中経過の差分、シェルごとの
変更元の判定、取り消し操作はありません。

## Verify / 検証

```sh
python3 -B tests/acp-client.py /absolute/path/to/shellboy target/debug/shellboy-acp target/debug/shellboy-editor
```

**Scripted witness, passed (2026-11-30 UTC):** macOS arm64, Core v0.20.0,
a disposable owner, and a loopback fake model. The ACP client received live
text and shell output, sent `session/cancel`, observed the cancelled prompt,
and read the same Thread in Core History. It also checked project filtering,
pagination, bounded load and its notice, Close alone leaving the Turn running,
Stop followed immediately by Close interrupting exactly the admitted Turn once,
and resume without replay.

**Real Zed, not run:** shell-card rendering, streamed output display, and
whether Stop sends the expected ACP cancellation have not been observed in
Zed. Project listing, reopening, display of the bounded-load notice, and
resume are likewise unverified in the editor. Track the GUI result and redacted ACP log in [Services #19][gui]. The
scripted witness is the landing gate; a failed GUI check reopens the affected issue (#11 or #13).

For interactive verification, record Zed and OS versions. In a disposable
project and owner, ask for a short answer, then ask for a harmless command
that prints a marker and stays active long enough to press Stop. Verify the
shell card and output. Create a Thread in the same project outside Zed, then
check list, load and its notice, and resume. Run `shellboy --data-dir DIR history window
--thread SESSION_ID --before 32 --after 0`. Use Zed's `dev: open acp logs`
command to get the session ID and exchange. Review and redact the log before
sharing it; it may contain prompt text, shell output, and local paths.

**スクリプト検証済み（2026-11-30 UTC）:** macOS arm64、Core v0.20.0、一時
オーナー、ループバックの模擬モデルで、回答とシェル出力の受信、ACP での
キャンセル、同じ Thread の履歴を確認しました。プロジェクト別の一覧とページ
送り、上限付きの履歴とその案内、終了だけでは Turn が続くこと、停止直後に
終了しても対象の Turn に一度だけ中断が届くこと、再生なしの再開も確認しました。

**実機の Zed では未実施:** ツールカードと出力の表示、停止ボタンからの ACP
キャンセルに加え、一覧、開き直し、履歴の案内、再開も未確認です。結果と共有用に伏せ字にした ACP ログは [Services #19][gui]
で追跡します。合流の条件はスクリプト検証で、GUI 検証が失敗した場合は該当 Issue（#11 または #13）を再開します。
`dev: open acp logs` のログは共有前に、本文、出力、ローカルパスなどを確認し、
必要な箇所を伏せてください。

[gui]: https://github.com/tya5/shellboy-services/issues/19

### Watch a command in Zed / Zed でコマンドを表示する

During an active ACP-originated Turn, run `shellboy-editor terminal -- python hello.py` from that Thread's shell. Zed starts a fresh project terminal task using the project's directory environment and embeds it in the current tool card. It does not reuse an open terminal and does not accept stdin. Ordinary commands still run in the Thread shell.

The blocking command prints JSON with captured `output`, `truncated`, and `exit_code` or `signal`, and exits with the command's status when representable. Capture is limited to 32 KiB. If Release is not confirmed, `cleanup_error` reports it separately without replacing the output or exit status. With `--detach` before `--`, it returns a `terminal_id` without waiting for process exit. Use `shellboy-editor terminal-stop ID` in the same editor session to stop it. When the session is retired, the bridge attempts Release even if Kill fails and reports unconfirmed cleanup on its stderr. `no_terminal` means the editor lacks the terminal capability (or the ID is not owned by this session for Stop). `no_active_prompt` means no matching active ACP Turn. There is no fallback or automatic replay.

ACP から開始した Turn の実行中に、その Thread のシェルから `shellboy-editor terminal -- python hello.py` を実行します。Zed はプロジェクトのディレクトリ環境で新しいターミナルタスクを起動し、現在のツールカードに表示します。既存のターミナルは再利用せず、標準入力も受け付けません。通常のコマンドは引き続き Thread のシェルで実行します。

通常は出力と終了状態を JSON で返します。出力の上限は 32 KiB です。解放を確認できない場合は `cleanup_error` を別に返し、出力と終了状態は変わりません。`--` の前に `--detach` を指定すると、終了を待たずに `terminal_id` を返します。同じエディターセッションで `shellboy-editor terminal-stop ID` を実行すると停止できます。セッションを終了するときは停止に失敗しても解放を試み、確認できなかった操作をブリッジの標準エラー出力に記録します。`no_terminal` は機能または対象 ID が利用できない場合、`no_active_prompt` は対応する ACP Turn が実行中でない場合に返ります。自動再実行やフォールバックはありません。

### Editor-provided MCP servers

On macOS and Linux, a new ACP session can offer stdio and Streamable HTTP MCP servers for its
Thread. Put `shellboy-mcp` on the Thread shell's `PATH` to use the bare
commands `shellboy-mcp list`, `shellboy-mcp list-tools SERVER`, and `shellboy-mcp call SERVER TOOL '{}'`. The model still uses its
usual shell tool. Legacy HTTP+SSE offers are not supported and do not appear in the list. Load or resume does not restore offers from an earlier session.

Use `--config FILE` to include an existing user config; the file is not
changed. A name in both sources is refused rather than silently redirected.
`SHELLBOY_THREAD_ID` selects the session, not an authentication identity.
The bridge holds offers in session memory only and serves them through the
existing per-Thread editor channel. The reply must fit the existing
4,096-byte control frame, including newline. If the offers do not fit,
`shellboy-mcp` reports the size error; the ACP session still opens and
accepts ordinary prompts. When there is no editor channel, only the user
config is used. Close removes access to the offers; it does not
revoke an already started MCP call. Only use servers you trust: the offered
process receives its configured environment. The bridge does not log offers,
and the CLI does not log offered argv, forward stdio server stderr, or print
HTTP URLs, headers, session IDs, or error bodies as diagnostics. Successful
MCP results are returned as supplied by the server.

An explicit user config can also name an HTTP endpoint:

```json
{"servers":[{"name":"local-mcp","type":"http","url":"http://127.0.0.1:8765/mcp","headers":{}}]}
```

Use `shellboy-mcp --config FILE tools local-mcp` and
`shellboy-mcp --config FILE call local-mcp TOOL '{}'`. `tools` and `list-tools`
are equivalent. A stdio entry can specify `"type":"stdio"` or omit `type` as
before. Use HTTPS for remote credentials and keep header values out of shared
configs and logs. HTTP authentication uses configured headers only; there is
no OAuth flow or environment interpolation for HTTP headers. HTTP 401 during the operation reports
`mcp_http_unauthorized` and the configured server name. Each tool request starts
a new MCP session and attempts DELETE if the server issued a session ID. A failed
DELETE is reported separately on stderr and does not change the tool result. The
CLI does not follow redirects, open a standalone SSE stream, or reuse sessions
across invocations. A Streamable HTTP POST can return JSON or an event-stream
response for that request.

#### 日本語

macOS と Linux では、新しい ACP セッションでエディターが指定した stdio または Streamable HTTP の MCP
サーバーを、そのスレッドの `shellboy-mcp list` と `call` で利用できます。
これらのコマンドを使うには、スレッドのシェルの `PATH` に `shellboy-mcp` を
置いてください。旧方式の HTTP+SSE は未対応です。設定はセッションのメモリにのみ保持し、既存のエディターチャネルで渡します。
応答が改行を含めて 4,096 バイトに収まらない場合、`shellboy-mcp` はエラーを
表示します。ACP セッションは開き、通常のプロンプトを受け付けます。
セッションを閉じると利用できなくなり、再開時に復元しません。
`--config FILE` で指定したユーザー設定は変更しません。同名のサーバーが両方にある
場合はエラーになります。すでに開始した呼び出しは Close では停止しません。
HTTP の認証には設定したヘッダーだけを使います。OAuth の操作や環境変数の展開は
行いません。操作中に HTTP 401 を受けた場合は `mcp_http_unauthorized` とサーバー名を表示します。
CLI は操作ごとに MCP セッションを開き、ID が発行されていれば DELETE を試みます。
DELETE に失敗した場合は標準エラーに別途表示し、ツールの結果は変わりません。
