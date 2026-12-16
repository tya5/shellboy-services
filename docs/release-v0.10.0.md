# Shellboy Services v0.10.0

## English

Changes since Services v0.9.0.

- **Reuse an ACP agent across Turns in the same Thread** ([#89](https://github.com/tya5/shellboy-services/issues/89)). Each Thread keeps its own ACP v1 process and session. If the agent exits while idle, Services retires it before the next Turn and can resume the saved session if the replacement supports `loadSession`. If the agent folds background work into a prompt, its output and approvals belong to that prompt's Turn; background work alone does not start a Core Turn. The reused agent can answer later prompts, but Shellboy CLI calls that rely on its original execution authority are refused once the issuing attempt ends.
- **Keep a rejected ACP update from interrupting other Threads** ([#87](https://github.com/tya5/shellboy-services/issues/87)). If Core definitively refuses an update, only that Turn fails. Images in tool results appear in History as placeholders with their media type and decoded size, rather than as base64 text.
- **Keep waiting for Slack and Teams replies across restarts** ([#84](https://github.com/tya5/shellboy-services/issues/84)). The integrations use Core's saved reply outcomes and wait for pending replies instead of polling each request.
- **List local files and directories with `shellboy-path-picker`** ([#86](https://github.com/tya5/shellboy-services/issues/86)). The command takes a bounded JSON request on standard input and returns metadata, not file contents. It distinguishes complete, truncated, and unavailable listings.

### Core pairing and verification

Core CLI contract: 1. Minimum Core release: v0.28.0. Release pairing: Core v0.28.0 (tag commit `e60211c1663c58b6b98d38aeb84f7724bada9e40`, native IPC 123). Update Core and Services together.

The release workflow generates `THIRD-PARTY-NOTICES.html` from the locked dependencies and includes it with `LICENSE` in every binary archive and the recipes archive. It checks the packaged notices before writing `SHA256SUMS`. Verify the archives against `SHA256SUMS` before unpacking them.

## 日本語

Services v0.9.0 からの変更点です。

- **同じスレッドの複数のターンで ACP エージェントを再利用できます**（[#89](https://github.com/tya5/shellboy-services/issues/89)）。スレッドごとに ACP v1 のプロセスとセッションを維持します。待機中にエージェントが終了した場合は、次のターンの前に終了済みのプロセスを片付けます。後続のエージェントが `loadSession` に対応していれば、保存済みのセッションを再開できます。バックグラウンドの作業がプロンプトの処理に合流した場合、出力と承認はそのプロンプトのターンに属します。バックグラウンドの作業だけでは Core のターンは始まりません。再利用したエージェントは後続のプロンプトにも応答できますが、起動時の実行権限に依存する Shellboy CLI の呼び出しは、その権限を発行した試行の終了後は拒否されます。
- **ACP の更新が拒否されても、他のスレッドの処理は続きます**（[#87](https://github.com/tya5/shellboy-services/issues/87)）。Core が更新を明示的に拒否した場合は、そのターンだけが失敗します。ツール結果の画像は base64 テキストではなく、メディア型とデコード後のサイズを示す代替表示として履歴に残ります。
- **再起動後も Slack と Teams の返答を待てます**（[#84](https://github.com/tya5/shellboy-services/issues/84)）。連携は Core に保存された返答結果を使い、依頼を一件ずつ繰り返し確認せずに未完了の返答を待ちます。
- **`shellboy-path-picker` でローカルのファイルやディレクトリを一覧できます**（[#86](https://github.com/tya5/shellboy-services/issues/86)）。標準入力から上限付きの JSON を受け取り、ファイルの内容ではなくメタデータを返します。取得結果は完全・打ち切り・取得不可を区別します。

### Core の組み合わせと検証

Core CLI 契約: 1。必要な Core の最小バージョンは v0.28.0 です。組み合わせる Core v0.28.0 のタグはコミット `e60211c1663c58b6b98d38aeb84f7724bada9e40`（ネイティブ IPC 123）を指します。Core と Services は一緒に更新してください。

リリース時には、ロックファイルで固定した依存関係から `THIRD-PARTY-NOTICES.html` を生成し、すべてのバイナリアーカイブとレシピアーカイブに `LICENSE` とともに収録します。アーカイブ内の通知文書を確認してから `SHA256SUMS` を作成します。展開前にアーカイブを `SHA256SUMS` で照合してください。

**Full Changelog**: https://github.com/tya5/shellboy-services/compare/v0.9.0...v0.10.0
