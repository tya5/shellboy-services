use reqwest::{
    Client, Method, Response, StatusCode,
    header::{ACCEPT, CONTENT_TYPE, HeaderMap, HeaderValue},
};
use serde_json::{Value, json};
use shellboy_cgi::mcp_endpoint::Endpoint;
use std::{io, time::Duration};

const LIMIT: usize = 1024 * 1024;

struct Session<'a> {
    client: Client,
    endpoint: &'a Endpoint,
    headers: HeaderMap,
    id: Option<HeaderValue>,
    version: Option<HeaderValue>,
}

#[derive(Debug)]
struct Unauthorized(String);

impl std::fmt::Display for Unauthorized {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "mcp_http_unauthorized: server {:?} returned HTTP 401",
            self.0
        )
    }
}
impl std::error::Error for Unauthorized {}

pub async fn invoke(
    name: &str,
    endpoint: &Endpoint,
    method: &str,
    params: Value,
) -> io::Result<Value> {
    let client = Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(30))
        .build()
        .map_err(|_| io::Error::other("Cannot initialize MCP HTTP client"))?;
    let mut session = Session {
        client,
        endpoint,
        headers: endpoint.request_headers().map_err(io::Error::other)?,
        id: None,
        version: None,
    };
    let result = session.operation(method, params).await;
    let cleanup = if session.id.is_some() {
        session.delete().await
    } else {
        Ok(())
    };
    result
        .and_then(|value| cleanup.map(|()| value))
        .map_err(|error| {
            if error.kind() == io::ErrorKind::PermissionDenied {
                io::Error::new(io::ErrorKind::PermissionDenied, Unauthorized(name.into()))
            } else {
                error
            }
        })
}

impl Session<'_> {
    fn request(&self, method: Method) -> reqwest::RequestBuilder {
        let mut request = self
            .client
            .request(method, self.endpoint.url.clone())
            .headers(self.headers.clone())
            .header(ACCEPT, "application/json, text/event-stream");
        if let Some(id) = &self.id {
            request = request.header("mcp-session-id", id.clone());
        }
        if let Some(version) = &self.version {
            request = request.header("mcp-protocol-version", version.clone());
        }
        request
    }

    async fn operation(&mut self, method: &str, params: Value) -> io::Result<Value> {
        let reply = send(
            self.request(Method::POST)
                .json(&super::initialize_request()),
        )
        .await?;
        check_status(reply.status())?;
        self.id = reply
            .headers()
            .get("mcp-session-id")
            .cloned()
            .map(|mut id| {
                id.set_sensitive(true);
                id
            });
        let init = read_reply(reply, 1).await?;
        let version = super::negotiated_version(&init)
            .map_err(|_| io::Error::other("Invalid MCP HTTP protocol version"))?;
        self.version = Some(
            HeaderValue::from_str(version)
                .map_err(|_| io::Error::other("Invalid MCP HTTP protocol version"))?,
        );
        let notification = send(
            self.request(Method::POST)
                .json(&json!({"jsonrpc":"2.0","method":"notifications/initialized"})),
        )
        .await?;
        check_status(notification.status())?;
        if notification.status() != StatusCode::ACCEPTED {
            return Err(io::Error::other("Expected HTTP 202 for MCP notification"));
        }
        let reply = send(
            self.request(Method::POST)
                .json(&json!({"jsonrpc":"2.0","id":2,"method":method,"params":params})),
        )
        .await?;
        check_status(reply.status())?;
        read_reply(reply, 2).await
    }

    async fn delete(&self) -> io::Result<()> {
        let reply = send(self.request(Method::DELETE)).await?;
        if reply.status() == StatusCode::METHOD_NOT_ALLOWED {
            return Ok(());
        }
        check_status(reply.status())
    }
}

async fn send(request: reqwest::RequestBuilder) -> io::Result<Response> {
    request
        .send()
        .await
        .map_err(|_| io::Error::other("MCP HTTP request failed"))
}

fn check_status(status: StatusCode) -> io::Result<()> {
    match status {
        StatusCode::UNAUTHORIZED => Err(io::ErrorKind::PermissionDenied.into()),
        status if status.is_success() => Ok(()),
        status => Err(io::Error::other(format!(
            "MCP HTTP request returned status {}",
            status.as_u16()
        ))),
    }
}

fn rpc_reply(bytes: &[u8], id: u64) -> io::Result<Option<Value>> {
    let value: Value =
        serde_json::from_slice(bytes).map_err(|_| io::Error::other("Invalid MCP HTTP response"))?;
    if value["id"].as_u64() != Some(id) || value.get("method").is_some() {
        return Ok(None);
    }
    if value["jsonrpc"] != "2.0" || value.get("error").is_some() {
        return Err(io::Error::other("MCP HTTP JSON-RPC request failed"));
    }
    value
        .get("result")
        .cloned()
        .map(Some)
        .ok_or_else(|| io::Error::other("MCP HTTP response omitted result"))
}

async fn read_reply(mut reply: Response, id: u64) -> io::Result<Value> {
    let stream = match reply
        .headers()
        .get(CONTENT_TYPE)
        .and_then(|h| h.to_str().ok())
        .and_then(|h| h.split(';').next())
        .map(str::trim)
    {
        Some("text/event-stream") => true,
        Some("application/json") => false,
        _ => {
            return Err(io::Error::other(
                "Unsupported MCP HTTP response content type",
            ));
        }
    };
    let mut body = Vec::new();
    let mut event = Vec::new();
    let mut line_start = 0;
    let mut total = 0;
    while let Some(chunk) = reply
        .chunk()
        .await
        .map_err(|_| io::Error::other("MCP HTTP response read failed"))?
    {
        total += chunk.len();
        if total > LIMIT {
            return Err(io::Error::other("MCP HTTP response exceeds 1 MiB"));
        }
        let start = body.len();
        body.extend_from_slice(&chunk);
        if !stream {
            continue;
        }
        for end in (start..body.len()).filter(|&i| body[i] == b'\n') {
            let line = &body[line_start..end];
            line_start = end + 1;
            let line = line.strip_suffix(b"\r").unwrap_or(line);
            if line.is_empty() && !event.is_empty() {
                if let Some(result) = rpc_reply(&event, id)? {
                    return Ok(result);
                }
                event.clear();
            } else if let Some(data) = line.strip_prefix(b"data:") {
                event.extend_from_slice(data.strip_prefix(b" ").unwrap_or(data));
                event.push(b'\n');
            }
        }
    }
    if !stream && let Some(result) = rpc_reply(&body, id)? {
        return Ok(result);
    }
    Err(io::Error::other(
        "MCP HTTP response did not contain the expected reply",
    ))
}
