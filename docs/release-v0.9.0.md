# Shellboy Services v0.9.0

## English

Changes since Services v0.8.0.

- **Ask a Thread on another owner** ([#80](https://github.com/tya5/shellboy-services/issues/80)). A manually configured, one-way route lets you ask a local recipient such as `mini`. The request appears as a normal ask in the designated remote Thread, and its answer settles your original ask. The reply does not grant permission to start asks in the reverse direction. If the relay retries after a lost acknowledgement, it reuses the same exchange instead of creating another ask. No team directory is required.
- **Update Core and Services together for ACP** ([#81](https://github.com/tya5/shellboy-services/issues/81)). This Services build speaks native IPC 111. Do not pair it with an IPC 110 owner.

### Core pairing and verification

Core CLI contract: 1. Minimum Core release: v0.27.0. Release pairing: Core v0.27.0 (tag commit `c109aba0f3f29c0955b5873ee21f0b65ae7e672f`, native IPC 111).

The release workflow generates `THIRD-PARTY-NOTICES.html` from the locked dependency graph and packages it with `LICENSE` in every binary archive and the recipes archive. Before writing `SHA256SUMS`, the workflow verifies that the notice in each archive matches the generated file. Verify the archives against `SHA256SUMS` before unpacking them. Release artifact verification is pending.

## 日本語

Services v0.8.0 からの変更点です。

- **別のオーナーのスレッドに依頼できます**（[#80](https://github.com/tya5/shellboy-services/issues/80)）。片方向の経路を手動で設定すると、`mini` などのローカルの宛先に依頼を送れます。接続先で指定されたスレッドには通常の依頼として届き、その返答で元の依頼が完了します。返答できることは、逆方向に新規依頼を送れることを意味しません。受領確認が届かず中継が再試行しても、同じやり取りを再利用するため依頼は重複しません。チームディレクトリは不要です。
- **ACP を使う場合は Core と Services を一緒に更新してください**（[#81](https://github.com/tya5/shellboy-services/issues/81)）。この Services ビルドはネイティブ IPC 111 を使用します。IPC 110 のオーナーとは組み合わせないでください。

### Core の組み合わせと検証

Core CLI 契約: 1。必要な Core の最小バージョンは v0.27.0 です。組み合わせる Core v0.27.0 のタグはコミット `c109aba0f3f29c0955b5873ee21f0b65ae7e672f`（ネイティブ IPC 111）を指します。

リリース時には、ロックファイルで固定した依存関係から `THIRD-PARTY-NOTICES.html` を生成し、すべてのバイナリアーカイブとレシピアーカイブに `LICENSE` とともに収録します。各アーカイブの通知文書が生成したファイルと一致することを確認してから、`SHA256SUMS` を作成します。展開前にアーカイブを `SHA256SUMS` で照合してください。リリース成果物の検証は未実施です。

**Full Changelog**: https://github.com/tya5/shellboy-services/compare/v0.8.0...v0.9.0
