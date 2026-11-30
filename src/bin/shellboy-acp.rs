//! ACP v1 over stdio, backed only by the local Shellboy CLI.
#[path = "acp/sessions.rs"]
mod lifecycle;
#[path = "acp/prompt.rs"]
mod prompt;
use clap::Parser;
use serde_json::{Value, json};
use std::{collections::HashMap, path::PathBuf, process::Stdio};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    process::Command,
    sync::{mpsc, oneshot, watch},
    task::JoinSet,
    time::{Duration, timeout},
};

const FRAME: usize = 1024 * 1024;
const IPC: u64 = 61;
type Result<T> = std::result::Result<T, String>;
type Output = mpsc::Sender<Value>;

#[derive(Clone, Parser)]
struct Args {
    #[arg(long)]
    data_dir: PathBuf,
    #[arg(long, default_value = "shellboy")]
    shellboy: PathBuf,
}

impl Args {
    async fn cli(&self, args: &[&str], text: Option<&str>) -> Result<Value> {
        let mut cmd = Command::new(&self.shellboy);
        cmd.arg("--data-dir").arg(&self.data_dir).args(args);
        // Do not inherit a caller's model Origin or owner selector.
        for (key, _) in std::env::vars_os() {
            if key.to_string_lossy().starts_with("SHELLBOY_") {
                cmd.env_remove(key);
            }
        }
        let mut child = cmd
            .kill_on_drop(true)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|_| "Cannot launch the Shellboy CLI")?;
        let mut input = child.stdin.take().ok_or("Missing CLI stdin")?;
        let mut stdout = child
            .stdout
            .take()
            .ok_or("Missing CLI stdout")?
            .take(FRAME as u64 + 1);
        let mut bytes = Vec::new();
        let status = timeout(Duration::from_secs(40), async {
            let write = async {
                if let Some(text) = text {
                    input.write_all(text.as_bytes()).await?;
                }
                drop(input);
                Ok::<_, std::io::Error>(())
            };
            tokio::try_join!(write, stdout.read_to_end(&mut bytes))?;
            if bytes.len() > FRAME {
                return Err(std::io::Error::other("CLI output too large"));
            }
            child.wait().await
        })
        .await
        .map_err(|_| "Shellboy CLI timed out")?
        .map_err(|_| "Shellboy CLI exchange failed")?;
        let value: Value =
            serde_json::from_slice(&bytes).map_err(|_| "Invalid Shellboy CLI response")?;
        if value["protocol_version"] != IPC {
            return Err("Expected Shellboy IPC 61 (Core v0.19.0)".into());
        }
        if !status.success() || value["ok"] != true {
            let code = value["error"]["code"].as_str().unwrap_or("unknown_error");
            return Err(format!("Shellboy {} {} failed ({code})", args[0], args[1]));
        }
        Ok(value["result"].clone())
    }
}

fn string<'a>(value: &'a Value, key: &str) -> Result<&'a str> {
    value[key]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("Missing {key}"))
}

fn response(id: Value, result: Result<Value>) -> Value {
    match result {
        Ok(value) => json!({"jsonrpc":"2.0","id":id,"result":value}),
        Err(error) => rpc_error(id, -32000, &error),
    }
}

fn rpc_error(id: Value, code: i32, message: &str) -> Value {
    json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":message}})
}

struct Session {
    prompt: Option<ActivePrompt>,
}

type Target = watch::Receiver<Option<Result<prompt::Admission>>>;

struct ActivePrompt {
    detach: oneshot::Sender<()>,
    cancel: Option<Cancel>,
}

struct Cancel {
    target: Target,
    error: oneshot::Sender<String>,
}

async fn target(mut rx: Target) -> Result<prompt::Admission> {
    rx.wait_for(Option::is_some)
        .await
        .map_err(|_| "ACP prompt admission closed")?
        .as_ref()
        .expect("target available")
        .clone()
}

impl Cancel {
    async fn interrupt(self, args: &Args, admitted: Result<prompt::Admission>) {
        if let Ok(admission) = admitted
            && let Err(error) = args
                .cli(&["turn", "interrupt", "--turn", &admission.turn], None)
                .await
            && !error.ends_with("(invalid_state)")
        {
            let _ = self.error.send(error);
        }
    }
}

async fn interrupt_error(rx: oneshot::Receiver<String>) -> String {
    match rx.await {
        Ok(error) => error,
        Err(_) => std::future::pending().await,
    }
}

async fn send(out: &Output, msg: Value) -> Result<()> {
    out.send(msg).await.map_err(|_| "ACP output closed".into())
}

type Client = (String, bool, bool);

// Core effects that change routing state return here before their ACP reply.
enum Effect {
    Initialize(Value, Result<Client>),
    Open(Value, Result<String>),
    Attach(Value, String, Result<()>),
}

