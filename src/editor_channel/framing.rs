use super::{CONNECTION_LIMIT, FRAME, TEXT_FRAME, TEXT_LIMIT, encode_frame, failure, frame_fits};
use serde::Deserialize;
use serde_json::{Value, value::RawValue};
use std::{future::Future, io};
use tokio::{
    io::{
        AsyncBufRead, AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt,
        BufReader,
    },
    sync::oneshot,
    task::{JoinHandle, JoinSet},
    time::{Duration, timeout},
};

pub(super) struct Connections {
    closed: Option<oneshot::Sender<()>>,
    task: JoinHandle<()>,
}

impl Connections {
    pub(super) fn start<L, S, A, F, R, T>(
        mut listener: L,
        accept: impl Fn(L) -> A + Send + 'static,
        dispatch: F,
    ) -> Self
    where
        L: Send + 'static,
        S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
        A: Future<Output = io::Result<(L, Option<S>)>> + Send,
        F: Fn(Value) -> R + Send + Sync + 'static,
        R: Future<Output = T> + Send,
        T: Into<super::Reply>,
    {
        let (closed, mut close) = oneshot::channel();
        let dispatch = std::sync::Arc::new(dispatch);
        let task = tokio::spawn(async move {
            let mut connections = JoinSet::new();
            'listen: loop {
                let accepted = accept(listener);
                tokio::pin!(accepted);
                loop {
                    tokio::select! {
                        biased;
                        _ = &mut close => break 'listen,
                        _ = connections.join_next(), if !connections.is_empty() => {},
                        result = &mut accepted => {
                            let Ok((next, stream)) = result else { break 'listen };
                            listener = next;
                            if let Some(stream) = stream.filter(|_| connections.len() < CONNECTION_LIMIT) {
                                let dispatch = dispatch.clone();
                                connections.spawn(async move { let _ = serve_request(stream, &*dispatch).await; });
                            }
                            break;
                        }
                    }
                }
            }
            connections.shutdown().await;
        });
        Self {
            closed: Some(closed),
            task,
        }
    }

    pub(super) async fn close(&mut self) {
        self.closed.take();
        let _ = (&mut self.task).await;
    }
}

impl Drop for Connections {
    fn drop(&mut self) {
        self.task.abort();
    }
}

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
        Some("terminal") => super::TERMINAL_OUTPUT_FRAME,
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

pub(super) async fn serve_request<F, R, T>(
    stream: impl AsyncRead + AsyncWrite + Unpin,
    dispatch: &F,
) -> io::Result<()>
where
    F: Fn(Value) -> R,
    R: Future<Output = T>,
    T: Into<super::Reply>,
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
                    (dispatch(request).await.into(), limit)
                }
                Err(code) => (failure(code).into(), FRAME),
            };
            let frame = encode_frame(&reply.value, limit)?;
            timeout(FRAME_WATCHDOG, writer.write_all(&frame)).await??;
            if let Some(published) = reply.published {
                published();
            }
            Ok(())
        } => result,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::editor_channel::Reply;
    use serde_json::json;
    use tokio::sync::oneshot;

    #[tokio::test]
    async fn partial_reply_followed_by_eof_never_publishes() {
        let (server, mut client) = tokio::io::duplex(64);
        let (published, receipt) = oneshot::channel();
        let callback = std::sync::Mutex::new(Some(published));
        let dispatch = |_| async {
            let published = callback.lock().unwrap().take().unwrap();
            Reply::on_published(
                json!({"ok":true,"terminal_id":"x".repeat(128)}),
                move || {
                    let _ = published.send(());
                },
            )
        };
        let (served, settled) = timeout(FRAME_WATCHDOG, async {
            tokio::join!(serve_request(server, &dispatch), async {
                client
                    .write_all(b"{\"method\":\"terminal\"}\n")
                    .await
                    .unwrap();
                let mut partial = [0; 64];
                client.read_exact(&mut partial).await.unwrap();
                assert!(!partial.contains(&b'\n'));
                drop(client);
                receipt.await
            })
        })
        .await
        .unwrap();
        served.unwrap();
        assert!(settled.is_err());
    }
}
