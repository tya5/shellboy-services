//! Local editor channel shared by the ACP bridge and the stateless CLI.
use serde_json::Value;

#[cfg(unix)]
mod unix;
#[cfg(unix)]
pub use unix::SessionSocket;

pub const FRAME: usize = 4096;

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
