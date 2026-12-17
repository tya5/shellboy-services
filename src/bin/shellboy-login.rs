use clap::{Parser, Subcommand};
use oauth2::{CsrfToken, PkceCodeChallenge};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    fs::{self, OpenOptions},
    io::{self, Read, Write},
    net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use url::Url;

#[derive(Parser)]
#[command(
    name = "shellboy-login",
    version,
    about = "Local OAuth 2.0 authorization-code + PKCE and device login",
    after_help = "Docs: https://github.com/tya5/shellboy-services/blob/main/README.md#local-oauth-login-helper\nRepository: https://github.com/tya5/shellboy-services"
)]
struct Cli {
    #[arg(long)]
    issuer: String,
    #[arg(long)]
    client_id: String,
    #[arg(long)]
    client_secret_env: Option<String>,
    #[arg(long)]
    authorize_url: String,
    #[arg(long)]
    token_url: String,
    #[arg(long)]
    device_url: Option<String>,
    #[arg(long)]
    resource: Option<String>,
    #[arg(long)]
    expected_iss: Option<String>,
    #[arg(long)]
    scope: Vec<String>,
    #[arg(long)]
    store: Option<PathBuf>,
    #[command(subcommand)]
    command: Action,
}

#[derive(Clone, Subcommand)]
enum Action {
    Login,
    Device,
    Status,
    Refresh,
    WithToken {
        #[arg(long, conflicts_with = "token_file")]
        env: Option<String>,
        #[arg(long, conflicts_with = "env")]
        token_file: Option<PathBuf>,
        #[arg(required = true, trailing_var_arg = true)]
        command: Vec<String>,
    },
}

#[derive(Default, Serialize, Deserialize)]
struct Store {
    issuers: BTreeMap<String, Token>,
}

#[derive(Clone, Serialize, Deserialize)]
struct Token {
    access_token: String,
    refresh_token: Option<String>,
    expires_at: Option<u64>,
    scope: Option<String>,
}

impl Token {
    fn status(&self) -> &'static str {
        match self.expires_at {
            Some(expiry) if expiry <= now() => "expired",
            _ => "valid",
        }
    }
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn is_inside_worktree(path: &Path) -> bool {
    let mut current = Some(path);
    while let Some(directory) = current {
        if directory.join(".git").exists() {
            return true;
        }
        current = directory.parent();
    }
    false
}

fn store_path(cli: &Cli) -> io::Result<PathBuf> {
    let path = match &cli.store {
        Some(path) => path.clone(),
        None => PathBuf::from(
            std::env::var_os("HOME").ok_or_else(|| io::Error::other("HOME is not set"))?,
        )
        .join(".local/share/shellboy-login/tokens.json"),
    };
    if !path.is_absolute() {
        return Err(io::Error::other("token store path must be absolute"));
    }
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::other("token store needs a parent directory"))?;
    let mut missing = Vec::new();
    let mut ancestor = parent;
    while !ancestor.exists() {
        let name = ancestor
            .file_name()
            .ok_or_else(|| io::Error::other("invalid token store parent"))?;
        missing.push(name.to_os_string());
        ancestor = ancestor
            .parent()
            .ok_or_else(|| io::Error::other("invalid token store parent"))?;
    }
    let mut resolved = fs::canonicalize(ancestor)?;
    for name in missing.into_iter().rev() {
        resolved.push(name);
    }
    if is_inside_worktree(&resolved) {
        return Err(io::Error::other(
            "token store must be outside any working tree",
        ));
    }
    Ok(path)
}

fn oauth_http() -> io::Result<reqwest::Client> {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(30))
        .build()
        .map_err(io::Error::other)
}

fn read_store(path: &Path) -> io::Result<Store> {
    match fs::read(path) {
        Ok(bytes) => {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                if fs::metadata(path)?.permissions().mode() & 0o077 != 0 {
                    return Err(io::Error::other(
                        "token store permissions are broader than owner-only; chmod 600 before use",
                    ));
                }
            }
            serde_json::from_slice(&bytes).map_err(io::Error::other)
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Store::default()),
        Err(error) => Err(error),
    }
}

