//! Local editor channel shared by the ACP bridge and the stateless CLI.
use serde_json::Value;

#[cfg(unix)]
mod unix;
#[cfg(unix)]
pub use unix::SessionSocket;

pub const FRAME: usize = 4096;
pub const TEXT_LIMIT: usize = 1024 * 1024;
// A JSON-escaped byte can occupy six wire bytes (e.g. \u0000).
pub const TEXT_FRAME: usize = TEXT_LIMIT * 6 + FRAME;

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

#[cfg(unix)]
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
    #[cfg(not(unix))]
    {
        let _ = value;
        Err("no_editor")
    }
}
