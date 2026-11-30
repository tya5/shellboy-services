//! Run with SHELLBOY_TEST_CORE set to an absolute path to a compatible Core CLI.
use http_body_util::{BodyExt, Full};
use hyper::{Request, Response, body::Incoming, server::conn::http1, service::service_fn};
use hyper_util::rt::TokioIo;
use serde_json::{Value, json};
use std::{
    env, fs,
    io::{BufRead, BufReader, Write},
    path::{Path, PathBuf},
    process::{Child, Command, Output, Stdio},
    time::{Duration, Instant},
};
use tokio::net::TcpListener;

const TEAM: &str = env!("CARGO_BIN_EXE_shellboy-team");

#[test]
fn help_describes_each_route_without_config() {
    for args in [&[][..], &["--help"][..], &["-h"][..]] {
        let output = Command::new(TEAM).args(args).output().unwrap();
        assert!(output.status.success(), "{output:?}");
        assert!(output.stderr.is_empty(), "{output:?}");
        let text = String::from_utf8(output.stdout).unwrap();
        for line in [
            "report CONFIG           Sender: transport argv",
            "receive-health CONFIG   Receiver: admin thread",
            "bridge CONFIG           Sender: bridge-* recipient",
            "receive-ask CONFIG      Receiver: destination thread",
        ] {
            assert!(text.contains(line), "{text}");
        }
    }
    let missing = Command::new(TEAM).arg("report").output().unwrap();
    assert!(!missing.status.success(), "{missing:?}");
    assert!(String::from_utf8_lossy(&missing.stderr).contains("missing route config"));
}

async fn model(
    request: Request<Incoming>,
    cli: String,
    wait: String,
) -> Response<Full<bytes::Bytes>> {
    let content = request.into_body().collect().await.unwrap().to_bytes();
    let value: Value = serde_json::from_slice(&content).unwrap();
    let latest = value["input"]
        .as_array()
        .unwrap()
        .iter()
        .rev()
        .find(|v| v["role"] == "user" || v["type"] == "function_call_output")
        .unwrap_or(&Value::Null);
    let incoming = latest.to_string();
    let item = if latest["role"] == "user"
        && (incoming.contains("ask_fixture_1") || incoming.contains("ask_fixture_2"))
    {
        let text = if incoming.contains("ask_fixture_1") {
            "remote_fixture_one"
        } else {
            "remote_fixture_two"
        };
        json!({"type":"function_call", "name":"shell", "call_id":text,
            "arguments":json!({"command":format!("{cli} message ask --to bridge-b --text {text}")}).to_string()})
    } else if latest["role"] == "user" && incoming.contains("remote_fixture_") {
        json!({"type":"function_call", "name":"shell", "call_id":if incoming.contains("remote_fixture_one") { "wait_first" } else { "wait_second" },
            "arguments":json!({"command":wait}).to_string()})
    } else {
        json!({"type":"message", "role":"assistant", "id":"fixture_message", "status":"completed",
               "content":[{"type":"output_text", "text":"Fixture complete"}]})
    };
    let events = [
        json!({"type":"response.output_item.done", "output_index":0, "item":item}),
        json!({"type":"response.completed", "response":{"id":"fixture", "output":[item], "status":"completed"}}),
    ];
    let body: String = events
        .iter()
        .map(|v| format!("event: {}\ndata: {v}\n\n", v["type"].as_str().unwrap()))
        .collect();
    Response::builder()
        .header("content-type", "text/event-stream")
        .body(Full::new(body.into()))
        .unwrap()
}

struct Owner<'a> {
    bin: &'a Path,
    root: PathBuf,
    data: PathBuf,
    path: &'a std::ffi::OsStr,
    child: Option<Child>,
}

