use serde_json::json;
use std::{
    fs,
    path::PathBuf,
    process::{Command, Output, Stdio},
    thread,
    time::{Duration, Instant},
};

fn run_bridge(config: &PathBuf, args: &[&str], secret_log: &PathBuf) -> std::process::Output {
    let capture = tempfile::tempdir().unwrap();
    let stdout = capture.path().join("stdout");
    let stderr = capture.path().join("stderr");
    let mut child = Command::new(env!("CARGO_BIN_EXE_shellboy-mcp"))
        .arg("--config")
        .arg(config)
        .args(args)
        .env("FAKE_MCP_SECRET", "top-secret-test-value")
        .env("FAKE_MCP_AUDIT", secret_log)
        .env("NOT_ALLOWED", "must-not-leak")
        .stdin(Stdio::null())
        .stdout(fs::File::create(&stdout).unwrap())
        .stderr(fs::File::create(&stderr).unwrap())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(60);
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(10)),
            result => {
                let _ = child.kill();
                let _ = child.wait();
                panic!(
                    "MCP CLI did not complete: {result:?}; stderr: {}",
                    fs::read_to_string(&stderr).unwrap_or_default()
                );
            }
        }
    };
    Output {
        status,
        stdout: fs::read(stdout).unwrap(),
        stderr: fs::read(stderr).unwrap(),
    }
}

