//! ACP v1 over stdio, backed by the local Shellboy CLI and Git worktree observations.
#[path = "acp/diffs.rs"]
mod diffs;
#[cfg(any(unix, windows))]
#[path = "acp/editor.rs"]
mod editor;
#[cfg(any(unix, windows))]
#[path = "acp/editor_terminal.rs"]
mod editor_terminal;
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

const FRAME: usize = shellboy_cgi::editor_channel::ACP_FRAME;
// Independent transport ceiling on the complete encoded ACP request frame.
const REQUEST_FRAME: usize = 64 * 1024 * 1024;
const CORE_CLI_CONTRACT: &str = include_str!("../../.github/acp-core-cli-contract.txt");
type Result<T> = std::result::Result<T, String>;

struct VersionMismatch {
    guidance: String,
    not_applied: bool,
}

enum ExchangeError {
    Mismatch(VersionMismatch),
    Other(String),
}

impl From<&str> for ExchangeError {
    fn from(message: &str) -> Self {
        Self::Other(message.into())
    }
}

impl From<ExchangeError> for String {
    fn from(error: ExchangeError) -> Self {
        match error {
            ExchangeError::Mismatch(mismatch) => mismatch.guidance,
            ExchangeError::Other(message) => message,
        }
    }
}
type Publication = std::result::Result<(), &'static str>;

struct Outbound {
    generation: Option<Weak<u64>>,
    offer: Option<Weak<questions::Publication>>,
    selector: Option<Weak<()>>,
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
#[command(
    name = "shellboy-acp",
    version,
    about = "Bridge ACP editors to a local Shellboy owner",
    after_help = "Docs: https://github.com/tya5/shellboy-services/blob/main/docs/acp-zed.md\nRepository: https://github.com/tya5/shellboy-services"
)]
struct Args {
    #[arg(long)]
    data_dir: PathBuf,
    #[arg(long, default_value = "shellboy")]
    shellboy: PathBuf,
}

