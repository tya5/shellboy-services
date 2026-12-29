use super::{ChildExit, Launch};
use serde_json::{Value, json};
use std::{collections::VecDeque, io, path::Path, process::Stdio, time::Duration};
use tokio::{
    io::{self as async_io, AsyncBufReadExt, AsyncWriteExt, BufReader},
    process::{Child, ChildStdin, ChildStdout, Command},
    sync::{oneshot, watch},
    task::JoinHandle,
};

const MAX_FRAME: usize = 1024 * 1024;
const MAX_OUTGOING: usize = 4 * MAX_FRAME;
const SHUTDOWN_GRACE: Duration = Duration::from_secs(3);

pub(super) fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

struct ShutdownIo {
    input: ChildStdin,
    output: BufReader<ChildStdout>,
    outgoing: VecDeque<Outgoing>,
    sent: usize,
}

struct Outgoing {
    request: Option<u64>,
    bytes: Vec<u8>,
}

pub(super) enum SendDisposition {
    UnsentRetired,
    Started,
}

#[derive(Debug)]
pub(super) struct FrameTooLarge;

impl std::fmt::Display for FrameTooLarge {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Outgoing frame exceeds limit")
    }
}
impl std::error::Error for FrameTooLarge {}

#[derive(Debug)]
pub(super) struct UnsentPrompt;

impl std::fmt::Display for UnsentPrompt {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ACP transport closed before the prompt write started")
    }
}
impl std::error::Error for UnsentPrompt {}

#[derive(Debug)]
pub(super) struct RetirementFailed {
    pub(super) exit: ChildExit,
    cause: io::Error,
}

impl std::fmt::Display for RetirementFailed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "ACP child joined but retirement failed: {}", self.cause)
    }
}

impl std::error::Error for RetirementFailed {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(self.cause.get_ref().unwrap_or(&self.cause))
    }
}

pub(super) struct Wire {
    joined: watch::Receiver<bool>,
    // Dropping the sender and pipes asks the detached supervisor to reap as well.
    cleanup: oneshot::Sender<ShutdownIo>,
    reaped: JoinHandle<io::Result<ChildExit>>,
    #[cfg(test)]
    pub(super) observed_exit: Option<oneshot::Receiver<ChildExit>>,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
    partial: Vec<u8>,
    next_id: u64,
    outgoing: VecDeque<Outgoing>,
    queued_bytes: usize,
    sent: usize,
    write_failure: Option<io::Error>,
    drain_until: Option<tokio::time::Instant>,
    last_chunk: bool,
}

impl Wire {
    pub(super) fn spawn(launch: Launch<'_>, cwd: Option<&Path>) -> io::Result<Self> {
        Self::spawn_with_exit(launch, cwd, async { Ok(()) })
    }

