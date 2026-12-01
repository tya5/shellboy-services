//! Session-scoped calls from the local editor channel to the ACP client.
use super::Output;
use serde::Deserialize;
use serde_json::{Value, json, value::RawValue};
use shellboy_cgi::editor_channel::{TEXT_LIMIT, failure, frame_fits};
use std::{
    collections::HashMap,
    io::ErrorKind,
    path::{Component, Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
};
use tokio::sync::oneshot;

#[derive(Clone, Default)]
pub(super) struct Calls(Arc<Pending>);

#[derive(Default)]
struct Pending {
    next: AtomicU64,
    replies: Mutex<HashMap<String, Reply>>,
}

struct Reply {
    generation: u64,
    operation: Operation,
    tx: oneshot::Sender<Result<Value, &'static str>>,
}

pub(super) struct ReplyScope {
    calls: Calls,
    generation: u64,
}

impl Drop for ReplyScope {
    fn drop(&mut self) {
        self.calls
            .0
            .replies
            .lock()
            .unwrap()
            .retain(|_, reply| reply.generation != self.generation);
    }
}

#[derive(Deserialize)]
struct ReadFrame<'a> {
    #[serde(borrow)]
    result: ReadResult<'a>,
}

#[derive(Deserialize)]
struct ReadResult<'a> {
    #[serde(borrow)]
    content: &'a RawValue,
}

#[derive(Clone, Copy)]
enum Operation {
    Read,
    Write,
}

impl Operation {
    fn method(self) -> &'static str {
        match self {
            Self::Read => "fs/read_text_file",
            Self::Write => "fs/write_text_file",
        }
    }

    fn supported(self, caps: Capabilities) -> bool {
        match self {
            Self::Read => caps.read,
            Self::Write => caps.write,
        }
    }

    fn response_fits(self, raw: &[u8], msg: &Value) -> bool {
        if matches!(self, Self::Read)
            && msg.get("error").is_none()
            && msg["result"]["content"].is_string()
        {
            return serde_json::from_slice::<ReadFrame<'_>>(raw)
                .is_ok_and(|frame| frame_fits(raw, Some(frame.result.content)));
        }
        frame_fits(raw, None)
    }
}

impl Calls {
    pub(super) fn scope(&self, generation: u64) -> ReplyScope {
        ReplyScope {
            calls: self.clone(),
            generation,
        }
    }

    pub(super) fn route_response(&self, msg: &mut Value, raw: &[u8]) -> bool {
        let reply = msg["id"]
            .as_str()
            .and_then(|id| self.0.replies.lock().unwrap().remove(id));
        if let Some(reply) = reply {
            let result = if msg["jsonrpc"] == "2.0" && reply.operation.response_fits(raw, msg) {
                match (msg.get("result").is_some(), msg.get("error")) {
                    (true, None) => Ok(msg["result"].take()),
                    (false, Some(error)) if error.is_object() => Err("editor_refused"),
                    _ => Err("invalid_editor_response"),
                }
            } else {
                Err("invalid_editor_response")
            };
            // A disconnected caller has dropped its receiver, not retired the ACP ID.
            let _ = reply.tx.send(result);
            return true;
        }
        false
    }

    async fn call(
        &self,
        out: &Output,
        operation: Operation,
        params: Value,
    ) -> Result<Value, &'static str> {
        let permit = out.tx.reserve().await.map_err(|_| "no_editor")?;
        let Some(live) = out.generation.as_ref().and_then(std::sync::Weak::upgrade) else {
            return Err("no_editor");
        };
        let number = self.0.next.fetch_add(1, Ordering::Relaxed);
        let id = format!("shellboy-editor-{number}");
        let (tx, rx) = oneshot::channel();
        {
            let mut replies = self.0.replies.lock().unwrap();
            if replies.values().any(|reply| reply.generation == *live) {
                return Err("editor_busy");
            }
            replies.insert(
                id.clone(),
                Reply {
                    generation: *live,
                    operation,
                    tx,
                },
            );
        }
        permit.send(super::Outbound {
            generation: out.generation.clone(),
            offer: None,
            selector: None,
            message: json!({"jsonrpc":"2.0","id":id,"method":operation.method(),"params":params}),
            published: None,
        });
        drop(live);
        rx.await.map_err(|_| "no_editor")?
    }
}