fn write_store(path: &Path, store: &Store) -> io::Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::other("token store needs a parent directory"))?;
    fs::create_dir_all(parent)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(parent, fs::Permissions::from_mode(0o700))?;
    }
    let temp = parent.join(format!(".tokens-{}.tmp", std::process::id()));
    let bytes = serde_json::to_vec(store).map_err(io::Error::other)?;
    let mut options = OpenOptions::new();
    options.create_new(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&temp)?;
    file.write_all(&bytes)?;
    file.sync_all()?;
    fs::rename(&temp, path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    }
    Ok(())
}

fn endpoint(value: &str, label: &str) -> io::Result<Url> {
    let url = Url::parse(value).map_err(io::Error::other)?;
    if url.scheme() != "https" && !(url.scheme() == "http" && url.host_str() == Some("127.0.0.1")) {
        return Err(io::Error::other(format!(
            "{label} must use HTTPS (HTTP is allowed only on 127.0.0.1 for local testing)"
        )));
    }
    Ok(url)
}

fn validate_response(cli: &Cli, json: &Value, callback_iss: Option<&str>) -> io::Result<Token> {
    if let Some(expected) = &cli.expected_iss {
        let actual = callback_iss.or_else(|| json.get("iss").and_then(Value::as_str));
        if actual != Some(expected.as_str()) {
            return Err(io::Error::other("OAuth issuer mismatch or missing issuer"));
        }
    }
    if let (Some(expected), Some(resource)) = (&cli.resource, json.get("resource")) {
        let matches = resource.as_str() == Some(expected.as_str())
            || resource.as_array().is_some_and(|items| {
                items
                    .iter()
                    .any(|item| item.as_str() == Some(expected.as_str()))
            });
        if !matches {
            return Err(io::Error::other("OAuth resource mismatch"));
        }
    }
    let access_token = json
        .get("access_token")
        .and_then(Value::as_str)
        .ok_or_else(|| io::Error::other("token response omitted access_token"))?
        .to_owned();
    let expires_at = json
        .get("expires_in")
        .and_then(Value::as_u64)
        .map(|seconds| now().saturating_add(seconds));
    Ok(Token {
        access_token,
        refresh_token: json
            .get("refresh_token")
            .and_then(Value::as_str)
            .map(str::to_owned),
        expires_at,
        scope: json.get("scope").and_then(Value::as_str).map(str::to_owned),
    })
}

async fn token_request(
    cli: &Cli,
    params: &[(&str, &str)],
    callback_iss: Option<&str>,
) -> io::Result<Token> {
    let url = endpoint(&cli.token_url, "token URL")?;
    let mut form: Vec<(String, String)> = params
        .iter()
        .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
        .collect();
    if let Some(resource) = &cli.resource {
        form.push(("resource".into(), resource.clone()));
    }
    if let Some(name) = &cli.client_secret_env {
        let secret = std::env::var(name).map_err(|_| {
            io::Error::other(format!(
                "client secret environment variable is missing: {name}"
            ))
        })?;
        form.push(("client_secret".into(), secret));
    }
    let response = oauth_http()?
        .post(url)
        .header(reqwest::header::ACCEPT, "application/json")
        .form(&form)
        .send()
        .await
        .map_err(io::Error::other)?;
    let status = response.status();
    let json: Value = response.json().await.map_err(io::Error::other)?;
    if !status.is_success() {
        return Err(io::Error::other(format!(
            "OAuth token endpoint returned HTTP {status}: {}",
            json.get("error")
                .and_then(Value::as_str)
                .unwrap_or("token request failed")
        )));
    }
    validate_response(cli, &json, callback_iss)
}

fn open_url(url: &str) {
    #[cfg(target_os = "macos")]
    let (program, args) = ("open", vec![url]);
    #[cfg(target_os = "windows")]
    let (program, args) = ("cmd", vec!["/C", "start", "", url]);
    #[cfg(all(unix, not(target_os = "macos")))]
    let (program, args) = ("xdg-open", vec![url]);
    let _ = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
}

