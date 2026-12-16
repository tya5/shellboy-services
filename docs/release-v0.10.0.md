# Shellboy Services v0.10.0

Held: pending exact Core pairing and notice qualification.

Changes since [Services v0.9.0][previous], through Services main [`2b7a139`][source].

## English

- **Reuse an ACP agent across Turns in the same Thread** ([#89][acp]). Each Thread keeps its own ACP v1 process and session, and the client keeps reading while it is idle. If the agent process exits while idle, that Thread discards the dead lane before its next Turn. When the agent merges native work into a prompted cycle, the prompt's Turn owns the output, approvals, and settlement. Purely unprompted activity does not open a Core Turn or publish content to Core. The reused agent can still answer later prompts, but Core revokes the Shellboy CLI origin it inherited when the issuing attempt ends. Agent-side CLI calls that rely on that origin are refused on later Turns. This release does not add ACP v2 support.
- **Keep a refused append local to its Turn.** When Core definitely rejects an ACP append, the client fails that Turn and continues serving other Threads. ACP tool-result images become placeholders with media type and decoded size instead of base64 in History.
- **Wait for saved chat replies through Core.** The Slack and Teams chat workers use a blocking `wait --conditions-stdin` call for pending replies. They use the saved Ask outcomes, including after a restart, rather than repeatedly checking each Ask.
- **List local paths with `shellboy-path-picker`.** The new command takes a bounded JSON request on stdin and returns file and directory metadata, not file bodies. Its result distinguishes complete, truncated, and unavailable listings.

### Core pairing and verification

Core CLI contract: 1. Minimum Core release: v0.28.0. Pair with [Core v0.28.0][core] (tag commit `e60211c1663c58b6b98d38aeb84f7724bada9e40`, native IPC 123). Update Core and Services together.

[Hosted checks][checks] passed on base `2b7a139` before this release pin on Ubuntu, macOS, and Windows. Binary and recipe archives include `LICENSE` and the same generated `THIRD-PARTY-NOTICES.html`. See [third-party notices](third-party-notices.md) and verify the archives against `SHA256SUMS` before unpacking.

## 日本語

[Services v0.9.0][previous] 以降、Services main の [`2b7a139`][source] までの変更点です。

- **同じスレッドの複数のターンで ACP エージェントを再利用します**（[#89][acp]）。スレッドごとに ACP v1 のプロセスとセッションを維持し、待機中も読み取りを続けます。待機中にエージェントが終了した場合は、そのスレッドの次のターンの前に終了済みの接続を破棄します。エージェントが自発的な作業をプロンプトの処理と統合した場合、出力、承認、完了はそのプロンプトのターンに属します。プロンプトのない活動だけでは Core のターンを開始せず、内容も Core に送信しません。再利用されたエージェントは後続のプロンプトにも応答できます。ただし、起動時に引き継いだ Shellboy CLI の実行元権限は、その権限を発行した試行が終了すると Core が失効させます。後続のターンでは、その権限に依存するエージェント側の CLI 呼び出しは拒否されます。ACP v2 には対応しません。
- **追加が拒否された場合は、そのターンだけを失敗にします。** Core が ACP の追加を明示的に拒否した場合も、他のスレッドの処理は続きます。ツール結果の画像は、履歴に base64 を保存せず、メディア型とデコード後のサイズを含む代替表示になります。
- **チャットの返答を Core の保存済み状態で待ちます。** Slack と Teams の連携は、未完了の依頼を `wait --conditions-stdin` でまとめて待ちます。再起動後も保存済みの結果を使い、依頼を一件ずつ繰り返し確認しません。
- **`shellboy-path-picker` でローカルパスを一覧できます。** 標準入力から上限付きの JSON を受け取り、ファイルの内容ではなくファイルとディレクトリのメタデータを返します。一覧の取得結果は、完全・打ち切り・取得不可を区別します。

### Core の組み合わせと検証

Core CLI 契約は 1、必要な Core の最小リリースは v0.28.0 です。[Core v0.28.0][core]（タグのコミット `e60211c1663c58b6b98d38aeb84f7724bada9e40`、ネイティブ IPC 123）と組み合わせます。Core と Services は一緒に更新してください。

リリース用のピンに切り替える前の `2b7a139` の[ホスト検証][checks]は Ubuntu・macOS・Windows で通過しました。各バイナリとレシピのアーカイブには `LICENSE` と同一の生成済み `THIRD-PARTY-NOTICES.html` が含まれます。[サードパーティのライセンス通知](third-party-notices.md)を参照し、展開前に `SHA256SUMS` で照合してください。

[previous]: https://github.com/tya5/shellboy-services/tree/v0.9.0
[source]: https://github.com/tya5/shellboy-services/tree/2b7a139e2c4d58413b978c78dd1d3770aa2279a1
[acp]: https://github.com/tya5/shellboy-services/issues/89
[checks]: https://github.com/tya5/shellboy-services/actions/runs/49492046326
[core]: https://github.com/tya5/shellboy/releases/tag/v0.28.0
