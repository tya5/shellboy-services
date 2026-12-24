use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use shellboy_cgi::acp_client::handler::RelayCleanupUnconfirmed;
use shellboy_cgi::acp_client::handler::{
    AppendRefused, AppendReply, AttemptEnd, AttemptObservation, CheckReply, CheckReport,
    CoreRefusal, FailureReason, FinishObservation, FinishReply, HandlerClient, InputBatch, Outcome,
    ProcessOrigin, TurnGrant, TurnStart, Update, Work,
};
use std::{
    ffi::{OsStr, OsString},
    io,
    process::Stdio,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    process::{Child, ChildStdin, ChildStdout, Command},
    sync::{Mutex, mpsc, oneshot, watch},
};

// Keep this in sync with the Core revision pinned for the ACP client.
const PROTOCOL_VERSION: u32 = 132;
const MAX_FRAME_BYTES: usize = 8 * 1024 * 1024;

#[derive(Serialize)]
struct HandlerKey {
    connection: String,
    token: String,
}

#[derive(Debug)]
pub(super) struct LaunchReplyUnresolved {
    operation: String,
    launch: String,
    source: io::Error,
}

impl std::fmt::Display for LaunchReplyUnresolved {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "No correlated launch receipt for {} (launch {})",
            self.operation, self.launch
        )
    }
}
impl std::error::Error for LaunchReplyUnresolved {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.source)
    }
}

enum Lane {
    Empty,
    Open(Box<Pipe>),
    CleanupUnconfirmed,
}

impl Lane {
    async fn retire(&mut self) -> io::Result<()> {
        self.retire_with(Pipe::retire).await
    }

    async fn retire_with<F>(&mut self, join: impl FnOnce(Pipe) -> F) -> io::Result<()>
    where
        F: Future<Output = io::Result<std::process::ExitStatus>>,
    {
        let Self::Open(pipe) = std::mem::replace(self, Self::CleanupUnconfirmed) else {
            return Err(io::Error::other(RelayCleanupUnconfirmed));
        };
        let joined = join(*pipe);
        joined
            .await
            .map_err(|_| io::Error::other(RelayCleanupUnconfirmed))?;
        *self = Self::Empty;
        Ok(())
    }
}

pub(super) struct Client {
    key: HandlerKey,
    program: OsString,
    cwd: Option<std::path::PathBuf>,
    pull: Mutex<Lane>,
    writes: Mutex<Lane>,
    terminal: watch::Sender<bool>,
}

impl Client {
    pub(super) fn new(program: &OsStr, connection: String, token: String) -> io::Result<Self> {
        // Each child is strictly request/reply. A blocked pull must not block
        // appends or terminal receipts on the independent write lane.
        Ok(Self {
            key: HandlerKey { connection, token },
            program: program.to_owned(),
            cwd: None,
            pull: Mutex::new(Lane::Open(Box::new(Pipe::spawn(program)?))),
            writes: Mutex::new(Lane::Open(Box::new(Pipe::spawn(program)?))),
            terminal: watch::Sender::new(false),
        })
    }

    pub(super) fn begin_shutdown(&self) {
        self.terminal.send_replace(true);
    }

    pub(super) async fn shutdown(&self) -> io::Result<()> {
        async fn close(lane: &Mutex<Lane>) -> io::Result<()> {
            let mut lane = lane.lock().await;
            match *lane {
                Lane::Empty => Ok(()),
                _ => lane.retire().await,
            }
        }
        let (pull, writes) = tokio::join!(close(&self.pull), close(&self.writes));
        pull.and(writes)
    }

    #[cfg(test)]
    pub(super) fn scripted(directory: &std::path::Path, script: &str) -> io::Result<Self> {
        let program = std::env::var_os("SHELLBOY_TEST_PYTHON")
            .unwrap_or_else(|| if cfg!(windows) { "python" } else { "python3" }.into());
        let start = || {
            Pipe::start(
                Command::new(&program)
                    .args(["-c", script])
                    .current_dir(directory),
            )
        };
        let pull = Mutex::new(Lane::Open(Box::new(start()?)));
        let writes = Mutex::new(Lane::Open(Box::new(start()?)));
        Ok(Self {
            program,
            cwd: Some(directory.into()),
            key: HandlerKey {
                connection: "fixture".into(),
                token: "fixture-key".into(),
            },
            pull,
            writes,
            terminal: watch::Sender::new(false),
        })
    }

