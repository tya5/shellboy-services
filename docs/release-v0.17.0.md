# Shellboy Services v0.17.0

## English

Changes since Services v0.16.0.

### What you'll notice

- **An ACP agent's Run no longer needs another prompt to clear finished background work** ([#124](https://github.com/tya5/shellboy-services/issues/124)). Once the agent reports that it is idle and no prompt or agent-started cycle is open, the handler drops finished shell and monitor tasks from its pending set. If none remain, the Run can complete. Tasks still running keep the Run live.

### Contract changes

- **Core pairing** ([#125](https://github.com/tya5/shellboy-services/issues/125)): the ACP agent handler speaks native IPC 150, not 148. Core CLI contract: 2. Minimum Core release: v0.35.0. Release pairing: Core v0.35.0 (native IPC 150).
- Core provides the optional live call list on `events.wait` (`include_calls`) and labels fresh agent session starts and handoffs in History. The Services handler does not read either view. It still sends tool call and result updates, and reports session startup through `agent.turn.append`.
- ACP background work requires `claude-agent-acp` 0.95.0 or later. If the agent never reports idle, the handler does not infer that background work is finished.

### Before you upgrade

Update Core and the Services ACP agent handler together. Before stopping Core, let work you want to keep finish and follow the [Core v0.35.0 upgrade instructions](https://github.com/tya5/shellboy/blob/v0.35.0/docs/release-v0.35.0.md#before-you-upgrade). This Core update does not migrate the owner database from v0.34.0 (schema 108).

## 日本語

Services v0.16.0 からの変更点です。

### 気づく変更

- **ACP エージェントの実行を完了させるために、終了済みのバックグラウンド作業のあとで次の依頼を送る必要がなくなりました**（[#124](https://github.com/tya5/shellboy-services/issues/124)）。プロンプトもエージェントが自分で始めた処理も開いていない状態で、エージェントが `idle` を知らせると、ハンドラーは終了済みの `shell` と `monitor` のタスクを保留の一覧から外します。残りがなければ実行は完了できます。動いているタスクがあれば実行は続きます。

### 変わる契約

- **Core の組み合わせ**（[#125](https://github.com/tya5/shellboy-services/issues/125)）: ACP エージェントのハンドラーが使うネイティブ IPC は 148 から 150 になります。Core CLI 契約は 2 のままです。必要な Core の最小バージョンは v0.35.0 で、Core v0.35.0（ネイティブ IPC 150）と組み合わせます。
- Core は `events.wait` の `include_calls` を指定したときに実行中の呼び出しを返し、エージェントが最初のセッションを始めた箇所や新しいセッションに切り替えた箇所を履歴に表示します。Services のハンドラーはどちらも読み取りません。ツールの呼び出しと結果、セッションの開始は、これまでどおり `agent.turn.append` で報告します。
- ACP のバックグラウンド作業には `claude-agent-acp` 0.95.0 以降が必要です。エージェントから `idle` が届かなければ、ハンドラーは作業が終わったとは見なしません。

### 更新する前に

Core と Services の ACP エージェントのハンドラーは一緒に更新してください。Core を停止する前に、大事な作業を終わらせ、[Core v0.35.0 の更新手順](https://github.com/tya5/shellboy/blob/v0.35.0/docs/release-v0.35.0.md#更新する前に)に従ってください。Core v0.34.0 からの更新ではオーナー DB の移行はありません（スキーマ 108 のままです）。

**Full Changelog**: https://github.com/tya5/shellboy-services/compare/v0.16.0...v0.17.0
