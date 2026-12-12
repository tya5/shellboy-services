//! Run with SHELLBOY_TEST_CORE set to an absolute path to a compatible Core CLI.
use http_body_util::{BodyExt, Full};
use hyper::{Request, Response, body::Incoming, server::conn::http1, service::service_fn};
use hyper_util::rt::TokioIo;
use serde_json::{Value, json};
use std::{
    env, fs,
    io::{BufRead, BufReader, Read},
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
            "bridge CONFIG           Sender: dedicated recipient",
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
        && (incoming.contains("ask_fixture_1")
            || incoming.contains("ask_fixture_2")
            || incoming.contains("ask_personal_fixture"))
    {
        let (recipient, text) = if incoming.contains("ask_personal_fixture") {
            ("mini", "remote_fixture_personal")
        } else if incoming.contains("ask_fixture_1") {
            ("bridge-b", "remote_fixture_one")
        } else {
            ("bridge-b", "remote_fixture_two")
        };
        json!({"type":"function_call", "name":"shell", "call_id":text,
            "arguments":json!({"command":format!("{cli} message ask --to {recipient} --text {text}")}).to_string()})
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
            let ready = reader
                .by_ref()
                .lines()
                .map_while(std::result::Result::ok)
                .find(|line| {
                    serde_json::from_str::<Value>(line).is_ok_and(|event| event["event"] == "ready")
                });
            let _ = tx.send(ready);
            let _ = std::io::copy(&mut reader, &mut std::io::sink());
        });
        rx.recv_timeout(Duration::from_secs(10))
            .expect("owner readiness deadline")
            .expect("owner stdout closed before ready");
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
        if fields.get("shellboy").is_none() {
            fields["shellboy"] = json!(self.bin);
        }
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