    async fn request<R: DeserializeOwned>(
        &self,
        lane: &Mutex<Lane>,
        operation: Option<&str>,
        command: &str,
        args: Value,
    ) -> io::Result<R> {
        let mut terminal = self.terminal.subscribe();
        let stopped = || io::Error::new(io::ErrorKind::Interrupted, "ACP relay is stopping");
        let mut slot = tokio::select! {
            biased;
            _ = terminal.wait_for(|closed| *closed) => return Err(stopped()),
            slot = lane.lock() => slot,
        };
        if matches!(&*slot, Lane::Open(pipe) if pipe.in_flight) {
            slot.retire().await?;
        }
        if *terminal.borrow() {
            return Err(stopped());
        }
        if matches!(*slot, Lane::Empty) {
            *slot = Lane::Open(Box::new(self.open_pipe()?));
        }
        let Lane::Open(pipe) = &mut *slot else {
            return Err(io::Error::other(RelayCleanupUnconfirmed));
        };
        let result = tokio::select! {
            biased;
            _ = terminal.wait_for(|closed| *closed) => {
                // Leave the possibly submitted exchange on this pipe for shutdown to reap.
                return Err(stopped());
            }
            result = Self::exchange(pipe, operation, command, args) => result,
        };
        if pipe.in_flight {
            slot.retire().await?;
        }
        result
    }

    fn open_pipe(&self) -> io::Result<Pipe> {
        let mut command = Pipe::command(&self.program);
        if let Some(cwd) = &self.cwd {
            command.current_dir(cwd);
        }
        Pipe::start(&mut command)
    }

    async fn exchange<R: DeserializeOwned>(
        pipe: &mut Pipe,
        operation: Option<&str>,
        command: &str,
        args: Value,
    ) -> io::Result<R> {
        let id = match operation {
            Some(id) => id.to_owned(),
            None => nonce()?,
        };
        let mut frame = serde_json::to_vec(
            &json!({"protocol_version":PROTOCOL_VERSION,"operation_id":id,"command":command,"args":args}),
        )?;
        if frame.len() > MAX_FRAME_BYTES {
            return Err(io::Error::other(
                "Handler request exceeds the native frame limit",
            ));
        }
        frame.push(b'\n');
        pipe.in_flight = true;
        let submitted_launch = (command == "agent.process.issue").then(|| {
            args["launch_id"]
                .as_str()
                .expect("launch identity on issue")
        });
        let missing = |source| match submitted_launch {
            Some(launch) => io::Error::other(LaunchReplyUnresolved {
                operation: id.clone(),
                launch: launch.to_owned(),
                source,
            }),
            None => source,
        };
        let reply = pipe.exchange(&frame).await.map_err(missing)?;
        let response: Response = serde_json::from_slice(&reply)
            .map_err(|_| missing(io::Error::other("Invalid handler relay response")))?;
        let matches = if id.contains(':') || (!response.ok && response.operation_id == id) {
            response.operation_id == id
        } else {
            qualified_matches(&response.operation_id, &id)
        };
        if response.protocol_version != PROTOCOL_VERSION || !matches {
            return Err(missing(io::Error::other(
                "Wrong protocol or operation in handler relay response",
            )));
        }
        pipe.in_flight = false;
        let fresh_pull =
            command == "agent.turn.wait" && operation.is_none() && args.get("attempt_id").is_none();
        let issue = command == "agent.process.issue";
        if !response.ok
            && (fresh_pull || issue)
            && let Some(error) = response.error.as_ref()
            && let Some(code) = error["code"].as_str()
            && let Some(may_have_been_applied) =
                error["details"]["request_may_have_been_applied"].as_bool()
        {
            let launch_id = error["details"]["launch_id"].as_str();
            if error["details"]["operation_id"]
                .as_str()
                .is_some_and(|actual| actual != response.operation_id)
                || launch_id.is_some_and(|actual| {
                    !args["launch_id"]
                        .as_str()
                        .is_some_and(|plain| qualified_matches(actual, plain))
                })
            {
                return Err(missing(io::Error::other(
                    "Wrong identity in handler relay refusal",
                )));
            }
            return Err(io::Error::other(CoreRefusal {
                operation_id: response.operation_id,
                launch_id: launch_id.map(str::to_owned),
                may_have_been_applied,
                code: code.into(),
                reason: error["details"]["reason"].as_str().map(str::to_owned),
            }));
        }
        if command == "agent.turn.append"
            && !response.ok
            && let Some(error) = response.error.as_ref()
            && let Some(code) = error["code"].as_str()
            && error["details"]["request_may_have_been_applied"].as_bool() != Some(true)
        {
            let refused = AppendRefused {
                code: code.into(),
                message: error["message"].as_str().map(str::to_owned),
            };
            // Core shows nothing for this Turn but its failure; the cause stays on stderr.
            eprintln!("{refused}");
            return Err(io::Error::other(refused));
        }
        if !response.ok || response.error.is_some() {
            return Err(missing(io::Error::other(
                "Core refused the handler operation",
            )));
        }
        let result = response
            .result
            .ok_or_else(|| missing(io::Error::other("Handler relay response has no result")))?;
        if let Some(plain) = submitted_launch
            && !result["launch_id"]
                .as_str()
                .is_some_and(|actual| qualified_matches(actual, plain))
        {
            return Err(missing(io::Error::other(
                "Wrong launch identity in handler relay response",
            )));
        }
        serde_json::from_value(result).map_err(|error| missing(io::Error::from(error)))
    }
}

