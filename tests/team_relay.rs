//! Run with SHELLBOY_TEST_CORE set to an absolute path to a compatible Core CLI.
use http_body_util::{BodyExt, Full};
use hyper::{Request, Response, body::Incoming, server::conn::http1, service::service_fn};
use hyper_util::rt::TokioIo;
use serde_json::{Value, json};
use std::{
    env, fs,
    io::{BufRead, BufReader},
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
    let state = root.join("state");
    fs::create_dir(&state).unwrap();
    let receiver = b.config(
        "receive.json",
        json!({"thread":bt,"route":"fixture-a","state_dir":state,
        "request_bytes":128,"answer_bytes":64}),
    );
    let sender = a.config(
        "bridge.json",
        json!({"recipient":"bridge-b","transport":[TEAM,"receive-ask",receiver],
        "request_bytes":128,"answer_bytes":64}),
    );
    let health = b.config("health.json", json!({"thread":admin,"route":"fixture-a"}));
    let reporter = a.config(
        "report.json",
        json!({"transport":[TEAM,"receive-health",health]}),
    );
    check(a.relay("report", &reporter));
    let ask = |marker| {
        a.cli(&["message", "send", "--thread", &at, "--text", marker]);
        until(|| {
            a.cli(&["message", "list", "--awaiting", "--to", "bridge-b"])["items"]
                .as_array()
                .and_then(|a| a.last())
                .map(|item| string(&item["message_id"]))
        })
    };
    let key = ask("ask_fixture_1");
    b.stop();
    assert!(!a.relay("bridge", &sender).status.success());
    assert_eq!(a.message(&key)["reply"]["state"], "pending");
    b.start();
    check(a.relay("bridge", &sender));
    let record = state.join(format!("{key}.message"));
    let bid = fs::read_to_string(&record).unwrap();
    until(|| (b.message(&bid)["delivery_status"] == "applied").then_some(()));
    // Simulate lost mapping publication after B's committed admission.
    fs::remove_file(&record).unwrap();
    check(a.relay("bridge", &sender));
    assert_eq!(fs::read_to_string(&record).unwrap(), bid);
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
    let bid = fs::read_to_string(state.join(format!("{key}.message"))).unwrap();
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
}
