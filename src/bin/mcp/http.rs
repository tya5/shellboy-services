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
    if session.id.is_some() && session.delete().await.is_err() {
        eprintln!("mcp_http_cleanup_failed: could not close the HTTP session for server {name:?}");
    }
    result.map_err(|error| {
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
        Some(media) if media.eq_ignore_ascii_case("text/event-stream") => true,
        Some(media) if media.eq_ignore_ascii_case("application/json") => false,
        _ => {
            return Err(io::Error::other(
                "Unsupported MCP HTTP response content type",
            ));
        }
    };
    let mut body = Vec::new();
    let mut events = EventStream::default();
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
        if stream {
            if let Some(result) = events.push(&chunk, id)? {
                return Ok(result);
            }
        } else {
            body.extend_from_slice(&chunk);
        }
    }
    if !stream && let Some(result) = rpc_reply(&body, id)? {
        return Ok(result);
    }
    Err(io::Error::other(
        "MCP HTTP response did not contain the expected reply",
    ))
}

#[derive(Default)]
struct EventStream {
    line: Vec<u8>,
    data: Vec<u8>,
    after_cr: bool,
    saw_line: bool,
}

impl EventStream {
    fn push(&mut self, bytes: &[u8], id: u64) -> io::Result<Option<Value>> {
        for &byte in bytes {
            if std::mem::replace(&mut self.after_cr, byte == b'\r') && byte == b'\n' {
                continue;
            }
            if !matches!(byte, b'\n' | b'\r') {
                self.line.push(byte);
                continue;
            }
            let mut line = self.line.as_slice();
            if !std::mem::replace(&mut self.saw_line, true) {
                line = line.strip_prefix(b"\xef\xbb\xbf").unwrap_or(line);
            }
            if line.is_empty() && !self.data.is_empty() {
                let result = rpc_reply(&self.data, id)?;
                self.data.clear();
                if result.is_some() {
                    return Ok(result);
                }
            } else if let Some(data) = line
                .strip_prefix(b"data:")
                .or_else(|| (line == b"data").then_some(&b""[..]))
            {
                self.data
                    .extend_from_slice(data.strip_prefix(b" ").unwrap_or(data));
                self.data.push(b'\n');
            }
            self.line.clear();
        }
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn post_event_stream_accepts_split_crlf_and_cr_delimiters() {
        let mut stream = EventStream::default();
        assert_eq!(stream.push(b"\xef\xbb", 2).unwrap(), None);
        assert_eq!(stream.push(b"\xbf: comment\r", 2).unwrap(), None);
        assert_eq!(
            stream.push(b"\ndata: {\"jsonrpc\":\"2.0\",\r", 2).unwrap(),
            None
        );
        assert_eq!(
            stream
                .push(b"\ndata: \"id\":2,\"result\":true}\r", 2)
                .unwrap(),
            None
        );
        assert_eq!(stream.push(b"\r", 2).unwrap(), Some(json!(true)));
    }
}