#[derive(Deserialize)]
struct Response {
    protocol_version: u32,
    operation_id: String,
    ok: bool,
    result: Option<Value>,
    error: Option<Value>,
}

impl HandlerClient for Client {
    async fn wait(&self, operation: Option<&str>) -> io::Result<Work> {
        self.request(
            &self.pull,
            operation,
            "agent.turn.wait",
            json!({"handler":self.key}),
        )
        .await
    }

    async fn observe_attempt(
        &self,
        attempt: &str,
        mut stop: oneshot::Receiver<()>,
        inputs: mpsc::Sender<InputBatch>,
    ) -> io::Result<Option<AttemptEnd>> {
        let mut pipe = self.open_pipe()?;
        let result = tokio::select! {
            biased;
            _ = &mut stop => Ok(None),
            result = async {
                // Ask for held input until one batch fails to join (Core #730): an ack
                // is a send-order prefix, so after a failure that message and every
                // newer one go to the next Turn together, in order.
                let mut asking = true;
                loop {
                    match Self::exchange(&mut pipe, None, "agent.turn.wait", json!({"handler":self.key,"attempt_id":attempt,"input":asking})).await? {
                        AttemptObservation::Cancelled { attempt_id } if attempt_id == attempt => return Ok(Some(AttemptEnd::Cancelled)),
                        AttemptObservation::Retired { attempt_id } if attempt_id == attempt => return Ok(Some(AttemptEnd::Retired)),
                        AttemptObservation::Timeout { attempt_id } if attempt_id == attempt => {},
                        AttemptObservation::Input { attempt_id, messages } if attempt_id == attempt && asking => {
                            // One batch at a time: the next input wait follows its settlement.
                            let (settled, mut joined) = oneshot::channel();
                            if inputs.send(InputBatch { messages, settled }).await.is_err() {
                                asking = false;
                                continue;
                            }
                            // Meanwhile keep observing Core without asking for input, so a
                            // Stop is seen at once even if the agent never answers the steer.
                            asking = loop {
                                tokio::select! {
                                    biased;
                                    joined = &mut joined => break joined.unwrap_or(false),
                                    observed = Self::exchange(&mut pipe, None, "agent.turn.wait", json!({"handler":self.key,"attempt_id":attempt,"input":false})) => match observed? {
                                        AttemptObservation::Cancelled { attempt_id } if attempt_id == attempt => return Ok(Some(AttemptEnd::Cancelled)),
                                        AttemptObservation::Retired { attempt_id } if attempt_id == attempt => return Ok(Some(AttemptEnd::Retired)),
                                        AttemptObservation::Timeout { attempt_id } if attempt_id == attempt => {},
                                        _ => return Err(io::Error::other("Wrong attempt in ACP observation")),
                                    },
                                }
                            };
                            // The settlement can cut that observation off mid-reply; its relay
                            // is retired and the next wait opens a fresh one, as a lane does.
                            if pipe.in_flight {
                                let fresh = self.open_pipe()?;
                                std::mem::replace(&mut pipe, fresh)
                                    .retire()
                                    .await
                                    .map_err(|_| io::Error::other(RelayCleanupUnconfirmed))?;
                            }
                        }
                        _ => return Err(io::Error::other("Wrong attempt in ACP observation")),
                    }
                }
            } => result,
        };
        pipe.retire()
            .await
            .map_err(|_| io::Error::other(RelayCleanupUnconfirmed))?;
        result
    }

    async fn issue_process(&self, grant: &TurnGrant) -> io::Result<(String, ProcessOrigin)> {
        #[derive(Deserialize)]
        struct Issued {
            launch_id: String,
            #[serde(flatten)]
            origin: ProcessOrigin,
        }
        let launch = nonce()?;
        let issued: Issued = self
            .request(
                &self.writes,
                None,
                "agent.process.issue",
                json!({"handler":self.key,"attempt_id":grant.attempt_id,"launch_id":launch}),
            )
            .await?;
        Ok((issued.launch_id, issued.origin))
    }

    async fn retire_process(&self, launch: &str) -> io::Result<()> {
        let reply: Value = self
            .request(
                &self.writes,
                None,
                "agent.process.retire",
                json!({"handler":self.key,"launch_id":launch}),
            )
            .await?;
        if reply["kind"] != "retired" || reply["launch_id"] != launch {
            return Err(io::Error::other("Invalid process retirement receipt"));
        }
        Ok(())
    }

    async fn turn_start(&self) -> io::Result<TurnStart> {
        self.request(
            &self.writes,
            None,
            "agent.turn.start",
            json!({"handler":self.key}),
        )
        .await
    }

    async fn background_report(&self, pending: bool) -> io::Result<()> {
        let reply: Value = self
            .request(
                &self.writes,
                None,
                "agent.background.report",
                json!({"handler":self.key,"pending":pending}),
            )
            .await?;
        if reply["kind"] != "recorded" || reply["pending"] != pending {
            return Err(io::Error::other("Invalid background report receipt"));
        }
        Ok(())
    }