impl Args {
    fn dispatch(&self, args: &[&str]) -> Result<tokio::process::Child> {
        let mut cmd = Command::new(&self.shellboy);
        cmd.arg("--data-dir")
            .arg(&self.data_dir)
            .args(["--require-cli-contract", CORE_CLI_CONTRACT.trim()])
            .args(args);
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

    async fn receipt(
        child: tokio::process::Child,
        text: Option<&str>,
    ) -> std::result::Result<Value, ExchangeError> {
        Self::receipt_with_input(child, text.map(std::borrow::Cow::Borrowed)).await
    }

    async fn receipt_with_input(
        mut child: tokio::process::Child,
        text: Option<std::borrow::Cow<'_, str>>,
    ) -> std::result::Result<Value, ExchangeError> {
        let mut input = child.stdin.take().ok_or("Missing CLI stdin")?;
        let mut stdout = child
            .stdout
            .take()
            .ok_or("Missing CLI stdout")?
            .take(FRAME as u64 + 1);
        let mut bytes = Vec::new();
        let (status, write_result) = timeout(Duration::from_secs(40), async {
            let write = async {
                let result = match text {
                    Some(text) => input.write_all(text.as_bytes()).await,
                    None => Ok(()),
                };
                drop(input);
                Ok(result)
            };
            let read = async {
                stdout.read_to_end(&mut bytes).await?;
                if bytes.len() > FRAME {
                    return Err(std::io::Error::other("CLI output too large"));
                }
                child.wait().await
            };
            let (write_result, status) = tokio::try_join!(write, read)?;
            Ok::<_, std::io::Error>((status, write_result))
        })
        .await
        .map_err(|_| "Shellboy CLI timed out")?
        .map_err(|_| "Shellboy CLI exchange failed")?;
        let value: Value =
            serde_json::from_slice(&bytes).map_err(|_| "Invalid Shellboy CLI response")?;
        if let Some(refusal) = core_version_refusal(&value) {
            return Err(if write_result.is_ok() || refusal.not_applied {
                ExchangeError::Mismatch(refusal)
            } else {
                "Shellboy CLI exchange failed".into()
            });
        }
        if let Err(error) = write_result
            && (error.kind() != std::io::ErrorKind::BrokenPipe || value["ok"] != false)
        {
            return Err("Shellboy CLI exchange failed".into());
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
            let failure = format!("Shellboy {} {} failed ({code})", args[0], args[1]);
            return Err(if code == "app_not_running" {
                format!(
                    "{failure}. Start the intended owner with shellboy serve --data-dir {:?}",
                    self.data_dir
                )
            } else {
                failure
            });
        }
        Ok(value["result"].clone())
    }
}

fn core_version_refusal(receipt: &Value) -> Option<VersionMismatch> {
    let error = &receipt["error"];
    let details = &error["details"];
    let guidance = if let Some(refusal) = shellboy_cgi::core_refusal::protocol_mismatch(receipt) {
        refusal
    } else {
        let required = details["required_cli_contract"].as_u64()?;
        let current = details["current_cli_contract"].as_u64()?;
        if receipt["ok"] != false
            || error["code"] != "invalid_argument"
            || required.to_string() != CORE_CLI_CONTRACT.trim()
            || current == required
        {
            return None;
        }
        format!(
            "ACP requires Core CLI contract {required}, but this Core CLI supplies {current}. Use matching ACP and Core CLI builds."
        )
    };
    Some(VersionMismatch {
        guidance,
        not_applied: details["request_may_have_been_applied"] == false,
    })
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

#[cfg(any(unix, windows))]
struct EditorLayer {
    id: String,
    registration_id: String,
}

#[cfg(any(unix, windows))]
enum LayerRegistration {
    Vacant,
    Registered(EditorLayer),
    AddUnconfirmed,
    AddRefused,
}

/// Why Core refused a layer write. Retirement is done when this session's
/// registration no longer exists, however it went; only a refusal that leaves
/// a registration in place is a failure.
#[cfg(any(unix, windows))]
#[derive(Debug, PartialEq, Eq)]
enum LayerRefusal {
    ThreadNotFound,
    /// The fenced removal found no saved registration to match (Core #722).
    RegistrationGone,
    Other,
}

#[cfg(any(unix, windows))]
impl LayerRefusal {
    fn classify(error: &Value) -> Option<Self> {
        Some(match error["code"].as_str()? {
            "thread_not_found" => Self::ThreadNotFound,
            // Core reports `current` only while some registration is saved.
            "operation_conflict"
                if error["details"]["reason"] == "expected_registration_changed"
                    && error["details"]["current"].is_null() =>
            {
                Self::RegistrationGone
            }
            _ => Self::Other,
        })
    }
}

#[cfg(any(unix, windows))]
enum LayerReceipt {
    Accepted(Value),
    Refused(LayerRefusal),
    Mismatch(VersionMismatch),
    Unconfirmed,
}

#[cfg(any(unix, windows))]
impl LayerReceipt {
    async fn run(child: tokio::process::Child) -> Self {
        let value = match Args::receipt(child, None).await {
            Ok(value) => value,
            Err(ExchangeError::Mismatch(mismatch)) => return Self::Mismatch(mismatch),
            Err(ExchangeError::Other(_)) => return Self::Unconfirmed,
        };
        match value["ok"].as_bool() {
            Some(true) => Self::Accepted(value["result"].clone()),
            Some(false) => {
                LayerRefusal::classify(&value["error"]).map_or(Self::Unconfirmed, Self::Refused)
            }
            None => Self::Unconfirmed,
        }
    }
}

#[cfg(any(unix, windows))]
const EDITOR_LAYER_NOTE: &str =
    "An editor is attached. Use shellboy-editor read, write, and plan; see shellboy-editor --help.";

#[cfg(any(unix, windows))]
impl LayerRegistration {
    // The opening and retirement effects own the in-flight states. Only their
    // outcomes are handed back to the dispatcher; no second layer write races them.
    async fn add(args: &Args, thread: &str, generation: u64) -> (Self, Option<VersionMismatch>) {
        let id = format!("acp-editor-{}-{generation}", std::process::id());
        let next = match args.dispatch(&[
            "layer",
            "add",
            "--thread",
            thread,
            "--owner",
            "shellboy-acp",
            "--id",
            &id,
            "--text",
            EDITOR_LAYER_NOTE,
        ]) {
            Err(_) => Self::AddRefused, // The child never launched.
            Ok(child) => match LayerReceipt::run(child).await {
                LayerReceipt::Accepted(result) => match result["layer"]["registration_id"]
                    .as_str()
                    .filter(|id| !id.is_empty())
                {
                    Some(registration_id) => Self::Registered(EditorLayer {
                        id,
                        registration_id: registration_id.into(),
                    }),
                    None => Self::AddUnconfirmed,
                },
                LayerReceipt::Refused(_) => Self::AddRefused,
                LayerReceipt::Mismatch(mismatch) => {
                    let state = if mismatch.not_applied {
                        Self::AddRefused
                    } else {
                        Self::AddUnconfirmed
                    };
                    return (state, Some(mismatch));
                }
                LayerReceipt::Unconfirmed => Self::AddUnconfirmed,
            },
        };
        match next {
            Self::AddRefused => {
                eprintln!("Editor instruction registration refused for Thread {thread}")
            }
            Self::AddUnconfirmed => {
                eprintln!("Editor instruction registration unconfirmed for Thread {thread}")
            }
            _ => {}
        }
        (next, None)
    }

    async fn retire(self, args: &Args, thread: &str) -> Result<()> {
        let layer = match self {
            Self::Vacant | Self::AddRefused => return Ok(()),
            Self::AddUnconfirmed => {
                return Err(format!(
                    "Unresolved editor instruction registration for Thread {thread}"
                ));
            }
            Self::Registered(layer) => layer,
        };
        let child = args
            .dispatch(&[
                "layer",
                "remove",
                "--thread",
                thread,
                "--owner",
                "shellboy-acp",
                "--id",
                &layer.id,
                "--registration",
                &layer.registration_id,
            ])
            .map_err(|error| {
                format!("Could not retire editor instructions for Thread {thread}: {error}")
            })?;
        match LayerReceipt::run(child).await {
            LayerReceipt::Accepted(result) if result["removed"].is_boolean() => Ok(()),
            LayerReceipt::Refused(
                LayerRefusal::ThreadNotFound | LayerRefusal::RegistrationGone,
            ) => Ok(()),
            LayerReceipt::Refused(LayerRefusal::Other) => Err(format!(
                "Editor instruction retirement refused for Thread {thread}"
            )),
            LayerReceipt::Mismatch(mismatch) => Err(mismatch.guidance),
            _ => Err(format!(
                "Unconfirmed editor instruction retirement for Thread {thread}"
            )),
        }
    }
}

enum Session {
    Closing {
        generation: u64,
        next: AfterRetirement,
    },
    RetirementFailed(String),
    Opening {
        generation: Arc<u64>,
        phase: OpeningPhase,
    },
    Open {
        generation: Arc<u64>,
        cwd: PathBuf,
        prompt: Option<ActivePrompt>,
        models: models::Publisher,
        #[cfg(any(unix, windows))]
        _editor: Option<shellboy_cgi::editor_channel::SessionSocket>,
        #[cfg(any(unix, windows))]
        _replies: editor::ReplyScope,
        #[cfg(any(unix, windows))]
        terminal_context: Arc<editor::Session>,
        #[cfg(any(unix, windows))]
        editor_layer: LayerRegistration,
    },
}

enum AfterRetirement {
    Reply(Value),
    Replace {
        id: Value,
        generation: Arc<u64>,
        params: Value,
        load: bool,
        close: Option<Value>,
    },
    Drain,
}

fn start_retirement(
    slot: &mut Session,
    opened: Option<Session>,
    thread: String,
    next: AfterRetirement,
    transitions: &mut JoinSet<Effect>,
) {
    let generation = match opened.as_ref().unwrap_or(slot) {
        Session::Open { generation, .. } => **generation,
        _ => unreachable!("only acquired sessions retire"),
    };
    let closing = Session::Closing { generation, next };
    let session = match opened {
        Some(session) => {
            *slot = closing;
            session
        }
        None => std::mem::replace(slot, closing),
    };
    transitions.spawn(async move { Effect::Retired(thread, generation, session.close().await) });
}

fn settle_retirement(
    sessions: &mut HashMap<String, Session>,
    thread: &str,
    generation: u64,
    result: &Result<()>,
) -> Result<AfterRetirement> {
    if !matches!(sessions.get(thread), Some(Session::Closing { generation: current, .. }) if *current == generation)
    {
        return Err("ACP retirement lost its session reservation".into());
    }
    let Some(Session::Closing { next, .. }) = sessions.remove(thread) else {
        unreachable!()
    };
    if let Err(error) = result {
        sessions.insert(thread.into(), Session::RetirementFailed(error.clone()));
    }
    Ok(next)
}

enum OpeningPhase {
    Preparing { _detach: oneshot::Sender<()> },
    Transition,
    Retiring(Value),
}

impl Session {
    async fn close(self) -> Result<()> {
        #[cfg(any(unix, windows))]
        if let Self::Open {
            generation,
            prompt,
            models,
            _editor,
            _replies,
            terminal_context,
            editor_layer,
            ..
        } = self
        {
            drop((prompt, models));
            if let Some(channel) = _editor {
                channel.close().await;
            }
            terminal_context
                .terminals
                .close(terminal_context.transport())
                .await;
            drop((_replies, generation));
            editor_layer
                .retire(&terminal_context.args, &terminal_context.thread)
                .await?;
        }
        Ok(())
    }

    async fn open(
        generation: Arc<u64>,
        cwd: PathBuf,
        models: models::Publisher,
        #[cfg(any(unix, windows))] context: editor::Session,
    ) -> (Self, Option<String>) {
        #[cfg(any(unix, windows))]
        let replies = context.calls.scope(*generation);
        #[cfg(any(unix, windows))]
        let context = Arc::new(context);
        #[cfg(any(unix, windows))]
        let editor = {
            let context = context.clone();
            let thread = context.thread.clone();
            shellboy_cgi::editor_channel::SessionSocket::bind(&thread, move |request| {
                let context = context.clone();
                async move { context.dispatch(request).await }
            })
            .ok()
        };
        #[cfg(any(unix, windows))]
        let unavailable = editor.is_none();
        #[cfg(any(unix, windows))]
        let (editor_layer, mismatch) = if !unavailable
            && (context.caps.terminal
                || context.identified_plan
                || (context.root.is_some() && (context.caps.read || context.caps.write)))
        {
            LayerRegistration::add(&context.args, &context.thread, *generation).await
        } else {
            (LayerRegistration::Vacant, None)
        };
        #[cfg(any(unix, windows))]
        let notice = mismatch.map(|error| error.guidance).or_else(|| {
            unavailable.then(|| "Shellboy editor channel unavailable for this session".into())
        });
        #[cfg(not(any(unix, windows)))]
        let notice = None;
        (
            Self::Open {
                generation,
                cwd,
                prompt: None,
                models,
                #[cfg(any(unix, windows))]
                _editor: editor,
                #[cfg(any(unix, windows))]
                _replies: replies,
                #[cfg(any(unix, windows))]
                terminal_context: context,
                #[cfg(any(unix, windows))]
                editor_layer,
            },
            notice,
        )
    }

    fn active_prompt(&mut self) -> Option<&mut ActivePrompt> {
        match self {
            Self::Open { prompt, .. } => prompt.as_mut().filter(|p| !p.detach.is_closed()),
            Self::Opening { .. } | Self::Closing { .. } | Self::RetirementFailed(_) => None,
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

async fn send_frame(out: &Output, message: Value, selector: Option<Weak<()>>) -> Result<()> {
    out.tx
        .send(Outbound {
            generation: out.generation.clone(),
            offer: None,
            selector,
            message,
            published: None,
        })
        .await
        .map_err(|_| "ACP output closed".into())
}

#[cfg(any(unix, windows))]
async fn publish(out: &Output, msg: Value) -> Publication {
    publish_selected(out, None, msg).await
}

#[cfg(any(unix, windows))]
async fn publish_card(out: &Output, card: Weak<()>, msg: Value) -> Publication {
    publish_selected(out, Some(card), msg).await
}

#[cfg(any(unix, windows))]
async fn publish_selected(out: &Output, selector: Option<Weak<()>>, msg: Value) -> Publication {
    let (published, receipt) = oneshot::channel();
    out.tx
        .send(Outbound {
            generation: out.generation.clone(),
            offer: None,
            selector,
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
        selector,
        message,
        published,
    }) = rx.recv().await
    {
        if generation.is_some_and(|g| g.upgrade().is_none())
            || selector.as_ref().is_some_and(|lifetime| {
                lifetime.upgrade().is_none()
                    || published.as_ref().is_some_and(oneshot::Sender::is_closed)
            })
        {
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
    Opened(Value, String, u64, Session, Option<(Output, Value)>, bool),
    Retired(String, u64, Result<()>),
    Prompt(Value, String, u64, prompt::Outcome<Value>),
    ValidateModel(Value, String, u64, String, models::ModelResult<Vec<String>>),
    SetModel(Value, String, models::ModelResult<Value>),
}

async fn initialize(args: &Args, p: &Value) -> Result<Client> {
    if p["protocolVersion"] != 1 {
        return Err("Only ACP protocol version 1 is supported".into());
    }
    args.cli(&["status", "--limit", "1"], None).await?;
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
            terminal: p["clientCapabilities"]["terminal"] == true,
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
            root: project_root(p).await,
            #[cfg(unix)]
            mcp,
        },
    ))
}

async fn read_saved_answer(args: &Args, id: &str, limit: &str) -> Result<Value> {
    args.cli(
        &[
            "history",
            "read",
            "--node",
            id,
            "--end-message-only",
            "--limit-bytes",
            limit,
        ],
        None,
    )
    .await
}

fn saved_answer_update(id: &str, text: &str) -> Value {
    json!({"sessionUpdate":"agent_message_chunk","messageId":id,"content":{"type":"text","text":text}})
}

fn thought_update(text: &str) -> Value {
    json!({"sessionUpdate":"agent_thought_chunk","content":{"type":"text","text":text}})
}

fn notice_update(notices: bool, severity: &str, text: &str) -> Value {
    if notices {
        json!({"sessionUpdate":"notice","severity":severity,"title":text})
    } else {
        thought_update(text)
    }
}

fn editor_notice(thread: &str, notices: bool, text: &str) -> Value {
    let update = notice_update(notices, "warning", text);
    json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":thread,"update":update}})
}

async fn serve(args: Args, out: Output) -> Result<()> {
    let mut input = BufReader::new(tokio::io::stdin());
    let mut sessions = HashMap::<String, Session>::new();
    let mut prompts = JoinSet::new();
    let mut client = None;
    let forms = questions::Responses::default();
    let mut initializing = false;
    let mut effects = JoinSet::new();
    let mut generation = 0;
    let mut generation_counter = 0;
    #[cfg(any(unix, windows))]
    let calls = editor::Calls::default();
    // These effects own an acquired channel or a potentially committed layer.
    // Unlike preflight and prompt work, they must be joined on disconnect.
    let mut transitions = JoinSet::new();
    let begin_open = |transitions: &mut JoinSet<Effect>,
                      id,
                      generation: Arc<u64>,
                      thread: String,
                      paths,
                      client: &Client,
                      is_new| {
        let args = args.clone();
        let out = out.scoped(&generation);
        let notices = client.notices;
        #[cfg(any(unix, windows))]
        let (calls, caps, identified_plan) = (calls.clone(), client.fs, client.identified_plan);
        transitions.spawn(async move {
            let SessionPaths {
                cwd,
                root,
                #[cfg(unix)]
                mcp,
            } = paths;
            #[cfg(not(any(unix, windows)))]
            let _ = root;
            let publisher = models::Publisher::new(args.clone(), thread.clone(), out.clone());
            let g = *generation;
            let (session, notice) = Session::open(
                generation,
                cwd.clone(),
                publisher,
                #[cfg(any(unix, windows))]
                editor::Session {
                    thread: thread.clone(),
                    args,
                    cwd,
                    terminals: Arc::default(),
                    root,
                    out: out.clone(),
                    calls,
                    caps,
                    identified_plan,
                    #[cfg(unix)]
                    mcp,
                },
            )
            .await;
            let notice = notice.map(|text| (out, editor_notice(&thread, notices, &text)));
            Effect::Opened(id, thread, g, session, notice, is_new)
        });
    };
    let prepare_attach = |effects: &mut JoinSet<Effect>,
                          id,
                          thread: String,
                          generation: &Arc<u64>,
                          p: Value,
                          load,
                          notices| {
        let (watch, detached) = oneshot::channel();
        let out = out.scoped(generation);
        let g = **generation;
        let args = args.clone();
        effects.spawn(async move {
            let result = tokio::select! {
                _ = detached => Err("ACP session closed".into()),
                result = async {
                    let cwd = lifecycle::existing(&args, &p, &thread).await?;
                    if load { lifecycle::replay(&args, &out, &thread, notices).await?; }
                    Ok(SessionPaths { cwd, root: project_root(&p).await, #[cfg(unix)] mcp: shellboy_cgi::session_mcp::empty_reply() })
                } => result,
            };
            Effect::Attach(id, thread, g, result)
        });
        OpeningPhase::Preparing { _detach: watch }
    };
    let result = async {
    loop {
        let mut line = Vec::new();
        let read = async {
            (&mut input)
                .take(REQUEST_FRAME as u64 + 1)
                .read_until(b'\n', &mut line)
                .await
        };
        // read_until is cancellation-safe, but the partial buffer belongs to this read.
        tokio::pin!(read);
        let n = loop {
            tokio::select! {
                read = &mut read => break read.map_err(|_| "ACP input failed")?,
                _ = out.tx.closed() => return Err("ACP output closed".into()),
                done = async {
                    tokio::select! {
                        done = effects.join_next(), if !effects.is_empty() => done,
                        done = transitions.join_next(), if !transitions.is_empty() => done,
                    }
                }, if !effects.is_empty() || !transitions.is_empty() => {
                    let mut initial_selector = None;
                    let (id, result) = match done.expect("nonempty").map_err(|_| "ACP effect task failed")? {
                        Effect::Initialize(id, result) => {
                            initializing = false;
                            (id, result.map(|ready| {
                                client = Some(ready);
                                json!({"protocolVersion":1,"agentCapabilities":{"promptCapabilities":{"embeddedContext":true,"image":true},"loadSession":true,"sessionCapabilities":{"list":{},"resume":{},"close":{}}},"authMethods":[],"agentInfo":{"name":"shellboy-acp","version":env!("CARGO_PKG_VERSION")}})
                            }))
                        }
                        Effect::Open(id, generation, result) => match result {
                            Ok((thread, paths)) => {
                                let std::collections::hash_map::Entry::Vacant(slot) = sessions.entry(thread.clone()) else {
                                    send(&out, response(id, Err("This Thread already has an ACP session".into()))).await?;
                                    continue;
                                };
                                slot.insert(Session::Opening {
                                    generation: generation.clone(), phase: OpeningPhase::Transition,
                                });
                                begin_open(&mut transitions, id, generation, thread, paths, client.as_ref().expect("initialized"), true);
                                continue;
                            }
                            Err(error) => (id, Err(error)),
                        },
                        Effect::Attach(id, thread, g, result) => {
                            let Some(Session::Opening { generation, phase }) = sessions.get_mut(&thread).filter(|session| matches!(session, Session::Opening { generation, .. } if **generation == g)) else {
                                send(&out, response(id, Err("ACP session closed".into()))).await?;
                                continue;
                            };
                            match result {
                                Ok(paths) => {
                                    *phase = OpeningPhase::Transition;
                                    begin_open(&mut transitions, id, generation.clone(), thread, paths, client.as_ref().expect("initialized"), false);
                                    continue;
                                }
                                Err(error) => {
                                    sessions.remove(&thread);
                                    (id, Err(error))
                                }
                            }
                        }
                        Effect::Opened(id, thread, g, session, notice, is_new) => {
                            let Some(Session::Opening { generation, phase }) = sessions.get(&thread) else {
                                unreachable!("opened effect retains its reservation until retirement");
                            };
                            debug_assert_eq!(**generation, g);
                            if let OpeningPhase::Retiring(close_id) = phase {
                                let close_id = close_id.clone();
                                start_retirement(sessions.get_mut(&thread).expect("opening reservation"), Some(session), thread.clone(), AfterRetirement::Reply(close_id), &mut transitions);
                                (id, Err("ACP session closed".into()))
                            } else {
                                let reply = if is_new { json!({"sessionId":thread}) } else { json!({}) };
                                sessions.insert(thread.clone(), session);
                                initial_selector = Some((thread, notice));
                                (id, Ok(reply))
                            }
                        }
                        Effect::ValidateModel(id, thread, g, target, validated) => {
                            let admitted = (|| {
                                if !matches!(sessions.get(&thread), Some(Session::Open { generation, .. }) if **generation == g) {
                                    return Err(models::Failure::Bridge("ACP session closed".into()));
                                }
                                let catalogue = validated?;
                                let child = models::dispatch(&args, &thread, &target)?;
                                Ok((child, catalogue))
                            })();
                            match admitted {
                                Ok((child, catalogue)) => effects.spawn(async move {
                                    Effect::SetModel(id, thread, models::write_reply(child, catalogue).await)
                                }),
                                Err(error) => {
                                    send(&out, error.reply(id)).await?;
                                    continue;
                                }
                            };
                            continue;
                        }
                        Effect::SetModel(id, thread, receipt) => {
                            let frame = match receipt {
                                Ok(result) => response(id, Ok(result)),
                                Err(error) => error.reply(id),
                            };
                            send(&out, frame).await?;
                            if let Some(Session::Open { models, .. }) = sessions.get(&thread) {
                                models.refresh();
                            }
                            continue;
                        }
                        Effect::Retired(thread, generation, retired) => {
                            match settle_retirement(&mut sessions, &thread, generation, &retired)? {
                                AfterRetirement::Reply(id) => (id, retired.map(|()| json!({}))),
                                AfterRetirement::Replace { id, generation, params, load, close } => {
                                    if let Some(close) = close {
                                        send(&out, response(close, retired.clone().map(|()| json!({})))).await?;
                                        (id, retired.and(Err("ACP session closed".into())))
                                    } else if let Err(error) = retired {
                                        (id, Err(error))
                                    } else {
                                        let phase = prepare_attach(&mut effects, id, thread.clone(), &generation, params, load, client.as_ref().expect("initialized").notices);
                                        sessions.insert(thread, Session::Opening { generation, phase });
                                        continue;
                                    }
                                }
                                AfterRetirement::Drain => unreachable!("drain does not publish replies"),
                            }
                        }
                        Effect::Prompt(id, thread, g, result) => {
                            let reply = if !matches!(sessions.get(&thread), Some(Session::Open { generation, .. }) if **generation == g) {
                                rpc_error(id, -32000, "ACP session closed")
                            } else {
                                match result {
                                    Ok(value) => response(id, Ok(value)),
                                    Err(prompt::Failure::Bridge(error)) => rpc_error(id, -32000, &error),
                                    Err(prompt::Failure::Attachment(error)) => json!({
                                        "jsonrpc":"2.0", "id":id,
                                        "error":{"code":-32000,"message":error["message"],"data":error}
                                    }),
                                }
                            };
                            send(&out, reply).await?;
                            continue;
                        }
                    };
                    send(&out, response(id, result)).await?;
                    if let Some((thread, notice)) = initial_selector {
                        if let Some((scoped, notice)) = notice {
                            send(&scoped, notice).await?;
                        }
                        if let Some(Session::Open { models, .. }) = sessions.get(&thread) {
                            models.refresh();
                        }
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
        if n > REQUEST_FRAME {
            send(
                &out,
                rpc_error(
                    Value::Null,
                    -32600,
                    &format!("ACP request exceeds the {REQUEST_FRAME}-byte frame limit"),
                ),
            )
            .await?;
            return Ok(());
        }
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
        drop(line);
        let mut params = msg["params"].take();
        let method = msg["method"].as_str().unwrap_or_default();
        let p = &params;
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
                Ok(thread) if matches!(sessions.get(thread), Some(Session::RetirementFailed(_))) => {
                    let Some(Session::RetirementFailed(error)) = sessions.get(thread) else { unreachable!() };
                    Err(error.clone())
                }
                Ok(thread)
                    if matches!(
                        sessions.get(thread),
                        Some(Session::Opening { .. } | Session::Closing { .. })
                    ) =>
                {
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
                    generation += 1;
                    let next = Arc::new(generation);
                    let params = p.clone();
                    let load = method == "session/load";
                    match sessions.entry(thread.clone()) {
                        std::collections::hash_map::Entry::Occupied(mut entry) => {
                            // Only Open can reach replacement after the admission checks.
                            start_retirement(entry.get_mut(), None, thread, AfterRetirement::Replace { id, generation: next, params, load, close: None }, &mut transitions);
                        }
                        std::collections::hash_map::Entry::Vacant(entry) => {
                            let phase = prepare_attach(&mut effects, id, thread, &next, params, load, client.as_ref().expect("initialized").notices);
                            entry.insert(Session::Opening { generation: next, phase });
                        }
                    }
                    continue;
                }
            },
            "session/close" if client.is_some() => {
                let thread = match string(p, "sessionId") {
                    Ok(thread) => thread,
                    Err(error) => {
                        send(&out, response(id, Err(error))).await?;
                        continue;
                    }
                };
                match sessions.get_mut(thread) {
                    Some(Session::RetirementFailed(error)) => {
                        send(&out, response(id, Err(error.clone()))).await?;
                        continue;
                    }
                    Some(Session::Closing { next: AfterRetirement::Replace { close, .. }, .. }) if close.is_none() => {
                        *close = Some(id);
                        continue;
                    }
                    Some(Session::Closing { .. } | Session::Opening { phase: OpeningPhase::Retiring(_), .. }) => {
                        send(&out, response(id, Err("Session is closing".into()))).await?;
                        continue;
                    }
                    Some(Session::Opening { phase: phase @ OpeningPhase::Transition, .. }) => {
                        // Do not cancel a possibly committed add before its exact ID arrives.
                        *phase = OpeningPhase::Retiring(id);
                        continue;
                    }
                    _ => {}
                }
                if let std::collections::hash_map::Entry::Occupied(mut entry) = sessions.entry(thread.into()) {
                    if matches!(entry.get(), Session::Open { .. }) {
                        start_retirement(entry.get_mut(), None, thread.into(), AfterRetirement::Reply(id), &mut transitions);
                        continue;
                    }
                    entry.remove();
                }
                Ok(json!({}))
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
                    let thread = string(&params, "sessionId")?.to_owned();
                    let (generation, cwd, prompt) = match sessions.get_mut(&thread) {
                        Some(Session::Open {
                            generation,
                            cwd,
                            prompt,
                            ..
                        }) => (generation, cwd, prompt),
                        Some(Session::Opening { .. } | Session::Closing { .. }) => {
                            return Err("This session is already opening".into());
                        }
                        Some(Session::RetirementFailed(error)) => return Err(error.clone()),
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
                    let blocks = params["prompt"].take();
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
                        blocks,
                        detached,
                        cancelled,
                        generation_counter,
                    ))
                })();
                match start {
                    Ok((thread, g, scoped, cwd, blocks, detached, cancelled, prompt_id)) => {
                        let client = client.as_ref().expect("initialized");
                        let (label, terminal, form, notices) =
                            (client.label.clone(), client.terminal, client.form, client.notices);
                        #[cfg(any(unix, windows))]
                        let cards = match sessions.get(&thread) {
                            Some(Session::Open {
                                terminal_context, ..
                            }) => terminal_context.terminals.cards.clone(),
                            _ => unreachable!("accepted open session"),
                        };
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
                                notices,
                                forms,
                                prompt_id,
                                cancelled,
                                #[cfg(any(unix, windows))]
                                cards,
                            );
                            let _ = finished.send(actor.run(&label, blocks, &cwd).await);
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
    }.await;
    #[cfg(any(unix, windows))]
    calls.disconnect();
    effects.abort_all();
    prompts.abort_all();
    let mut retirement = Ok(());
    let open_threads: Vec<_> = sessions
        .iter()
        .filter_map(|(thread, session)| {
            matches!(session, Session::Open { .. }).then_some(thread.clone())
        })
        .collect();
    for thread in open_threads {
        let slot = sessions.get_mut(&thread).expect("open reservation");
        start_retirement(slot, None, thread, AfterRetirement::Drain, &mut transitions);
    }
    while let Some(effect) = transitions.join_next().await {
        match effect {
            Ok(Effect::Opened(_, thread, _, session, _, _)) => {
                let slot = sessions.get_mut(&thread).expect("opening reservation");
                start_retirement(
                    slot,
                    Some(session),
                    thread,
                    AfterRetirement::Drain,
                    &mut transitions,
                );
            }
            Ok(Effect::Retired(thread, generation, retired)) => {
                // EOF drains the same operation without replying or starting a replacement.
                retirement = retirement.and(
                    settle_retirement(&mut sessions, &thread, generation, &retired).map(|_| ()),
                );
            }
            Ok(_) => unreachable!("only session transitions are joined during retirement"),
            Err(_) => retirement = retirement.and(Err("ACP session transition failed".into())),
        }
    }
    for session in sessions.into_values() {
        if let Session::RetirementFailed(error) = session {
            retirement = retirement.and(Err(error));
        }
    }
    result.and(retirement)
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let args = Args::parse();
    if !args.data_dir.is_absolute() {
        eprintln!("--data-dir must be absolute");
        std::process::exit(2);
    }
    let (tx, rx) = mpsc::channel(32);
    let (service, writer) = tokio::join!(
        serve(
            args,
            Output {
                tx,
                generation: None
            }
        ),
        write_output(tokio::io::stdout(), rx)
    );
    if let Err(error) = writer.and(service) {
        eprintln!("{error}");
        std::process::exit(1);
    }
}

#[cfg(all(test, any(unix, windows)))]
mod tests {
    use super::*;

    #[test]
    fn only_a_refusal_that_leaves_no_registration_completes_retirement() {
        use serde_json::json;
        let conflict = |details: Value| {
            LayerRefusal::classify(&json!({"code": "operation_conflict", "details": details}))
        };
        assert_eq!(
            conflict(json!({"reason": "expected_registration_changed"})),
            Some(LayerRefusal::RegistrationGone)
        );
        // Another registration is saved: it is not this session's to remove.
        assert_eq!(
            conflict(json!({"reason": "expected_registration_changed", "current": "other"})),
            Some(LayerRefusal::Other)
        );
        assert_eq!(
            conflict(json!({"reason": "expected_hash_changed"})),
            Some(LayerRefusal::Other)
        );
        assert_eq!(
            LayerRefusal::classify(&json!({"code": "thread_not_found"})),
            Some(LayerRefusal::ThreadNotFound)
        );
        assert_eq!(LayerRefusal::classify(&json!({})), None);
    }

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
    async fn queued_embed_is_refused_after_card_retires() {
        let (tx, rx) = mpsc::channel(1);
        let out = Output {
            tx,
            generation: None,
        };
        let card = Arc::new(());
        let pending = publish_card(
            &out,
            Arc::downgrade(&card),
            json!({"method":"session/update"}),
        );
        tokio::pin!(pending);
        tokio::select! {
            biased;
            result = &mut pending => panic!("Queue admission settled publication: {result:?}"),
            _ = std::future::ready(()) => {}
        }
        assert_eq!(rx.len(), 1);
        drop(card);
        let (writer, _reader) = tokio::io::duplex(128);
        let writer = tokio::spawn(write_output(writer, rx));
        assert_eq!(pending.await, Err("not_published"));
        writer.abort();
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

#[cfg(all(test, unix))]
#[tokio::test]
async fn interrupted_cli_input_preserves_only_definite_version_refusal() {
    let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/acp/version-check-core");
    let body = "x".repeat(FRAME);
    for (case, refused) in [("pipe-skew", true), ("pipe-success", false)] {
        let args = Args {
            data_dir: case.into(),
            shellboy: fixture.clone(),
        };
        let child = args.dispatch(&["message", "send"]).unwrap();
        let result = Args::receipt(child, Some(&body)).await;
        if refused {
            assert!(matches!(
                result,
                Err(ExchangeError::Mismatch(VersionMismatch {
                    not_applied: true,
                    ..
                }))
            ));
        } else {
            assert!(matches!(result, Err(ExchangeError::Other(_))));
        }
    }
}
