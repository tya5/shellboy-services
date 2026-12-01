use super::{FRAME, TEXT_FRAME, TEXT_LIMIT, encode_frame, failure, frame_fits};
use serde::Deserialize;
use serde_json::{Value, value::RawValue};
use std::{future::Future, io};
use tokio::{
    io::{
        AsyncBufRead, AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt,
        BufReader,
    },
    time::{Duration, timeout},
};

pub(super) const FRAME_WATCHDOG: Duration = Duration::from_secs(2);

pub(super) fn request_limit(value: &Value) -> usize {
    if value["method"] == "write" {
        TEXT_FRAME
    } else {
        FRAME
    }
}

#[derive(Deserialize)]
struct WriteFrame<'a> {
    #[serde(borrow)]
    params: WriteParams<'a>,
}

#[derive(Deserialize)]
struct WriteParams<'a> {
    #[serde(borrow)]
    content: &'a RawValue,
}

pub(super) fn validate_request(raw: &[u8], request: &Value) -> Result<(), &'static str> {
    if request["method"] == "write" {
        let content = request["params"]["content"]
            .as_str()
            .ok_or("invalid_request")?;
        let write: WriteFrame<'_> = serde_json::from_slice(raw).map_err(|_| "invalid_request")?;
        if !frame_fits(raw, Some(write.params.content)) {
            return Err("invalid_request");
        }
        if content.len() > TEXT_LIMIT {
            return Err("buffer_too_large");
        }
    } else if !frame_fits(raw, None) {
        return Err("invalid_request");
    }
    Ok(())
}

pub(super) fn reply_limit(value: &Value) -> usize {
    match value["method"].as_str() {
        Some("read") => TEXT_FRAME,
        Some("terminal") => super::TERMINAL_OUTPUT_LIMIT * 6 + FRAME,
        _ => FRAME,
    }
}

pub(super) async fn read_frame(
    reader: &mut (impl AsyncBufRead + Unpin),
    limit: usize,
) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    reader
        .take(limit as u64)
        .read_until(b'\n', &mut bytes)
        .await?;
    if bytes.ends_with(b"\n") {
        Ok(bytes)
    } else if bytes.len() == limit {
        Err(io::ErrorKind::InvalidData.into())
    } else {
        Err(io::ErrorKind::UnexpectedEof.into())
    }
}

pub(super) async fn exchange(
    mut stream: impl AsyncRead + AsyncWrite + Unpin,
    frame: &[u8],
    limit: usize,
) -> Result<Value, &'static str> {
    timeout(FRAME_WATCHDOG, stream.write_all(frame))
        .await
        .map_err(|_| "no_editor")?
        .map_err(|_| "no_editor")?;
    let mut reader = BufReader::new(&mut stream);
    // Waiting for a reply to begin is not a partial frame.
    if reader
        .fill_buf()
        .await
        .map_err(|_| "reply_unknown")?
        .is_empty()
    {
        return Err("reply_unknown");
    }
    let raw = timeout(FRAME_WATCHDOG, read_frame(&mut reader, limit))
        .await
        .map_err(|_| "reply_unknown")?
        .map_err(|_| "reply_unknown")?;
    let reply: Value = serde_json::from_slice(&raw).map_err(|_| "reply_unknown")?;
    if reply["ok"] == true || (reply["ok"] == false && reply["error"]["code"].is_string()) {
        Ok(reply)
    } else {
        Err("reply_unknown")
    }
}

pub(super) async fn serve_request<F, R>(
    stream: impl AsyncRead + AsyncWrite + Unpin,
    dispatch: &F,
) -> io::Result<()>
where
    F: Fn(Value) -> R,
    R: Future<Output = Value>,
{
    let (reader, mut writer) = tokio::io::split(stream);
    let mut reader = BufReader::new(reader);
    let request = match timeout(FRAME_WATCHDOG, read_frame(&mut reader, TEXT_FRAME)).await? {
        Ok(raw) => serde_json::from_slice(&raw)
            .map_err(|_| "invalid_request")
            .and_then(|request| {
                validate_request(&raw, &request)?;
                Ok(request)
            }),
        Err(error) if error.kind() == io::ErrorKind::InvalidData => Err("invalid_request"),
        Err(error) => return Err(error),
    };
    tokio::select! {
        biased;
        // EOF cancels the in-flight dispatch; a second frame is not allowed either.
        _ = reader.read_u8() => Ok(()),
        result = async {
            let (reply, limit) = match request {
                Ok(request) => {
                    let limit = reply_limit(&request);
                    (dispatch(request).await, limit)
                }
                Err(code) => (failure(code), FRAME),
            };
            timeout(FRAME_WATCHDOG, writer.write_all(&encode_frame(&reply, limit)?)).await?
        } => result,
    }
}
