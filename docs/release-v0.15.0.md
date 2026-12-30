# Shellboy Services v0.15.0

## English

Changes since Services v0.14.0.

- **Update Core and Services together** ([#120](https://github.com/tya5/shellboy-services/issues/120)). The ACP client requires Core v0.33.0, which speaks native IPC 147. Earlier Core releases do not support this protocol version.
- **See why an ACP Turn could not start** ([#115](https://github.com/tya5/shellboy-services/issues/115)). If the agent cannot start or open its session, the Turn shows which step failed and that the prompt was not sent.
- **Keep ACP follow-ups with the right Turn** ([#116](https://github.com/tya5/shellboy-services/issues/116)). Changing the model no longer drops follow-up text, and stopping a follow-up keeps late text out of the next answer. If the agent exits without finishing, the Turn reports a failure instead of waiting for the agent indefinitely.
- **Use the model or effort your agent accepts** ([#119](https://github.com/tya5/shellboy-services/issues/119)). A saved choice can work even if it is not in the displayed list. If the agent refuses it, you can see the session's available choices and pick again.
- **Get the tool's answer even if the MCP server checks in first** ([#117](https://github.com/tya5/shellboy-services/issues/117)). A stdio server's ping no longer ends a tool call early or leaves it waiting for a reply to the ping.
- **Recover interrupted notification sends** ([#118](https://github.com/tya5/shellboy-services/issues/118)). After restart, the trigger can recover a send Core still remembers without posting a duplicate. A confirmed refusal can be retried; if the outcome cannot be confirmed, the trigger reports the problem.
- **See the right program name in help and version output** ([#114](https://github.com/tya5/shellboy-services/issues/114)). For example, `shellboy-acp-client --version` now identifies `shellboy-acp-client`, not `shellboy-cgi`.

### Core pairing and verification

Core CLI contract: 2. Minimum Core release: v0.33.0. Release pairing: Core v0.33.0 (native IPC 147).

## 日本語

Services v0.14.0 からの変更点です。

- **Core と Services を一緒に更新してください**（[#120](https://github.com/tya5/shellboy-services/issues/120)）。ACP クライアントにはネイティブ IPC 147 に対応する Core v0.33.0 が必要です。それより前の Core はこのプロトコルの版に対応していません。
- **ACP の Turn を開始できなかった理由を確認できます**（[#115](https://github.com/tya5/shellboy-services/issues/115)）。エージェントを起動できない場合やセッションを開けない場合は、どの段階で失敗したかと、プロンプトが送信されていないことが Turn に表示されます。
- **ACP の追加応答が正しい Turn に表示されます**（[#116](https://github.com/tya5/shellboy-services/issues/116)）。モデルを変更しても追加応答の文章が失われず、停止した追加応答の文章が次の回答に混ざることもありません。エージェントが応答を終えずに終了した場合は、待ち続けるのではなく Turn に失敗が表示されます。
- **エージェントが受け付けるモデルや推論の強度を使えます**（[#119](https://github.com/tya5/shellboy-services/issues/119)）。保存した設定が一覧に表示されていなくても、エージェントが受け付ける場合はそのまま使えます。拒否された場合は、セッションで選べる値を確認して選び直せます。
- **MCP サーバーが先に応答確認を送っても、ツールの結果を受け取れます**（[#117](https://github.com/tya5/shellboy-services/issues/117)）。標準入出力で接続するサーバーから ping が届いても、ツールの呼び出しが途中で終わったり、ping への応答待ちで止まったりしなくなりました。
- **中断された通知の送信を再起動後に確認できます**（[#118](https://github.com/tya5/shellboy-services/issues/118)）。Core に送信結果が残っていれば、同じ通知を重ねて投稿せずに処理を再開できます。拒否が確認できた場合は再送でき、結果を確認できない場合はその旨が表示されます。
- **ヘルプとバージョン表示に正しいプログラム名が出ます**（[#114](https://github.com/tya5/shellboy-services/issues/114)）。たとえば `shellboy-acp-client --version` には `shellboy-cgi` ではなく `shellboy-acp-client` と表示されます。

### Core の組み合わせと検証

Core CLI 契約: 2。必要な Core の最小バージョンは v0.33.0 です。Core v0.33.0（ネイティブ IPC 147）と組み合わせます。

**Full Changelog**: https://github.com/tya5/shellboy-services/compare/v0.14.0...v0.15.0
