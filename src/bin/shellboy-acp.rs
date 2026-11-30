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

struct ActivePrompt {
    cancel: watch::Sender<bool>,
    finished: oneshot::Receiver<()>,
}

async fn send(out: &Output, msg: Value) -> Result<()> {
    out.send(msg).await.map_err(|_| "ACP output closed".into())
}

async fn serve(args: Args, out: Output) -> Result<()> {
    let mut input = BufReader::new(tokio::io::stdin());
    let mut sessions = HashMap::<String, Session>::new();
    let mut prompts = JoinSet::new();
    let mut client = None;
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
                && let Some(cancel) = sessions.get(id).and_then(|s| s.prompt.as_ref())
            {
                cancel.cancel.send_replace(true);
            }
            continue;
        }
        let Some(id) = id else { continue };
        let result = match method {
            "initialize" if client.is_none() => {
                if p["protocolVersion"] != 1 {
                    Err("Only ACP protocol version 1 is supported".into())
                } else {
                    match args.cli(&["status", "--limit", "1"], None).await {
                        Ok(_) => {
                            let name = p["clientInfo"]["name"].as_str().unwrap_or("ACP editor");
                            let label: String =
                                name.chars().filter(|c| !c.is_control()).take(64).collect();
                            client = Some((
                                if label.is_empty() {
                                    "ACP editor".into()
                                } else {
                                    label
                                },
                                p["clientCapabilities"]["_meta"]["terminal_output"] == true,
                                p["clientCapabilities"]["session"]["notices"].is_object(),
                            ));
                            Ok(
                                json!({"protocolVersion":1,"agentCapabilities":{"loadSession":true,"sessionCapabilities":{"list":{},"resume":{},"close":{}}},"authMethods":[],"agentInfo":{"name":"shellboy-acp","version":env!("CARGO_PKG_VERSION")}}),
                            )
                        }
                        Err(e) => Err(format!(
                            "{e}. Start the intended owner with shellboy serve --data-dir {:?}",
                            args.data_dir
                        )),
                    }
                }
            }
            "authenticate" if client.is_some() => {
                Err("Shellboy does not advertise an ACP authentication method".into())
            }
            "session/new" if client.is_some() => {
                let created = async {
                    let cwd = string(p, "cwd")?;
                    if !std::path::Path::new(cwd).is_absolute() {
                        return Err("Session cwd must be absolute".into());
                    }
                    let result = args.cli(&["thread", "create", "--cwd", cwd], None).await?;
                    let thread = string(&result, "thread_id")?;
                    sessions.insert(thread.into(), Session { prompt: None });
                    Ok(json!({"sessionId":thread}))
                };
                created.await
            }
            "session/list" if client.is_some() => lifecycle::list(&args, p).await,
            "session/load" | "session/resume" if client.is_some() => {
                async {
                    let thread = string(p, "sessionId")?;
                    if sessions
                        .get(thread)
                        .and_then(|s| s.prompt.as_ref())
                        .is_some_and(|p| !p.cancel.is_closed())
                    {
                        return Err("This session already has an open prompt".into());
                    }
                    lifecycle::existing(&args, p, thread).await?;
                    if method == "session/load" {
                        lifecycle::replay(
                            &args,
                            &out,
                            thread,
                            client.as_ref().expect("initialized").2,
                        )
                        .await?;
                    }
                    sessions
                        .entry(thread.into())
                        .or_insert(Session { prompt: None });
                    Ok(json!({}))
                }
                .await
            }
            "session/close" if client.is_some() => {
                async {
                    let thread = string(p, "sessionId")?;
                    if let Some(active) = sessions.remove(thread).and_then(|s| s.prompt) {
                        active.cancel.send_replace(true);
                        active
                            .finished
                            .await
                            .map_err(|_| "ACP prompt task failed")?;
                    }
                    Ok(json!({}))
                }
                .await
            }
            "session/prompt" if client.is_some() => {
                let start = (|| {
                    let thread = string(p, "sessionId")?.to_owned();
                    let session = sessions.get_mut(&thread).ok_or("Unknown session")?;
                    if session
                        .prompt
                        .as_ref()
                        .is_some_and(|active| !active.cancel.is_closed())
                    {
                        return Err("This session already has an open prompt".into());
                    }
                    let text = prompt::text(p)?;
                    let (cancel, rx) = watch::channel(false);
                    let (finish, finished) = oneshot::channel();
                    session.prompt = Some(ActivePrompt { cancel, finished });
                    Ok((thread, text, rx, finish))
                })();
                match start {
                    Ok((thread, text, rx, finish)) => {
                        let (label, terminal, _) = client.as_ref().expect("initialized").clone();
                        let args = args.clone();
                        let out = out.clone();
                        prompts.spawn(async move {
                            let result =
                                prompt::run(&args, &out, &thread, &label, terminal, text, rx).await;
                            let _ = send(&out, response(id, result)).await;
                            let _ = finish.send(());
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