#[test]
fn stdio_commands_are_one_shot_pinned_and_receive_only_allowlisted_environment() {
    let root = tempfile::tempdir().unwrap();
    let server = root.path().join("fake-mcp.py");
    let launches = root.path().join("launches");
    let requested_protocol = root.path().join("requested-protocol");
    let audit = root.path().join("audit");
    let script = format!(
        r#"import json, os, sys
with open({launches:?}, 'a') as f: f.write('start\n')
with open(os.environ['FAKE_MCP_AUDIT'], 'w') as f:
 f.write(os.environ.get('FAKE_MCP_SECRET', '') + '|' + str(os.environ.get('NOT_ALLOWED')))
for line in sys.stdin:
 msg = json.loads(line)
 method = msg.get('method')
 if 'id' not in msg: continue
 if method == 'initialize':
  with open({requested_protocol:?}, 'w') as f: f.write(msg['params']['protocolVersion'])
  result = {{'protocolVersion':'2024-11-05','capabilities':{{}},'serverInfo':{{'name':'fake','version':'1'}}}}
 elif method == 'tools/list': result = {{'tools':[{{'name':'sum','description':' Add   two numbers\n safely ','inputSchema':{{'type':'object','properties':{{'a':{{'type':'number'}},'b':{{'type':'number'}}}},'required':['a','b']}}}}]}}
 elif method == 'tools/call': result = {{'content':[{{'type':'text','text':json.dumps(msg['params']['arguments'])}}]}}
 else: result = {{}}
 print(json.dumps({{'jsonrpc':'2.0','id':msg['id'],'result':result}}), flush=True)
"#
    );
    fs::write(&server, &script).unwrap();
    let config = root.path().join("mcp.json");
    fs::write(
        &config,
        serde_json::to_vec(&json!({"servers":[{
            "name":"fake", "version":"1.2.3", "command":["python3", server.to_string_lossy()],
            "env_allow":["FAKE_MCP_SECRET", "FAKE_MCP_AUDIT"]
        }]}))
        .unwrap(),
    )
    .unwrap();

    let listed = run_bridge(&config, &["list-servers"], &audit);
    assert!(
        listed.status.success(),
        "{}",
        String::from_utf8_lossy(&listed.stderr)
    );
    assert!(String::from_utf8_lossy(&listed.stdout).contains("fake\t1.2.3"));
    assert!(!launches.exists(), "list-servers does not launch a server");

    let tools = run_bridge(&config, &["list-tools", "fake"], &audit);
    assert!(
        tools.status.success(),
        "{}",
        String::from_utf8_lossy(&tools.stderr)
    );
    assert!(String::from_utf8_lossy(&tools.stdout).contains("sum\tAdd two numbers safely"));
    let schema = run_bridge(&config, &["schema", "fake", "sum"], &audit);
    assert!(
        schema.status.success(),
        "{}",
        String::from_utf8_lossy(&schema.stderr)
    );
    assert!(String::from_utf8_lossy(&schema.stdout).contains("required"));
    let call = run_bridge(
        &config,
        &["call", "fake", "sum", r#"{"a":2,"b":3}"#],
        &audit,
    );
    assert!(
        call.status.success(),
        "stdout={}\nstderr={}",
        String::from_utf8_lossy(&call.stdout),
        String::from_utf8_lossy(&call.stderr)
    );
    assert!(String::from_utf8_lossy(&call.stdout).contains(r#"\"a\": 2"#));

    let audit_text = fs::read_to_string(audit).unwrap();
    assert_eq!(audit_text, "top-secret-test-value|None");
    let stderr = String::from_utf8_lossy(&call.stderr);
    assert!(
        stderr.contains(r#"["python3","#),
        "exact argv printed: {stderr}"
    );
    assert!(!stderr.contains("top-secret-test-value"));
    assert_eq!(
        fs::read_to_string(launches).unwrap().lines().count(),
        3,
        "one fresh process for each server operation"
    );
    assert_eq!(
        fs::read_to_string(requested_protocol).unwrap(),
        "2025-11-25",
        "prefer the current protocol while accepting an older server fallback"
    );
    fs::write(&server, script.replace("2024-11-05", "2026-01-01")).unwrap();
    let refused = run_bridge(&config, &["list-tools", "fake"], &root.path().join("audit"));
    assert!(!refused.status.success());
    assert!(refused.stdout.is_empty());
    let error = String::from_utf8_lossy(&refused.stderr);
    for expected in [
        "mcp_unsupported_protocol_version",
        "2025-11-25",
        "2026-01-01",
    ] {
        assert!(error.contains(expected), "{error}");
    }
}

#[test]
fn rejects_latest_pins_and_status_does_not_expose_secret_values() {
    let root = tempfile::tempdir().unwrap();
    let config = root.path().join("mcp.json");
    fs::write(
        &config,
        r#"{"servers":[{"name":"bad","version":"latest","command":["server"]}]}"#,
    )
    .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_shellboy-mcp"))
        .arg("--config")
        .arg(&config)
        .arg("status")
        .env("FAKE_SECRET", "secret-value")
        .output()
        .unwrap();
    assert!(!output.status.success(), "latest is not a version pin");
    assert!(!String::from_utf8_lossy(&output.stderr).contains("secret-value"));

    fs::write(
        &config,
        r#"{"servers":[{"name":"safe","version":"1.2.3","command":["server"],"env_allow":["FAKE_SECRET"]}]}"#,
    ).unwrap();
    let status = Command::new(env!("CARGO_BIN_EXE_shellboy-mcp"))
        .arg("--config")
        .arg(&config)
        .arg("status")
        .env("FAKE_SECRET", "secret-value")
        .output()
        .unwrap();
    assert!(status.status.success());
    assert!(String::from_utf8_lossy(&status.stdout).contains("configured"));
    assert!(!String::from_utf8_lossy(&status.stdout).contains("secret-value"));
}

#[test]
fn http_negotiation_uses_the_fallback_header_and_refuses_unsupported_selection() {
    let output = Command::new("python3")
        .arg("-B")
        .arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/mcp-http-negotiation.py"
        ))
        .arg(env!("CARGO_BIN_EXE_shellboy-mcp"))
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn stdio_server_requests_do_not_complete_the_tool() {
    let root = tempfile::tempdir().unwrap();
    let server = root.path().join("ping.py");
    fs::write(&server, r#"import json, sys

def send(**frame):
 print(json.dumps(dict(jsonrpc='2.0', **frame)), flush=True)

for line in sys.stdin:
 msg = json.loads(line)
 if msg.get('method') == 'initialize':
  send(id=msg['id'], result={'protocolVersion':'2025-11-25','capabilities':{},'serverInfo':{'name':'fake','version':'1'}})
 if msg.get('method') == 'tools/call':
  if msg['params']['name'] == 'missing':
   send(id=msg['id'])
   continue
  if msg['params']['name'] == 'null_result':
   send(id=msg['id'], result=None)
   continue
  send(id=msg['id'], method='ping')
  pong = json.loads(sys.stdin.readline())
  assert pong == {'jsonrpc':'2.0','id':msg['id'],'result':{}}
  send(method='notifications/message')
  send(id='unsupported', method='roots/list')
  refusal = json.loads(sys.stdin.readline())
  assert refusal['id'] == 'unsupported' and refusal['error']['code'] == -32601
  send(id=9001, method='ping')
  assert json.loads(sys.stdin.readline()) == {'jsonrpc':'2.0','id':9001,'result':{}}
  send(id=msg['id'], result={'content':[{'type':'text','text':'tool complete'}]})
"#).unwrap();
    let config = root.path().join("mcp.json");
    fs::write(
        &config,
        json!({"servers":[{"name":"fake","version":"1","command":["python3",server]}]}).to_string(),
    )
    .unwrap();
    let output = run_bridge(
        &config,
        &["call", "fake", "sample", "{}"],
        &root.path().join("audit"),
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let result: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(
        result,
        json!({"content":[{"type":"text","text":"tool complete"}]})
    );
    let null = run_bridge(
        &config,
        &["call", "fake", "null_result", "{}"],
        &root.path().join("audit"),
    );
    assert!(null.status.success());
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&null.stdout).unwrap(),
        serde_json::Value::Null
    );
    let missing = run_bridge(
        &config,
        &["call", "fake", "missing", "{}"],
        &root.path().join("audit"),
    );
    assert!(!missing.status.success());
    assert!(!String::from_utf8_lossy(&missing.stderr).trim().is_empty());
}