    async fn append(
        &self,
        operation: Option<&str>,
        attempt: &str,
        update: Update,
    ) -> io::Result<AppendReply> {
        self.request(
            &self.writes,
            operation,
            "agent.turn.append",
            json!({"handler":self.key,"attempt_id":attempt,"update":update}),
        )
        .await
    }

    async fn finish(
        &self,
        operation: Option<&str>,
        attempt: &str,
        outcome: Outcome,
        failure_reason: Option<FailureReason>,
        observation: FinishObservation,
    ) -> io::Result<FinishReply> {
        // Core binds the session at the session append; Finish carries no session fields.
        let mut args = json!({"handler":self.key,"attempt_id":attempt,"outcome":outcome});
        if let Some(reason) = failure_reason {
            args["failure_reason"] = json!(reason);
        }
        if let Some(usage) = observation.usage {
            args["usage"] = json!(usage);
        }
        if let Some(selection) = observation.reported_selection {
            args["reported_selection"] = json!(selection);
        }
        if let Some(context) = observation.context {
            args["context"] = json!(context);
        }
        args["background_pending"] = json!(observation.background_pending);
        self.request(&self.writes, operation, "agent.turn.finish", args)
            .await
    }

    async fn finish_check(
        &self,
        operation: Option<&str>,
        check_id: &str,
        report: CheckReport,
    ) -> io::Result<CheckReply> {
        self.request(
            &self.writes,
            operation,
            "agent.check.finish",
            json!({"handler":self.key,"check_id":check_id,"report":report}),
        )
        .await
    }
}

fn qualified_matches(qualified: &str, plain: &str) -> bool {
    qualified
        .split_once(':')
        .is_some_and(|(prefix, nonce)| !prefix.is_empty() && nonce == plain)
}

fn nonce() -> io::Result<String> {
    let mut bytes = [0; 16];
    getrandom::fill(&mut bytes).map_err(|_| io::Error::other("Cannot create handler identity"))?;
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let [a, b, c, d, e, f, g, h, i, j, k, l, m, n, o, p] = bytes;
    Ok(format!(
        "{a:02x}{b:02x}{c:02x}{d:02x}-{e:02x}{f:02x}-{g:02x}{h:02x}-{i:02x}{j:02x}-{k:02x}{l:02x}{m:02x}{n:02x}{o:02x}{p:02x}"
    ))
}

struct Pipe {
    child: Child,
    in_flight: bool,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
}

impl Pipe {
    fn spawn(program: &OsStr) -> io::Result<Self> {
        Self::start(&mut Self::command(program))
    }

    fn command(program: &OsStr) -> Command {
        let mut command = Command::new(program);
        command.args(["handler", "connect"]);
        command
    }

    fn start(command: &mut Command) -> io::Result<Self> {
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()?;
        let input = child.stdin.take().expect("piped relay stdin");
        let output = BufReader::new(child.stdout.take().expect("piped relay stdout"));
        Ok(Self {
            child,
            in_flight: false,
            input,
            output,
        })
    }

    async fn retire(self) -> io::Result<std::process::ExitStatus> {
        let Self {
            mut child,
            input,
            output,
            ..
        } = self;
        drop(input);
        drop(output);
        // A termination request can race a natural exit. Only wait owns the outcome.
        let _ = child.start_kill();
        child.wait().await
    }