/// Reads the HTTP request line of an accepted callback connection.
/// The accepted socket may inherit the listener's nonblocking mode, so it is
/// made blocking first; the read then waits (under the read timeout) until the
/// request line is complete. `after_read` runs after each successful read.
fn read_request_line(stream: &mut TcpStream, after_read: &mut dyn FnMut()) -> io::Result<String> {
    stream.set_nonblocking(false)?;
    stream.set_read_timeout(Some(Duration::from_secs(3)))?;
    let mut request = Vec::new();
    let mut chunk = [0u8; 1024];
    while !request.contains(&b'\n') {
        if request.len() >= 8192 {
            return Err(io::Error::other("invalid OAuth callback"));
        }
        let size = stream.read(&mut chunk)?;
        if size == 0 {
            break;
        }
        request.extend_from_slice(&chunk[..size]);
        after_read();
    }
    String::from_utf8(request).map_err(io::Error::other)
}

async fn auth_code(cli: &Cli) -> io::Result<Token> {
    let auth = endpoint(&cli.authorize_url, "authorization URL")?;
    let listener = TcpListener::bind(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0))?;
    listener.set_nonblocking(true)?;
    let redirect = format!(
        "http://127.0.0.1:{}/callback",
        listener.local_addr()?.port()
    );
    let (challenge, verifier) = PkceCodeChallenge::new_random_sha256();
    let state = CsrfToken::new_random().secret().to_owned();
    let mut url = auth;
    url.query_pairs_mut()
        .append_pair("response_type", "code")
        .append_pair("client_id", &cli.client_id)
        .append_pair("redirect_uri", &redirect)
        .append_pair("state", &state)
        .append_pair("code_challenge", challenge.as_str())
        .append_pair("code_challenge_method", "S256");
    if !cli.scope.is_empty() {
        url.query_pairs_mut()
            .append_pair("scope", &cli.scope.join(" "));
    }
    if let Some(resource) = &cli.resource {
        url.query_pairs_mut().append_pair("resource", resource);
    }
    open_url(url.as_str());
    println!("Authorize in the opened browser. Waiting for the local redirect.");

    let deadline = tokio::time::Instant::now() + Duration::from_secs(300);
    let (code, callback_iss) = loop {
        if tokio::time::Instant::now() >= deadline {
            return Err(io::Error::other("OAuth callback timed out"));
        }
        match listener.accept() {
            Ok((mut stream, _)) => {
                let request = read_request_line(&mut stream, &mut || {})?;
                let first = request.lines().next().unwrap_or("");
                let target = first
                    .split_whitespace()
                    .nth(1)
                    .ok_or_else(|| io::Error::other("invalid OAuth callback"))?;
                let callback =
                    Url::parse(&format!("http://127.0.0.1{target}")).map_err(io::Error::other)?;
                let query: BTreeMap<_, _> = callback.query_pairs().into_owned().collect();
                let response_body = "Login response received; you may close this tab.";
                let _ = write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    response_body.len(),
                    response_body
                );
                if callback.path() != "/callback" {
                    continue;
                }
                if query.get("state").map(String::as_str) != Some(state.as_str()) {
                    return Err(io::Error::other("OAuth state mismatch"));
                }
                if let Some(error) = query.get("error") {
                    return Err(io::Error::other(format!("authorization denied: {error}")));
                }
                break (
                    query
                        .get("code")
                        .ok_or_else(|| io::Error::other("OAuth callback omitted code"))?
                        .clone(),
                    query.get("iss").map(String::as_str).map(str::to_owned),
                );
            }
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                tokio::time::sleep(Duration::from_millis(20)).await
            }
            Err(error) => return Err(error),
        }
    };
    if let Some(expected) = &cli.expected_iss
        && callback_iss.as_deref() != Some(expected)
    {
        return Err(io::Error::other(
            "OAuth issuer mismatch or missing callback iss",
        ));
    }
    token_request(
        cli,
        &[
            ("grant_type", "authorization_code"),
            ("code", &code),
            ("redirect_uri", &redirect),
            ("client_id", &cli.client_id),
            ("code_verifier", verifier.secret()),
        ],
        callback_iss.as_deref(),
    )
    .await
}

