# Shellboy Services v0.11.0

## English

Changes since Services v0.10.0.

- **Let an ACP agent's own background work start a Turn.** The ACP client tracks the agent's shell and monitor tasks for each session and tells Core whether background work is still pending. When the agent starts a cycle on its own, the client asks Core for a Turn in the live Run and carries the cycle there. A cycle ended by Stop or an interrupt finishes as cancelled, not failed.
- **Continue the agent's native session and hand off when it cannot.** The client passes Core's rendered instructions through unchanged. A new session receives them as an ACP `systemPrompt` append when the agent supports it, or before the first prompt otherwise. The session report carries the `loadSession` capability that the agent process itself declared at `initialize` ([#97](https://github.com/tya5/shellboy-services/issues/97)), so Core can retire an idle agent without a connection test.
- **Show the agent's tool calls with their real names and full input.** Each ACP tool call is forwarded once, with its input merged across updates, as soon as the input is complete. The name comes from the agent's own tool name, or the ACP kind, never the display title. Edit and Write calls take their text from the diff.
- **Explain failed agent Turns** ([#100](https://github.com/tya5/shellboy-services/issues/100)). The client sends Core a typed reason when the Turn's input cannot be given to the agent, when the agent stops at its token or request limit or refuses, and when it answers the prompt with an error code. Other failures still show the generic message.
- **Count input tokens as total input** ([#98](https://github.com/tya5/shellboy-services/issues/98)). Reported input tokens include cache reads and cache creation.
- **Close an editor session cleanly when its layer is already gone.** `shellboy-acp` treats a registration that no longer exists as retired and no longer exits with an error at the end of the session.
- **Proactive-assistant recipes** ([#79](https://github.com/tya5/shellboy-services/issues/79)). Three opt-in recipes wake a Thread only when a script finds a change, respect declined proposals from saved Ask outcomes, and carry a chosen option to its result without running it twice. They use existing commands only, and installing the skill creates nothing.
- **Review a PowerPoint deck in a Thread.** The Office recipe exports the saved deck's slides as images that a reply can show inline, keeps each review version in its own folder, and quits PowerPoint afterwards only if the export started it.
- **Complete the `shellboy-login` OAuth callback reliably.** The callback now reads the whole request line before answering.

Not included: a message sent while an agent Turn is running still reaches the agent only after that Turn ends; mid-turn input ([#101](https://github.com/tya5/shellboy-services/issues/101)) is not part of this release.

### Core pairing and verification

Core CLI contract: 1. Minimum Core release: v0.29.0. Release pairing: Core v0.29.0 (native IPC 131). Update Core and Services together.

The release workflow generates `THIRD-PARTY-NOTICES.html` from the locked dependencies and includes it with `LICENSE` in every binary archive and the recipes archive. It checks the packaged notices before writing `SHA256SUMS`. Verify the archives against `SHA256SUMS` before unpacking them.

## 日本語

Services v0.10.0 からの変更点です。

- **ACP エージェント自身のバックグラウンド作業でターンを開始できます。** ACP クライアントはセッションごとにエージェントのシェルと監視のタスクを追跡し、未完了のバックグラウンド作業があるかを Core に伝えます。エージェントが自分で処理を始めると、クライアントは継続中の Run にターンを要求し、その処理をそのターンで扱います。停止や中断で終わった処理は、失敗ではなくキャンセルとして終わります。
- **エージェント自身のセッションを継続し、継続できない場合は引き継ぎます。** クライアントは Core が組み立てた指示文をそのまま渡します。新しいセッションでは、エージェントが対応していれば ACP の `systemPrompt` への追記として、対応していなければ最初のプロンプトの前に渡します。セッションの報告には、エージェントのプロセス自身が `initialize` で申告した `loadSession` の可否を含めます（[#97](https://github.com/tya5/shellboy-services/issues/97)）。これにより Core は接続テストなしで待機中のエージェントを退役させられます。
- **エージェントのツール呼び出しを本来の名前と完全な入力で表示します。** ACP のツール呼び出しは、入力がそろった時点で更新を統合して 1 回だけ転送します。名前はエージェント自身のツール名か ACP の種別を使い、表示用のタイトルは使いません。Edit と Write の内容は差分から取得します。
- **エージェントのターンが失敗した理由を示します**（[#100](https://github.com/tya5/shellboy-services/issues/100)）。ターンの入力をエージェントに渡せない場合、エージェントがトークンやリクエストの上限で停止した場合や続行を拒否した場合、プロンプトにエラーコードで応答した場合に、型付きの理由を Core に送ります。それ以外の失敗は従来どおり汎用メッセージです。
- **入力トークン数を入力全体として数えます**（[#98](https://github.com/tya5/shellboy-services/issues/98)）。報告する入力トークン数には、キャッシュの読み取りと作成を含みます。
- **レイヤーがすでに削除されていても、エディターのセッションを正常に閉じます。** `shellboy-acp` は存在しない登録を退役済みとして扱い、セッションの終了時にエラーで終了しなくなりました。
- **プロアクティブアシスタントのレシピ**（[#79](https://github.com/tya5/shellboy-services/issues/79)）。スクリプトが変化を見つけたときだけスレッドを起こす、保存済みの確認結果から断られた提案を繰り返さない、選んだ選択肢を二重に実行せず結果まで運ぶ、の 3 つの任意のレシピを追加しました。既存のコマンドだけを使い、スキルを導入しても何も作成しません。
- **スレッドで PowerPoint の資料をレビューできます。** Office のレシピは、保存済みの資料のスライドを返答内に表示できる画像として書き出し、レビューの版ごとに別のフォルダーに保存します。書き出しのために起動した場合だけ PowerPoint を終了します。
- **`shellboy-login` の OAuth コールバックを確実に完了します。** 応答する前にリクエスト行全体を読み取るようになりました。

含まれないもの: エージェントのターン実行中に送ったメッセージは、引き続きそのターンの終了後にエージェントへ届きます。ターン中の入力（[#101](https://github.com/tya5/shellboy-services/issues/101)）はこのリリースに含まれません。

### Core の組み合わせと検証

Core CLI 契約: 1。必要な Core の最小バージョンは v0.29.0 です。Core v0.29.0（ネイティブ IPC 131）と組み合わせます。Core と Services は一緒に更新してください。

リリース時には、ロックファイルで固定した依存関係から `THIRD-PARTY-NOTICES.html` を生成し、すべてのバイナリアーカイブとレシピアーカイブに `LICENSE` とともに収録します。アーカイブ内の通知文書を確認してから `SHA256SUMS` を作成します。展開前にアーカイブを `SHA256SUMS` で照合してください。

**Full Changelog**: https://github.com/tya5/shellboy-services/compare/v0.10.0...v0.11.0
