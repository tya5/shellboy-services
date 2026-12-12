# Shellboy Services v0.8.0

## English

Changes since Services v0.7.0.

- **Choose a model and effort for an ACP Thread.** The ACP client sends your choices to the agent before prompting. These are requests, not guarantees: an explicit refusal stops the Turn before the prompt is sent, but a different value reported by the agent does not fail or retry the Turn.
- **Start a new ACP process for every Turn.** The client loads the exact saved session if the agent supports it. If resume is unavailable, it starts a fresh session. It does not replay Shellboy History or silently start over after a failed load.
- **Control which environment variables the agent inherits.** Repeat `--unset-env NAME` before `--` in the handler command to exclude variables from the agent's launch environment. For example, exclude an inherited API key if you want the agent to use its own sign-in instead. This option does not sign you in or verify which credentials the agent uses.

### Agent integration fixes

- [#71](https://github.com/tya5/shellboy-services/issues/71): Record the token counts the agent reports for the exact Turn. A reported zero stays zero; missing counts stay unknown.
- [#72](https://github.com/tya5/shellboy-services/issues/72): Show an optional sign-in label in `shellboy connection test` when the agent advertises authentication status and supplies a label. This is display text from the check, not proof of credentials or billing for a later Turn.
- [#74](https://github.com/tya5/shellboy-services/issues/74): Report the agent's model and effort at the terminal prompt response for the exact attempt, separately from the requested settings. Values the agent did not report stay unknown.
- [#75](https://github.com/tya5/shellboy-services/issues/75): Updated the development pairing to Core native IPC 109; this release supersedes that pin with IPC 110.
- [#76](https://github.com/tya5/shellboy-services/issues/76): Core shows a History notice after a fresh replacement answer when the Thread had prior agent continuity. An ordinary first Turn stays quiet. A rejected saved-session load is a visible Turn failure and never starts a replacement session.

### Core pairing and verification

Core CLI contract: 1. Minimum Core release: v0.26.0. Release pairing: Core v0.26.0 (tag commit `69268576064aa9c2630c3e673395a0e26496b9c9`, native IPC 110).

Release verification is pending. The release process generates `THIRD-PARTY-NOTICES.html` from the locked dependency graph and verifies that each binary and recipe archive contains it alongside `LICENSE` before writing `SHA256SUMS`. Check the archive against `SHA256SUMS` before unpacking it.

## 日本語

Services v0.7.0 からの変更点です。

- **ACP の Thread でモデルと推論の強度を指定できます。** ACP クライアントはプロンプトを送る前に、指定した値をエージェントに伝えます。設定値は要求であり、実際に使われる値を保証するものではありません。エージェントが設定を明示的に拒否した場合は、プロンプトを送らずに Turn を終了します。異なる値が報告されただけでは、Turn を失敗扱いにしたり再試行したりしません。
- **Turn ごとに新しい ACP プロセスを起動します。** エージェントが再開に対応している場合は、保存したセッションをそのまま読み込みます。未対応の場合は新しいセッションを開始します。Shellboy の履歴を再送したり、読み込みに失敗したときに黙って新しいセッションを開始したりしません。
- **エージェントに引き継がせない環境変数を指定できます。** ハンドラーのコマンドで `--` より前に `--unset-env NAME` を指定します。複数指定できます。たとえば、エージェント自身のログインを使いたい場合に、継承した API キーを除外できます。このオプションはログインを行わず、実際に使われる認証情報も確認しません。

### エージェント連携の修正

- [#71](https://github.com/tya5/shellboy-services/issues/71): エージェントがその Turn について報告したトークン数を記録します。報告されたゼロはゼロのまま、未報告の値は不明のまま扱います。
- [#72](https://github.com/tya5/shellboy-services/issues/72): エージェントが認証状態の取得に対応し、表示用ラベルを返した場合に、`shellboy connection test` に表示します。このラベルは接続確認時の表示情報であり、後続の Turn の認証情報や課金を証明するものではありません。
- [#74](https://github.com/tya5/shellboy-services/issues/74): 対象の試行のプロンプトに対する最終応答でエージェントが報告したモデルと推論の強度を、要求した設定とは別に記録します。未報告の値は不明のままです。
- [#75](https://github.com/tya5/shellboy-services/issues/75): 開発時の組み合わせを Core のネイティブ IPC 109 に更新しました。このリリースでは IPC 110 に切り替えます。
- [#76](https://github.com/tya5/shellboy-services/issues/76): 以前に外部エージェントを使った Thread で新しいセッションを開始すると、回答の後に Core の履歴へ通知を残します。通常の初回利用では通知しません。保存済みセッションの読み込みに失敗した場合は、Turn の失敗理由を表示し、新しいセッションに切り替えません。

### Core の組み合わせと検証

Core CLI 契約: 1。必要な Core の最小バージョンは v0.26.0 です。組み合わせる Core v0.26.0 のタグはコミット `69268576064aa9c2630c3e673395a0e26496b9c9`（ネイティブ IPC 110）を指します。

リリース検証は未実施です。リリース時には、ロックファイルで固定した依存関係から `THIRD-PARTY-NOTICES.html` を生成します。各バイナリおよびレシピのアーカイブに `LICENSE` とこの通知文書が含まれることを確認してから `SHA256SUMS` を作成します。展開前にアーカイブを `SHA256SUMS` で照合してください。

**Full Changelog**: https://github.com/tya5/shellboy-services/compare/v0.7.0...v0.8.0