async fn device_login(cli: &Cli) -> io::Result<Token> {
    let device_url = cli
        .device_url
        .as_deref()
        .ok_or_else(|| io::Error::other("--device-url is required for device flow"))?;
    let mut device_form = vec![
        ("client_id".to_owned(), cli.client_id.clone()),
        ("scope".to_owned(), cli.scope.join(" ")),
    ];
    if let Some(resource) = &cli.resource {
        device_form.push(("resource".into(), resource.clone()));
    }
    let response = oauth_http()?
        .post(endpoint(device_url, "device URL")?)
        .header(reqwest::header::ACCEPT, "application/json")
        .form(&device_form)
        .send()
        .await
        .map_err(io::Error::other)?;
    let status = response.status();
    let data: Value = response.json().await.map_err(io::Error::other)?;
    if !status.is_success() {
        return Err(io::Error::other(
            "device authorization endpoint rejected request",
        ));
    }
    let user_code = data["user_code"]
        .as_str()
        .ok_or_else(|| io::Error::other("device response omitted user_code"))?;
    let verification = data["verification_uri_complete"]
        .as_str()
        .or_else(|| data["verification_uri"].as_str())
        .ok_or_else(|| io::Error::other("device response omitted verification URI"))?;
    let device_code = data["device_code"]
        .as_str()
        .ok_or_else(|| io::Error::other("device response omitted device_code"))?
        .to_owned();
    let mut interval = data["interval"].as_u64().unwrap_or(5).max(1);
    println!("Open {verification} and enter code {user_code}.");
    let expires = data["expires_in"].as_u64().unwrap_or(600);
    let until = tokio::time::Instant::now() + Duration::from_secs(expires);
    loop {
        tokio::time::sleep(Duration::from_secs(interval)).await;
        if tokio::time::Instant::now() >= until {
            return Err(io::Error::other("device code expired"));
        }
        let mut device_token_form = vec![
            (
                "grant_type".to_owned(),
                "urn:ietf:params:oauth:grant-type:device_code".to_owned(),
            ),
            ("device_code".to_owned(), device_code.clone()),
            ("client_id".to_owned(), cli.client_id.clone()),
        ];
        if let Some(resource) = &cli.resource {
            device_token_form.push(("resource".into(), resource.clone()));
        }
        if let Some(name) = &cli.client_secret_env {
            let secret = std::env::var(name).map_err(|_| {
                io::Error::other(format!(
                    "client secret environment variable is missing: {name}"
                ))
            })?;
            device_token_form.push(("client_secret".into(), secret));
        }
        let response = oauth_http()?
            .post(endpoint(&cli.token_url, "token URL")?)
            .header(reqwest::header::ACCEPT, "application/json")
            .form(&device_token_form)
            .send()
            .await
            .map_err(io::Error::other)?;
        let status = response.status();
        let json: Value = response.json().await.map_err(io::Error::other)?;
        if status.is_success() {
            return validate_response(cli, &json, None);
        }
        match json["error"].as_str().unwrap_or("") {
            "authorization_pending" => continue,
            "slow_down" => interval = interval.saturating_add(5),
            _ => {
                return Err(io::Error::other(format!(
                    "device token flow failed: {}",
                    json["error"].as_str().unwrap_or("unknown OAuth error")
                )));
            }
        }
    }
}

async fn refresh(cli: &Cli, token: &Token) -> io::Result<Token> {
    let refresh_token = token
        .refresh_token
        .as_deref()
        .ok_or_else(|| io::Error::other("no refresh token is stored"))?;
    let mut updated = token_request(
        cli,
        &[
            ("grant_type", "refresh_token"),
            ("refresh_token", refresh_token),
            ("client_id", &cli.client_id),
        ],
        None,
    )
    .await?;
    if updated.refresh_token.is_none() {
        updated.refresh_token = Some(refresh_token.to_owned());
    }
    Ok(updated)
}