    pub(super) fn spawn_with_exit(
        launch: Launch<'_>,
        cwd: Option<&Path>,
        report_exit: impl std::future::Future<Output = io::Result<()>> + Send + 'static,
    ) -> io::Result<Self> {
        let (program, args) = launch
            .argv
            .split_first()
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "Empty agent command"))?;
        let mut command = Command::new(program);
        if let Some(cwd) = cwd {
            command.current_dir(cwd);
        }
        #[cfg(not(test))]
        let stderr = Stdio::null();
        #[cfg(test)]
        let stderr = launch.test_stderr.unwrap_or_else(Stdio::null);
        let mut child = command
            .args(args)
            .env_clear()
            .envs(launch.env.iter().map(|(name, value)| (name, value)))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(stderr)
            .kill_on_drop(true)
            .spawn()?;
        let input = child.stdin.take().expect("piped stdin");
        let output = BufReader::new(child.stdout.take().expect("piped stdout"));
        let (cleanup, requested) = oneshot::channel();
        #[cfg(test)]
        let (observe, observed_exit) = oneshot::channel();
        let (joined_tx, joined) = watch::channel(false);
        #[cfg(feature = "acp-smoke-witness")]
        let audit = std::env::var_os("SHELLBOY_TEST_ACP_JOIN_DIR").zip(child.id());
        let reaped = tokio::spawn(async move {
            let outcome = tokio::select! {
                status = child.wait() => status.map(|status| ChildExit { status, termination_requested: false }),
                request = requested => reap(child, request.ok()).await,
            };
            #[cfg(test)]
            if let Ok(exit) = &outcome {
                let _ = observe.send(*exit);
            }
            let exit = outcome?;
            #[cfg(feature = "acp-smoke-witness")]
            if let Some((directory, pid)) = audit {
                std::fs::write(
                    std::path::PathBuf::from(directory).join(pid.to_string()),
                    b"joined",
                )?;
            }
            joined_tx.send_replace(true);
            report_exit
                .await
                .map_err(|cause| io::Error::new(cause.kind(), RetirementFailed { exit, cause }))?;
            Ok(exit)
        });
        Ok(Self {
            joined,
            cleanup,
            reaped,
            #[cfg(test)]
            observed_exit: Some(observed_exit),
            input,
            output,
            partial: Vec::new(),
            next_id: 0,
            outgoing: VecDeque::new(),
            queued_bytes: 0,
            sent: 0,
            write_failure: None,
            drain_until: None,
            last_chunk: false,
        })
    }

    pub(super) async fn shutdown(self) -> io::Result<ChildExit> {
        self.shutdown_inner(false).await
    }

    pub(super) async fn shutdown_with_cleanup(self) -> io::Result<ChildExit> {
        self.shutdown_inner(true).await
    }

    async fn shutdown_inner(self, flush: bool) -> io::Result<ChildExit> {
        let Self {
            cleanup,
            reaped,
            input,
            output,
            mut outgoing,
            sent,
            ..
        } = self;
        if !flush {
            outgoing.clear();
        }
        let _ = cleanup.send(ShutdownIo {
            input,
            output,
            outgoing,
            sent,
        });
        reaped.await.map_err(io::Error::other)?
    }

    pub(super) fn send(&mut self, frame: Value) -> io::Result<()> {
        self.enqueue(None, frame)
    }

    fn enqueue(&mut self, request: Option<u64>, frame: Value) -> io::Result<()> {
        let mut bytes =
            serde_json::to_vec(&frame).map_err(|_| invalid("Invalid outgoing frame"))?;
        if bytes.len() >= MAX_FRAME {
            return Err(io::Error::new(io::ErrorKind::InvalidData, FrameTooLarge));
        }
        bytes.push(b'\n');
        if self.queued_bytes + bytes.len() > MAX_OUTGOING {
            return Err(invalid("Agent output queue exceeds limit"));
        }
        self.queued_bytes += bytes.len();
        self.outgoing.push_back(Outgoing { request, bytes });
        Ok(())
    }

    pub(super) fn request(&mut self, method: &str, params: Value) -> io::Result<u64> {
        self.next_id = self
            .next_id
            .checked_add(1)
            .ok_or_else(|| invalid("Request IDs exhausted"))?;
        let id = self.next_id;
        self.enqueue(
            Some(id),
            json!({"jsonrpc":"2.0", "id":id, "method":method, "params":params}),
        )?;
        Ok(id)
    }

    pub(super) fn retire_unsent(&mut self, id: u64) -> SendDisposition {
        let Some(index) = self
            .outgoing
            .iter()
            .position(|frame| frame.request == Some(id))
        else {
            return SendDisposition::Started;
        };
        if index == 0 && self.sent != 0 {
            return SendDisposition::Started;
        }
        let frame = self.outgoing.remove(index).expect("known queued frame");
        self.queued_bytes -= frame.bytes.len();
        SendDisposition::UnsentRetired
    }

    pub(super) fn child_joined(&self) -> watch::Receiver<bool> {
        self.joined.clone()
    }

    pub(super) fn exited(&self) -> bool {
        *self.joined.borrow()
    }

    pub(super) fn reusable(&self) -> bool {
        !self.exited() && self.drain_until.is_none() && !self.last_chunk
    }

    pub(super) async fn receive_prompt(&mut self, id: u64) -> io::Result<Value> {
        match self.receive().await {
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::BrokenPipe
                        | io::ErrorKind::UnexpectedEof
                        | io::ErrorKind::WriteZero
                ) && matches!(self.retire_unsent(id), SendDisposition::UnsentRetired) =>
            {
                Err(io::Error::other(UnsentPrompt))
            }
            result => result,
        }
    }

    pub(super) async fn receive(&mut self) -> io::Result<Value> {
        if self.exited() {
            Self::begin_drain(&mut self.drain_until);
        }
        loop {
            if self.last_chunk && self.output.buffer().is_empty() {
                return Err(self.drain_error());
            }
            let chunk = if let Some(deadline) = self.drain_until {
                // Buffered frames from the final read still belong to this pipe.
                if self.output.buffer().is_empty() && tokio::time::Instant::now() >= deadline {
                    self.last_chunk = true;
                }
                tokio::select! {
                    biased;
                    chunk = self.output.fill_buf() => chunk,
                    () = tokio::time::sleep_until(deadline) => {
                        self.last_chunk = true;
                        return Err(self.drain_error());
                    }
                }
            } else {
                // Both I/O operations are cancellation-safe. A full stdin pipe
                // must not stop us draining stdout.
                let bytes = self
                    .outgoing
                    .front()
                    .map_or(&[][..], |frame| &frame.bytes[self.sent..]);
                tokio::select! {
                    biased;
                    _ = self.joined.wait_for(|joined| *joined) => {
                        Self::begin_drain(&mut self.drain_until);
                        continue;
                    }
                    written = self.input.write(bytes), if !bytes.is_empty() => {
                        let written = match written {
                            Ok(0) => {
                                self.write_failure = Some(io::ErrorKind::WriteZero.into());
                                Self::begin_drain(&mut self.drain_until);
                                continue;
                            }
                            Err(error) if matches!(error.kind(), io::ErrorKind::BrokenPipe | io::ErrorKind::UnexpectedEof) => {
                                self.write_failure = Some(error);
                                Self::begin_drain(&mut self.drain_until);
                                continue;
                            }
                            other => other?,
                        };
                        self.sent += written;
                        if written == bytes.len() {
                            self.queued_bytes -= self.outgoing.pop_front().expect("written frame").bytes.len();
                            self.sent = 0;
                        }
                        continue;
                    }
                    chunk = self.output.fill_buf() => chunk,
                }
            };
            let chunk = match chunk {
                Ok(chunk) if !chunk.is_empty() => chunk,
                other => {
                    self.last_chunk = true;
                    return Err(self
                        .write_failure
                        .take()
                        .or_else(|| other.err())
                        .unwrap_or_else(|| io::ErrorKind::UnexpectedEof.into()));
                }
            };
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

    fn begin_drain(drain_until: &mut Option<tokio::time::Instant>) {
        drain_until.get_or_insert_with(|| tokio::time::Instant::now() + SHUTDOWN_GRACE);
    }

    fn drain_error(&mut self) -> io::Error {
        self.write_failure
            .take()
            .unwrap_or_else(|| io::ErrorKind::UnexpectedEof.into())
    }

    pub(super) fn refuse_request(&mut self, frame: &Value) -> io::Result<()> {
        if frame.get("method").is_some() && frame.get("id").is_some() {
            self.send(json!({"jsonrpc":"2.0", "id":frame["id"], "error":{
                "code":-32601, "message":"Unsupported client method"}}))?;
        }
        Ok(())
    }
}

async fn reap(mut child: Child, pipes: Option<ShutdownIo>) -> io::Result<ChildExit> {
    let mut sink = async_io::sink();
    let graceful = tokio::time::timeout(SHUTDOWN_GRACE, async {
        tokio::select! {
            status = child.wait() => status,
            _ = async {
                if let Some(ShutdownIo { mut input, mut output, outgoing, sent }) = pipes {
                    tokio::join!(
                        async move {
                            for (index, frame) in outgoing.into_iter().enumerate() {
                                let offset = if index == 0 { sent } else { 0 };
                                if input.write_all(&frame.bytes[offset..]).await.is_err() {
                                    break;
                                }
                            }
                            drop(input);
                        },
                        async { let _ = async_io::copy(&mut output, &mut sink).await; },
                    );
                }
            } => child.wait().await,
        }
    })
    .await;
    match graceful {
        Ok(status) => status.map(|status| ChildExit {
            status,
            termination_requested: false,
        }),
        Err(_) => terminate_and_join(&mut child, Child::start_kill).await,
    }
}

async fn terminate_and_join(
    child: &mut Child,
    request_termination: impl FnOnce(&mut Child) -> io::Result<()>,
) -> io::Result<ChildExit> {
    // The wait status is authoritative; the request may race a natural exit.
    let termination_requested = request_termination(child).is_ok();
    child.wait().await.map(|status| ChildExit {
        status,
        termination_requested,
    })
}

#[cfg(test)]
#[tokio::test]
async fn failed_termination_request_still_joins_the_natural_exit() {
    tokio::time::timeout(Duration::from_secs(10), async {
        let fixture = super::tests::Fixture::new("termination-race");
        let python = &fixture.launch().argv[0];
        let mut child = Command::new(python)
            .args(["-c", "import sys; sys.stdin.read(); sys.exit(37)"])
            .stdin(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let stdin = child.stdin.take().unwrap();
        let exit = terminate_and_join(&mut child, |_| {
            // Release the real peer and model a termination request losing the race.
            drop(stdin);
            Err(io::Error::from(io::ErrorKind::NotFound))
        })
        .await
        .unwrap();
        assert_eq!(exit.status.code(), Some(37));
        assert!(!exit.termination_requested);
    })
    .await
    .unwrap();
}

/// An agent's JSON-RPC error reply. Only the code and the ACP `data.sessionId`
/// are kept; the message is vendor text that is never interpreted.
#[derive(Debug)]
pub(super) struct AgentRefusal {
    pub(super) code: Option<i64>,
    pub(super) session_id: Option<String>,
}

impl AgentRefusal {
    /// ACP `-32002` (Resource not found) naming exactly the requested session.
    pub(super) fn session_not_found(error: &io::Error, requested: &str) -> bool {
        error
            .get_ref()
            .and_then(|cause| cause.downcast_ref::<Self>())
            .is_some_and(|refusal| {
                refusal.code == Some(-32002) && refusal.session_id.as_deref() == Some(requested)
            })
    }
}

impl std::fmt::Display for AgentRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.code {
            Some(code) => write!(f, "Agent refused request ({code})"),
            None => f.write_str("Agent refused request"),
        }
    }
}

impl std::error::Error for AgentRefusal {}

pub(super) fn response(frame: &Value, id: u64) -> Option<io::Result<&Value>> {
    (frame.get("method").is_none() && frame["id"].as_u64() == Some(id)).then(|| {
        if let Some(error) = frame.get("error") {
            Err(io::Error::new(
                io::ErrorKind::InvalidData,
                AgentRefusal {
                    code: error["code"].as_i64(),
                    session_id: error["data"]["sessionId"].as_str().map(str::to_owned),
                },
            ))
        } else {
            frame
                .get("result")
                .filter(|value| value.is_object())
                .ok_or_else(|| invalid("Missing agent response result"))
        }
    })
}
