# Shellboy Services next release (draft)

## English

| Change | Core requirement | Verification |
| --- | --- | --- |
| **Pending landing:** On opening an ACP session with an editor channel, the bridge registers its editor guidance as a Thread component layer. Close and orderly disconnect retire only that session's registration, including after owner restart, and report unconfirmed registration or failed retirement as errors. A missing or unusable channel does not register a layer ([#40], [Core #531]). | Core v0.22.0, with the public `shellboy layer` CLI. | The local scripted macOS fixture passed against the published Core binary at Services `288a860` ([evidence][local fixture]). The [hosted rerun][hosted rerun] passed Linux/Windows pairing and macOS Rust tests for the same SHA only. Neither result qualifies the revised candidate or real Zed. |

## 日本語

| 変更 | Core の要件 | 検証 |
| --- | --- | --- |
| **main への反映待ち:** エディターチャネル付きの ACP セッションを開くと、エディター向けの案内を Thread のコンポーネント層として登録します。Close または正常な切断時は、オーナー再起動後でも、そのセッションの登録だけを削除し、登録を確認できなかった場合や削除に失敗した場合はエラーを返します。利用可能なチャネルがない場合は登録しません（[#40]、[Core #531]）。 | 公開 CLI の `shellboy layer` を含む Core v0.22.0。 | Services `288a860` のローカル macOS スクリプト試験は公開済み Core バイナリで通過しました（[記録][local fixture]）。[ホスト CI の再実行][hosted rerun] でも同じ SHA の Linux・Windows の組み合わせ試験と macOS の Rust 試験が通過しました。どちらも改訂後の候補や実際の Zed を検証したものではありません。 |

[#40]: https://github.com/tya5/shellboy-services/issues/40
[Core #531]: https://github.com/tya5/shellboy/issues/531
[local fixture]: https://github.com/tya5/shellboy-services/issues/40#issuecomment-7362672075
[hosted rerun]: https://github.com/tya5/shellboy-services/actions/runs/46997737727/attempts/2