async fn initialize(args: &Args, p: &Value) -> Result<Client> {
    if p["protocolVersion"] != 1 {
        return Err("Only ACP protocol version 1 is supported".into());
    }
    args.cli(&["status", "--limit", "1"], None)
        .await
        .map_err(|e| {
            format!(
                "{e}. Start the intended owner with shellboy serve --data-dir {:?}",
                args.data_dir
            )
        })?;
    let name = p["clientInfo"]["name"].as_str().unwrap_or("ACP editor");
    let label: String = name.chars().filter(|c| !c.is_control()).take(64).collect();
    Ok((
        if label.is_empty() {
            "ACP editor".into()
        } else {
            label
        },
        p["clientCapabilities"]["_meta"]["terminal_output"] == true,
        p["clientCapabilities"]["session"]["notices"].is_object(),
    ))
}

async fn open(args: &Args, p: &Value) -> Result<String> {
    let cwd = string(p, "cwd")?;
    if !std::path::Path::new(cwd).is_absolute() {
        return Err("Session cwd must be absolute".into());
    }
    let result = args.cli(&["thread", "create", "--cwd", cwd], None).await?;
    Ok(string(&result, "thread_id")?.into())
}

async fn serve(args: Args, out: Output) -> Result<()> {
    let mut input = BufReader::new(tokio::io::stdin());
    let mut sessions = HashMap::<String, Session>::new();
    let mut prompts = JoinSet::new();
    let mut client = None;
    let mut initializing = false;
    let mut effects = JoinSet::new();
    let mut attaching = HashMap::<String, Option<oneshot::Sender<()>>>::new();
    loop {
        let mut line = Vec::new();
        let read = async {
            (&mut input)
                .take(FRAME as u64 + 1)
                .read_until(b'\n', &mut line)
                .await
        };
        // read_until is cancellation-safe, but the partial buffer belongs to this read.
        tokio::pin!(read);
        let n = loop {
            tokio::select! {
                read = &mut read => break read.map_err(|_| "ACP input failed")?,
                done = effects.join_next(), if !effects.is_empty() => {
                    let (id, result) = match done.expect("nonempty").map_err(|_| "ACP effect task failed")? {
                        Effect::Initialize(id, result) => {
                            initializing = false;
                            (id, result.map(|ready| {
                                client = Some(ready);
                                json!({"protocolVersion":1,"agentCapabilities":{"loadSession":true,"sessionCapabilities":{"list":{},"resume":{},"close":{}}},"authMethods":[],"agentInfo":{"name":"shellboy-acp","version":env!("CARGO_PKG_VERSION")}})
                            }))
                        }
                        Effect::Open(id, result) => (id, result.map(|thread| {
                            sessions.insert(thread.clone(), Session { prompt: None });
                            json!({"sessionId":thread})
                        })),
                        Effect::Attach(id, thread, result) => {
                            let live = attaching.remove(&thread).flatten().is_some();
                            (id, if live {
                                result.map(|()| {
                                    sessions.entry(thread).or_insert(Session { prompt: None });
                                    json!({})
                                })
                            } else {
                                Err("ACP session closed".into())
                            })
                        }
                    };
                    send(&out, response(id, result)).await?;
                }
                ended = prompts.join_next(), if !prompts.is_empty() => {
                    ended.expect("nonempty").map_err(|_| "ACP prompt task failed")?;
                }
            }
        };
        if n == 0 {
            return Ok(());
        }
        if n > FRAME {
            return Err("ACP input exceeds 1 MiB".into());
        }
        let Ok(msg) = serde_json::from_slice::<Value>(&line) else {
            send(&out, rpc_error(Value::Null, -32700, "Parse error")).await?;
            continue;
        };
        let id = msg.get("id").cloned();
        let method = msg["method"].as_str().unwrap_or_default();
        let p = &msg["params"];
        if msg["jsonrpc"] != "2.0" || method.is_empty() {
            send(
                &out,
                rpc_error(id.unwrap_or(Value::Null), -32600, "Invalid request"),
            )
            .await?;
            continue;
        }
        if method == "session/cancel" && id.is_none() {
            if let Ok(id) = string(p, "sessionId")
                && let Some(active) = sessions.get_mut(id).and_then(|s| s.prompt.as_mut())
                && !active.detach.is_closed()
                && let Some(cancel) = active.cancel.take()
            {
                // The session claims Cancel before consuming another ACP frame. Close can
                // drop observation, not an interrupt waiting for its exact admitted Turn.
                let args = args.clone();
                prompts.spawn(async move {
                    let admitted = target(cancel.target.clone()).await;
                    cancel.interrupt(&args, admitted).await;
                });
            }
            continue;
        }
        let Some(id) = id else { continue };
        let result = match method {
            "initialize" if client.is_none() && !initializing => {
                initializing = true;
                let args = args.clone();
                let p = p.clone();
                effects.spawn(async move { Effect::Initialize(id, initialize(&args, &p).await) });
                continue;
            }
            "authenticate" if client.is_some() => {
                Err("Shellboy does not advertise an ACP authentication method".into())
            }
            "session/new" if client.is_some() => {
                let args = args.clone();
                let p = p.clone();
                effects.spawn(async move { Effect::Open(id, open(&args, &p).await) });
                continue;
            }
            "session/list" if client.is_some() => {
                let args = args.clone();
                let out = out.clone();
                let p = p.clone();
                prompts.spawn(async move {
                    let result = lifecycle::list(&args, &p).await;
                    let _ = send(&out, response(id, result)).await;
                });
                continue;
            }
            "session/load" | "session/resume" if client.is_some() => match string(p, "sessionId") {
                Err(error) => Err(error),
                Ok(thread) if attaching.contains_key(thread) => {
                    Err("This session is already opening".into())
                }
                Ok(thread)
                    if sessions
                        .get(thread)
                        .and_then(|s| s.prompt.as_ref())
                        .is_some_and(|p| !p.detach.is_closed()) =>
                {
                    Err("This session already has an open prompt".into())
                }
                Ok(thread) => {
                    let thread = thread.to_owned();
                    let (watch, detached) = oneshot::channel();
                    attaching.insert(thread.clone(), Some(watch));
                    let args = args.clone();
                    let out = out.clone();
                    let p = p.clone();
                    let load = method == "session/load";
                    let notices = client.as_ref().expect("initialized").2;
                    effects.spawn(async move {
                        let result = tokio::select! {
                            _ = detached => Err("ACP session closed".into()),
                            result = async {
                                lifecycle::existing(&args, &p, &thread).await?;
                                if load { lifecycle::replay(&args, &out, &thread, notices).await?; }
                                Ok(())
                            } => result,
                        };
                        Effect::Attach(id, thread, result)
                    });
                    continue;
                }
            },
            "session/close" if client.is_some() => {
                async {
                    let thread = string(p, "sessionId")?;
                    sessions.remove(thread);
                    if let Some(watch) = attaching.get_mut(thread) {
                        watch.take();
                    }
                    Ok(json!({}))
                }
                .await
            }
            "session/prompt" if client.is_some() => {
                let start = (|| {
                    let thread = string(p, "sessionId")?.to_owned();
                    if attaching.contains_key(&thread) {
                        return Err("This session is already opening".into());
                    }
                    let session = sessions.get_mut(&thread).ok_or("Unknown session")?;
                    if session
                        .prompt
                        .as_ref()
                        .is_some_and(|active| !active.detach.is_closed())
                    {
                        return Err("This session already has an open prompt".into());
                    }
                    let text = prompt::text(p)?;
                    let (admission, rx) = watch::channel(None);
                    let (detach, detached) = oneshot::channel();
                    let (error, interrupt_failed) = oneshot::channel();
                    session.prompt = Some(ActivePrompt {
                        detach,
                        cancel: Some(Cancel {
                            target: rx.clone(),
                            error,
                        }),
                    });
                    Ok((thread, text, admission, rx, detached, interrupt_failed))
                })();
                match start {
                    Ok((thread, text, admission, rx, detached, interrupt_failed)) => {
                        let (label, terminal, _) = client.as_ref().expect("initialized").clone();
                        let start_args = args.clone();
                        let start_thread = thread.clone();
                        prompts.spawn(async move {
                            let submitted = prompt::submit(&start_args, &start_thread, &label, &text).await;
                            let admitted = match submitted {
                                Ok(submitted) => tokio::select! {
                                    admitted = prompt::admit(&start_args, &start_thread, submitted) => admitted,
                                    _ = admission.closed() => return,
                                },
                                Err(error) => Err(error),
                            };
                            let _ = admission.send(Some(admitted));
                        });
                        let args = args.clone();
                        let out = out.clone();
                        prompts.spawn(async move {
                            let result = tokio::select! {
                                _ = detached => Err("ACP session closed".into()),
                                error = interrupt_error(interrupt_failed) => Err(error),
                                result = async {
                                    let admitted = target(rx).await?;
                                    prompt::observe(&args, &out, &thread, terminal, admitted).await
                                } => result,
                            };
                            let _ = send(&out, response(id, result)).await;
                        });
                        continue;
                    }
                    Err(e) => Err(e),
                }
            }
            _ => {
                send(
                    &out,
                    rpc_error(id, -32601, "Method not available in this ACP slice"),
                )
                .await?;
                continue;
            }
        };
        send(&out, response(id, result)).await?;
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let args = Args::parse();
    if !args.data_dir.is_absolute() {
        eprintln!("--data-dir must be absolute");
        std::process::exit(2);
    }
    let (tx, mut rx) = mpsc::channel::<Value>(32);
    let write = async {
        let mut stdout = tokio::io::stdout();
        while let Some(msg) = rx.recv().await {
            let mut line = serde_json::to_vec(&msg).map_err(|_| "Cannot encode ACP output")?;
            line.push(b'\n');
            stdout
                .write_all(&line)
                .await
                .map_err(|_| "ACP output failed")?;
            stdout.flush().await.map_err(|_| "ACP output failed")?;
        }
        Ok::<_, String>(())
    };
    if let Err(error) = tokio::try_join!(serve(args, tx), write) {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
