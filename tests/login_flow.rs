#[cfg(unix)]
mod unix_flow {
    use std::{fs, os::unix::fs::PermissionsExt, process::Stdio, time::Duration};
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
        process::Command,
        time::timeout,
    };

    const WATCHDOG: Duration = Duration::from_secs(60);

    #[tokio::test]
    async fn loopback_pkce_flow_exchanges_code_with_fake_local_oauth_server() {
        timeout(WATCHDOG, async {
            let root = tempfile::tempdir().unwrap();
            let server = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = server.local_addr().unwrap();
            let exchange = tokio::spawn(async move {
                let (mut socket, _) = timeout(Duration::from_secs(10), server.accept())
                    .await.expect("fake OAuth endpoint accept watchdog").unwrap();
                let mut request = Vec::new();
                let mut chunk = [0u8; 2048];
                timeout(Duration::from_secs(10), async {
                    loop {
                        let count = socket.read(&mut chunk).await.unwrap();
                        assert_ne!(count, 0, "OAuth client closed before token exchange");
                        request.extend_from_slice(&chunk[..count]);
                        if let Some(end) = request.windows(4).position(|part| part == b"\r\n\r\n") {
                            let headers = String::from_utf8_lossy(&request[..end]);
                            let length = headers.lines().find_map(|line| {
                                let (name, value) = line.split_once(':')?;
                                name.eq_ignore_ascii_case("content-length")
                                    .then(|| value.trim().parse::<usize>().ok()).flatten()
                            }).unwrap_or(0);
                            if request.len() >= end + 4 + length { break; }
                        }
                    }
                }).await.expect("OAuth form body read watchdog");
                let text = String::from_utf8(request).unwrap();
                let body = text.split_once("\r\n\r\n").unwrap().1;
                assert!(body.contains("grant_type=authorization_code"));
                assert!(body.contains("code=fake-code"));
                assert!(body.contains("code_verifier="));
                let payload = r#"{"access_token":"fake-access-secret","refresh_token":"fake-refresh-secret","expires_in":3600,"iss":"https://issuer.test"}"#;
                let response = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", payload.len(), payload);
                socket.write_all(response.as_bytes()).await.unwrap();
            });

            let opener_dir = root.path().join("bin");
            fs::create_dir(&opener_dir).unwrap();
            let url_log = root.path().join("authorization-url");
            let opener = opener_dir.join(if cfg!(target_os = "macos") { "open" } else { "xdg-open" });
            fs::write(&opener, r##"#!/bin/sh
python3 - "$1" "$AUTH_URL_LOG" <<'PY'
import sys, urllib.parse, urllib.request
url = sys.argv[1]
open(sys.argv[2], 'w').write(url)
params = urllib.parse.parse_qs(urllib.parse.urlparse(url).query)
redirect = params['redirect_uri'][0]
callback = redirect + '?' + urllib.parse.urlencode({'code':'fake-code','state':params['state'][0],'iss':'https://issuer.test'})
urllib.request.urlopen(callback, timeout=5).read()
PY
"##).unwrap();
            fs::set_permissions(&opener, fs::Permissions::from_mode(0o700)).unwrap();
            let store = root.path().join("private/tokens.json");
            let mut command = Command::new(env!("CARGO_BIN_EXE_shellboy-login"));
            command.env("PATH", format!("{}:{}", opener_dir.display(), std::env::var("PATH").unwrap()))
                .env("AUTH_URL_LOG", &url_log)
                .arg("--issuer").arg("https://issuer.test")
                .arg("--client-id").arg("fake-client")
                .arg("--authorize-url").arg("https://issuer.test/authorize")
                .arg("--token-url").arg(format!("http://{address}/token"))
                .arg("--expected-iss").arg("https://issuer.test")
                .arg("--store").arg(&store).arg("login")
                .stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
            let child = command.spawn().unwrap();
            let output = timeout(WATCHDOG, child.wait_with_output())
                .await.expect("login process watchdog").unwrap();
            timeout(Duration::from_secs(10), exchange).await.expect("fake OAuth server watchdog").unwrap();
            assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
            let authorization = fs::read_to_string(url_log).unwrap();
            let query: std::collections::HashMap<_, _> = url::Url::parse(&authorization).unwrap().query_pairs().into_owned().collect();
            assert_eq!(query.get("code_challenge_method").map(String::as_str), Some("S256"));
            assert!(!query.get("state").unwrap().is_empty());
            assert!(fs::read_to_string(&store).unwrap().contains("fake-access-secret"));
            assert_eq!(fs::metadata(store).unwrap().permissions().mode() & 0o777, 0o600);
            assert!(!String::from_utf8_lossy(&output.stdout).contains("fake-access-secret"));
        }).await.expect("loopback PKCE test watchdog");
    }
}
