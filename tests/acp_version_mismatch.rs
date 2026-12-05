#![cfg(unix)]
use std::{path::Path, process::Stdio, time::Duration};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

const REFUSAL: &str = "fixture-refusal-marker";
const REMEDY: &str = "fixture-remedy-marker";

fn start_acp(root: &Path, case: &str, thread: &str) -> tokio::process::Child {
    let fixture =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/acp/version-check-core");
    tokio::process::Command::new(env!("CARGO_BIN_EXE_shellboy-acp"))
        .arg("--data-dir")
        .arg(root.join(case))
        .arg("--shellboy")
        .arg(fixture)
        .env("FIXTURE_THREAD_ID", thread)
        .env("FIXTURE_REFUSAL", REFUSAL)
        .env("FIXTURE_REMEDY", REMEDY)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap()
}

async fn initialize_error(root: &Path, case: &str) -> String {
    let mut acp = start_acp(root, case, "");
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

fn required_contract() -> u64 {
    include_str!("../.github/acp-core-cli-contract.txt")
        .trim()
        .parse()
        .unwrap()
}

#[tokio::test]
async fn initialize_reports_the_matching_build_not_a_restart_on_version_skew() {
    tokio::time::timeout(Duration::from_secs(10), async {
        let root = tempfile::tempdir().unwrap();
        let refusal = initialize_error(root.path(), "refused").await;
        assert!(
            refusal.contains(REFUSAL) && refusal.contains(REMEDY),
            "{refusal}"
        );
        let skew = initialize_error(root.path(), "skew").await;
        assert_contract_numbers(&skew);
        assert!(!skew.contains("shellboy serve"), "{skew}");
        assert!(
            initialize_error(root.path(), "old")
                .await
                .contains("invalid_argument")
        );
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

#[tokio::test]
async fn registration_refusal_reaches_the_owning_editor() {
    registration_refusal("layer", |title| {
        assert!(title.contains(REFUSAL) && title.contains(REMEDY))
    })
    .await;
}

#[tokio::test]
async fn contract_refusal_after_preflight_reaches_the_owning_editor() {
    registration_refusal("layer-skew", assert_contract_numbers).await;
}

fn assert_contract_numbers(message: &str) {
    let numbers: Vec<u64> = message
        .split(|c: char| !c.is_ascii_digit())
        .filter_map(|n| n.parse().ok())
        .collect();
    assert!(
        numbers.contains(&required_contract()) && numbers.contains(&(required_contract() + 1)),
        "{message}"
    );
}

async fn registration_refusal(case: &str, check_title: impl FnOnce(&str)) {
    tokio::time::timeout(Duration::from_secs(10), async {
        let root = tempfile::tempdir().unwrap();
        let hex = format!("{:032x}", rand::random::<u128>());
        let thread = format!("{}-{}-{}-{}-{}", &hex[..8], &hex[8..12], &hex[12..16], &hex[16..20], &hex[20..]);
        let mut acp = start_acp(root.path(), case, &thread);
        let mut input = acp.stdin.take().unwrap();
        let mut replies = BufReader::new(acp.stdout.take().unwrap()).lines();
        use serde_json::{Value, json};
        let mut notice = None;
        for request in [
            json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":1,"clientCapabilities":{"terminal":true,"session":{"notices":{}}}}}),
            json!({"jsonrpc":"2.0","id":2,"method":"session/new","params":{"cwd":root.path(),"mcpServers":[]}}),
        ] {
            input.write_all(format!("{request}\n").as_bytes()).await.unwrap();
            loop {
                let frame: Value = serde_json::from_str(&replies.next_line().await.unwrap().unwrap()).unwrap();
                if frame["id"] == request["id"] {
                    assert!(frame.get("result").is_some(), "{frame}");
                    break;
                }
                if let Some(title) = session_notice(&frame, &thread) { notice = Some(title.to_owned()); }
            }
        }
        let title = loop {
            if let Some(title) = notice { break title; }
            let frame: Value = serde_json::from_str(&replies.next_line().await.unwrap().unwrap()).unwrap();
            notice = session_notice(&frame, &thread).map(str::to_owned);
        };
        check_title(&title);
        drop(input);
        assert!(acp.wait().await.unwrap().success());
    }).await.unwrap();
}

#[tokio::test]
async fn attachment_prompt_uses_one_cli_send_and_preserves_owner_refusal() {
    use serde_json::{Value, json};

    tokio::time::timeout(Duration::from_secs(10), async {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("attachments");
        std::fs::create_dir(&dir).unwrap();
        let hex = format!("{:032x}", rand::random::<u128>());
        let thread = format!("{}-{}-{}-{}-{}", &hex[..8], &hex[8..12], &hex[12..16], &hex[16..20], &hex[20..]);
        let mut acp = start_acp(root.path(), "attachments", &thread);
        let mut input = acp.stdin.take().unwrap();
        let mut replies = BufReader::new(acp.stdout.take().unwrap()).lines();
        let text = "Exact prompt\n\0after NUL";
        let image = "iVBORw0KGgo=";
        let blob = "AAEC/w==";
        for (id, method, params) in [
            (1, "initialize", json!({"protocolVersion":1,"clientInfo":{"name":"Zed Fixture"}})),
            (2, "session/new", json!({"cwd":root.path(),"mcpServers":[]})),
            (3, "session/prompt", json!({"sessionId":thread,"prompt":[
                {"type":"text","text":text},
                {"type":"image","mimeType":"image/png","data":image},
                {"type":"resource","resource":{"uri":"file:///does-not-exist.bin","blob":blob}},
            ]})),
        ] {
            let request = json!({"jsonrpc":"2.0","id":id,"method":method,"params":params});
            input.write_all(format!("{request}\n").as_bytes()).await.unwrap();
            loop {
                let reply: Value = serde_json::from_str(&replies.next_line().await.unwrap().unwrap()).unwrap();
                if reply["id"] != id {
                    continue;
                }
                if id == 3 {
                    assert_eq!(reply["error"]["data"], json!({"code":"input_limit","message":"Mock owner refused attachment batch","details":{"limit_bytes":1}}));
                } else {
                    assert!(reply.get("result").is_some(), "{reply}");
                }
                break;
            }
        }
        drop(input);
        assert!(acp.wait().await.unwrap().success());
        let sends = std::fs::read_to_string(dir.join("sends")).unwrap();
        let sends: Vec<Vec<_>> = sends.lines().map(|line| line.split('\t').collect()).collect();
        assert_eq!(sends, [vec![thread.as_str(), "Zed Fixture", "--stdin-json"]]);
        let received: Value = serde_json::from_slice(&std::fs::read(dir.join("send-stdin")).unwrap()).unwrap();
        assert_eq!(received, json!({"text":text,"attachments":[
            {"name":"image","media_type":"image/png","data":image},
            {"name":"resource.bin","media_type":"application/octet-stream","data":blob},
        ]}));
    }).await.unwrap();
}

fn session_notice<'a>(frame: &'a serde_json::Value, thread: &str) -> Option<&'a str> {
    let params = &frame["params"];
    let update = &params["update"];
    if frame["method"] == "session/update"
        && params["sessionId"] == thread
        && update["sessionUpdate"] == "notice"
    {
        return update["title"].as_str();
    }
    None
}