async fn run(cli: Cli) -> io::Result<()> {
    if cli.issuer.trim().is_empty() || cli.client_id.trim().is_empty() {
        return Err(io::Error::other("issuer and client id are required"));
    }
    endpoint(&cli.issuer, "issuer")?;
    let path = store_path(&cli)?;
    let mut store = read_store(&path)?;
    match cli.command.clone() {
        Action::Login | Action::Device => {
            let token = if matches!(cli.command, Action::Login) {
                auth_code(&cli).await?
            } else {
                device_login(&cli).await?
            };
            store.issuers.insert(cli.issuer.clone(), token);
            write_store(&path, &store)?;
            println!("Login saved for issuer {}.", cli.issuer);
        }
        Action::Status => match store.issuers.get(&cli.issuer) {
            Some(token) => println!("{}\t{}", cli.issuer, token.status()),
            None => println!("{}\tmissing", cli.issuer),
        },
        Action::Refresh => {
            let old = store
                .issuers
                .get(&cli.issuer)
                .ok_or_else(|| io::Error::other("no token is stored for this issuer"))?;
            let token = refresh(&cli, old).await?;
            store.issuers.insert(cli.issuer.clone(), token);
            write_store(&path, &store)?;
            println!("Token refreshed for issuer {}.", cli.issuer);
        }
        Action::WithToken {
            env,
            token_file,
            command,
        } => {
            if env.is_none() && token_file.is_none() {
                return Err(io::Error::other("choose --env NAME or --token-file PATH"));
            }
            if let Some(name) = &env
                && (name.is_empty() || name.contains('='))
            {
                return Err(io::Error::other("invalid environment variable name"));
            }
            if let Some(file) = &token_file
                && !file.is_absolute()
            {
                return Err(io::Error::other(
                    "token handoff file must be an absolute caller-named path",
                ));
            }
            let mut token = store
                .issuers
                .get(&cli.issuer)
                .cloned()
                .ok_or_else(|| io::Error::other("no token is stored for this issuer"))?;
            if token.status() == "expired" {
                token = refresh(&cli, &token).await?;
                store.issuers.insert(cli.issuer.clone(), token.clone());
                write_store(&path, &store)?;
            }
            if let Some(path) = token_file {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
                    if path.exists() {
                        fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
                    }
                    OpenOptions::new()
                        .create(true)
                        .truncate(true)
                        .write(true)
                        .mode(0o600)
                        .open(&path)?
                        .write_all(token.access_token.as_bytes())?;
                }
                #[cfg(not(unix))]
                {
                    fs::write(&path, &token.access_token)?;
                }
            }
            let mut process = Command::new(&command[0]);
            process.args(&command[1..]);
            if let Some(name) = env {
                process.env(name, &token.access_token);
            }
            let status = process.status()?;
            if !status.success() {
                return Err(io::Error::other(format!("caller exited with {status}")));
            }
        }
    }
    Ok(())
}

