mod handler;

use bytes::Bytes;
use clap::Parser;
use http_body_util::{BodyExt, Full, Limited};
use hyper::{Method, Request, Response, StatusCode, body::Incoming, header, server::conn::http1};
use hyper_util::rt::{TokioIo, TokioTimer};
use std::{
    convert::Infallible,
    fs::OpenOptions,
    io::{self, Write},
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use subtle::ConstantTimeEq;
use tokio::{
    io::AsyncWriteExt,
    net::{TcpListener, TcpStream},
    sync::Semaphore,
};

// Studio #177 AppHost: src/apps/host.rs MAX_DATA/WAIT and src/apps/mod.rs CALLS.
const MAX_BYTES: usize = 8 * 1024 * 1024;
const DEADLINE: Duration = Duration::from_secs(25);
const MAX_CONNECTIONS: usize = 4;
const ENDPOINT_ENV: &str = "SHELLBOY_SERVICE_ENDPOINT_FILE";

#[derive(Parser)]
#[command(
    version,
    about = "Run local POST handlers from FOLDER/handlers",
    after_help = "Docs: https://github.com/tya5/shellboy-services/blob/main/README.md#cgi-limits\nRepository: https://github.com/tya5/shellboy-services"
)]
struct Args {
    folder: PathBuf,
    /// Use the host's PowerShell execution policy instead of Bypass.
    #[arg(long)]
    strict_policy: bool,
}

struct Server {
    root: PathBuf,
    bearer: String,
    strict_policy: bool,
}

#[tokio::main]
async fn main() -> std::process::ExitCode {
    match serve(Args::parse()).await {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("shellboy-cgi: {error}");
            std::process::ExitCode::FAILURE
        }
    }
}

async fn serve(args: Args) -> io::Result<()> {
    let root = args.folder.canonicalize()?;
    let meta = root.join("handlers").symlink_metadata()?;
    if !meta.is_dir() || !handler::ordinary(&meta) {
        return Err(io::Error::other(
            "handlers must be a real, visible directory",
        ));
    }
    let endpoint = std::env::var_os(ENDPOINT_ENV)
        .ok_or_else(|| io::Error::other("SHELLBOY_SERVICE_ENDPOINT_FILE is required"))?;
    let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).await?;
    let mut secret = [0u8; 32];
    getrandom::fill(&mut secret).map_err(|_| io::Error::other("cannot generate endpoint token"))?;
    let token = secret
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>();
    publish(Path::new(&endpoint), listener.local_addr()?.port(), &token)?;
    if let Some(address) = std::env::var_os("SHELLBOY_CGI_TEST_READY_ADDR") {
        let mut signal = TcpStream::connect(address.to_string_lossy().as_ref()).await?;
        signal.write_all(b"ready").await?;
    }
    let state = Arc::new(Server {
        root,
        bearer: format!("Bearer {token}"),
        strict_policy: args.strict_policy,
    });
    let slots = Arc::new(Semaphore::new(MAX_CONNECTIONS));
    loop {
        let permit = slots
            .clone()
            .acquire_owned()
            .await
            .expect("server owns semaphore");
        let (socket, _) = listener.accept().await?;
        let state = state.clone();
        tokio::spawn(async move {
            let _permit = permit;
            let start = tokio::time::Instant::now();
            let service = hyper::service::service_fn(move |request| {
                let state = state.clone();
                async move {
                    let response =
                        tokio::time::timeout_at(start + DEADLINE, handle(&state, request))
                            .await
                            .unwrap_or_else(|_| {
                                failure(StatusCode::GATEWAY_TIMEOUT, "handler_timeout")
                            });
                    Ok::<_, Infallible>(response)
                }
            });
            let connection = http1::Builder::new()
                .keep_alive(false)
                .auto_date_header(false)
                .timer(TokioTimer::new())
                .header_read_timeout(DEADLINE)
                .serve_connection(TokioIo::new(socket), service);
            let _ = tokio::time::timeout_at(start + DEADLINE, connection).await;
        });
    }
}

