//! Local editor channel shared by the ACP bridge and the stateless CLI.
use serde_json::Value;

#[cfg(any(unix, windows))]
mod framing;
#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::SessionSocket;
#[cfg(unix)]
mod unix;
#[cfg(unix)]
pub use unix::SessionSocket;

/// Dispatch output whose ownership may depend on publishing the whole frame.
#[cfg(any(unix, windows))]
pub struct Reply {
    value: Value,
    published: Option<Box<dyn FnOnce() + Send>>,
}

#[cfg(any(unix, windows))]
impl From<Value> for Reply {
    fn from(value: Value) -> Self {
        Self {
            value,
            published: None,
        }
    }
}

#[cfg(any(unix, windows))]
impl Reply {
    pub fn on_published(value: Value, published: impl FnOnce() + Send + 'static) -> Self {
        Self {
            value,
            published: Some(Box::new(published)),
        }
    }
}

pub const FRAME: usize = 4096;
pub const ACP_FRAME: usize = 1024 * 1024;
pub const TEXT_LIMIT: usize = 1024 * 1024;
// A JSON-escaped byte can occupy six wire bytes (e.g. \u0000).
const JSON_ESCAPE: usize = 6;
pub const TEXT_FRAME: usize = TEXT_LIMIT * JSON_ESCAPE + FRAME;

// Budget one share of an ACP frame per admitted socket connection. Reserve
// the control envelope and round decoded capture down to a power of two.
pub const CONNECTION_LIMIT: usize = 4;
pub const TERMINAL_OUTPUT_LIMIT: usize =
    1 << ((ACP_FRAME / CONNECTION_LIMIT - FRAME) / JSON_ESCAPE).ilog2();
pub const TERMINAL_OUTPUT_FRAME: usize = TERMINAL_OUTPUT_LIMIT * JSON_ESCAPE + FRAME;

/// Only the original bytes inside the designated JSON string quotes count as text.
/// `wire` includes the terminating newline.
pub fn frame_fits(wire: &[u8], text: Option<&serde_json::value::RawValue>) -> bool {
    let payload = match text {
        Some(text) => {
            let Some(body) = text
                .get()
                .strip_prefix('"')
                .and_then(|s| s.strip_suffix('"'))
            else {
                return false;
            };
            body.len()
        }
        None => 0,
    };
    wire.len() <= TEXT_FRAME
        && wire
            .len()
            .checked_sub(payload)
            .is_some_and(|control| control <= FRAME)
}

#[cfg(any(unix, windows))]
fn encode_frame(value: &Value, limit: usize) -> std::io::Result<Vec<u8>> {
    let mut bytes = serde_json::to_vec(value)?;
    bytes.push(b'\n');
    if bytes.len() > limit {
        return Err(std::io::ErrorKind::InvalidData.into());
    }
    Ok(bytes)
}

#[cfg(unix)]
pub(crate) fn bounded_control_reply(reply: Value, too_large: &str) -> Value {
    match encode_frame(&reply, FRAME) {
        Ok(_) => reply,
        Err(_) => failure(too_large),
    }
}

pub fn failure(code: &str) -> Value {
    serde_json::json!({"ok":false,"error":{"code":code}})
}

/// `reply_unknown` means the full request was sent but no valid reply was received.
pub async fn request(value: Value) -> Result<Value, &'static str> {
    #[cfg(unix)]
    {
        unix::request(value).await
    }
    #[cfg(windows)]
    {
        windows::request(value).await
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = value;
        Err("no_editor")
    }
}

#[cfg(any(unix, windows))]
fn valid_thread(thread: &str) -> bool {
    thread.len() == 36
        && thread.bytes().enumerate().all(|(i, b)| match i {
            8 | 13 | 18 | 23 => b == b'-',
            _ => b.is_ascii_digit() || (b'a'..=b'f').contains(&b),
        })
}