    async fn exchange(&mut self, frame: &[u8]) -> io::Result<Vec<u8>> {
        self.input.write_all(frame).await?;
        self.input.flush().await?;
        let mut bytes = Vec::new();
        loop {
            let chunk = self.output.fill_buf().await?;
            if chunk.is_empty() {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "Handler relay closed before a complete reply",
                ));
            }
            let newline = chunk.iter().position(|&byte| byte == b'\n');
            let length = newline.unwrap_or(chunk.len());
            if length > MAX_FRAME_BYTES - bytes.len() {
                return Err(io::Error::other(
                    "Handler reply exceeds the native frame limit",
                ));
            }
            bytes.extend_from_slice(&chunk[..length]);
            self.output.consume(length + usize::from(newline.is_some()));
            if newline.is_some() {
                return Ok(bytes);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{future::pending, path::Path, time::Duration};

    #[tokio::test]
    async fn finish_wire_includes_reported_cache_writes() -> io::Result<()> {
        use shellboy_cgi::acp_client::{Agent, Event, Launch, PermissionPolicy};
        tokio::time::timeout(Duration::from_secs(15), async {
            let root = tempfile::tempdir()?;
            let scenario = root.path().join("usage.json");
            std::fs::write(
                &scenario,
                json!({"prompts":{"usage":[{"finish_usage":{
                    "inputTokens": (i64::MAX as u64 + 1), "cachedWriteTokens": i64::MAX,
                    "totalTokens":25,"cost":{"amount":90,"currency":"USD"}
                }}]}})
                .to_string(),
            )?;
            let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tests/fixtures/acp-client/fake_agent.py");
            let python = std::env::var_os("SHELLBOY_TEST_PYTHON")
                .unwrap_or_else(|| if cfg!(windows) { "python" } else { "python3" }.into());
            let argv = [python, fixture.into()];
            let mut env: Vec<_> = std::env::vars_os()
                .filter(|(key, _)| {
                    ["PATH", "SystemRoot", "WINDIR"]
                        .iter()
                        .any(|name| key.eq_ignore_ascii_case(name))
                })
                .collect();
            env.push(("SHELLBOY_FAKE_ACP_SCRIPT".into(), scenario.into()));
            let mut agent = Agent::open(
                Launch::new(&argv, &env),
                root.path(),
                None,
                PermissionPolicy::Ask,
                std::future::pending(),
            )
            .await?;
            agent.hold_prompt("usage".into())?;
            assert!(agent.start_next().await?);
            let Event::Finished { observation, .. } = agent.next_event().await? else {
                panic!("expected prompt response")
            };
            agent.shutdown().await?;
            let client = Client::scripted(
                root.path(),
                r#"
import json, sys
for line in sys.stdin:
    req = json.loads(line)
    assert req['command'] == 'agent.turn.finish', req
    args = req['args']
    assert args['attempt_id'] == 'attempt-with-usage', args
    usage = args['usage']
    assert usage['cache_creation_tokens'] == 2**63 - 1, args
    assert 'input_tokens' not in usage, args
    assert 'total_tokens' not in usage and 'total_tokens' not in args, args
    assert 'cost' not in usage and 'cost' not in args, args
    assert 'backend_session' not in args and 'session_started_fresh' not in args, args
    print(json.dumps(dict(ok=True, protocol_version=req['protocol_version'],
        operation_id='fixture.0:'+req['operation_id'], result=dict(kind='reported'))), flush=True)
"#,
            )?;
            let result = client
                .finish(
                    None,
                    "attempt-with-usage",
                    Outcome::Completed,
                    None,
                    FinishObservation {
                        usage: observation.usage,
                        ..Default::default()
                    },
                )
                .await;
            client.shutdown().await?;
            assert_eq!(result?, FinishReply::Reported);
            Ok(())
        })
        .await?
    }

    #[tokio::test]
    async fn finish_wire_carries_the_context_pair_only_when_there_is_one() -> io::Result<()> {
        tokio::time::timeout(Duration::from_secs(15), async {
            let root = tempfile::tempdir()?;
            let client = Client::scripted(
                root.path(),
                r#"
import json, sys
for line in sys.stdin:
    req = json.loads(line)
    args = req['args']
    if args['attempt_id'] == 'with-context':
        assert args['context'] == dict(used=25, size=100), args
    else:
        assert 'context' not in args, args
    print(json.dumps(dict(ok=True, protocol_version=req['protocol_version'],
        operation_id='fixture.0:'+req['operation_id'], result=dict(kind='reported'))), flush=True)
"#,
            )?;
            let pair = shellboy_cgi::acp_client::handler::ContextOccupancy {
                used: 25,
                size: 100,
            };
            for (attempt, context) in [("with-context", Some(pair)), ("without", None)] {
                let reply = client
                    .finish(
                        None,
                        attempt,
                        Outcome::Failed,
                        None,
                        FinishObservation {
                            context,
                            ..Default::default()
                        },
                    )
                    .await?;
                assert_eq!(reply, FinishReply::Reported);
            }
            client.shutdown().await?;
            Ok(())
        })
        .await?
    }

    #[tokio::test]
    async fn relay_preserves_windows_paths_across_crlf_replies() -> io::Result<()> {
        let python = std::env::var_os("SHELLBOY_TEST_PYTHON")
            .unwrap_or_else(|| if cfg!(windows) { "python" } else { "python3" }.into());
        let directory = tempfile::Builder::new()
            .prefix("relay workspace ")
            .tempdir()?;
        std::fs::write(
            directory.path().join("handler"),
            include_str!("../../../tests/fixtures/acp-client/fake_relay.py"),
        )?;
        let mut command = Pipe::command(&python);
        command.current_dir(directory.path());
        let client = Client {
            program: python,
            cwd: Some(directory.path().into()),

            key: HandlerKey {
                connection: "fixture".into(),
                token: "fixture-key".into(),
            },
            pull: Mutex::new(Lane::Open(Box::new(Pipe::start(&mut command)?))),
            writes: Mutex::new(Lane::Empty),
            terminal: watch::Sender::new(false),
        };
        let deadline = Duration::from_secs(15);
        let paths = [
            r"C:\Program Files\Agent Workspace\team & notes",
            r"\\server\share\Work Space\notes",
        ];
        for (operation, path) in ["first", "fixture.0:second"].into_iter().zip(paths) {
            let result = tokio::time::timeout(deadline, client.wait(Some(operation))).await??;
            let Work::Turn(turn) = result else {
                panic!("expected turn grant")
            };
            assert_eq!(turn.cwd.as_os_str(), Path::new(path).as_os_str());
        }
        let Lane::Open(pipe) = client.pull.into_inner() else {
            panic!("serial lane remains open")
        };
        let Pipe {
            mut child, input, ..
        } = *pipe;
        drop(input);
        let status = tokio::time::timeout(deadline, child.wait()).await??;
        assert!(status.success(), "relay fixture: {status}");
        Ok(())
    }

    #[tokio::test]
    async fn lost_launch_reply_is_unresolved_after_relay_join() -> io::Result<()> {
        tokio::time::timeout(Duration::from_secs(10), async {
            let directory = tempfile::tempdir()?;
            let client = Client::scripted(directory.path(), r#"
import json, sys
request = json.loads(sys.stdin.readline())
if request['command'] == 'agent.process.issue':
    with open('seen', 'w') as witness:
        json.dump([request['operation_id'], request['args']['launch_id']], witness)
else:
    assert request['command'] == 'agent.turn.wait'
    print(json.dumps(dict(ok=True, protocol_version=request['protocol_version'],
        operation_id='fixture.0:'+request['operation_id'], result=dict(kind='timeout'))), flush=True)
"#)?;
            let grant = serde_json::from_value(json!({"attempt_id":"fixture","thread_id":"thread",
                "run_id":"run","turn_id":"turn","cwd":directory.path(),"session":{"mode":"fresh"},"input":[],"attachments":[]}))?;
            let error = client.issue_process(&grant).await.err().expect("missing reply");
            let lost = error.get_ref().unwrap().downcast_ref::<LaunchReplyUnresolved>().unwrap();
            let seen: [String; 2] = serde_json::from_slice(&std::fs::read(directory.path().join("seen"))?)?;
            assert_eq!([&lost.operation, &lost.launch], [&seen[0], &seen[1]]);
            assert!(!lost.operation.contains(':') && !lost.launch.contains(':'));
            assert!(matches!(client.wait(None).await?, Work::Timeout));
            Ok(())
        }).await?
    }

    #[tokio::test]
    async fn lost_check_receipt_does_not_replay_or_poison_later_writes() -> io::Result<()> {
        tokio::time::timeout(Duration::from_secs(15), async {
            let directory = tempfile::tempdir()?;
            let python = std::env::var_os("SHELLBOY_TEST_PYTHON")
                .unwrap_or_else(|| if cfg!(windows) { "python" } else { "python3" }.into());
            std::fs::write(directory.path().join("handler"), r#"
import json, sys
for line in sys.stdin:
    req = json.loads(line)
    cmd = req['command']
    with open('seen', 'a') as seen:
        seen.write(cmd + '\n')
    if cmd == 'agent.check.finish':
        break
    result = {'kind': {'agent.turn.append': 'accepted', 'agent.turn.finish': 'reported'}[cmd]}
    print(json.dumps(dict(ok=True, protocol_version=req['protocol_version'], operation_id='fixture.0:'+req['operation_id'], result=result)), flush=True)
"#)?;
            let client = Client {
                program: python, cwd: Some(directory.path().into()),
                key: HandlerKey { connection: "fixture".into(), token: "fixture-key".into() },
                pull: Mutex::new(Lane::Empty), writes: Mutex::new(Lane::Empty),
                terminal: watch::Sender::new(false),
            };
            let lost = client.finish_check(None, "check", CheckReport::Reply { received_reply: true }).await.unwrap_err();
            assert_eq!(lost.kind(), io::ErrorKind::UnexpectedEof);
            assert_eq!(client.append(None, "later", Update::Text { delta: "answer".into() }).await?, AppendReply::Accepted);
            assert_eq!(client.finish(None, "later", Outcome::Completed, None, FinishObservation::default()).await?, FinishReply::Reported);
            client.writes.into_inner().retire().await?;
            assert_eq!(std::fs::read_to_string(directory.path().join("seen"))?.lines().filter(|cmd| *cmd == "agent.check.finish").count(), 1);
            Ok(())
        }).await?
    }

    #[tokio::test]
    async fn session_append_and_finish_match_the_core_wire() -> io::Result<()> {
        use shellboy_cgi::acp_client::handler::{
            ResumeUnavailable, SessionCapabilities, SessionStart,
        };
        tokio::time::timeout(Duration::from_secs(15), async {
            let directory = tempfile::tempdir()?;
            let client = Client::scripted(
                directory.path(),
                r#"
import json, sys
seen = []
for line in sys.stdin:
    req = json.loads(line)
    args = req['args']
    seen.append(req['command'])
    if req['command'] == 'agent.turn.append':
        assert args['update'] == {'kind': 'session', 'session': {'start': 'handoff', 'id': 'replacement', 'cause': 'not_found'},
            'capabilities': {'load_session': True}}, args
        result = {'kind': 'accepted'}
    elif req['command'] == 'agent.turn.finish':
        assert sorted(args) == ['attempt_id', 'background_pending', 'handler', 'outcome'], args
        assert args['background_pending'] is (len(seen) > 2), (seen, args)
        result = {'kind': 'reported'}
    elif req['command'] == 'agent.turn.start':
        assert sorted(args) == ['handler'], args
        result = {'kind': 'refused', 'reason': 'turn_active'}
    else:
        assert req['command'] == 'agent.background.report', req
        assert sorted(args) == ['handler', 'pending'] and args['pending'] is True, args
        result = {'kind': 'recorded', 'pending': True}
    if len(seen) == 5:
        assert seen == ['agent.turn.append', 'agent.turn.finish', 'agent.turn.start',
                        'agent.background.report', 'agent.turn.finish'], seen
    print(json.dumps(dict(ok=True, protocol_version=req['protocol_version'],
        operation_id='fixture.0:'+req['operation_id'], result=result)), flush=True)
"#,
            )?;
            let session = SessionStart::Handoff {
                id: "replacement".into(),
                cause: Some(ResumeUnavailable::NotFound),
            };
            let appended = client.append(None, "attempt", Update::Session {
                    session,
                    capabilities: SessionCapabilities { load_session: true, mid_turn_input: false },
                }).await;
            let finished = client
                .finish(None, "attempt", Outcome::Completed, None, FinishObservation::default())
                .await;
            // Core #713 calls and a finish that reports pending work.
            let started = client.turn_start().await;
            let reported = client.background_report(true).await;
            let pending = FinishObservation {
                background_pending: true,
                ..FinishObservation::default()
            };
            let woken = client
                .finish(None, "wake", Outcome::Completed, None, pending)
                .await;
            client.shutdown().await?;
            assert_eq!(appended?, AppendReply::Accepted);
            assert_eq!(finished?, FinishReply::Reported);
            assert_eq!(
                started?,
                TurnStart::Refused {
                    reason: shellboy_cgi::acp_client::handler::StartRefusal::TurnActive
                }
            );
            reported?;
            assert_eq!(woken?, FinishReply::Reported);
            Ok(())
        })
        .await?
    }

    #[tokio::test]
    async fn attempt_observer_asks_for_input_until_a_batch_does_not_join() -> io::Result<()> {
        tokio::time::timeout(Duration::from_secs(15), async {
            let directory = tempfile::tempdir()?;
            // Core #730: after a batch that did not join, the attempt stops asking. The
            // watch during its settlement stays unanswered, as Core leaves it until a cancel
            // or timeout; the next wait is answered `cancelled`.
            let client = steering_observer(directory.path(), &[None, Some("cancelled")])?;
            let (offer, mut inputs) = mpsc::channel::<InputBatch>(1);
            let (_stop, stop) = oneshot::channel();
            let path = directory.path().to_owned();
            let prompt = async move {
                let Some(batch) = inputs.recv().await else {
                    return false;
                };
                let ids: Vec<_> = batch
                    .messages
                    .iter()
                    .map(|held| held.message_id.as_str())
                    .collect();
                assert_eq!(ids, ["m1"]);
                // Services #103: the observer watches for a cancel while the batch settles,
                // so the settlement follows that watch rather than preceding the next wait.
                while asked(&path) != ["True", "False"] {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
                batch.settled.send(false).unwrap();
                // Nothing more is offered after the batch that did not join.
                inputs.recv().await.is_none()
            };
            let (ended, offered) =
                tokio::join!(client.observe_attempt("attempt", stop, offer), prompt);
            assert_eq!(ended?, Some(AttemptEnd::Cancelled));
            assert!(offered, "exactly one batch is offered");
            // The batch, the watch during its settlement, then no more asking.
            assert_eq!(asked(directory.path()), ["True", "False", "False"]);
            Ok(())
        })
        .await?
    }

    /// The observer's relay script: one input batch; the n-th `input:false` wait gets
    /// `unasked[n]` (the last entry repeats; None leaves it unanswered, as Core does
    /// until cancel or timeout); a later input wait is cancelled.
    fn steering_observer(directory: &Path, unasked: &[Option<&str>]) -> io::Result<Client> {
        let python = std::env::var_os("SHELLBOY_TEST_PYTHON")
            .unwrap_or_else(|| if cfg!(windows) { "python" } else { "python3" }.into());
        let script = r#"
import json, os, sys
for line in sys.stdin:
    req = json.loads(line)
    args = req['args']
    assert req['command'] == 'agent.turn.wait' and args['attempt_id'] == 'attempt', req
    with open('asked', 'a') as asked:
        asked.write(str(args['input']) + chr(10))
    if not args['input']:
        replies = UNASKED
        with open('unasked', 'a+') as count:
            count.seek(0)
            n = len(count.read())
            count.write('.')
        kind = replies[min(n, len(replies) - 1)]
        if kind is None:
            continue
        result = dict(kind=kind, attempt_id='attempt')
    elif not os.path.exists('offered'):
        open('offered', 'w').close()
        result = dict(kind='input', attempt_id='attempt', messages=[
            dict(message_id='m1', input=[dict(role='user', content=[dict(type='input_text', text='first')])])])
    else:
        result = dict(kind='cancelled', attempt_id='attempt')
    print(json.dumps(dict(ok=True, protocol_version=req['protocol_version'],
        operation_id='fixture.0:'+req['operation_id'], result=result)), flush=True)
"#;
        let unasked = format!(
            "[{}]",
            unasked
                .iter()
                .map(|kind| kind.map_or("None".to_owned(), |kind| format!("'{kind}'")))
                .collect::<Vec<_>>()
                .join(",")
        );
        std::fs::write(
            directory.join("handler"),
            script.replace("UNASKED", &unasked),
        )?;
        Ok(Client {
            program: python,
            cwd: Some(directory.into()),
            key: HandlerKey {
                connection: "fixture".into(),
                token: "fixture-key".into(),
            },
            pull: Mutex::new(Lane::Empty),
            writes: Mutex::new(Lane::Empty),
            terminal: watch::Sender::new(false),
        })
    }

    fn asked(directory: &Path) -> Vec<String> {
        std::fs::read_to_string(directory.join("asked"))
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    #[tokio::test]
    async fn core_cancel_ends_the_attempt_while_a_steer_never_settles() -> io::Result<()> {
        tokio::time::timeout(Duration::from_secs(15), async {
            let directory = tempfile::tempdir()?;
            // Services #103: Core cancels while the agent never answers the steer.
            let client = steering_observer(directory.path(), &[Some("cancelled")])?;
            let (offer, mut inputs) = mpsc::channel::<InputBatch>(1);
            let (_stop, stop) = oneshot::channel();
            let mut held = None;
            let ended = tokio::select! {
                ended = client.observe_attempt("attempt", stop, offer) => ended?,
                _ = async {
                    // Take the batch and never settle it, as an unanswered steer does.
                    held = inputs.recv().await;
                    pending::<()>().await
                } => unreachable!(),
            };
            assert_eq!(ended, Some(AttemptEnd::Cancelled));
            assert_eq!(asked(directory.path()), ["True", "False"]);
            let batch = held.expect("the batch was offered");
            // Never settled, and the observer has stopped waiting for it.
            assert!(
                batch.settled.is_closed(),
                "the observer still awaits the settlement"
            );
            Ok(())
        })
        .await?
    }

    #[tokio::test]
    async fn a_settlement_during_the_cancel_watch_asks_again_on_a_fresh_relay() -> io::Result<()> {
        tokio::time::timeout(Duration::from_secs(15), async {
            let directory = tempfile::tempdir()?;
            // The input:false wait is left unanswered, as Core does until cancel or timeout.
            let client = steering_observer(directory.path(), &[None])?;
            let (offer, mut inputs) = mpsc::channel::<InputBatch>(1);
            let (_stop, stop) = oneshot::channel();
            let path = directory.path().to_owned();
            let prompt = async move {
                let batch = inputs.recv().await.expect("the batch was offered");
                while asked(&path) != ["True", "False"] {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
                batch.settled.send(true).unwrap();
                inputs
            };
            let (ended, _inputs) =
                tokio::join!(client.observe_attempt("attempt", stop, offer), prompt);
            assert_eq!(ended?, Some(AttemptEnd::Cancelled));
            // The joined batch lets the observer ask again, on a relay without the cut-off wait.
            assert_eq!(asked(directory.path()), ["True", "False", "True"]);
            Ok(())
        })
        .await?
    }
}

#[cfg(test)]
#[tokio::test]
async fn failed_relay_join_cannot_admit_a_successor() {
    let python = std::env::var_os("SHELLBOY_TEST_PYTHON")
        .unwrap_or_else(|| if cfg!(windows) { "python" } else { "python3" }.into());
    let mut command = Command::new(python);
    command.args(["-c", "import sys; sys.stdin.read()"]);
    let pipe = Pipe::start(&mut command).unwrap();
    let client = Client {
        program: "must-not-launch".into(),
        cwd: None,
        key: HandlerKey {
            connection: "fixture".into(),
            token: "fixture".into(),
        },
        pull: Mutex::new(Lane::Empty),
        writes: Mutex::new(Lane::Open(Box::new(pipe))),
        terminal: watch::Sender::new(false),
    };
    let error = client
        .writes
        .lock()
        .await
        .retire_with(|pipe| async move {
            pipe.retire().await.unwrap();
            Err(io::Error::other("fixture join failure"))
        })
        .await
        .unwrap_err();
    assert!(error.get_ref().unwrap().is::<RelayCleanupUnconfirmed>());
    let error = client
        .finish_check(
            None,
            "check",
            CheckReport::Reply {
                received_reply: true,
            },
        )
        .await
        .unwrap_err();
    assert!(error.get_ref().unwrap().is::<RelayCleanupUnconfirmed>());
}