#[derive(Clone, Copy, Default)]
pub(super) struct Capabilities {
    pub read: bool,
    pub write: bool,
}

async fn checked_path(root: &Path, raw: &str) -> Result<PathBuf, &'static str> {
    let path = Path::new(raw);
    if !path.is_absolute() || path.components().any(|part| part == Component::ParentDir) {
        return Err("path_outside_session");
    }
    let resolved = match tokio::fs::canonicalize(path).await {
        Ok(path) => path,
        Err(error) if error.kind() == ErrorKind::NotFound => {
            // Do not interpret a dangling symlink as a new file.
            if !tokio::fs::symlink_metadata(path)
                .await
                .is_err_and(|e| e.kind() == ErrorKind::NotFound)
            {
                return Err("path_unavailable");
            }
            let parent = tokio::fs::canonicalize(path.parent().ok_or("path_unavailable")?)
                .await
                .map_err(|_| "path_unavailable")?;
            parent.join(path.file_name().ok_or("path_unavailable")?)
        }
        Err(_) => return Err("path_unavailable"),
    };
    if resolved == root || !resolved.starts_with(root) {
        return Err("path_outside_session");
    }
    Ok(resolved)
}

pub(super) struct Session {
    pub thread: String,
    pub root: Option<PathBuf>,
    pub out: Output,
    pub calls: Calls,
    pub caps: Capabilities,
    pub identified_plan: bool,
    #[cfg(unix)]
    pub mcp: Value,
}

impl Session {
    pub async fn dispatch(&self, request: Value) -> Value {
        self.dispatch_inner(request).await.unwrap_or_else(failure)
    }

    async fn dispatch_inner(&self, mut request: Value) -> Result<Value, &'static str> {
        let operation = match request["method"].as_str() {
            Some("ping") if request["params"] == json!({}) => return Ok(json!({"ok":true})),
            #[cfg(unix)]
            Some("mcp_servers") if request["params"] == json!({}) => return Ok(self.mcp.clone()),
            Some("plan") => {
                let entries = serde_json::from_value(request["params"]["entries"].take())
                    .map_err(|_| "invalid_request")?;
                let update = super::plan::update(self.identified_plan, entries);
                super::publish(&self.out, json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":self.thread,"update":update}})).await?;
                return Ok(json!({"ok":true}));
            }
            Some("read") => Operation::Read,
            Some("write") => Operation::Write,
            _ => return Err("invalid_request"),
        };
        if !operation.supported(self.caps) {
            return Err("unsupported_capability");
        }
        let params = request["params"].as_object_mut().ok_or("invalid_request")?;
        let path = params.remove("path").ok_or("invalid_request")?;
        let mut forwarded = json!({"sessionId":self.thread});
        if matches!(operation, Operation::Write) {
            let content = params.remove("content").ok_or("invalid_request")?;
            content.as_str().ok_or("invalid_request")?;
            forwarded["content"] = content;
        } else {
            for key in ["line", "limit"] {
                if let Some(value) = params.remove(key) {
                    if !value
                        .as_u64()
                        .is_some_and(|n| (1..=u32::MAX.into()).contains(&n))
                    {
                        return Err("invalid_request");
                    }
                    forwarded[key] = value;
                }
            }
        }
        if !params.is_empty() {
            return Err("invalid_request");
        }
        let path = checked_path(
            self.root.as_deref().ok_or("path_unavailable")?,
            path.as_str().ok_or("invalid_request")?,
        )
        .await?;
        forwarded["path"] = json!(path.to_str().ok_or("invalid_request")?);
        let result = self.calls.call(&self.out, operation, forwarded).await?;
        if matches!(operation, Operation::Write) {
            if !result.is_object() && !result.is_null() {
                return Err("invalid_editor_response");
            }
            return Ok(json!({"ok":true}));
        }
        let content = result["content"]
            .as_str()
            .ok_or("invalid_editor_response")?;
        if content.len() > TEXT_LIMIT {
            return Ok(
                json!({"ok":false,"error":{"code":"buffer_too_large","line_count":content.lines().count()}}),
            );
        }
        Ok(json!({"ok":true,"content":content}))
    }
}
