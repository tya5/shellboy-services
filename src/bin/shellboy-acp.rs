//! ACP v1 over stdio, backed by the local Shellboy CLI and Git worktree observations.
#[path = "acp/diffs.rs"]
mod diffs;
#[cfg(any(unix, windows))]
#[path = "acp/editor.rs"]
mod editor;
#[path = "acp/sessions.rs"]
mod lifecycle;
#[path = "acp/models.rs"]
mod models;
#[cfg(any(unix, windows))]
#[path = "acp/plan.rs"]
mod plan;
#[path = "acp/prompt.rs"]
mod prompt;
#[path = "acp/questions.rs"]
mod questions;
use clap::Parser;
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    path::PathBuf,
    process::Stdio,
    sync::{Arc, Weak},
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader},
    process::Command,
    sync::{mpsc, oneshot},
    task::JoinSet,
    time::{Duration, timeout},
};

const FRAME: usize = 1024 * 1024;
const IPC: u64 = 71;
type Result<T> = std::result::Result<T, String>;
type Publication = std::result::Result<(), &'static str>;

struct Outbound {
    generation: Option<Weak<u64>>,
    offer: Option<Weak<questions::Publication>>,
    message: Value,
    published: Option<oneshot::Sender<Publication>>,
}

#[derive(Clone)]
struct Output {
    tx: mpsc::Sender<Outbound>,
    generation: Option<Weak<u64>>,
}

impl Output {
    fn scoped(&self, generation: &Arc<u64>) -> Self {
        Self {
            tx: self.tx.clone(),
            generation: Some(Arc::downgrade(generation)),
        }
    }
}

#[derive(Clone, Parser)]
struct Args {
    #[arg(long)]
    data_dir: PathBuf,
    #[arg(long, default_value = "shellboy")]
    shellboy: PathBuf,
}

