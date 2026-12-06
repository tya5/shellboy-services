use serde_json::{Value, json};
use std::{ffi::OsString, io, path::Path, process::Stdio};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    process::{Child, ChildStdin, ChildStdout, Command},
};

const MAX_FRAME: usize = 1024 * 1024;

pub(super) fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

pub(super) struct Wire {
    child: Child,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
    partial: Vec<u8>,
    next_id: u64,
    outgoing: Vec<u8>,
    sent: usize,
}

impl Wire {
    pub(super) fn spawn(
        argv: &[OsString],
        env: &[(OsString, OsString)],
        cwd: Option<&Path>,
    ) -> io::Result<Self> {
        let (program, args) = argv
            .split_first()
            .ok_or_else(|| invalid("Missing agent command"))?;
        let mut command = Command::new(program);
        if let Some(cwd) = cwd {
            command.current_dir(cwd);
        }
        let mut child = command
            .args(args)
            .env_clear()
            .envs(env.iter().map(|(name, value)| (name, value)))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()?;
        Ok(Self {
            input: child.stdin.take().expect("piped stdin"),
            output: BufReader::new(child.stdout.take().expect("piped stdout")),
            child,
            partial: Vec::new(),
            next_id: 0,
            outgoing: Vec::new(),
            sent: 0,
        })
    }

    pub(super) async fn shutdown(mut self) -> io::Result<()> {
        drop(self.input);
        self.child.kill().await
    }

    pub(super) async fn send(&mut self, frame: Value) -> io::Result<()> {
        let mut bytes =
            serde_json::to_vec(&frame).map_err(|_| invalid("Invalid outgoing frame"))?;
        if bytes.len() >= MAX_FRAME {
            return Err(invalid("Outgoing frame exceeds limit"));
        }
        bytes.push(b'\n');
        self.flush_outgoing().await?;
        self.outgoing = bytes;
        self.flush_outgoing().await
    }

    pub(super) async fn flush_outgoing(&mut self) -> io::Result<()> {
        while self.sent < self.outgoing.len() {
            let n = self.input.write(&self.outgoing[self.sent..]).await?;
            if n == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::WriteZero,
                    "Agent closed stdin",
                ));
            }
            self.sent += n;
        }
        self.outgoing.clear();
        self.sent = 0;
        Ok(())
    }

    pub(super) async fn request(&mut self, method: &str, params: Value) -> io::Result<u64> {
        self.next_id = self
            .next_id
            .checked_add(1)
            .ok_or_else(|| invalid("Request IDs exhausted"))?;
        self.send(json!({"jsonrpc":"2.0", "id":self.next_id, "method":method, "params":params}))
            .await?;
        Ok(self.next_id)
    }

    pub(super) async fn receive(&mut self) -> io::Result<Value> {
        self.flush_outgoing().await?;
        loop {
            // Preserve a partial frame if the caller selects cancellation instead.
            let chunk = self.output.fill_buf().await?;
            if chunk.is_empty() {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "Agent closed stdout",
                ));
            }
            let newline = chunk.iter().position(|&byte| byte == b'\n');
            let count = newline.map_or(chunk.len(), |index| index + 1);
            if self.partial.len() + count > MAX_FRAME {
                return Err(invalid("Agent frame exceeds limit"));
            }
            self.partial.extend_from_slice(&chunk[..count]);
            self.output.consume(count);
            if newline.is_some() {
                let result = serde_json::from_slice::<Value>(&self.partial);
                self.partial.clear();
                let value = result.map_err(|_| invalid("Invalid JSON-RPC frame"))?;
                if value["jsonrpc"] != "2.0" {
                    return Err(invalid("Unexpected JSON-RPC version"));
                }
                return Ok(value);
            }
        }
    }

    pub(super) async fn refuse_request(&mut self, frame: &Value) -> io::Result<()> {
        if frame.get("method").is_some() && frame.get("id").is_some() {
            self.send(json!({"jsonrpc":"2.0", "id":frame["id"], "error":{
                "code":-32601, "message":"Unsupported client method"}}))
                .await?;
        }
        Ok(())
    }
}

pub(super) fn response(frame: &Value, id: u64) -> Option<io::Result<&Value>> {
    (frame.get("method").is_none() && frame["id"].as_u64() == Some(id)).then(|| {
        if frame.get("error").is_some() {
            Err(invalid("Agent refused request"))
        } else {
            frame
                .get("result")
                .filter(|value| value.is_object())
                .ok_or_else(|| invalid("Missing agent response result"))
        }
    })
}
