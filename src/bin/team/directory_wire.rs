use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

pub(super) type Result<T> = std::result::Result<T, &'static str>;
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(super) const WIRE_LIMIT: usize = 8 * 1024 * 1024;
const UNAVAILABLE: &str = "directory_unavailable";

#[derive(Deserialize, Serialize)]
#[serde(tag = "command", rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum Request {
    Publish {
        members: Option<String>,
        policy: String,
    },
    ExecBinding,
    Reach {
        incoming: bool,
    },
    Lookup {
        key: String,
    },
    Check {
        key: String,
        submission: Option<Submission>,
    },
    Confirm {
        key: String,
        operation: String,
        message: String,
    },
    SetDeny {
        member: String,
        deny: bool,
    },
    Entitlements {
        after: i64,
    },
    Activity {
        after: i64,
    },
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ExecEndpoint {
    pub container: String,
    pub binary: PathBuf,
    pub config: PathBuf,
}

#[derive(Deserialize, Serialize)]
pub(super) struct Submission {
    pub epoch: String,
    pub saved_operation: Option<String>,
    pub bytes: usize,
    pub request_limit: usize,
    pub answer_limit: usize,
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[derive(Deserialize, Serialize)]
pub(super) struct Admission {
    pub operation: String,
    pub answer_bytes: usize,
    pub message: Option<String>,
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[derive(Deserialize, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub(super) enum Check {
    Absent,
    Prepared { admission: Admission },
    Confirmed { admission: Admission },
}

#[derive(Deserialize, Serialize)]
#[serde(untagged)]
pub(super) enum Response {
    Ok { result: serde_json::Value },
    Err { error: String },
}

pub(super) fn live_platform() -> Result<()> {
    if cfg!(any(target_os = "linux", target_os = "macos")) {
        Ok(())
    } else {
        Err("unsupported_platform")
    }
}

pub(super) async fn call<T: serde::de::DeserializeOwned>(
    path: &Path,
    request: Request,
) -> Result<T> {
    live_platform()?;
    match send(path, request).await? {
        Response::Ok { result } => serde_json::from_value(result).map_err(|_| UNAVAILABLE),
        Response::Err { error } => Err(match error.as_str() {
            "directory_forbidden" => "directory_forbidden",
            "invalid_directory_input" => "invalid_directory_input",
            "rejected-no-edge" => "rejected-no-edge",
            "rejected-inactive" => "rejected-inactive",
            "source_owned_by_scim" => "source_owned_by_scim",
            "unknown_member" => "unknown_member",
            "too-large" => "too-large",
            _ => UNAVAILABLE,
        }),
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
async fn send(path: &Path, request: Request) -> Result<Response> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    if !path.is_absolute() {
        return Err("invalid_directory_input");
    }
    let data = serde_json::to_vec(&request).map_err(|_| UNAVAILABLE)?;
    if data.len() > WIRE_LIMIT {
        return Err("invalid_directory_input");
    }
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        let mut stream = tokio::net::UnixStream::connect(path).await?;
        stream.write_all(&data).await?;
        stream.shutdown().await?;
        let mut reply = Vec::new();
        stream
            .take(WIRE_LIMIT as u64 + 1)
            .read_to_end(&mut reply)
            .await?;
        if reply.len() > WIRE_LIMIT {
            return Err(std::io::Error::other(UNAVAILABLE));
        }
        Ok::<_, std::io::Error>(reply)
    })
    .await
    .map_err(|_| UNAVAILABLE)?
    .map_err(|_| UNAVAILABLE)
    .and_then(|reply| serde_json::from_slice(&reply).map_err(|_| UNAVAILABLE))
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
async fn send(_: &Path, _: Request) -> Result<Response> {
    Err("unsupported_platform")
}
