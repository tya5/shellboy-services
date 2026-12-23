# Shellboy Services v0.12.0

## English

Changes since Services v0.11.0.

- **Reach the agent with a message sent while its Turn runs** ([#101](https://github.com/tya5/shellboy-services/issues/101)). When the agent advertises steering (`_meta.steering.supported` in its `initialize` reply), the ACP client declares mid-turn input in the session report and asks Core for the Thread's held messages while the prompt runs. It gives them to the agent in one `_session/steering` request, in send order, and acknowledges them to Core only after the agent accepts them. Core then records the message inside that Turn, between the agent's steps. An idle agent never starts a turn of its own from a steer. If the agent cannot take the message, answers with an error, or the input is not text, nothing is acknowledged: the message stays held and starts the next Turn, as before, and the client stops asking for the rest of that attempt so the order holds. If Core refuses the acknowledgement, the agent keeps working and the Turn does not fail. A Stop while a steer is unanswered ends the Turn as a cancel. Without steering nothing changes: a message waits for the next Turn. This needs Core v0.30.0.
- **See a Stop while a steer is pending** ([#103](https://github.com/tya5/shellboy-services/issues/103)). While the client waits for the agent to answer a steer, it keeps watching Core for the Turn's cancellation, so a Stop is seen even if the agent never answers.

This release speaks native IPC 132, so it needs Core v0.30.0 or v0.30.1; v0.30.1 is recommended for agent Threads. With Core v0.29.0 the connection fails.

### Core pairing and verification

Core CLI contract: 1. Minimum Core release: v0.30.0. Release pairing: Core v0.30.0 and v0.30.1 (native IPC 132). Update Core and Services together.

The release workflow generates `THIRD-PARTY-NOTICES.html` from the locked dependencies and includes it with `LICENSE` in every binary archive and the recipes archive. It checks the packaged notices before writing `SHA256SUMS`. Verify the archives against `SHA256SUMS` before unpacking them.

## 日本語

Services v0.11.0 からの変更点です。

- **エージェントのターン実行中に送ったメッセージが、そのターンでエージェントに届きます**（[#101](https://github.com/tya5/shellboy-services/issues/101)）。エージェントがステアリングに対応している場合（`initialize` の応答の `_meta.steering.supported`）、ACP クライアントはセッションの報告でターン中の入力を申告し、プロンプトの実行中に Core からスレッドの保留中のメッセージを受け取ります。メッセージは送信順に 1 つの `_session/steering` リクエストでエージェントに渡し、エージェントが受け付けた後にだけ Core に確認応答します。Core はそのメッセージを、エージェントのステップの間のそのターンの中に記録します。待機中のエージェントが、ステアリングをきっかけに自分でターンを始めることはありません。エージェントがメッセージを受け取れない場合、エラーで応答した場合、入力がテキストでない場合は、何も確認応答しません。メッセージは保留のままで、従来どおり次のターンで使われ、クライアントは順序を保つため、その試行の残りでは入力を求めなくなります。Core が確認応答を拒否した場合も、エージェントは作業を続け、ターンは失敗しません。ステアリングへの応答がない間に停止すると、ターンはキャンセルとして終わります。ステアリングに対応していなければ何も変わらず、メッセージは次のターンを待ちます。Core v0.30.0 が必要です。
- **ステアリングの応答待ちの間も停止を検知します**（[#103](https://github.com/tya5/shellboy-services/issues/103)）。クライアントはエージェントがステアリングに応答するのを待つ間も、Core のターンのキャンセルを監視し続けます。エージェントが応答しなくても、停止は検知されます。

このリリースはネイティブ IPC 132 を使うため、Core v0.30.0 か v0.30.1 が必要です。エージェントのスレッドには v0.30.1 をお勧めします。Core v0.29.0 では接続に失敗します。

### Core の組み合わせと検証

Core CLI 契約: 1。必要な Core の最小バージョンは v0.30.0 です。Core v0.30.0 または v0.30.1（ネイティブ IPC 132）と組み合わせます。Core と Services は一緒に更新してください。

リリース時には、ロックファイルで固定した依存関係から `THIRD-PARTY-NOTICES.html` を生成し、すべてのバイナリアーカイブとレシピアーカイブに `LICENSE` とともに収録します。アーカイブ内の通知文書を確認してから `SHA256SUMS` を作成します。展開前にアーカイブを `SHA256SUMS` で照合してください。

**Full Changelog**: https://github.com/tya5/shellboy-services/compare/v0.11.0...v0.12.0