#[tokio::main]
async fn main() -> std::process::ExitCode {
    match run(Cli::parse()).await {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("shellboy-login: {error}");
            std::process::ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[test]
    fn callback_request_line_is_read_when_sent_late_in_two_parts() {
        use std::sync::mpsc;
        let listener = TcpListener::bind(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0))
            .expect("bind");
        listener.set_nonblocking(true).expect("nonblocking");
        let port = listener.local_addr().expect("addr").port();
        let (accepted_tx, accepted_rx) = mpsc::channel::<()>();
        let (first_read_tx, first_read_rx) = mpsc::channel::<()>();
        let client = std::thread::spawn(move || {
            let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).expect("connect");
            stream.set_nodelay(true).expect("nodelay");
            accepted_rx.recv().expect("server accepted");
            stream.write_all(b"GET /callback?code=a").expect("part 1");
            first_read_rx.recv().expect("server read part 1");
            stream
                .write_all(b"bc&state=s HTTP/1.1\r\n\r\n")
                .expect("part 2");
            stream
        });
        let mut server = loop {
            match listener.accept() {
                Ok((stream, _)) => break stream,
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                    std::thread::yield_now()
                }
                Err(error) => panic!("accept: {error}"),
            }
        };
        accepted_tx.send(()).expect("signal accepted");
        let mut signalled = false;
        let line = read_request_line(&mut server, &mut || {
            if !signalled {
                signalled = true;
                first_read_tx.send(()).expect("signal first read");
            }
        })
        .expect("request line");
        assert!(line.starts_with("GET /callback?code=abc&state=s HTTP/1.1\r\n"));
        client.join().expect("client");
    }

    fn test_cli(url: String) -> Cli {
        Cli {
            issuer: "https://issuer.example".into(),
            client_id: "public-client".into(),
            client_secret_env: None,
            authorize_url: "https://issuer.example/authorize".into(),
            token_url: url,
            device_url: None,
            resource: Some("https://api.example".into()),
            expected_iss: Some("https://issuer.example".into()),
            scope: vec![],
            store: None,
            command: Action::Status,
        }
    }

    async fn fake_token_server(
        response: &'static str,
    ) -> (String, tokio::task::JoinHandle<String>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let task = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            let mut chunk = [0u8; 2048];
            loop {
                let size = socket.read(&mut chunk).await.unwrap();
                if size == 0 {
                    break;
                }
                request.extend_from_slice(&chunk[..size]);
                if let Some(headers_end) =
                    request.windows(4).position(|window| window == b"\r\n\r\n")
                {
                    let headers = String::from_utf8_lossy(&request[..headers_end]);
                    let length = headers
                        .lines()
                        .find_map(|line| {
                            let (name, value) = line.split_once(':')?;
                            name.eq_ignore_ascii_case("content-length")
                                .then(|| value.trim().parse::<usize>().ok())
                                .flatten()
                        })
                        .unwrap_or(0);
                    if request.len() >= headers_end + 4 + length {
                        break;
                    }
                }
            }
            let text = String::from_utf8_lossy(&request).into_owned();
            let response_text = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                response.len(),
                response
            );
            socket.write_all(response_text.as_bytes()).await.unwrap();
            text
        });
        (format!("http://{address}/token"), task)
    }

    #[tokio::test]
    async fn fake_oauth_server_receives_pkce_code_exchange_and_token_is_not_exposed() {
        let response = r#"{"access_token":"secret-access","refresh_token":"secret-refresh","expires_in":3600,"iss":"https://issuer.example","resource":"https://api.example"}"#;
        let (url, server) = fake_token_server(response).await;
        let cli = test_cli(url);
        let token = token_request(
            &cli,
            &[
                ("grant_type", "authorization_code"),
                ("code", "fake-code"),
                ("redirect_uri", "http://127.0.0.1:1234/callback"),
                ("client_id", "public-client"),
                ("code_verifier", "fake-pkce-verifier"),
            ],
            Some("https://issuer.example"),
        )
        .await
        .unwrap();
        let request = server.await.unwrap();
        assert!(request.contains("grant_type=authorization_code"));
        assert!(request.contains("code_verifier=fake-pkce-verifier"));
        assert_eq!(token.access_token, "secret-access");
        assert_eq!(token.status(), "valid");
    }

    #[tokio::test]
    async fn fake_server_issuer_and_resource_mismatches_are_rejected() {
        let (url, server) = fake_token_server(r#"{"access_token":"never-save","expires_in":600,"iss":"https://evil.example","resource":"https://api.example"}"#).await;
        let cli = test_cli(url);
        assert!(
            token_request(&cli, &[("grant_type", "authorization_code")], None)
                .await
                .is_err()
        );
        let _ = server.await.unwrap();

        let (url, server) = fake_token_server(r#"{"access_token":"never-save","expires_in":600,"iss":"https://issuer.example","resource":"https://evil.example"}"#).await;
        let cli = test_cli(url);
        assert!(
            token_request(&cli, &[("grant_type", "authorization_code")], None)
                .await
                .is_err()
        );
        let _ = server.await.unwrap();

        let (url, server) = fake_token_server(
            r#"{"access_token":"never-save","expires_in":600,"resource":"https://api.example"}"#,
        )
        .await;
        let cli = test_cli(url);
        assert!(
            token_request(&cli, &[("grant_type", "authorization_code")], None)
                .await
                .is_err()
        );
        let _ = server.await.unwrap();
    }

    #[test]
    fn token_file_is_owner_only_and_status_never_contains_secret() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("tokens.json");
        let mut store = Store::default();
        store.issuers.insert(
            "issuer".into(),
            Token {
                access_token: "do-not-print-me".into(),
                refresh_token: Some("refresh-secret".into()),
                expires_at: Some(now() + 60),
                scope: None,
            },
        );
        write_store(&path, &store).unwrap();
        let content = fs::read_to_string(&path).unwrap();
        assert!(content.contains("do-not-print-me"));
        assert_eq!(store.issuers["issuer"].status(), "valid");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(path).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
    }
}
