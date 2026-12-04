#![cfg(unix)]
use std::{path::Path, process::Stdio, time::Duration};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

async fn initialize_error(root: &Path, case: &str) -> String {
    let fixture =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/acp/version-check-core");
    let mut acp = tokio::process::Command::new(env!("CARGO_BIN_EXE_shellboy-acp"))
        .arg("--data-dir")
        .arg(root.join(case))
        .arg("--shellboy")
        .arg(fixture)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut stdin = acp.stdin.take().unwrap();
    stdin.write_all(b"{\"jsonrpc\":\"2.0\",\"id\":7,\"method\":\"initialize\",\"params\":{\"protocolVersion\":1}}\n").await.unwrap();
    let mut line = String::new();
    BufReader::new(acp.stdout.take().unwrap())
        .read_line(&mut line)
        .await
        .unwrap();
    let reply: serde_json::Value = serde_json::from_str(&line).unwrap();
    assert_eq!(reply["id"], 7);
    drop(stdin);
    assert!(acp.wait().await.unwrap().success());
    reply["error"]["message"].as_str().unwrap().into()
}

#[tokio::test]
async fn initialize_reports_the_matching_build_not_a_restart_on_version_skew() {
    tokio::time::timeout(Duration::from_secs(10), async {
        let root = tempfile::tempdir().unwrap();
        let refusal = initialize_error(root.path(), "refused").await;
        assert_eq!(
            refusal,
            "Wire versions: CLI 91, owner 92 Matching-build remedy: choose 92 or 91"
        );
        let protocol: u64 = include_str!("../.github/acp-core-protocol.txt")
            .trim()
            .parse()
            .unwrap();
        let skew = initialize_error(root.path(), "skew").await;
        assert!(
            skew.contains(&protocol.to_string())
                && skew.contains(&(protocol + 1).to_string())
                && skew.contains("build"),
            "{skew}"
        );
        assert!(!skew.contains("shellboy serve"), "{skew}");
        assert!(
            initialize_error(root.path(), "absent")
                .await
                .contains("shellboy serve")
        );
        assert!(
            !initialize_error(root.path(), "other")
                .await
                .contains("shellboy serve")
        );
    })
    .await
    .unwrap();
}
