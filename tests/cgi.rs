use serde_json::Value;
use std::{
    fs::{self, OpenOptions},
    process::Stdio,
    time::Duration,
};
use tempfile::TempDir;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    process::{Child, Command},
};

struct Cgi {
    _root: TempDir,
    child: Child,
    addr: String,
    token: String,
}

impl Drop for Cgi {
    fn drop(&mut self) {
        let _ = self.child.start_kill();
    }
}

async fn start(handlers: &[(&str, &str)], strict_policy: bool) -> Cgi {
    let root = tempfile::tempdir().unwrap();
    let handlers_dir = root.path().join("handlers");
    fs::create_dir(&handlers_dir).unwrap();
    for (name, text) in handlers {
        fs::write(handlers_dir.join(name), text).unwrap();
    }
    let endpoint_path = root.path().join("endpoint.json");
    OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(&endpoint_path)
        .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&endpoint_path, fs::Permissions::from_mode(0o600)).unwrap();
    }

    let ready_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let ready_address = ready_listener.local_addr().unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_shellboy-cgi"));
    child
        .arg(root.path())
        .env("SHELLBOY_SERVICE_ENDPOINT_FILE", &endpoint_path)
        .env("SHELLBOY_CGI_TEST_READY_ADDR", ready_address.to_string())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    if strict_policy {
        child.arg("--strict-policy");
    }
    let mut child = child.spawn().unwrap();
    let endpoint = tokio::time::timeout(Duration::from_secs(10), async {
        let (mut signal, _) = ready_listener.accept().await.unwrap();
        let mut bytes = [0; 5];
        signal.read_exact(&mut bytes).await.unwrap();
        assert_eq!(&bytes, b"ready");
        serde_json::from_slice::<Value>(&fs::read(&endpoint_path).unwrap()).unwrap()
    })
    .await
    .expect("CGI publishes its endpoint and signals readiness");
    let port = endpoint["port"].as_u64().unwrap();
    let token = endpoint["token"].as_str().unwrap().to_owned();
    Cgi {
        _root: root,
        child,
        addr: format!("127.0.0.1:{port}"),
        token,
    }
}

struct Reply {
    status: u16,
    body: String,
}

async fn request(cgi: &Cgi, method: &str, path: &str, body: &[u8], auth: Option<&str>) -> Reply {
    let mut request = format!(
        "{method} {path} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\nContent-Length: {}\r\n",
        cgi.addr,
        body.len()
    );
    if let Some(auth) = auth {
        request.push_str(&format!("Authorization: Bearer {auth}\r\n"));
    }
    request.push_str("\r\n");
    let mut stream = TcpStream::connect(&cgi.addr).await.unwrap();
    stream.write_all(request.as_bytes()).await.unwrap();
    stream.write_all(body).await.unwrap();
    let mut response = Vec::new();
    stream.read_to_end(&mut response).await.unwrap();
    let text = String::from_utf8(response).unwrap();
    let (head, body) = text.split_once("\r\n\r\n").unwrap();
    let status = head.split_whitespace().nth(1).unwrap().parse().unwrap();
    Reply {
        status,
        body: body.to_owned(),
    }
}

fn json(reply: &Reply) -> Value {
    serde_json::from_str(&reply.body).unwrap()
}

