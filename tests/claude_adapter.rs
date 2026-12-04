#![cfg(unix)]

use std::{path::Path, process::Stdio, time::Duration};
use tokio::{io::AsyncWriteExt, process::Command};

const PROMPT: &[u8] = b"success\nsecond line\n\n";
const ANSWER: &[u8] = b"\xe6\xa8\xa1\xe6\x93\xac answer";
const SESSION: &str = "74c1d539-5e0e-4281-94f3-d9dd3a90cc2a";

fn adapter(vendor: &Path) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_shellboy-claude-adapter"));
    cmd.arg("--claude")
        .arg(vendor)
        .env("ANTHROPIC_API_KEY", "synthetic-test-value")
        .env("CLAUDE_CODE_OAUTH_TOKEN", "synthetic-test-value")
        .env("SHELLBOY_THREAD_ID", "scoped-fixture")
        .kill_on_drop(true);
    cmd
}

fn vendor() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/claude-filter-standin.sh")
}

async fn run(input: &[u8], version: &str, session: &str) -> std::process::Output {
    let root = tempfile::tempdir().unwrap();
    run_in(root.path(), input, version, session, false).await
}

async fn run_in(
    root: &Path,
    input: &[u8],
    version: &str,
    session: &str,
    resume: bool,
) -> std::process::Output {
    tokio::time::timeout(Duration::from_secs(10), async {
        let mut cmd = adapter(&vendor());
        cmd.current_dir(root)
            .args([
                "run",
                "--version",
                version,
                "--thread",
                "scoped-fixture",
                "--turn",
                "turn",
                "--model",
                "sonnet",
                "--session",
                session,
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if resume {
            cmd.arg("--resume");
        }
        let mut child = cmd.spawn().unwrap();
        let mut stdin = child.stdin.take().unwrap();
        if let Err(error) = stdin.write_all(input).await {
            assert_eq!(error.kind(), std::io::ErrorKind::BrokenPipe);
        }
        drop(stdin);
        child.wait_with_output().await.unwrap()
    })
    .await
    .expect("stand-in adapter did not exit within the fixture watchdog")
}

#[tokio::test]
async fn capabilities_do_not_launch_vendor() {
    let absent = tempfile::tempdir().unwrap().path().join("not-installed");
    let output = tokio::time::timeout(
        Duration::from_secs(10),
        adapter(&absent).arg("capabilities").output(),
    )
    .await
    .unwrap()
    .unwrap();
    assert!(output.status.success());
    assert_eq!(output.stdout, b"v=1\nresume\n");
    assert!(output.stderr.is_empty());
}

#[tokio::test]
async fn exact_success_is_the_only_answer_and_credentials_do_not_reach_vendor() {
    let output = run(PROMPT, "1", SESSION).await;
    assert!(output.status.success(), "{:?}", output);
    assert_eq!(output.stdout, ANSWER);
    assert!(output.stderr.is_empty());
}

#[tokio::test]
async fn unsuccessful_or_invalid_vendor_output_never_becomes_an_answer() {
    for input in ["failure", "oversized", "invalid-utf8"] {
        let output = run(input.as_bytes(), "1", SESSION).await;
        assert!(!output.status.success(), "{input}");
        assert!(output.stdout.is_empty(), "{input}");
    }
}

#[tokio::test]
async fn invalid_host_invocations_do_not_emit_an_answer() {
    for (input, version, session) in [
        (PROMPT, "2", SESSION),
        (PROMPT, "1", "invalid"),
        (&[0xff][..], "1", SESSION),
        (&vec![b'x'; 1024 * 1024 + 1], "1", SESSION),
    ] {
        let root = tempfile::tempdir().unwrap();
        let output = run_in(root.path(), input, version, session, false).await;
        assert!(!root.path().join("invocations").exists());
        assert_eq!(output.status.code(), Some(1));
        assert!(output.stdout.is_empty());
    }
}

#[tokio::test]
async fn replacement_adapter_resumes_the_same_vendor_session_without_fallback() {
    let root = tempfile::tempdir().unwrap();
    let first = run_in(root.path(), PROMPT, "1", SESSION, false).await;
    assert!(first.status.success());
    let next = run_in(root.path(), PROMPT, "1", SESSION, true).await;
    assert!(next.status.success());
    assert_eq!(next.stdout, ANSWER);
    let missing = "00000000-0000-4000-8000-000000000000";
    let refused = run_in(root.path(), PROMPT, "1", missing, true).await;
    assert!(!refused.status.success());
    assert!(refused.stdout.is_empty());
    assert_eq!(
        std::fs::read_to_string(root.path().join("invocations")).unwrap(),
        format!("--session-id {SESSION}\n--resume {SESSION}\n--resume {missing}\n")
    );
}