async fn start_model(bin: &Path, backing: &Path) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();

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
    port
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires explicit SHELLBOY_TEST_CORE path to a compatible Core binary"]
async fn exact_reply_across_two_disposable_owners() {
    let bin = PathBuf::from(env::var_os("SHELLBOY_TEST_CORE").expect("set SHELLBOY_TEST_CORE"));
    assert!(bin.is_absolute() && bin.is_file());
    let path = env::join_paths(
        std::iter::once(bin.parent().unwrap().to_path_buf())
            .chain(env::split_paths(&env::var_os("PATH").unwrap_or_default())),
    )
    .unwrap();
    let fixture = tempfile::tempdir().unwrap();
    let backing = fixture.path().join("release");
    let port = start_model(&bin, &backing).await;
    let root = fixture.path();
    let a = Owner::new(&bin, &path, root.join("a"), port);
    let mut b = Owner::new(&bin, &path, root.join("b"), port);
    let at = a.thread();
    let bt = b.thread();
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
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        use std::io::Write;
        let read_for = |recipient: &str| {
            let config = a.config(
                "exec-source.json",
                json!({"recipient":recipient,"request_bytes":128,"answer_bytes":64}),
            );
            let mut child = a
                .command(TEAM)
                .args(["exec-sender", &config])
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
                .unwrap();
            child
                .stdin
                .take()
                .unwrap()
                .write_all(&serde_json::to_vec(&json!({"kind":"read","ask":key})).unwrap())
                .unwrap();
            let result = child.wait_with_output().unwrap();
            assert!(result.status.success(), "{result:?}");
            serde_json::from_slice::<Value>(&result.stdout).unwrap()
        };
        assert_eq!(read_for("bridge-b"), json!({"text":"remote_fixture_one"}));
        assert!(read_for("bridge-other").get("blocked").is_some());
    }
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
    // Forwarding the answer does not prove B's shell observed the release flag.
    let first_run = string(&b.message(&bid)["run_id"]);
    let settled = b.cli(&[
        "wait",
        "--conditions-json",
        &json!([{"type":"run_ended","run_id":first_run}]).to_string(),
        "--timeout-ms",
        "12000",
    ]);
    assert_eq!(settled["status"], "satisfied", "{settled}");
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

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires explicit SHELLBOY_TEST_CORE path to a compatible Core binary"]
async fn personal_ask_recovers_lost_admission_without_a_reverse_route() {
    use std::io::Write;
    let bin = PathBuf::from(env::var_os("SHELLBOY_TEST_CORE").expect("set SHELLBOY_TEST_CORE"));
    assert!(bin.is_absolute() && bin.is_file());
    let path = env::join_paths(
        std::iter::once(bin.parent().unwrap().to_path_buf())
            .chain(env::split_paths(&env::var_os("PATH").unwrap_or_default())),
    )
    .unwrap();
    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path();
    let backing = root.join("release");
    let port = start_model(&bin, &backing).await;
    let a = Owner::new(&bin, &path, root.join("a"), port);
    let b = Owner::new(&bin, &path, root.join("b"), port);
    let at = a.thread();
    let bt = b.thread();
    let state = b.root.join("route-state");
    fs::create_dir(&state).unwrap();
    let shim = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/team-relay-core.sh"
    );
    fs::write(
        root.join("core-program"),
        bin.as_os_str().as_encoded_bytes(),
    )
    .unwrap();
    fs::write(root.join("mode"), "admitted").unwrap();
    let receiver = b.config(
        "receive.json",
        json!({"shellboy":shim,"thread":bt,
        "route":"personal-a","state_dir":state,"request_bytes":128,"answer_bytes":64}),
    );
    let sender = a.config(
        "bridge.json",
        json!({"recipient":"mini",
        "transport":[TEAM,"receive-ask",receiver],"request_bytes":128,"answer_bytes":64}),
    );
    let sent = a.cli(&[
        "message",
        "send",
        "--thread",
        &at,
        "--text",
        "ask_personal_fixture",
    ]);
    let wait = |owner: &Owner<'_>, run: &Value| {
        assert!(run.is_string(), "missing seed Run: {run}");
        let out = owner.cli(&[
            "wait",
            "--conditions-json",
            &json!([{"type":"run_ended","run_id":run}]).to_string(),
            "--timeout-ms",
            "12000",
        ]);
        assert_eq!(out["status"], "satisfied", "{out}");
    };
    wait(&a, &sent["run_id"]);
    let asks = a.cli(&[
        "message",
        "list",
        "--awaiting",
        "--asked-by-thread",
        &at,
        "--to",
        "mini",
    ]);
    let ask = asks["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["excerpt"] == "remote_fixture_personal")
        .expect("saved named ask");
    let aid = string(&ask["message_id"]);

    let baseline = b.cli(&["events", "wait", "--thread", &bt]);
    let mut cursor = string(&baseline["change_cursor"]);
    let first = a.relay("bridge", &sender);
    assert!(
        !first.status.success(),
        "admission acknowledgement unexpectedly delivered"
    );
    assert_eq!(a.message(&aid)["reply"]["state"], "pending");
    let pending = |owner: &Owner<'_>, thread: &str| {
        owner.cli(&["message", "list", "--awaiting", "--owed-by-thread", thread])["items"].clone()
    };
    let before = pending(&b, &bt);
    assert_eq!(before.as_array().unwrap().len(), 1, "{before}");
    assert_eq!(before[0]["excerpt"], "remote_fixture_personal");
    let bid = string(&before[0]["message_id"]);
    check(a.relay("bridge", &sender));
    let after = pending(&b, &bt);
    assert_eq!(after.as_array().unwrap().len(), 1, "{after}");
    assert_eq!(after[0]["message_id"], bid);

    // The only installed receiver is fixed on B; a reverse destination is not a wire option.
    let mut reverse = b
        .command(TEAM)
        .args(["receive-ask", &receiver])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    reverse
        .stdin
        .take()
        .unwrap()
        .write_all(
            &serde_json::to_vec(&json!({
                "kind":"ask", "ask":bid, "thread":at, "text":"reverse fixture"
            }))
            .unwrap(),
        )
        .unwrap();
    let refused = reverse.wait_with_output().unwrap();
    assert!(refused.status.success(), "{refused:?}");
    let outcome: Value = serde_json::from_slice(&refused.stdout).unwrap();
    assert!(outcome["blocked"].is_string(), "{outcome}");
    assert_eq!(pending(&a, &at), json!([]));
    assert_eq!(pending(&b, &bt), after);

    // Read the exact duty only on B's saved change notifications, not on timeout.
    let deadline = Instant::now() + Duration::from_secs(12);
    loop {
        let remaining = deadline
            .saturating_duration_since(Instant::now())
            .as_millis();
        assert!(
            remaining > 0,
            "B did not apply duty {bid} before the deadline"
        );
        let change = b.cli(&[
            "events",
            "wait",
            "--thread",
            &bt,
            "--change-cursor",
            &cursor,
            "--timeout-ms",
            &remaining.to_string(),
        ]);
        assert_eq!(
            change["status"], "changed",
            "waiting for B duty {bid}: {change}"
        );
        cursor = string(&change["change_cursor"]);
        if b.message(&bid)["delivery_status"] == "applied" {
            break;
        }
    }
    let answer = "Personal fixture reply";
    b.cli(&["message", "reply", "--message", &bid, "--text", answer]);
    fs::write(&backing, "").unwrap();
    check(a.relay("bridge", &sender));
    let reply = a.message(&aid)["reply"].clone();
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
        answer
    );
    wait(&b, &b.message(&bid)["run_id"]);
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires explicit SHELLBOY_TEST_CORE path to Core v0.20.0"]
async fn transactional_directory_recovers_the_three_core_boundaries() {
    use std::os::unix::fs::PermissionsExt;
    const DIRECTORY: &str = env!("CARGO_BIN_EXE_shellboy-directory");
    struct Service(Child);
    impl Drop for Service {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    let root = tempfile::Builder::new()
        .prefix("sbd-")
        .tempdir_in("/tmp")
        .unwrap();
    let root = root.path();
    fs::set_permissions(root, fs::Permissions::from_mode(0o700)).unwrap();
    let bin = PathBuf::from(env::var_os("SHELLBOY_TEST_CORE").unwrap());
    let path = env::join_paths(
        std::iter::once(bin.parent().unwrap().to_path_buf())
            .chain(env::split_paths(&env::var_os("PATH").unwrap_or_default())),
    )
    .unwrap();
    let backing = root.join("release");
    let port = start_model(&bin, &backing).await;
    let a = Owner::new(&bin, &path, root.join("a"), port);
    let b = Owner::new(&bin, &path, root.join("b"), port);
    let at = a.thread();
    let bt = b.thread();
    let admin = root.join("admin");
    let member = root.join("member");
    let receiver_socket = root.join("receiver");
    let denied_socket = root.join("other-uid");
    let cfg = root.join("daemon.json");
    let uid = unsafe { libc::geteuid() };
    fs::write(
        &cfg,
        json!({"database":root.join("store.sqlite"),"sockets":[
            {"path":admin,"uid":uid,"role":{"kind":"admin"}},
            {"path":member,"uid":uid,"role":{"kind":"member","member":"a"}},
            {"path":receiver_socket,"uid":uid,"role":{"kind":"receiver","from":"a","to":"b"}},
            {"path":denied_socket,"uid":uid ^ 1,"role":{"kind":"member","member":"a"}}
        ]})
        .to_string(),
    )
    .unwrap();
    let mut directory = Service(
        Command::new(DIRECTORY)
            .args(["serve", "--config"])
            .arg(cfg)
            .stdout(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let mut line = String::new();
    let mut ready = BufReader::new(directory.0.stdout.take().unwrap());
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        ready.read_line(&mut line).unwrap();
        let _ = tx.send(line);
    });
    assert_eq!(
        rx.recv_timeout(Duration::from_secs(5)).unwrap().trim(),
        "directory_ready"
    );

    let members = root.join("members.json");
    fs::write(
        &members,
        json!({"schema":1,"users":[
        {"id":"u1","userName":"a","displayName":"A","active":true},
        {"id":"u2","userName":"b","displayName":"B","active":true}],
        "groups":[{"id":"crew","members":[{"value":"u1"}]}]})
        .to_string(),
    )
    .unwrap();
    let policy = root.join("policy.toml");
    let publish = |edge: bool, bound: usize| {
        let base = "schema = 1\nteam = 'fixture'\n";
        let tuples = if edge {
            "[[tuples]]\nfrom = 'group:crew'\nto = 'member:b'\nrelation = 'ask'\n"
        } else {
            ""
        };
        fs::write(&policy, format!("{base}{tuples}[relations.ask]\ntransport = 'restricted-ssh'\nrequest_bytes = 128\nanswer_bytes = {bound}\n")).unwrap();
        let out = Command::new(DIRECTORY)
            .args(["publish", "--socket"])
            .arg(&admin)
            .arg("--members")
            .arg(&members)
            .arg("--policy")
            .arg(&policy)
            .output()
            .unwrap();
        decoded(out)
    };
    fn decoded(out: Output) -> Value {
        assert!(out.status.success(), "{out:?}");
        serde_json::from_slice(&out.stdout).unwrap()
    }
    let reach = |socket: &Path| {
        Command::new(TEAM)
            .args(["reach", "--socket"])
            .arg(socket)
            .output()
            .unwrap()
    };
    let rev = publish(true, 8)["revision"].clone();
    assert_eq!(
        decoded(reach(&member)),
        json!({"revision":rev,"edges":[{"peer":"fixture/b","relation":"ask","recipient":"bridge-b"}]})
    );
    let refused = reach(&denied_socket);
    assert!(!refused.status.success());
    assert!(
        String::from_utf8_lossy(&refused.stderr).contains("directory_forbidden"),
        "{refused:?}"
    );
    let refused = Command::new(DIRECTORY)
        .args(["activity-export", "--socket"])
        .arg(&member)
        .output()
        .unwrap();
    assert!(!refused.status.success());
    assert!(String::from_utf8_lossy(&refused.stderr).contains("directory_forbidden"));

    // Interpose only at Core's public CLI: no directory fault switch or DB access.
    let shim = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/team-relay-core.sh"
    );
    fs::write(
        root.join("core-program"),
        bin.as_os_str().as_encoded_bytes(),
    )
    .unwrap();
    let receiver = b.config("receiver.json",json!({"shellboy":shim,"thread":bt,
        "route":"fixture/a","directory_socket":receiver_socket,"submission_lock_dir":root,"request_bytes":128,"answer_bytes":64}));
    let sender = a.config(
        "bridge-directory.json",
        json!({"recipient":"bridge-b",
        "transport":[TEAM,"receive-ask",receiver],"request_bytes":128,"answer_bytes":64}),
    );
    let mode = |name| fs::write(root.join("mode"), name).unwrap();
    let ask = |marker: &str| {
        a.cli(&["message", "send", "--thread", &at, "--text", marker]);
        until(|| {
            a.cli(&["message", "list", "--awaiting", "--to", "bridge-b"])["items"]
                .as_array()?
                .last()
                .map(|row| string(&row["message_id"]))
        })
    };
    let key = ask("ask_fixture_1");
    let export = || {
        let out = Command::new(DIRECTORY)
            .args(["activity-export", "--socket"])
            .arg(&admin)
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        String::from_utf8(out.stdout)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str::<Value>(line).unwrap())
            .collect::<Vec<_>>()
    };
    let start_receive = |frame: Value| {
        use std::io::Write;
        let mut child = b
            .command(TEAM)
            .args(["receive-ask", &receiver])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(&serde_json::to_vec(&frame).unwrap())
            .unwrap();
        child
    };
    let receive_direct = |frame| decoded(start_receive(frame).wait_with_output().unwrap());
    assert!(
        Command::new("mkfifo")
            .arg(root.join("resume"))
            .status()
            .unwrap()
            .success()
    );
    mode("held");
    let live = start_receive(json!({"kind":"ask","ask":key,"text":"first attempt"}));
    until(|| {
        fs::read_to_string(root.join("held"))
            .ok()
            .filter(|s| s == "ready")
    });
    publish(false, 8);
    let overlapping = receive_direct(json!({"kind":"observe","ask":key}));
    fs::write(root.join("resume"), "resume\n").unwrap();
    assert_eq!(
        decoded(live.wait_with_output().unwrap())["state"],
        "pending"
    );
    assert_eq!(overlapping["state"], "pending");
    publish(true, 64);
    let attempts = || {
        fs::read_to_string(root.join("attempts"))
            .unwrap()
            .lines()
            .map(str::to_owned)
            .collect::<Vec<_>>()
    };
    let first = attempts();
    assert!(first[0].contains(&key));
    assert!(export().is_empty());
    let owed = || b.cli(&["message", "list", "--awaiting", "--owed-by-thread", &bt]);
    assert!(owed()["items"].as_array().unwrap().is_empty());

    mode("unknown");
    check(a.relay("bridge", &sender));
    assert_eq!(attempts(), first);
    assert_eq!(a.message(&key)["reply"]["state"], "pending");

    mode("admitted");
    check(a.relay("bridge", &sender));
    assert_eq!(attempts(), vec![first[0].clone(), first[0].clone()]);
    assert!(export().is_empty());
    let id = until(|| {
        owed()["items"]
            .as_array()?
            .first()
            .map(|row| string(&row["message_id"]))
    });
    assert_eq!(
        b.cli(&["operation", "get", "--operation", &first[0]])["outcome"]["result"]["message_id"],
        id
    );
    let saved_unadmitted = "d914701a-da42-4230-a371-3e983d816479";
    mode("absent");
    let resend = || json!({"kind":"ask","ask":saved_unadmitted,"text":"not admitted"});
    assert_eq!(receive_direct(resend())["state"], "pending");
    let before_revoke = attempts();
    assert_eq!(before_revoke[..2], [first[0].clone(), first[0].clone()]);
    assert!(before_revoke[2].contains(saved_unadmitted));
    let rev = publish(false, 8)["revision"].clone();
    assert_eq!(decoded(reach(&member)), json!({"revision":rev,"edges":[]}));

    mode("normal");
    assert_eq!(receive_direct(resend())["blocked"], "rejected-no-edge");
    check(a.relay("bridge", &sender));
    assert_eq!(attempts(), before_revoke);
    b.cli(&[
        "message",
        "reply",
        "--message",
        &id,
        "--text",
        "saved answer",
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
        "saved answer"
    );
    let rows = export();
    let matching: Vec<_> = rows
        .iter()
        .filter(|r| r["request_id"] == key && r["outcome"] == "accepted")
        .collect();
    assert_eq!(matching.len(), 1);
    assert_eq!(matching[0]["from"], "fixture/a");
    assert_eq!(matching[0]["to"], "fixture/b");
    assert_eq!(matching[0]["bytes"], "remote_fixture_one".len());
    assert!(
        !rows
            .iter()
            .any(|r| r.to_string().contains("remote_fixture_one")
                || r.to_string().contains("saved answer"))
    );
    let next = ask("ask_fixture_2");
    let blocked = a.relay("bridge", &sender);
    assert!(!blocked.status.success());
    assert!(String::from_utf8_lossy(&blocked.stderr).contains("rejected-no-edge"));
    assert_eq!(a.message(&next)["reply"]["state"], "pending");
    assert_eq!(attempts(), before_revoke);
    directory.0.kill().unwrap();
    directory.0.wait().unwrap();
    let blocked = a.relay("bridge", &sender);
    assert!(!blocked.status.success());
    assert!(String::from_utf8_lossy(&blocked.stderr).contains("directory_unavailable"));
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires explicit SHELLBOY_TEST_CORE path to Core v0.20.0"]
async fn scim_and_admin_changes_gate_receiver_and_resolver_on_next_request() {
    use std::{
        io::{Read, Write},
        net::Shutdown,
        os::unix::{fs::PermissionsExt, net::UnixStream},
    };
    const DIRECTORY: &str = env!("CARGO_BIN_EXE_shellboy-directory");
    struct Service(Child);
    impl Drop for Service {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    let temp = tempfile::Builder::new()
        .prefix("sbs-")
        .tempdir_in("/tmp")
        .unwrap();
    let root = temp.path();
    fs::set_permissions(root, fs::Permissions::from_mode(0o700)).unwrap();
    let core = PathBuf::from(env::var_os("SHELLBOY_TEST_CORE").unwrap());
    let path = env::join_paths(
        std::iter::once(core.parent().unwrap().to_path_buf())
            .chain(env::split_paths(&env::var_os("PATH").unwrap_or_default())),
    )
    .unwrap();
    let port = start_model(&core, &root.join("release")).await;
    let b = Owner::new(&core, &path, root.join("b"), port);
    let thread = b.thread();
    let uid = unsafe { libc::geteuid() };
    let admin = root.join("admin");
    let member = root.join("member");
    let receive = root.join("receive");
    let receive_d = root.join("receive-d");
    let resolver = root.join("resolver");
    let wrong = root.join("wrong");
    let config = root.join("config.json");
    const TOKEN: &str = "local-scripted-scim-fixture-bearer-0001";
    fs::write(&config,json!({"database":root.join("private.db"),"scim":{"listen":"127.0.0.1:0","token_env":"TEST_SCIM_BEARER","actor":"fixture-idp"},"sockets":[
        {"path":admin,"uid":uid,"role":{"kind":"admin"}},
        {"path":member,"uid":uid,"role":{"kind":"member","member":"c"}},
        {"path":receive,"uid":uid,"role":{"kind":"receiver","from":"c","to":"b"}},
        {"path":receive_d,"uid":uid,"role":{"kind":"receiver","from":"d","to":"b"}},
        {"path":resolver,"uid":uid,"role":{"kind":"resolver"}},
        {"path":wrong,"uid":uid^1,"role":{"kind":"resolver"}}
    ]}).to_string()).unwrap();
    let mut service = Service(
        Command::new(DIRECTORY)
            .args(["serve", "--config"])
            .arg(&config)
            .env("TEST_SCIM_BEARER", TOKEN)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    fn line<R: Read + Send + 'static>(reader: R) -> String {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut line = String::new();
            BufReader::new(reader).read_line(&mut line).unwrap();
            let _ = tx.send(line);
        });
        rx.recv_timeout(Duration::from_secs(8)).unwrap()
    }
    let listening = line(service.0.stderr.take().unwrap());
    let endpoint = listening.trim().strip_prefix("SCIM listening on ").unwrap();
    assert_eq!(
        line(service.0.stdout.take().unwrap()).trim(),
        "directory_ready"
    );
    let members = root.join("members.json");
    let policy = root.join("policy.toml");
    fs::write(&members,json!({"schema":1,"users":[{"id":"b","userName":"b","displayName":"B","active":true},{"id":"d","userName":"d","displayName":"D","active":true}],"groups":[{"id":"crew","displayName":"Crew","members":[]}]}).to_string()).unwrap();
    let backend_c = root.join("owner-c");
    let backend_d = root.join("owner-d");
    fs::write(&policy,format!("schema=1\nteam='fixture'\n[[studio_owners]]\nmember='c'\nprincipal='test-c'\nbackend={{socket='{}',uid={uid}}}\n[[studio_owners]]\nmember='d'\nissuer='https://idp.example.test'\nsubject='test-d'\nbackend={{socket='{}',uid={uid}}}\n[[tuples]]\nfrom='group:crew'\nto='member:b'\nrelation='ask'\n[relations.ask]\ntransport='restricted-ssh'\nrequest_bytes=128\nanswer_bytes=128\n",backend_c.display(),backend_d.display())).unwrap();
    let admin = admin.to_str().unwrap();
    let cmd = |args: &[&str]| Command::new(DIRECTORY).args(args).output().unwrap();
    let publish = || {
        cmd(&[
            "publish",
            "--socket",
            admin,
            "--members",
            members.to_str().unwrap(),
            "--policy",
            policy.to_str().unwrap(),
        ])
    };
    check(publish());
    let overwrite = publish();
    assert!(!overwrite.status.success());
    assert_eq!(
        String::from_utf8_lossy(&overwrite.stderr).trim(),
        "source_owned_by_scim"
    );
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(5))
        .build()
        .unwrap();
    let scim = |method, resource: &str, body: Value| {
        client
            .request(method, format!("http://{endpoint}/scim/v2/{resource}"))
            .bearer_auth(TOKEN)
            .json(&body)
            .send()
    };
    let entity = |path: &PathBuf| json!({"backend":{"socket":path,"uid":uid}});
    let denied = json!({"denied":true});
    let request_c = json!({"identity":"test-c"});
    let request_d = json!({"issuer":"https://idp.example.test","subject":"test-d"});
    let resolve = |path: &Path, request: &Value| -> Option<Value> {
        let mut socket = UnixStream::connect(path).unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        socket
            .write_all(&serde_json::to_vec(request).unwrap())
            .ok()?;
        socket.shutdown(Shutdown::Write).ok()?;
        let mut frame = Vec::new();
        socket.read_to_end(&mut frame).ok()?;
        if frame.is_empty() {
            return None;
        }
        Some(serde_json::from_slice(&frame).unwrap())
    };
    assert_eq!(resolve(&wrong, &request_c), None);
    assert_eq!(
        resolve(&resolver, &json!({"identity":"test-c","extra":true})),
        None
    );
    assert_eq!(resolve(&resolver, &request_c), Some(denied.clone()));
    let create = scim(
        reqwest::Method::POST,
        "Users",
        json!({"schemas":["urn:ietf:params:scim:schemas:core:2.0:User"],"userName":"c"}),
    )
    .await
    .unwrap();
    assert_eq!(create.status(), 201);
    let created: Value = create.json().await.unwrap();
    let id = string(&created["id"]);
    let patch = |path, value| json!({"schemas":["urn:ietf:params:scim:api:messages:2.0:PatchOp"],"Operations":[{"op":"add","path":path,"value":value}]});
    let add = patch("members", json!([{"value":id}]));
    let request = |method, resource, body| scim(method, resource, body);
    assert_eq!(
        request(reqwest::Method::PATCH, "Groups/crew", add.clone())
            .await
            .unwrap()
            .status(),
        200
    );
    let export = || {
        let out = cmd(&["entitlement-export", "--socket", admin]);
        assert!(out.status.success(), "{out:?}");
        String::from_utf8(out.stdout).unwrap()
    };
    let before = export();
    assert_eq!(
        scim(reqwest::Method::PATCH, "Groups/crew", add)
            .await
            .unwrap()
            .status(),
        200
    );
    assert_eq!(export(), before);
    let rows = || {
        export()
            .lines()
            .map(|line| serde_json::from_str::<Value>(line).unwrap())
            .collect::<Vec<_>>()
    };
    assert!(rows().iter().any(|row| row["actor"] == "fixture-idp"
        && row["subject"] == json!(["group", "crew"])
        && row["before"]["members"] == json!([])
        && row["after"]["members"] == json!([{"value":id}])));
    assert_eq!(resolve(&resolver, &request_c), Some(entity(&backend_c)));
    assert_eq!(resolve(&resolver, &request_d), Some(entity(&backend_d)));
    let reach = || {
        let out = Command::new(TEAM)
            .args(["reach", "--socket"])
            .arg(&member)
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        serde_json::from_slice::<Value>(&out.stdout).unwrap()
    };
    assert_eq!(reach()["edges"][0]["peer"], "fixture/b");
    let receiver=b.config("receive-scim.json",json!({"thread":thread,"route":"fixture/c","directory_socket":receive,"submission_lock_dir":root,"request_bytes":128,"answer_bytes":128}));
    let receiver_d = b.config("receive-d.json",json!({"thread":thread,"route":"fixture/d","directory_socket":receive_d,"submission_lock_dir":root,"request_bytes":128,"answer_bytes":128}));
    let exchange = |config: &str, frame: Value| {
        let mut child = b
            .command(TEAM)
            .args(["receive-ask", config])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(&serde_json::to_vec(&frame).unwrap())
            .unwrap();
        let out = child.wait_with_output().unwrap();
        assert!(out.status.success(), "{out:?}");
        serde_json::from_slice::<Value>(&out.stdout).unwrap()
    };
    let deliver = |id| {
        exchange(
            &receiver,
            json!({"kind":"ask","ask":id,"text":"remote_fixture_scim"}),
        )
    };
    let observe_d = || {
        exchange(
            &receiver_d,
            json!({"kind":"observe","ask":"c228793d-abd7-421a-bc47-33768b7b5b92"}),
        )
    };
    let key = "5432aff1-1c9f-423d-adad-a2587753149b";
    let admitted = deliver(key);
    assert_eq!(admitted["state"], "pending", "{admitted}");
    let owed = until(|| {
        b.cli(&["message", "list", "--awaiting", "--owed-by-thread", &thread])["items"]
            .as_array()?
            .first()
            .map(|r| string(&r["message_id"]))
    });
    let deactivate = patch("active", json!(false));
    assert_eq!(
        scim(reqwest::Method::PATCH, &format!("Users/{id}"), deactivate)
            .await
            .unwrap()
            .status(),
        200
    );
    assert_eq!(reach()["edges"], json!([]));
    assert_eq!(
        deliver("db53efcc-a933-4137-ad9c-05637f9ccfb0")["blocked"],
        "rejected-inactive"
    );
    assert_eq!(resolve(&resolver, &request_c), Some(denied.clone()));
    assert_eq!(b.message(&owed)["message_id"], owed);
    assert_eq!(
        scim(reqwest::Method::GET, &format!("Users/{id}"), Value::Null)
            .await
            .unwrap()
            .json::<Value>()
            .await
            .unwrap()["active"],
        false
    );
    assert_eq!(resolve(&resolver, &request_d), Some(entity(&backend_d)));
    assert_eq!(
        scim(
            reqwest::Method::PATCH,
            "Groups/crew",
            patch("members", json!([{"value":"d"}]))
        )
        .await
        .unwrap()
        .status(),
        200
    );
    assert_eq!(observe_d()["state"], "absent");
    check(cmd(&["disable", "d", "--socket", admin]));
    assert_eq!(observe_d()["blocked"], "rejected-inactive");
    assert_eq!(resolve(&resolver, &request_d), Some(denied.clone()));
    assert_eq!(
        scim(
            reqwest::Method::PATCH,
            "Users/d",
            patch("active", json!(false))
        )
        .await
        .unwrap()
        .status(),
        200
    );
    assert_eq!(
        scim(
            reqwest::Method::PATCH,
            "Users/d",
            patch("active", json!(true))
        )
        .await
        .unwrap()
        .status(),
        200
    );
    assert_eq!(resolve(&resolver, &request_d), Some(denied));
    assert_eq!(observe_d()["blocked"], "rejected-inactive");
    check(cmd(&["enable", "d", "--socket", admin]));
    assert_eq!(observe_d()["state"], "absent");
    assert_eq!(resolve(&resolver, &request_d), Some(entity(&backend_d)));
    assert!(rows().iter().any(|row| row["actor"] == "admin"
        && row["action"] == "disable"
        && row["subject"] == json!(["member", "d"])
        && row["before"]["effective_active"] == true
        && row["after"]["effective_active"] == false));
    // A policy-only revocation must emit its two changed subjects at the
    // acknowledged revision, without republishing any SCIM source records.
    let prior = rows();
    let text = fs::read_to_string(&policy).unwrap();
    let updated = text
        .replace(
            "[[tuples]]\nfrom='group:crew'\nto='member:b'\nrelation='ask'\n",
            "",
        )
        .replace("request_bytes=128", "request_bytes=64");
    fs::write(&policy, updated).unwrap();
    let published = cmd(&[
        "publish",
        "--socket",
        admin,
        "--policy",
        policy.to_str().unwrap(),
    ]);
    assert!(published.status.success(), "{published:?}");
    let revision: Value = serde_json::from_slice(&published.stdout).unwrap();
    let after = rows();
    assert!(after.starts_with(&prior));
    let delta = &after[prior.len()..];
    assert!(
        delta
            .iter()
            .all(|row| row["actor"] == "admin" && row["revision"] == revision["revision"])
    );
    let subjects: std::collections::BTreeSet<_> =
        delta.iter().map(|row| row["subject"].to_string()).collect();
    assert_eq!(
        subjects,
        [
            json!(["relation", "ask", "group:crew", "member:b"]).to_string(),
            json!(["relation-settings", "ask"]).to_string()
        ]
        .into_iter()
        .collect()
    );
    assert_eq!(delta.len(), subjects.len());
    assert!(delta.iter().any(|row| row["subject"][0] == "relation"
        && row["before"] == json!({"from":"group:crew","to":"member:b","relation":"ask"})
        && row["after"].is_null()));
    assert!(
        delta
            .iter()
            .any(|row| row["subject"][0] == "relation-settings"
                && row["before"]["request_bytes"] == 128
                && row["after"]["request_bytes"] == 64)
    );
    assert_eq!(observe_d()["blocked"], "rejected-no-edge");
    assert_eq!(resolve(&resolver, &request_d), Some(entity(&backend_d)));
    fs::write(root.join("release"), "").unwrap();
    service.0.kill().unwrap();
    service.0.wait().unwrap();
    assert!(UnixStream::connect(&resolver).is_err());
}