#[cfg(unix)]
#[tokio::test]
async fn shell_receives_body_returns_stdout_and_runs_once_per_request() {
    let cgi = start(
        &[("echo.sh", "#!/bin/sh\nprintf x >> calls.log\ncat\n")],
        false,
    )
    .await;
    let input = br#"{"title":"cafe"}"#;
    for _ in 0..2 {
        let reply = request(&cgi, "POST", "/echo", input, Some(&cgi.token)).await;
        assert_eq!(reply.status, 200);
        assert_eq!(reply.body.as_bytes(), input);
    }
    assert_eq!(
        fs::read_to_string(cgi._root.path().join("calls.log")).unwrap(),
        "xx"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn nonzero_handler_exit_is_a_typed_error() {
    let cgi = start(&[("fail.sh", "#!/bin/sh\nexit 7\n")], false).await;
    let reply = request(&cgi, "POST", "/fail", b"{}", Some(&cgi.token)).await;
    assert_eq!(reply.status, 502);
    assert_eq!(json(&reply)["error"]["code"], "handler_exit");
    assert_eq!(json(&reply)["error"]["exit_code"], 7);
}

#[cfg(unix)]
#[tokio::test]
async fn shell_handlers_enforce_auth_method_route_and_hidden_path_rules() {
    let cgi = start(&[("ok.sh", "#!/bin/sh\nprintf ok\n")], false).await;
    assert_eq!(request(&cgi, "POST", "/ok", b"", None).await.status, 401);
    assert_eq!(
        request(&cgi, "GET", "/ok", b"", Some(&cgi.token))
            .await
            .status,
        405
    );
    assert_eq!(
        request(&cgi, "POST", "/not-found", b"", Some(&cgi.token))
            .await
            .status,
        404
    );
    for path in ["/../secret", "/%2e%2e/secret", "/.hidden"] {
        assert_eq!(
            request(&cgi, "POST", path, b"", Some(&cgi.token))
                .await
                .status,
            400,
            "{path}"
        );
    }
}

#[cfg(unix)]
#[tokio::test]
async fn shell_handler_symlinks_and_request_body_over_limit_are_rejected() {
    use std::os::unix::fs::symlink;
    let cgi = start(&[("ok.sh", "#!/bin/sh\nprintf ok\n")], false).await;
    let outside = cgi._root.path().join("outside");
    fs::write(&outside, "#!/bin/sh\nprintf secret").unwrap();
    symlink(&outside, cgi._root.path().join("handlers/linked.sh")).unwrap();
    assert_eq!(
        request(&cgi, "POST", "/linked", b"", Some(&cgi.token))
            .await
            .status,
        404
    );
    let body = vec![b'x'; 8 * 1024 * 1024 + 1];
    let reply = request(&cgi, "POST", "/ok", &body, Some(&cgi.token)).await;
    assert_eq!(reply.status, 413);
    assert_eq!(json(&reply)["error"]["code"], "request_too_large");
}

#[cfg(unix)]
#[tokio::test]
async fn shell_handler_output_over_limit_is_a_typed_error() {
    let cgi = start(
        &[(
            "large.sh",
            "#!/bin/sh\ndd if=/dev/zero bs=8388609 count=1 2>/dev/null\n",
        )],
        false,
    )
    .await;
    let reply = request(&cgi, "POST", "/large", b"", Some(&cgi.token)).await;
    assert_eq!(reply.status, 502);
    assert_eq!(json(&reply)["error"]["code"], "response_too_large");
}

#[tokio::test]
async fn slow_handler_is_stopped_at_the_studio_call_deadline() {
    #[cfg(unix)]
    let script = "#!/bin/sh\nsleep 30\nprintf late\n";
    #[cfg(windows)]
    let script = "Start-Sleep -Seconds 30; [Console]::Out.Write('late')";
    let handler = if cfg!(windows) { "slow.ps1" } else { "slow.sh" };
    let cgi = start(&[(handler, script)], false).await;
    let reply = tokio::time::timeout(
        Duration::from_secs(30),
        request(&cgi, "POST", "/slow", b"", Some(&cgi.token)),
    )
    .await
    .expect("CGI deadline response watchdog");
    assert_eq!(reply.status, 504);
    assert_eq!(json(&reply)["error"]["code"], "handler_timeout");
}

#[cfg(windows)]
#[tokio::test]
async fn powershell_and_cmd_handlers_roundtrip_stdin_and_stdout() {
    let cgi = start(
        &[
            (
                "echo.ps1",
                "$text = [Console]::In.ReadToEnd(); [Console]::Out.Write($text)",
            ),
            ("cmd.cmd", "@echo off\r\nfindstr /R /C:\".*\"\r\n"),
        ],
        false,
    )
    .await;
    let unicode = "{\"text\":\"caf\u{e9}\"}\r\n".as_bytes();
    let unauthorized = request(&cgi, "POST", "/echo", unicode, Some("wrong-token")).await;
    assert_eq!(unauthorized.status, 401);
    let powershell = request(&cgi, "POST", "/echo", unicode, Some(&cgi.token)).await;
    assert_eq!(powershell.status, 200);
    assert_eq!(
        powershell.body,
        String::from_utf8_lossy(unicode).replace("\r\n", "\n")
    );

    let cmd_body = b"plain text\n";
    let cmd = request(&cgi, "POST", "/cmd", cmd_body, Some(&cgi.token)).await;
    assert_eq!(cmd.status, 200);
    assert_eq!(
        cmd.body.replace("\r\n", "\n"),
        String::from_utf8_lossy(cmd_body)
    );
}

#[cfg(windows)]
#[tokio::test]
async fn strict_policy_omits_execution_policy_bypass_and_runs_powershell_handler() {
    let cgi = start(&[("echo.ps1", "[Console]::Out.Write('ok')")], true).await;
    let reply = request(&cgi, "POST", "/echo", b"", Some(&cgi.token)).await;
    assert_eq!(reply.status, 200);
    assert_eq!(reply.body, "ok");
}

#[cfg(windows)]
#[tokio::test]
async fn windows_hidden_handlers_and_path_traversal_are_rejected() {
    let cgi = start(&[("secret.ps1", "[Console]::Out.Write('secret')")], false).await;
    let path = cgi._root.path().join("handlers/secret.ps1");
    let status = std::process::Command::new("attrib.exe")
        .args(["+H", path.to_str().unwrap()])
        .status()
        .unwrap();
    assert!(status.success(), "mark fixture handler hidden");
    assert_eq!(
        request(&cgi, "POST", "/secret", b"", Some(&cgi.token))
            .await
            .status,
        404
    );
    assert_eq!(
        request(&cgi, "POST", "/../secret", b"", Some(&cgi.token))
            .await
            .status,
        400
    );
}
