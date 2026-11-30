# Shellboy in Zed / Zed で Shellboy を使う

Zed can start a new Shellboy Thread at the open project's directory. Text
prompts run through the existing local Shellboy owner. Zed shows streamed
answers, shell tool cards, and the shell output it receives. Stop interrupts
that prompt's exact Turn, not the Run; an execution may continue in Shellboy.
The Thread and its saved History remain after the editor closes.

Zed からプロジェクトのディレクトリを指定して新しい Shellboy Thread を作成
できます。既存のローカルオーナーでテキストの依頼を処理し、回答とシェルの
出力を表示します。停止ボタンは対象の Turn を中断します。Run は停止せず、
シェルが実行を続ける場合があります。Zed を閉じても Thread と履歴は残ります。

## Configure / 設定

Build `shellboy-acp` from this repository with
`cargo build --locked --bin shellboy-acp`. Use a running Core v0.19.0 owner
(IPC 61), or start the intended one explicitly:

```sh
/absolute/path/to/shellboy serve --data-dir /absolute/path/to/owner
```

In Zed's settings, merge this entry into `agent_servers`. Use absolute paths;
Zed's non-interactive launcher may not see your terminal's `PATH`.

Core v0.19.0 (IPC 61) のオーナーを先に起動してください。Zed の設定の
`agent_servers` に次の項目を追加し、実際の絶対パスに置き換えてください。

```json
{
  "agent_servers": {
    "Shellboy": {
      "type": "custom",
      "command": "/absolute/path/to/shellboy-acp",
      "args": ["--shellboy", "/absolute/path/to/shellboy", "--data-dir", "/absolute/path/to/owner"]
    }
  }
}
```

Open a local project, choose **Shellboy** as the external agent, and start a
new conversation. Save editor buffers before asking; the owner works with the
filesystem, not live editor buffers. If the owner is unavailable, start it
explicitly rather than switching data directories. The bridge does not start
or stop the owner. It does not add a command approval layer or expose editor
terminals to the owner. This slice does not attach to existing Threads, replay
history, forward MCP servers, accept attachments, or stream after the prompt.

ローカルプロジェクトで外部エージェントの **Shellboy** を選び、新しい会話を
開始します。オーナーが扱うのはディスク上のファイルなので、先に保存して
ください。この版は既存 Thread への接続、履歴の再生、MCP 転送、添付、依頼後の
継続表示には対応していません。

## Verify / 検証

```sh
python3 -B tests/acp-client.py /absolute/path/to/shellboy target/debug/shellboy-acp
```

On 2026-11-30 UTC the scripted ACP client passed on macOS arm64 with Core
v0.19.0, a disposable owner, and a loopback fake model. The client gates the
saved answer on receipt of live text, observes shell output before cancelling,
and reads the same Thread's saved History. It does not launch Zed.

For interactive verification, record Zed and OS versions. In a disposable
project and owner, ask for a short answer, then ask for a harmless command
that prints a marker and stays active long enough to press Stop. Verify the
shell card and output, then run `shellboy --data-dir DIR history window
--thread SESSION_ID --before 32 --after 0`. Use Zed's `dev: open acp logs`
command to get the session ID and exchange. Review and redact the log before
sharing it; it may contain prompt text, shell output, and local paths.

2026-11-30 UTC に macOS arm64、Core v0.19.0、一時オーナー、ループバックの
模擬モデルでクライアントテストが成功しました。Zed の GUI は未検証です。
GUI の確認ではバージョンと OS を記録し、短い回答とシェル出力を表示して停止を
押し、同じ Thread の履歴を確認します。`dev: open acp logs` のログは共有前に
本文、出力、ローカルパスなどを確認して必要な箇所を伏せてください。
