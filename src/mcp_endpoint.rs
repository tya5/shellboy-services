use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
use serde::{Deserialize, Serialize};
use url::Url;

#[derive(Deserialize, Serialize)]
pub struct Endpoint {
    pub url: Url,
    pub headers: Vec<(String, String)>,
}

impl Endpoint {
    pub fn new(url: Url, headers: Vec<(String, String)>) -> Result<Self, &'static str> {
        let endpoint = Self { url, headers };
        endpoint.request_headers()?;
        Ok(endpoint)
    }

    pub fn request_headers(&self) -> Result<HeaderMap, &'static str> {
        if !matches!(self.url.scheme(), "http" | "https")
            || self.url.host().is_none()
            || !self.url.username().is_empty()
            || self.url.password().is_some()
            || self.url.fragment().is_some()
        {
            return Err("Invalid MCP HTTP URL");
        }
        let mut result = HeaderMap::new();
        for (name, value) in &self.headers {
            let name =
                HeaderName::from_bytes(name.as_bytes()).map_err(|_| "Invalid MCP HTTP header")?;
            if matches!(
                name.as_str(),
                "accept"
                    | "content-type"
                    | "content-length"
                    | "transfer-encoding"
                    | "host"
                    | "connection"
                    | "upgrade"
                    | "proxy-authorization"
                    | "mcp-session-id"
                    | "mcp-protocol-version"
            ) || result.contains_key(&name)
            {
                return Err("Reserved or duplicate MCP HTTP header");
            }
            let mut value = HeaderValue::from_str(value).map_err(|_| "Invalid MCP HTTP header")?;
            value.set_sensitive(true);
            result.insert(name, value);
        }
        Ok(result)
    }
}