fn publish(path: &Path, port: u16, token: &str) -> io::Result<()> {
    let mut options = OpenOptions::new();
    options.write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(0x0020_0000); // FILE_FLAG_OPEN_REPARSE_POINT
    }
    let mut file = options
        .open(path)
        .map_err(|_| io::Error::other("cannot open the supervisor endpoint file"))?;
    let meta = file.metadata()?;
    if !meta.is_file() || !handler::ordinary(&meta) || meta.len() != 0 {
        return Err(io::Error::other(
            "expected an empty regular supervisor endpoint file",
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if meta.uid() != unsafe { libc::geteuid() } || meta.mode() & 0o077 != 0 || meta.nlink() != 1
        {
            return Err(io::Error::other(
                "supervisor endpoint file is not owner-only",
            ));
        }
    }
    file.write_all(
        serde_json::json!({"port": port, "token": token})
            .to_string()
            .as_bytes(),
    )?;
    file.flush()
}

async fn handle(state: &Server, request: Request<Incoming>) -> Response<Full<Bytes>> {
    let mut auth = request.headers().get_all(header::AUTHORIZATION).iter();
    if !auth
        .next()
        .is_some_and(|value| bool::from(value.as_bytes().ct_eq(state.bearer.as_bytes())))
        || auth.next().is_some()
    {
        return failure(StatusCode::UNAUTHORIZED, "invalid_bearer");
    }
    if request.method() != Method::POST {
        let mut result = failure(StatusCode::METHOD_NOT_ALLOWED, "post_required");
        result
            .headers_mut()
            .insert(header::ALLOW, header::HeaderValue::from_static("POST"));
        return result;
    }
    let name = request.uri().path().strip_prefix('/').unwrap_or_default();
    if name.is_empty()
        || request.uri().query().is_some()
        || !name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
    {
        return failure(StatusCode::BAD_REQUEST, "invalid_handler_path");
    }
    let Some(command) = handler::command(&state.root, name, state.strict_policy) else {
        return failure(StatusCode::NOT_FOUND, "handler_not_found");
    };
    let input = match Limited::new(request.into_body(), MAX_BYTES).collect().await {
        Ok(body) => body.to_bytes(),
        Err(error) if error.is::<http_body_util::LengthLimitError>() => {
            return failure(StatusCode::PAYLOAD_TOO_LARGE, "request_too_large");
        }
        Err(_) => return failure(StatusCode::BAD_REQUEST, "invalid_body"),
    };
    if std::str::from_utf8(&input).is_err() {
        return failure(StatusCode::BAD_REQUEST, "invalid_utf8");
    }
    let result = match handler::run(command, input).await {
        Ok(output) => output,
        Err(handler::Failure::Exit(exit_code)) => {
            return response(
                StatusCode::BAD_GATEWAY,
                "application/json",
                serde_json::json!({"error":{"code":"handler_exit", "exit_code":exit_code}})
                    .to_string()
                    .into(),
            );
        }
        Err(handler::Failure::Size) => {
            return failure(StatusCode::BAD_GATEWAY, "response_too_large");
        }
        Err(handler::Failure::Io) => return failure(StatusCode::BAD_GATEWAY, "handler_io"),
    };
    let Ok(output) = String::from_utf8(result) else {
        return failure(StatusCode::BAD_GATEWAY, "invalid_handler_utf8");
    };
    #[cfg(windows)]
    let output = output.replace("\r\n", "\n");
    let content_type = if serde_json::from_str::<serde_json::Value>(&output).is_ok() {
        "application/json"
    } else {
        "text/plain; charset=utf-8"
    };
    if output.len() + head_len(content_type, output.len()) > MAX_BYTES {
        return failure(StatusCode::BAD_GATEWAY, "response_too_large");
    }
    response(StatusCode::OK, content_type, output.into())
}

fn head_len(content_type: &str, length: usize) -> usize {
    // AppHost counts the status line and headers toward the limit. Hyper's date header is disabled.
    format!("HTTP/1.0 200 OK\r\ncontent-type: {content_type}\r\ncontent-length: {length}\r\nconnection: close\r\n\r\n").len()
}

fn failure(status: StatusCode, code: &str) -> Response<Full<Bytes>> {
    response(
        status,
        "application/json",
        serde_json::json!({"error":{"code":code}})
            .to_string()
            .into(),
    )
}

fn response(status: StatusCode, content_type: &'static str, body: Bytes) -> Response<Full<Bytes>> {
    Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, content_type)
        .header(header::CONTENT_LENGTH, body.len())
        .header(header::CONNECTION, "close")
        .body(Full::new(body))
        .expect("valid HTTP response")
}