impl Args {
    fn dispatch(&self, args: &[&str]) -> Result<tokio::process::Child> {
        let mut cmd = Command::new(&self.shellboy);
        cmd.arg("--data-dir").arg(&self.data_dir).args(args);
        // Do not inherit a caller's model Origin or owner selector.
        for (key, _) in std::env::vars_os() {
            if key.to_string_lossy().starts_with("SHELLBOY_") {
                cmd.env_remove(key);
            }
        }
        cmd.kill_on_drop(true)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|_| "Cannot launch the Shellboy CLI".into())
    }

    async fn receipt(mut child: tokio::process::Child, text: Option<&str>) -> Result<Value> {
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
            return Err(format!("Expected Shellboy IPC {IPC} (Core v0.20.0)"));
        }
        if !status.success() && value["ok"] == true {
            return Err("Shellboy CLI exited unsuccessfully after reporting success".into());
        }
        Ok(value)
    }

    async fn cli(&self, args: &[&str], text: Option<&str>) -> Result<Value> {
        let value = Self::receipt(self.dispatch(args)?, text).await?;
        if value["ok"] != true {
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

enum Session {
    Opening {
        generation: Arc<u64>,
        _detach: oneshot::Sender<()>,
    },
    Open {
        generation: Arc<u64>,
        cwd: PathBuf,
        prompt: Option<ActivePrompt>,
        #[cfg(any(unix, windows))]
        _editor: Option<shellboy_cgi::editor_channel::SessionSocket>,
        #[cfg(any(unix, windows))]
        _replies: editor::ReplyScope,
    },
}

impl Session {
    fn open(
        generation: Arc<u64>,
        cwd: PathBuf,
        #[cfg(any(unix, windows))] context: editor::Session,
    ) -> (Self, bool) {
        #[cfg(any(unix, windows))]
        let replies = context.calls.scope(*generation);
        #[cfg(any(unix, windows))]
        let editor = {
            let context = Arc::new(context);
            let thread = context.thread.clone();
            shellboy_cgi::editor_channel::SessionSocket::bind(&thread, move |request| {
                let context = context.clone();
                async move { context.dispatch(request).await }
            })
            .ok()
        };
        #[cfg(any(unix, windows))]
        let unavailable = editor.is_none();
        #[cfg(not(any(unix, windows)))]
        let unavailable = false;
        (
            Self::Open {
                generation,
                cwd,
                prompt: None,
                #[cfg(any(unix, windows))]
                _editor: editor,
                #[cfg(any(unix, windows))]
                _replies: replies,
            },
            unavailable,
        )
    }

    fn active_prompt(&mut self) -> Option<&mut ActivePrompt> {
        match self {
            Self::Open { prompt, .. } => prompt.as_mut().filter(|p| !p.detach.is_closed()),
            Self::Opening { .. } => None,
        }
    }
}

struct ActivePrompt {
    detach: oneshot::Sender<()>,
    cancel: Option<oneshot::Sender<()>>,
}

async fn send(out: &Output, message: Value) -> Result<()> {
    send_frame(out, message, None).await
}

async fn send_frame(
    out: &Output,
    message: Value,
    offer: Option<Weak<questions::Publication>>,
) -> Result<()> {
    out.tx
        .send(Outbound {
            generation: out.generation.clone(),
            offer,
            message,
            published: None,
        })
        .await
        .map_err(|_| "ACP output closed".into())
}

#[cfg(any(unix, windows))]
async fn publish(out: &Output, msg: Value) -> Publication {
    let (published, receipt) = oneshot::channel();
    out.tx
        .send(Outbound {
            generation: out.generation.clone(),
            offer: None,
            message: msg,
            published: Some(published),
        })
        .await
        .map_err(|_| "not_published")?;
    receipt.await.unwrap_or(Err("publication_unknown"))
}

async fn write_output(
    mut stdout: impl AsyncWrite + Unpin,
    mut rx: mpsc::Receiver<Outbound>,
) -> Result<()> {
    while let Some(Outbound {
        generation,
        offer,
        message,
        published,
    }) = rx.recv().await
    {
        if generation.is_some_and(|g| g.upgrade().is_none()) {
            if let Some(published) = published {
                let _ = published.send(Err("not_published"));
            }
            continue;
        }
        if offer.is_some_and(|offer| !offer.upgrade().is_some_and(|offer| offer.begin())) {
            continue;
        }
        let mut line = serde_json::to_vec(&message).map_err(|_| "Cannot encode ACP output")?;
        line.push(b'\n');
        stdout
            .write_all(&line)
            .await
            .map_err(|_| "ACP output failed")?;
        stdout.flush().await.map_err(|_| "ACP output failed")?;
        if let Some(published) = published {
            let _ = published.send(Ok(()));
        }
    }
    Ok(())
}

struct Client {
    label: String,
    terminal: bool,
    notices: bool,
    form: bool,
    #[cfg(any(unix, windows))]
    identified_plan: bool,
    #[cfg(any(unix, windows))]
    fs: editor::Capabilities,
}

type ProjectRoot = Option<PathBuf>;

struct SessionPaths {
    cwd: PathBuf,
    saved_model: String,
    catalogue: Option<Vec<String>>,
    root: ProjectRoot,
    #[cfg(unix)]
    mcp: Value,
}

async fn project_root(p: &Value) -> ProjectRoot {
    #[cfg(any(unix, windows))]
    {
        let root = tokio::fs::canonicalize(string(p, "cwd").ok()?).await.ok()?;
        tokio::fs::metadata(&root)
            .await
            .ok()?
            .is_dir()
            .then_some(root)
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = p;
        None
    }
}

// Core effects that change routing state return here before their ACP reply.
enum Effect {
    Initialize(Value, Result<Client>),
    Open(Value, Arc<u64>, Result<(String, SessionPaths)>),
    Attach(Value, String, u64, Result<SessionPaths>),
    Prompt(Value, String, u64, Result<Value>),
    ValidateModel(Value, String, u64, String, models::ModelResult<Vec<String>>),
    SetModel(Value, String, Vec<String>, models::ModelResult<String>),
    PublishModels(String, u64, Option<Vec<String>>),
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
    Ok(Client {
        label: if label.is_empty() {
            "ACP editor".into()
        } else {
            label
        },
        terminal: p["clientCapabilities"]["_meta"]["terminal_output"] == true,
        notices: p["clientCapabilities"]["session"]["notices"].is_object(),
        form: p["clientCapabilities"]["elicitation"]["form"].is_object(),
        #[cfg(any(unix, windows))]
        identified_plan: p["clientCapabilities"]["plan"].is_object(),
        #[cfg(any(unix, windows))]
        fs: editor::Capabilities {
            read: p["clientCapabilities"]["fs"]["readTextFile"] == true,
            write: p["clientCapabilities"]["fs"]["writeTextFile"] == true,
        },
    })
}

async fn open(args: &Args, p: &Value) -> Result<(String, SessionPaths)> {
    let cwd = string(p, "cwd")?;
    if !std::path::Path::new(cwd).is_absolute() {
        return Err("Session cwd must be absolute".into());
    }
    #[cfg(unix)]
    let mcp = shellboy_cgi::session_mcp::reply(p.get("mcpServers"))?;
    let result = args.cli(&["thread", "create", "--cwd", cwd], None).await?;
    let thread = string(&result, "thread_id")?;
    Ok((
        thread.into(),
        SessionPaths {
            cwd: cwd.into(),
            saved_model: string(&result, "model")?.into(),
            catalogue: models::catalogue(args, thread).await.ok(),
            root: project_root(p).await,
            #[cfg(unix)]
            mcp,
        },
    ))
}

fn model_update(thread: &str, options: Value) -> Value {
    json!({"jsonrpc":"2.0","method":"session/update","params":{
        "sessionId":thread,"update":{"sessionUpdate":"config_option_update","configOptions":options}
    }})
}

async fn serve(args: Args, out: Output) -> Result<()> {
    let mut input = BufReader::new(tokio::io::stdin());
    let mut sessions = HashMap::<String, Session>::new();
    let mut thread_models = HashMap::<String, models::ThreadModel>::new();
    let mut prompts = JoinSet::new();
    let mut client = None;
    let forms = questions::Responses::default();
    let mut initializing = false;
    let mut effects = JoinSet::new();
    let mut generation = 0;
    let mut generation_counter = 0;
    #[cfg(any(unix, windows))]
    let calls = editor::Calls::default();
    let enter_open = |sessions: &mut HashMap<String, Session>,
                      generation: &Arc<u64>,
                      thread: &str,
                      paths: SessionPaths,
                      client: &Client| {
        let SessionPaths {
            cwd,
            saved_model,
            catalogue,
            root,
            #[cfg(unix)]
            mcp,
        } = paths;
        #[cfg(not(any(unix, windows)))]
        let _ = (thread, root, client);
        let (session, unavailable) = Session::open(
            generation.clone(),
            cwd,
            #[cfg(any(unix, windows))]
            editor::Session {
                thread: thread.into(),
                root,
                out: out.scoped(generation),
                calls: calls.clone(),
                caps: client.fs,
                identified_plan: client.identified_plan,
                #[cfg(unix)]
                mcp,
            },
        );
        sessions.insert(thread.into(), session);
        (
            (saved_model, catalogue),
            unavailable.then(|| (thread.to_owned(), out.scoped(generation))),
        )
    };
    loop {
        #[cfg(any(unix, windows))]
        let frame = shellboy_cgi::editor_channel::TEXT_FRAME;
        #[cfg(not(any(unix, windows)))]
        let frame = FRAME;
        let mut line = Vec::new();
        let read = async {
            (&mut input)
                .take(frame as u64 + 1)
                .read_until(b'\n', &mut line)
                .await
        };
        // read_until is cancellation-safe, but the partial buffer belongs to this read.
        tokio::pin!(read);
        let n = loop {
            tokio::select! {
                read = &mut read => break read.map_err(|_| "ACP input failed")?,
                done = effects.join_next(), if !effects.is_empty() => {
                    let mut editor_notice = None;
                    let (id, result) = match done.expect("nonempty").map_err(|_| "ACP effect task failed")? {
                        Effect::Initialize(id, result) => {
                            initializing = false;
                            (id, result.map(|ready| {
                                client = Some(ready);
                                json!({"protocolVersion":1,"agentCapabilities":{"promptCapabilities":{"embeddedContext":true},"loadSession":true,"sessionCapabilities":{"list":{},"resume":{},"close":{}}},"authMethods":[],"agentInfo":{"name":"shellboy-acp","version":env!("CARGO_PKG_VERSION")}})
                            }))
                        }
                        Effect::Open(id, generation, result) => (id, result.map(|(thread, root)| {
                            let ((saved, catalogue), notice) = enter_open(&mut sessions, &generation, &thread, root, client.as_ref().expect("initialized"));
                            editor_notice = notice;
                            let config_options = thread_models.entry(thread.clone()).or_insert(models::ThreadModel::Known(saved)).selector(catalogue.as_deref());
                            json!({"sessionId":thread,"configOptions":config_options})
                        })),
                        Effect::Attach(id, thread, g, result) => {
                            let result = match sessions.get(&thread) {
                                Some(Session::Opening { generation, .. }) if **generation == g => {
                                    match result {
                                        Ok(root) => {
                                            let generation = generation.clone();
                                            let ((saved, catalogue), notice) = enter_open(&mut sessions, &generation, &thread, root, client.as_ref().expect("initialized"));
                                            let config_options = thread_models.entry(thread.clone()).or_insert(models::ThreadModel::Known(saved)).selector(catalogue.as_deref());
                                            editor_notice = notice;
                                            Ok(json!({"configOptions":config_options}))
                                        }
                                        Err(error) => {
                                            sessions.remove(&thread);
                                            if matches!(thread_models.get(&thread), Some(models::ThreadModel::Known(_))) {
                                                thread_models.remove(&thread);
                                            }
                                            Err(error)
                                        }
                                    }
                                }
                                _ => Err("ACP session closed".into()),
                            };
                            (id, result)
                        }
                        Effect::ValidateModel(id, thread, g, target, validated) => {
                            let admitted = (|| {
                                let Some(Session::Open { generation, prompt, .. }) = sessions.get(&thread)
                                    .filter(|session| matches!(session, Session::Open { generation, .. } if **generation == g))
                                else { return Err(models::Failure::Bridge("ACP session closed".into())) };
                                let catalogue = validated?;
                                if prompt.as_ref().is_some_and(|active| !active.detach.is_closed()) {
                                    return Err(models::Failure::Bridge("This session already has an open prompt".into()));
                                }
                                let state = thread_models.get_mut(&thread).expect("open Thread model");
                                let child = state.dispatch(&args, &thread, target)?;
                                Ok((child, state.selector(Some(&catalogue)), catalogue, out.scoped(generation)))
                            })();
                            match admitted {
                                Ok((child, config, catalogue, scoped)) => {
                                    let update = model_update(&thread, config);
                                    effects.spawn(async move {
                                        Effect::SetModel(id, thread, catalogue, models::saved_model(child).await)
                                    });
                                    send(&scoped, update).await?;
                                }
                                Err(error) => send(&out, error.reply(id)).await?,
                            }
                            continue;
                        }
                        Effect::SetModel(id, thread, catalogue, receipt) => {
                            let state = thread_models.get_mut(&thread).expect("pending Thread model");
                            let frame = match state.settle(receipt) {
                                Ok(()) => response(id, Ok(json!({"configOptions":state.selector(Some(&catalogue))}))),
                                Err(error) => error.reply(id),
                            };
                            match sessions.get(&thread) {
                                Some(Session::Open { generation, .. }) => {
                                    let (args, g) = (args.clone(), **generation);
                                    effects.spawn(async move {
                                        let catalogue = models::catalogue(&args, &thread).await.ok();
                                        Effect::PublishModels(thread, g, catalogue)
                                    });
                                }
                                Some(Session::Opening { .. }) => {}
                                None => { thread_models.remove(&thread); }
                            }
                            send(&out, frame).await?;
                            continue;
                        }
                        Effect::PublishModels(thread, g, catalogue) => {
                            if let Some(Session::Open { generation, .. }) = sessions.get(&thread)
                                && **generation == g
                            {
                                let state = thread_models.get(&thread).expect("open Thread model");
                                send(&out.scoped(generation), model_update(&thread, state.selector(catalogue.as_deref()))).await?;
                            }
                            continue;
                        }
                        Effect::Prompt(id, thread, g, result) => (
                            id,
                            if matches!(sessions.get(&thread), Some(Session::Open { generation, .. }) if **generation == g) {
                                result
                            } else {
                                Err("ACP session closed".into())
                            },
                        ),
                    };
                    send(&out, response(id, result)).await?;
                    if let Some((thread, scoped)) = editor_notice {
                        let title = "Shellboy editor channel unavailable for this session";
                        let update = if client.as_ref().is_some_and(|ready| ready.notices) {
                            json!({"sessionUpdate":"notice","severity":"warning","title":title})
                        } else {
                            json!({"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":format!("[{title}.]")}})
                        };
                        send(&scoped, json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":thread,"update":update}})).await?;
                    }
                }
                ended = prompts.join_next(), if !prompts.is_empty() => {
                    ended.expect("nonempty").map_err(|_| "ACP prompt task failed")?;
                }
            }
        };
        if n == 0 {
            return Ok(());
        }
        if n > frame {
            return Err("ACP input exceeds frame limit".into());
        }
        #[allow(unused_mut)]
        let mut msg =
            serde_json::from_slice::<Value>(&line).map_err(|_| "Invalid ACP input JSON")?;
        let id = msg.get("id").cloned();
        if msg.get("method").is_none() {
            #[cfg(any(unix, windows))]
            if calls.route_response(&mut msg, &line) {
                continue;
            }
            if n <= FRAME
                && msg["jsonrpc"] == "2.0"
                && (msg.get("result").is_some() || msg.get("error").is_some())
                && let Some(key) = id.as_ref().and_then(Value::as_str)
                && let Some(route) = forms.lock().unwrap().remove(key)
            {
                let _ = route.send(msg);
            }
            continue;
        }
        if n > FRAME {
            if let Some(id) = id {
                send(&out, rpc_error(id, -32600, "Request exceeds frame limit")).await?;
            }
            continue;
        }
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
                && let Some(active) = sessions.get_mut(id).and_then(Session::active_prompt)
                && let Some(cancel) = active.cancel.take()
            {
                let _ = cancel.send(());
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
                generation += 1;
                let next = Arc::new(generation);
                effects.spawn(async move { Effect::Open(id, next, open(&args, &p).await) });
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
                Ok(thread) if matches!(sessions.get(thread), Some(Session::Opening { .. })) => {
                    Err("This session is already opening".into())
                }
                Ok(thread)
                    if sessions
                        .get_mut(thread)
                        .and_then(Session::active_prompt)
                        .is_some() =>
                {
                    Err("This session already has an open prompt".into())
                }
                Ok(thread) => {
                    let thread = thread.to_owned();
                    let (watch, detached) = oneshot::channel();
                    generation += 1;
                    let g = generation;
                    let next = Arc::new(g);
                    let out = out.scoped(&next);
                    if matches!(
                        thread_models.get(&thread),
                        Some(models::ThreadModel::Known(_))
                    ) {
                        thread_models.remove(&thread);
                    }
                    sessions.insert(
                        thread.clone(),
                        Session::Opening {
                            generation: next,
                            _detach: watch,
                        },
                    );
                    let args = args.clone();
                    let p = p.clone();
                    let load = method == "session/load";
                    let notices = client.as_ref().expect("initialized").notices;
                    effects.spawn(async move {
                        let result = tokio::select! {
                            _ = detached => Err("ACP session closed".into()),
                            result = async {
                                let (cwd, saved) = lifecycle::existing(&args, &p, &thread).await?;
                                if load { lifecycle::replay(&args, &out, &thread, notices).await?; }
                                let saved_model = string(&saved, "model")?.to_owned();
                                let catalogue = models::catalogue(&args, &thread).await.ok();
                                Ok(SessionPaths { cwd, saved_model, catalogue, root: project_root(&p).await, #[cfg(unix)] mcp: shellboy_cgi::session_mcp::empty_reply() })
                            } => result,
                        };
                        Effect::Attach(id, thread, g, result)
                    });
                    continue;
                }
            },
            "session/close" if client.is_some() => {
                async {
                    let thread = string(p, "sessionId")?;
                    let closed = sessions.remove(thread);
                    if matches!(
                        thread_models.get(thread),
                        Some(models::ThreadModel::Known(_))
                    ) {
                        thread_models.remove(thread);
                    }
                    #[cfg(any(unix, windows))]
                    if let Some(Session::Open {
                        _editor: Some(channel),
                        ..
                    }) = closed
                    {
                        channel.close().await;
                    }
                    #[cfg(not(any(unix, windows)))]
                    drop(closed);
                    Ok(json!({}))
                }
                .await
            }
            "session/set_config_option" if client.is_some() => {
                let (Ok(thread), Ok(model)) = (string(p, "sessionId"), string(p, "value")) else {
                    send(&out, models::Failure::Invalid.reply(id)).await?;
                    continue;
                };
                if p["configId"] != "model" {
                    send(&out, models::Failure::Invalid.reply(id)).await?;
                    continue;
                }
                match sessions.get(thread) {
                    Some(Session::Open { generation, .. }) => {
                        let g = **generation;
                        let (args, thread, model) =
                            (args.clone(), thread.to_owned(), model.to_owned());
                        effects.spawn(async move {
                            let validated = models::validate(&args, &thread, &model).await;
                            Effect::ValidateModel(id, thread, g, model, validated)
                        });
                        continue;
                    }
                    _ => Err("Unknown or opening session".into()),
                }
            }

            "session/prompt" if client.is_some() => {
                let start = (|| {
                    let thread = string(p, "sessionId")?.to_owned();
                    if matches!(
                        thread_models.get(&thread),
                        Some(models::ThreadModel::Pending { .. })
                    ) {
                        return Err("This Thread is changing its model".into());
                    }
                    let (generation, cwd, prompt) = match sessions.get_mut(&thread) {
                        Some(Session::Open {
                            generation,
                            cwd,
                            prompt,
                            ..
                        }) => (generation, cwd, prompt),
                        Some(Session::Opening { .. }) => {
                            return Err("This session is already opening".into());
                        }
                        None => return Err("Unknown session".into()),
                    };
                    if prompt
                        .as_ref()
                        .is_some_and(|active| !active.detach.is_closed())
                    {
                        return Err("This session already has an open prompt".into());
                    }
                    let g = **generation;
                    let scoped = out.scoped(generation);
                    let composed = prompt::compose(p)?;
                    let (detach, detached) = oneshot::channel();
                    let (cancel, cancelled) = oneshot::channel();
                    *prompt = Some(ActivePrompt {
                        detach,
                        cancel: Some(cancel),
                    });
                    generation_counter += 1;
                    Ok((
                        thread,
                        g,
                        scoped,
                        cwd.clone(),
                        composed,
                        detached,
                        cancelled,
                        generation_counter,
                    ))
                })();
                match start {
                    Ok((thread, g, scoped, cwd, composed, detached, cancelled, prompt_id)) => {
                        let client = client.as_ref().expect("initialized");
                        let (label, terminal, form) =
                            (client.label.clone(), client.terminal, client.form);
                        let args = args.clone();
                        let active_thread = thread.clone();
                        let forms = forms.clone();
                        let (finished, result) = oneshot::channel();
                        prompts.spawn(async move {
                            let actor = prompt::Actor::new(
                                args,
                                scoped,
                                active_thread,
                                terminal,
                                form,
                                forms,
                                prompt_id,
                                cancelled,
                            );
                            let _ = finished.send(actor.run(&label, composed, &cwd).await);
                        });
                        effects.spawn(async move {
                            let result = tokio::select! {
                                _ = detached => Err("ACP session closed".into()),
                                result = result => result.unwrap_or_else(|_| Err("ACP prompt actor closed".into())),
                            };
                            Effect::Prompt(id, thread, g, result)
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
    let (tx, rx) = mpsc::channel(32);
    if let Err(error) = tokio::try_join!(
        serve(
            args,
            Output {
                tx,
                generation: None
            }
        ),
        write_output(tokio::io::stdout(), rx)
    ) {
        eprintln!("{error}");
        std::process::exit(1);
    }
}

#[cfg(all(test, any(unix, windows)))]
mod tests {
    use super::*;

    #[tokio::test]
    async fn queued_plan_retired_before_write_is_not_published() {
        let (tx, rx) = mpsc::channel(2);
        let out = Output {
            tx,
            generation: None,
        };
        let generation = Arc::new(1);
        let scoped = out.scoped(&generation);
        let update = json!({"method":"session/update","params":{"sessionId":"thread","update":{"sessionUpdate":"plan","entries":[]}}});
        let response = json!({"jsonrpc":"2.0","id":1,"result":{}});
        let (writer, reader) = tokio::io::duplex(1024);
        let writer = {
            let pending = publish(&scoped, update);
            tokio::pin!(pending);
            tokio::select! {
                biased;
                result = &mut pending => panic!("Queue admission resolved publication: {result:?}"),
                _ = std::future::ready(()) => {}
            }
            assert_eq!(rx.len(), 1);
            drop(generation);
            send(&out, response.clone()).await.unwrap();
            let writer = tokio::spawn(write_output(writer, rx));
            assert_eq!(pending.await, Err("not_published"));
            writer
        };
        drop(scoped);
        drop(out);
        writer.await.unwrap().unwrap();
        let mut reader = BufReader::new(reader);
        let mut line = String::new();
        reader.read_line(&mut line).await.unwrap();
        assert_eq!(serde_json::from_str::<Value>(&line).unwrap(), response);
        line.clear();
        assert_eq!(reader.read_line(&mut line).await.unwrap(), 0);
    }

    #[tokio::test]
    async fn disconnected_plan_waiter_does_not_revoke_an_admitted_update() {
        let (tx, rx) = mpsc::channel(1);
        let generation = Arc::new(1);
        let out = Output {
            tx,
            generation: Some(Arc::downgrade(&generation)),
        };
        let update = json!({"method":"session/update","params":{"sessionId":"thread","update":{"sessionUpdate":"plan","entries":[]}}});
        {
            let pending = publish(&out, update.clone());
            tokio::pin!(pending);
            tokio::select! {
                biased;
                result = &mut pending => panic!("Queue admission resolved publication: {result:?}"),
                _ = std::future::ready(()) => {}
            }
        }
        drop(out);
        let (writer, mut reader) = tokio::io::duplex(1024);
        write_output(writer, rx).await.unwrap();
        let mut bytes = Vec::new();
        reader.read_to_end(&mut bytes).await.unwrap();
        assert_eq!(serde_json::from_slice::<Value>(&bytes).unwrap(), update);
        drop(generation);
    }
}