impl<'a> Owner<'a> {
    fn new(bin: &'a Path, path: &'a std::ffi::OsStr, root: PathBuf, port: u16) -> Self {
        fs::create_dir(&root).unwrap();
        fs::write(root.join("config.toml"), format!("default_connection='fixture'\ndefault_model='fixture'\n[connections.fixture]\nbase_url='http://127.0.0.1:{port}/v1'\n")).unwrap();
        let mut result = Self {
            bin,
            path,
            data: root.join("data"),
            root,
            child: None,
        };
        result.start();
        result
    }
    fn command(&self, bin: impl AsRef<std::ffi::OsStr>) -> Command {
        let mut cmd = Command::new(bin);
        cmd.env_clear()
            .env("PATH", self.path)
            .env("HOME", &self.root)
            .env("USERPROFILE", &self.root)
            .env("NO_PROXY", "127.0.0.1")
            .current_dir(&self.root);
        for key in ["SYSTEMROOT", "WINDIR", "COMSPEC", "TEMP", "TMP"] {
            if let Some(value) = env::var_os(key) {
                cmd.env(key, value);
            }
        }
        cmd
    }
    fn start(&mut self) {
        let mut child = self
            .command(self.bin)
            .args(["serve", "--data-dir"])
            .arg(&self.data)
            .arg("--config")
            .arg(self.root.join("config.toml"))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let stdout = child.stdout.take().unwrap();
        self.child = Some(child);
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            let mut line = String::new();
            let _ = reader.read_line(&mut line);
            let _ = tx.send(line);
            let _ = std::io::copy(&mut reader, &mut std::io::sink());
        });
        let line = rx
            .recv_timeout(Duration::from_secs(10))
            .expect("owner readiness");
        assert_eq!(
            serde_json::from_str::<Value>(&line).unwrap()["event"],
            "ready"
        );
    }
    fn cli(&self, args: &[&str]) -> Value {
        let p = self
            .command(self.bin)
            .arg("--data-dir")
            .arg(&self.data)
            .args(args)
            .output()
            .unwrap();
        assert!(
            p.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&p.stdout)
        );
        serde_json::from_slice::<Value>(&p.stdout).unwrap()["result"].clone()
    }
    fn stop(&mut self) {
        if self.child.is_none() {
            return;
        }
        let _ = self
            .command(self.bin)
            .arg("--data-dir")
            .arg(&self.data)
            .arg("shutdown")
            .output();
        let mut child = self.child.take().unwrap();
        let deadline = Instant::now() + Duration::from_secs(8);
        while child.try_wait().unwrap().is_none() {
            if Instant::now() >= deadline {
                let _ = child.kill();
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let _ = child.wait();
    }
    fn thread(&self) -> String {
        string(&self.cli(&["thread", "create"])["thread_id"])
    }
    fn config(&self, name: &str, mut fields: Value) -> String {
        fields["shellboy"] = json!(self.bin);
        fields["data_dir"] = json!(self.data);
        let p = self.root.join(name);
        fs::write(&p, fields.to_string()).unwrap();
        p.to_str().unwrap().into()
    }
    fn relay(&self, mode: &str, config: &str) -> Output {
        self.command(TEAM).args([mode, config]).output().unwrap()
    }
    fn message(&self, id: &str) -> Value {
        self.cli(&["message", "get", "--message", id])
    }
}

impl Drop for Owner<'_> {
    fn drop(&mut self) {
        self.stop();
    }
}
fn string(v: &Value) -> String {
    v.as_str().unwrap().into()
}
#[track_caller]
fn until<T>(mut f: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + Duration::from_secs(12);
    loop {
        if let Some(value) = f() {
            return value;
        }
        assert!(Instant::now() < deadline, "fixture condition not reached");
        std::thread::sleep(Duration::from_millis(40));
    }
}
fn check(output: Output) {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn render_directory(
    root: &Path,
    output: &str,
    owners: [(&Owner<'_>, &str); 2],
    edge: bool,
    alice_active: bool,
) -> PathBuf {
    let members = root.join("members.json");
    fs::write(
        &members,
        json!({"schema":1,"users":[
        {"id":"id-alice","userName":"alice","displayName":"Alice","active":alice_active},
        {"id":"id-bob","userName":"b","displayName":"Bob","active":true}],
        "groups":[{"id":"staff","members":[{"value":"id-alice"}]}]})
        .to_string(),
    )
    .unwrap();
    let mut policy = format!(
        "schema = 1\nteam = 'demo'\nrevision = {}\n",
        if edge && alice_active { 1 } else { 2 }
    );
    policy.push_str(
        "[relations.ask]\ntransport = 'restricted-ssh'\nrequest_bytes = 128\nanswer_bytes = 64\n",
    );
    for (name, (owner, thread)) in ["alice", "b"].into_iter().zip(owners) {
        policy.push_str(&format!("[owners.{name}]\nshellboy = {}\ndata_dir = {}\nthread = {thread:?}\nview = {}\nactivity = {}\n",
            json!(owner.bin), json!(owner.data), json!(root.join(name).join("view.json")), json!(root.join(name).join("activity.jsonl"))));
    }
    if edge {
        policy.push_str(&format!("[[tuples]]\nfrom = 'group:staff'\nto = 'member:b'\nrelation = 'ask'\n[[bindings]]\nfrom = 'alice'\nto = 'b'\nssh_config = {}\nssh_host = 'bob-example'\nstate_dir = {}\n",
            json!(root.join("ssh-config")), json!(root.join("state"))));
    }
    let policy_file = root.join("team.toml");
    fs::write(&policy_file, policy).unwrap();
    let output = root.join(output);
    check(
        Command::new(env!("CARGO_BIN_EXE_shellboy-directory"))
            .arg("render")
            .arg("--members")
            .arg(members)
            .arg("--policy")
            .arg(policy_file)
            .arg("--output")
            .arg(&output)
            .output()
            .unwrap(),
    );
    output
}

fn read_json(path: &Path) -> Value {
    serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
}

fn discovery(args: &[&str], view: &Path) -> Value {
    let output = Command::new(TEAM)
        .args(args)
        .args(["--json", "--view"])
        .arg(view)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    serde_json::from_slice(&output.stdout).unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires explicit SHELLBOY_TEST_CORE path to a compatible Core binary"]
async fn health_and_exact_reply_across_two_disposable_owners() {
    let bin = PathBuf::from(env::var_os("SHELLBOY_TEST_CORE").expect("set SHELLBOY_TEST_CORE"));
    assert!(bin.is_absolute() && bin.is_file());
    let path = env::join_paths(
        std::iter::once(bin.parent().unwrap().to_path_buf())
            .chain(env::split_paths(&env::var_os("PATH").unwrap_or_default())),
    )
    .unwrap();
    let fixture = tempfile::tempdir().unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let backing = fixture.path().join("release");
    let quote = |s: &str| {
        if cfg!(windows) {
            format!("'{}'", s.replace('\'', "''"))
        } else {
            format!("'{}'", s.replace('\'', "'\"'\"'"))
        }
    };
    let cli = format!(
        "{}{}",
        if cfg!(windows) { "& " } else { "" },
        quote(bin.to_str().unwrap())
    );
    let flag = quote(backing.to_str().unwrap());
    let wait = if cfg!(windows) {
        format!("while (!(Test-Path -LiteralPath {flag})) {{ Start-Sleep -Milliseconds 100 }}")
    } else {
        format!("while [ ! -f {flag} ]; do sleep 0.1; done")
    };
    tokio::spawn(async move {
        loop {
            let (stream, _) = listener.accept().await.unwrap();
            let wait = wait.clone();
            let cli = cli.clone();
            tokio::spawn(async move {
                let _ = http1::Builder::new()
                    .serve_connection(
                        TokioIo::new(stream),
                        service_fn(|req| {
                            let wait = wait.clone();
                            let cli = cli.clone();
                            async { Ok::<_, std::convert::Infallible>(model(req, cli, wait).await) }
                        }),
                    )
                    .await;
            });
        }
    });
    let root = fixture.path();
    let a = Owner::new(&bin, &path, root.join("a"), port);
    let mut b = Owner::new(&bin, &path, root.join("b"), port);
    let at = a.thread();
    let bt = b.thread();
    let admin = b.thread();
    let root = fixture.path().join("directory");
    fs::create_dir(&root).unwrap();
    fs::create_dir(root.join("alice")).unwrap();
    fs::create_dir(root.join("b")).unwrap();
    let state = root.join("state");
    fs::create_dir(&state).unwrap();
    let owners = [(&a, at.as_str()), (&b, bt.as_str())];
    let rendered = render_directory(&root, "staged", owners, true, true);
    let a_view = root.join("alice/view.json");
    let b_view = root.join("b/view.json");
    fs::copy(rendered.join("alice/view.json"), &a_view).unwrap();
    fs::copy(rendered.join("b/view.json"), &b_view).unwrap();
    let outgoing = discovery(&["reach", "--relation", "ask"], &a_view);
    assert_eq!(outgoing["edges"][0]["peer"], "demo/b");
    let recipient = string(&outgoing["edges"][0]["recipient"]);
    let incoming = discovery(&["reach", "--incoming"], &b_view);
    assert_eq!(incoming["edges"][0]["peer"], "demo/alice");
    assert_eq!(discovery(&["reach"], &b_view)["edges"], json!([]));
    assert!(
        discovery(&["members"], &a_view)["members"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m["id"] == "demo/b")
    );
    assert_eq!(
        discovery(&["show", "demo/b"], &a_view)["member"]["display_name"],
        "Bob"
    );
    let receiver = rendered.join("b/receiver/alice.json");
    let mut relay = read_json(&rendered.join("alice/relay/b.json"));
    assert_eq!(relay["recipient"], recipient);
    // Exercise the exact fixed receiver argv without an SSH daemon or keys.
    relay["transport"] = json!([TEAM, "receive-ask", &receiver]);
    let sender = a.config("bridge.json", relay);
    let health = b.config("health.json", json!({"thread":admin,"route":"fixture-a"}));
    let reporter = a.config(
        "report.json",
        json!({"transport":[TEAM,"receive-health",health]}),
    );
    check(a.relay("report", &reporter));
    let ask = |marker| {
        a.cli(&["message", "send", "--thread", &at, "--text", marker]);
        until(|| {
            a.cli(&["message", "list", "--awaiting", "--to", &recipient])["items"]
                .as_array()
                .and_then(|a| a.last())
                .map(|item| string(&item["message_id"]))
        })
    };
    let activity_path = root.join("b/activity.jsonl");
    let path = state.join("admissions.json");
    let confirmation = |key: &str| string(&read_json(&path)[key]["confirmed"]);
    let save_confirmation = |key: &str, marker: Value| {
        let mut saved = read_json(&path);
        saved[key]["confirmed"] = marker;
        fs::write(&path, saved.to_string()).unwrap();
    };
    let key = ask("ask_fixture_1");
    b.stop();
    assert!(!a.relay("bridge", &sender).status.success());
    assert_eq!(a.message(&key)["reply"]["state"], "pending");
    b.start();
    let receive = |request: Value| {
        let mut child = b
            .command(TEAM)
            .arg("receive-ask")
            .arg(&receiver)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(request.to_string().as_bytes())
            .unwrap();
        let output = child.wait_with_output().unwrap();
        assert!(output.status.success());
        serde_json::from_slice::<Value>(&output.stdout).unwrap()
    };
    let epoch = string(&b.cli(&["status", "--limit", "1"])["operation_epoch"]);
    let operation = format!("{epoch}:team/demo/alice/{bt}/{key}");
    // Crash before Core saw the mutation: only the saved intent exists.
    fs::write(
        &path,
        json!({&key:{"operation":operation,"bytes":1,"answer_bytes":64,"confirmed":null}})
            .to_string(),
    )
    .unwrap();
    assert_eq!(
        receive(json!({"kind":"observe","ask":key}))["state"],
        "absent"
    );
    check(a.relay("bridge", &sender));
    let bid = confirmation(&key);
    assert_eq!(
        b.cli(&["operation", "get", "--operation", &operation])["outcome"]["result"]["message_id"],
        bid
    );
    until(|| (b.message(&bid)["delivery_status"] == "applied").then_some(()));
    // Crash after admission but before any activity row or confirmation survives.
    fs::remove_file(&activity_path).unwrap();
    save_confirmation(&key, Value::Null);
    let original =
        string(&a.cli(&["history", "read", "--node", &key, "--limit-bytes", "4096"])["text"]);
    assert_eq!(
        receive(json!({"kind":"ask","ask":key,"text":original}))["state"],
        "pending"
    );
    assert_eq!(confirmation(&key), bid);
    assert!(
        fs::read_to_string(&activity_path)
            .unwrap()
            .lines()
            .filter_map(|line| serde_json::from_str::<Value>(line).ok())
            .any(|row| row["request_id"] == key && row["outcome"] == "accepted")
    );
    let pending = b.cli(&["message", "list", "--awaiting", "--owed-by-thread", &bt]);
    assert_eq!(
        pending["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|x| string(&x["message_id"]))
            .collect::<Vec<_>>(),
        vec![bid.clone()]
    );
    b.cli(&[
        "message",
        "reply",
        "--message",
        &bid,
        "--text",
        "Exact fixture reply",
    ]);
    fs::write(&backing, "").unwrap();
    check(a.relay("bridge", &sender));
    let reply = a.message(&key)["reply"].clone();
    assert_eq!(reply["state"], "replied");
    assert_eq!(
        a.cli(&[
            "history",
            "read",
            "--node",
            reply["node_id"].as_str().unwrap(),
            "--limit-bytes",
            "64"
        ])["text"],
        "Exact fixture reply"
    );
    fs::remove_file(&backing).unwrap();
    let key = ask("ask_fixture_2");
    check(a.relay("bridge", &sender));
    let bid = confirmation(&key);
    until(|| (b.message(&bid)["delivery_status"] == "applied").then_some(()));
    b.cli(&[
        "message",
        "reply",
        "--message",
        &bid,
        "--text",
        &"x".repeat(200),
    ]);
    fs::write(&backing, "").unwrap();
    let blocked = a.relay("bridge", &sender);
    assert!(!blocked.status.success());
    assert!(String::from_utf8_lossy(&blocked.stderr).contains("byte bound"));
    assert_eq!(a.message(&key)["reply"]["state"], "pending");

    let before_replay = fs::read_to_string(&activity_path).unwrap();
    // The append survived without a valid confirmation.
    save_confirmation(&key, json!(&bid[..8]));
    // Preserve the last complete row and leave an interrupted append at EOF.
    let torn = r#"{"request_id":"#;
    let original = format!("{before_replay}{torn}");
    fs::write(&activity_path, &original).unwrap();
    let revoked = render_directory(
        &root,
        "recovery-no-edge",
        [(&a, &at), (&b, &bt)],
        false,
        true,
    );
    fs::copy(revoked.join("b/view.json"), &b_view).unwrap();
    let observe = || json!({"kind":"observe", "ask":key});
    assert!(receive(observe())["blocked"].is_string());
    assert_eq!(confirmation(&key), bid);
    let recovered = fs::read_to_string(&activity_path).unwrap();
    let appended = recovered.strip_prefix(&original).unwrap();
    let (fragment_end, row) = appended.split_once('\n').unwrap();
    assert!(
        fragment_end.is_empty(),
        "torn fragment absorbed the new row"
    );
    let repeated: Value = serde_json::from_str(row).unwrap();
    assert_eq!(repeated["request_id"], key);
    assert_eq!(repeated["outcome"], "accepted");
    let export = b
        .command(TEAM)
        .arg("activity-export")
        .arg(&activity_path)
        .output()
        .unwrap();
    assert!(export.status.success());
    assert_eq!(
        String::from_utf8_lossy(&export.stderr)
            .split_whitespace()
            .last(),
        Some("1")
    );
    let logical = String::from_utf8(export.stdout).unwrap();
    let admissions: Vec<Value> = logical
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .filter(|row| row["request_id"] == key)
        .collect();
    assert_eq!(admissions.len(), 1);
    assert_eq!(admissions[0]["outcome"], "accepted");
    // A confirmed route admission does not append again.
    assert!(receive(observe())["blocked"].is_string());
    assert_eq!(confirmation(&key), bid);
    assert!(
        receive(json!({"kind":"ask", "ask":key, "text":"ignored replay body"}))["blocked"]
            .is_string()
    );
    assert_eq!(fs::read_to_string(&activity_path).unwrap(), recovered);
    assert_eq!(b.message(&bid)["reply"]["state"], "replied");

    let denied_key = "00000000-0000-0000-0000-000000000003";
    let mut saved = read_json(&path);
    saved[denied_key] = json!({"operation":format!("{epoch}:team/demo/alice/{bt}/{denied_key}"),"bytes":12,"answer_bytes":64,"confirmed":null});
    fs::write(&path, saved.to_string()).unwrap();
    let pending =
        || b.cli(&["message", "list", "--awaiting", "--owed-by-thread", &bt])["items"].clone();
    let before = pending();
    for (stage, edge, active, expected) in [
        ("no-edge", false, true, "rejected-no-edge"),
        ("inactive", true, false, "rejected-inactive"),
    ] {
        let updated = render_directory(&root, stage, [(&a, &at), (&b, &bt)], edge, active);
        fs::copy(updated.join("b/view.json"), &b_view).unwrap();
        // The fixed receiver refuses new work using the changed view.
        assert_eq!(
            receive(json!({"kind":"observe", "ask":denied_key}))["blocked"],
            expected
        );
        assert_eq!(
            receive(json!({"kind":"ask", "ask":denied_key, "text":"refused body"}))["blocked"],
            expected
        );
        assert_eq!(pending(), before);
        assert_eq!(a.message(&key)["reply"]["state"], "pending");
    }
    let activity = fs::read_to_string(root.join("b/activity.jsonl")).unwrap();
    let rows = activity
        .lines()
        .filter(|line| !line.is_empty() && *line != torn)
        .map(|row| serde_json::from_str::<Value>(row).unwrap())
        .collect::<Vec<_>>();
    for (request, outcome, bytes) in [
        (key.as_str(), "accepted", "remote_fixture_two".len()),
        (denied_key, "rejected-no-edge", 0),
        (denied_key, "rejected-inactive", 0),
        (denied_key, "rejected-no-edge", "refused body".len()),
        (denied_key, "rejected-inactive", "refused body".len()),
    ] {
        let row = rows
            .iter()
            .find(|row| {
                row["request_id"] == request && row["outcome"] == outcome && row["bytes"] == bytes
            })
            .unwrap();
        assert!(row["time"].is_u64());
        assert_eq!(row["from"], "demo/alice");
        assert_eq!(row["to"], "demo/b");
        assert_eq!(row["relation"], "ask");
        assert_eq!(row["bytes"], bytes);
    }
    assert!(
        !activity.contains("remote_fixture_")
            && !activity.contains("Exact fixture reply")
            && !activity.contains("refused body")
    );
}
