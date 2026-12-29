//! Native ACP stdio client for diagnostics and delegated Turns.
//! This module does not issue Core calls or execute a tool on behalf of an agent.

pub mod handler;
#[cfg(test)]
mod tests;
mod wire;

use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    ffi::OsString,
    io,
    path::Path,
};
use wire::{SendDisposition, Wire, invalid, response};

const MAX_PENDING: usize = 16;
const MAX_PROMPT_BYTES: usize = 64 * 1024;

impl<'a> Launch<'a> {
    pub fn new(argv: &'a [OsString], env: &'a [(OsString, OsString)]) -> Self {
        Self {
            argv,
            env,
            #[cfg(test)]
            test_stderr: None,
        }
    }
}

/// The caller supplies the complete process environment, including any Thread
/// identity, owner endpoint and PATH it intends the native process to inherit.
pub struct Launch<'a> {
    pub argv: &'a [OsString],
    pub env: &'a [(OsString, OsString)],
    #[cfg(test)]
    test_stderr: Option<std::process::Stdio>,
}

#[derive(Debug)]
pub struct Handshake {
    pub version: u64,
    pub capabilities: Value,
    /// The agent advertises the `_session/steering` request: the top-level
    /// `InitializeResponse._meta.steering.supported` (Services #101).
    pub steering: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Auth {
    Unknown,
    SignedIn,
    NotSignedIn,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChildExit {
    pub status: std::process::ExitStatus,
    pub termination_requested: bool,
}

use handler::{AgentStartCause, AgentStartExit, AgentStartStep, FailureReason};

#[derive(Debug)]
struct StartProblem {
    step: AgentStartStep,
    reason: AgentStartCause,
}

impl std::fmt::Display for StartProblem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "ACP startup failed at {:?}: {:?}",
            self.step, self.reason
        )
    }
}

impl std::error::Error for StartProblem {}

impl StartProblem {
    fn new_error(kind: io::ErrorKind, step: AgentStartStep, reason: AgentStartCause) -> io::Error {
        io::Error::new(kind, Self { step, reason })
    }

    fn exchange(step: AgentStartStep, error: io::Error) -> io::Error {
        let reason = if let Some(refusal) = error
            .get_ref()
            .and_then(|error| error.downcast_ref::<wire::AgentRefusal>())
        {
            refusal.code.map_or(AgentStartCause::InvalidReply, |code| {
                AgentStartCause::AgentError { code }
            })
        } else {
            match error.kind() {
                io::ErrorKind::UnexpectedEof
                | io::ErrorKind::BrokenPipe
                | io::ErrorKind::WriteZero => AgentStartCause::Closed,
                io::ErrorKind::InvalidData => AgentStartCause::InvalidReply,
                _ => error
                    .raw_os_error()
                    .map_or(AgentStartCause::Closed, |code| AgentStartCause::OsError {
                        code: Some(code),
                    }),
            }
        };
        Self::new_error(error.kind(), step, reason)
    }

    fn reported(&self, exit: Option<ChildExit>) -> FailureReason {
        let cause = match (self.reason, exit.filter(|exit| !exit.termination_requested)) {
            (AgentStartCause::Closed, Some(exit)) => {
                #[cfg(unix)]
                let signal = std::os::unix::process::ExitStatusExt::signal(&exit.status);
                #[cfg(not(unix))]
                let signal = None;
                AgentStartCause::Exited(match (exit.status.code(), signal) {
                    (Some(code), _) => AgentStartExit::Code { code },
                    (_, Some(signal)) => AgentStartExit::Signal { signal },
                    _ => AgentStartExit::Unknown {},
                })
            }
            (cause, _) => cause,
        };
        FailureReason::StartFailed {
            step: self.step,
            cause,
        }
    }
}

fn start_problem(error: &io::Error) -> Option<&StartProblem> {
    error.get_ref()?.downcast_ref()
}

fn observed_exit(disposition: &io::Result<ChildExit>) -> Option<ChildExit> {
    match disposition {
        Ok(exit) => Some(*exit),
        Err(error) => error
            .get_ref()?
            .downcast_ref::<wire::RetirementFailed>()
            .map(|failure| failure.exit),
    }
}

#[derive(Debug)]
struct StartupFailure {
    cause: io::Error,
    disposition: io::Result<ChildExit>,
}

impl std::fmt::Display for StartupFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "Agent startup failed ({}); child disposition: {:?}",
            self.cause, self.disposition
        )
    }
}

impl std::error::Error for StartupFailure {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.cause)
    }
}

#[derive(Debug)]
pub struct Check {
    pub launchable: bool,
    pub version_ok: bool,
    pub capabilities: Option<Value>,
    pub auth: Auth,
    pub auth_label: Option<String>,
    pub cleanup_ok: Option<bool>,
    pub spawn_error: Option<handler::LaunchFailure>,
    pub exit: Option<ChildExit>,
    pub cancelled: bool,
    pub message: &'static str,
    /// Models the agent offered in a throwaway session, in its order, with its names.
    pub models: Vec<handler::AgentOption>,
}

/// The Check coordinator distinguishes its time budget from owner shutdown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CheckCutoff {
    BudgetExpired,
    OwnerStopping,
}

/// Stage 1 only. The process is diagnostic-scoped. It never prompts; after a
/// supported handshake it opens one throwaway session to read the offered
/// models and deletes or closes it where the agent supports that.
pub async fn check(launch: Launch<'_>, cutoff: impl Future<Output = CheckCutoff>) -> Check {
    let mut cutoff = std::pin::pin!(cutoff);
    let mut check = Check {
        launchable: false,
        version_ok: false,
        capabilities: None,
        auth: Auth::Unknown,
        auth_label: None,
        cleanup_ok: None,
        spawn_error: None,
        exit: None,
        cancelled: false,
        message: "Could not launch agent",
        models: Vec::new(),
    };
    let mut wire = match Wire::spawn(launch, None) {
        Ok(wire) => wire,
        Err(error) => {
            check.spawn_error = handler::classify_launch_error(&error);
            return check;
        }
    };
    {
        check.launchable = true;
        check.message = "Agent handshake failed";
        let scratch;
        let mut cleanup_queued = false;
        let handshake = tokio::select! {
            biased;
            _ = &mut cutoff => {
                check.cancelled = true;
                check.message = "Agent diagnostic cancelled";
                None
            }
            result = initialize(&mut wire) => result.ok(),
        };
        if let Some(handshake) = handshake {
            check.version_ok = handshake.version == 1;
            check.message = if check.version_ok {
                "Agent handshake complete"
            } else {
                "Unsupported agent protocol version"
            };
            if check.version_ok {
                scratch = tempfile::Builder::new()
                    .prefix("shellboy-acp-probe")
                    .tempdir();
                // A failed probe leaves the list empty; the handshake result stands.
                tokio::select! {
                    biased;
                    _ = &mut cutoff => {
                        check.cancelled = true;
                        check.message = "Agent diagnostic cancelled";
                    }
                    catalog = async { probe_models(&mut wire, scratch.as_ref().map_err(|_| invalid("Cannot open probe folder"))?.path()).await } => {
                        if let Ok((session, models)) = catalog {
                            check.models = models;
                            cleanup_queued = queue_probe_cleanup(&mut wire, &handshake.capabilities, session);
                        }
                    }
                };
            }
            if check.version_ok
                && !check.cancelled
                && handshake.capabilities["auth"]["status"].is_object()
            {
                match optional_auth(&mut wire, &mut cutoff).await {
                    Ok(Some(status)) => (check.auth, check.auth_label) = check_auth_fields(&status),
                    Ok(None) | Err(CheckCutoff::BudgetExpired) => {}
                    Err(CheckCutoff::OwnerStopping) => {
                        check.cancelled = true;
                        check.message = "Agent diagnostic cancelled";
                    }
                }
            }
            check.capabilities = Some(handshake.capabilities);
        }
        check.exit = if cleanup_queued {
            wire.shutdown_with_cleanup().await.ok()
        } else {
            wire.shutdown().await.ok()
        };
        let cleaned = check.exit.is_some();
        check.cleanup_ok = Some(cleaned);
        if !cleaned {
            check.message = "Agent diagnostic cleanup failed";
        }
    }
    check
}

async fn optional_auth(
    wire: &mut Wire,
    cutoff: impl Future<Output = CheckCutoff>,
) -> Result<Option<Value>, CheckCutoff> {
    let Ok(id) = wire.request("auth/status", json!({})) else {
        return Ok(None);
    };
    let result = tokio::select! {
        biased;
        reason = cutoff => Err(reason),
        status = receive_reply(wire, id) => Ok(status.ok()),
    };
    // Cleanup may flush a queued session deletion, not a new auth request.
    // A partially written frame stays with the wire owner to preserve framing.
    wire.retire_unsent(id);
    result
}

fn check_auth_fields(status: &Value) -> (Auth, Option<String>) {
    match status["state"].as_str() {
        Some("authenticated") => {
            let label = status["accounts"].as_array().and_then(|accounts| {
                let mut active = accounts.iter().filter(|account| account["active"] == true);
                let account = active.next()?;
                if active.next().is_some() {
                    return None;
                }
                account["label"]
                    .as_str()
                    .filter(|label| {
                        !label.trim().is_empty()
                            && label.len() <= 256
                            && !label.chars().any(char::is_control)
                    })
                    .map(str::to_owned)
            });
            (Auth::SignedIn, label)
        }
        Some("unauthenticated") => (Auth::NotSignedIn, None),
        _ => (Auth::Unknown, None),
    }
}

/// Opens an unprompted throwaway session and captures its declared model list.
async fn probe_models(
    wire: &mut Wire,
    folder: &Path,
) -> io::Result<(String, Vec<handler::AgentOption>)> {
    let cwd = folder
        .to_str()
        .filter(|_| folder.is_absolute())
        .ok_or_else(|| invalid("Probe folder must be absolute UTF-8"))?;
    let reply = exchange(wire, "session/new", json!({"cwd":cwd, "mcpServers":[]})).await?;
    let session = text(&reply, "sessionId")?.to_owned();
    let models = select_option(
        reply
            .get("configOptions")
            .and_then(Value::as_array)
            .map_or(&[], Vec::as_slice),
        "model",
    )
    .map_or_else(Vec::new, |option| option.options());
    Ok((session, models))
}

fn queue_probe_cleanup(wire: &mut Wire, capabilities: &Value, session: String) -> bool {
    let end = &capabilities["sessionCapabilities"];
    let method = if end["delete"].is_object() {
        Some("session/delete")
    } else if end["close"].is_object() {
        Some("session/close")
    } else {
        None
    };
    method.is_some_and(|method| wire.request(method, json!({"sessionId":session})).is_ok())
}

/// One request and its response, refusing agent-initiated requests meanwhile.
async fn exchange(wire: &mut Wire, method: &str, params: Value) -> io::Result<Value> {
    let id = wire.request(method, params)?;
    receive_reply(wire, id).await
}

async fn receive_reply(wire: &mut Wire, id: u64) -> io::Result<Value> {
    loop {
        let frame = wire.receive().await?;
        if let Some(reply) = response(&frame, id) {
            return reply.cloned();
        }
        wire.refuse_request(&frame)?;
    }
}

struct SelectOption<'a> {
    id: &'a str,
    current: &'a str,
    /// `(value, the agent's name for it)`, distinct values in the agent's order.
    values: Vec<(&'a str, Option<&'a str>)>,
}

impl<'a> SelectOption<'a> {
    /// The agent's name for `value`, if it gave one.
    fn name_of(&self, value: &str) -> Option<&'a str> {
        self.values
            .iter()
            .find(|(offered, _)| *offered == value)
            .and_then(|(_, name)| *name)
    }

    /// What Core's wire carries for this option's values.
    fn options(&self) -> Vec<handler::AgentOption> {
        handler::AgentOption::list(self.values.iter().copied())
    }
}

fn select_option<'a>(options: &'a [Value], category: &str) -> Option<SelectOption<'a>> {
    let mut matches = options
        .iter()
        .filter(|option| option["category"] == category);
    let option = matches.next()?;
    if matches.next().is_some() || option["type"] != "select" {
        return None;
    }
    let id = option["id"].as_str().filter(|id| !id.is_empty())?;
    let current = option["currentValue"].as_str()?;
    let mut values = Vec::new();
    for entry in option["options"].as_array()? {
        let entries = entry["options"]
            .as_array()
            .map_or(std::slice::from_ref(entry), Vec::as_slice);
        for item in entries {
            let Some(value) = item["value"].as_str() else {
                continue;
            };
            if !value.is_empty() && !values.iter().any(|(seen, _)| *seen == value) {
                values.push((value, item["name"].as_str()));
            }
        }
    }
    Some(SelectOption {
        id,
        current,
        values,
    })
}

async fn initialize(wire: &mut Wire) -> io::Result<Handshake> {
    let id = wire.request(
        "initialize",
        json!({"protocolVersion":1, "clientCapabilities":{
            "_meta":{"jetbrains":{"air":{"version":1,"capabilities":["asyncTasks"]}}}
        }}),
    )?;
    loop {
        let frame = wire.receive().await?;
        if let Some(result) = response(&frame, id) {
            let result = result?;
            let version = result["protocolVersion"]
                .as_u64()
                .ok_or_else(|| invalid("Missing agent protocol version"))?;
            let capabilities = match result.get("agentCapabilities") {
                None => json!({}),
                Some(value) if value.is_object() => value.clone(),
                _ => return Err(invalid("Invalid agent capabilities")),
            };
            let steering = result["_meta"]["steering"]["supported"].as_bool() == Some(true);
            return Ok(Handshake {
                version,
                capabilities,
                steering,
            });
        }
        wire.refuse_request(&frame)?;
    }
}

#[derive(Clone, Copy)]
pub enum PermissionPolicy {
    Allow,
    /// The caller gets an approval event and answers it through `answer_permission`.
    Ask,
}

#[derive(Debug)]
pub struct Tool {
    pub id: String,
    pub title: Option<String>,
    /// ACP `ToolKind` (`execute`, `read`, `edit`, ...).
    pub kind: Option<String>,
    /// The agent's own tool name from `_meta.claudeCode.toolName`, when it gives one.
    pub name: Option<String>,
    pub status: Option<String>,
    pub content: Option<Value>,
    pub input: Option<Value>,
    pub output: Option<Value>,
}

impl Tool {
    fn parse(payload: &Value) -> io::Result<Self> {
        Ok(Self {
            id: text(payload, "toolCallId")?.to_owned(),
            title: payload["title"].as_str().map(str::to_owned),
            kind: payload["kind"].as_str().map(str::to_owned),
            name: payload["_meta"]["claudeCode"]["toolName"]
                .as_str()
                .map(str::to_owned),
            status: payload["status"].as_str().map(str::to_owned),
            content: payload.get("content").cloned(),
            input: payload.get("rawInput").cloned(),
            output: payload.get("rawOutput").cloned(),
        })
    }
}

#[derive(Debug)]
pub struct Choice {
    pub id: String,
    pub label: String,
    pub kind: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize)]
pub struct AttemptUsage {
    #[serde(skip_serializing_if = "Option::is_none")]
    input_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    output_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    cached_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    cache_creation_tokens: Option<u64>,
}

impl AttemptUsage {
    fn from_prompt_reply(reply: &Value) -> Option<Self> {
        // PromptResponse.usage is scoped to the exact request; usage_update
        // can instead describe context occupancy or autonomous work.
        // Core accepts each counter only within the signed 64-bit range.
        let count = |key: &str| {
            reply
                .get("usage")?
                .get(key)?
                .as_u64()
                .filter(|count| i64::try_from(*count).is_ok())
        };
        let (read, write) = (count("cachedReadTokens"), count("cachedWriteTokens"));
        // Core's input_tokens includes cached and cache-creation tokens. The
        // reply's own totalTokens says which meaning this agent used; no
        // other signal decides, and an unproven input stays unknown.
        let input_tokens = (|| {
            let (input, output) = (count("inputTokens")?, count("outputTokens")?);
            let total = count("totalTokens")?;
            let cached = read.unwrap_or(0).checked_add(write.unwrap_or(0))?;
            let base = input.checked_add(output)?;
            let counted = if total == base.checked_add(cached)? {
                input.checked_add(cached)?
            } else if total == base {
                input
            } else {
                return None;
            };
            i64::try_from(counted).is_ok().then_some(counted)
        })();
        let usage = Self {
            input_tokens,
            output_tokens: count("outputTokens"),
            cached_tokens: read,
            cache_creation_tokens: write,
        };
        (usage != Self::default()).then_some(usage)
    }
}

#[derive(Debug)]
pub enum Event {
    TextDelta(String),
    ToolCall(Tool),
    ToolProgress(Tool),
    ToolResult(Tool),
    Plan(Value),
    Approval {
        id: u64,
        tool: Tool,
        choices: Vec<Choice>,
        automated: Option<Option<String>>,
    },
    /// The agent answered the outstanding `_session/steering` request: `injected`
    /// means the input joined the running prompt; anything else left it with Core.
    Steered {
        injected: bool,
    },
    /// The agent answered the prompt with a JSON-RPC error.
    Refused {
        failure: handler::FailureReason,
        observation: handler::FinishObservation,
    },
    Finished {
        reason: String,
        observation: handler::FinishObservation,
    },
}

fn text<'a>(value: &'a Value, key: &str) -> io::Result<&'a str> {
    value[key]
        .as_str()
        .ok_or_else(|| invalid("Missing agent text field"))
}

/// The agent's live session did not take the selected value (Core #734, #739).
#[derive(Debug)]
pub struct SelectionRefused {
    pub field: handler::SelectionField,
    /// What the session offered for `field` when it refused; empty when it offered no list.
    pub accepted: Vec<handler::AgentOption>,
}

impl std::fmt::Display for SelectionRefused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Agent selection refused")
    }
}

impl std::error::Error for SelectionRefused {}

const SELECTION_CATEGORIES: [&str; 2] = ["model", "thought_level"];

/// Selections go through the agent's own options, by ACP category.
fn selection_field(category: &str) -> handler::SelectionField {
    match category {
        "model" => handler::SelectionField::Model,
        "thought_level" => handler::SelectionField::Effort,
        other => unreachable!("selection category {other}"),
    }
}

fn selection_refused(category: &str, options: &[Value]) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        SelectionRefused {
            field: selection_field(category),
            accepted: select_option(options, category)
                .map_or_else(Vec::new, |option| option.options()),
        },
    )
}

struct PendingApproval {
    key: u64,
    id: Value,
    options: Vec<String>,
}

struct Cancellation {
    deadline: tokio::time::Instant,
    reuse: bool,
}

impl Cancellation {
    fn new(reuse: bool) -> Self {
        Self {
            deadline: tokio::time::Instant::now() + CANCEL_LIMIT,
            reuse,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PromptCancellation {
    NotSent,
    MayHaveRun,
}

struct Active {
    exchange: Exchange,
    approval: Option<PendingApproval>,
}

enum Exchange {
    Cycle,
    Preparing {
        prompt: HeldPrompt,
        next_option: usize,
        setter: Option<PendingSelection>,
        refusal: Option<io::Error>,
    },
    Prompt(u64),
    PromptEnded(Option<PromptEnd>),
}

struct PendingSelection {
    id: u64,
    index: usize,
    asked: String,
}

enum PromptEnd {
    Finished(String, Option<AttemptUsage>),
    Refused(handler::FailureReason),
    Preparation(io::Error),
}

#[expect(
    clippy::large_enum_variant,
    reason = "streaming events stay inline; only the terminal crosses settlement"
)]
enum Step<T> {
    Event(Event),
    End(T),
}

struct ExchangeEnd {
    outcome: PromptEnd,
    observation: handler::FinishObservation,
    keep_pipe: bool,
    drained: bool,
}

const CANCEL_LIMIT: std::time::Duration = std::time::Duration::from_secs(10);

struct Cycle {
    id: String,
    owner: CycleOwner,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CycleOwner {
    Unclaimed,
    Handed,
    Turn,
    Draining,
}

/// What an AIR async-task frame changed (Core #713).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Autonomous {
    /// A background `shell` or `monitor` task was added or marked finished.
    Background,
    /// The agent started a `taskType: turn` cycle.
    CycleStarted,
    /// The agent's cycle ended with this state.
    CycleEnded(String),
}

/// Background `shell` and `monitor` tasks the agent reported (Core #713).
/// A finished task stays until a cycle that started after it ended consumes it.
struct Background {
    /// Task ID to whether the agent reported it finished.
    tasks: BTreeMap<String, bool>,
    /// Finished tasks present when the current cycle started.
    consumed: BTreeSet<String>,
    /// The non-empty-ness Core last acknowledged, through a finish or a successful report.
    /// `None` after a report that failed or got no answer: Core may have applied it (#105).
    reported: Option<bool>,
}

impl Default for Background {
    fn default() -> Self {
        Self {
            tasks: BTreeMap::new(),
            consumed: BTreeSet::new(),
            // A session starts with Core holding no pending work.
            reported: Some(false),
        }
    }
}

impl Background {
    fn consume_finished(&mut self) {
        let finished = self
            .tasks
            .iter()
            .filter(|(_, finished)| **finished)
            .map(|(id, _)| id.clone());
        self.consumed.extend(finished);
    }

    fn remove_consumed(&mut self) {
        for id in std::mem::take(&mut self.consumed) {
            self.tasks.remove(&id);
        }
    }

    fn pending(&self) -> bool {
        !self.tasks.is_empty()
    }
}

struct HeldPrompt {
    text: String,
    model: Option<String>,
    effort: Option<String>,
}

/// The caller owns one instance per Thread. It alone drives reads and writes.
/// Control methods enqueue frames; `next_event` pumps both pipes and may be
/// raced with control input. After an I/O or protocol error, shut down the agent.
pub struct Agent {
    wire: Wire,
    pub handshake: Handshake,
    pub session_id: String,
    config_options: Vec<Value>,
    /// The options as the session started, so an empty selection restores them.
    initial_options: Vec<Value>,
    /// The last confirmed (requested, reported) pair in each category.
    confirmed_selection: [Option<(String, String)>; 2],
    policy: PermissionPolicy,
    pending: VecDeque<HeldPrompt>,
    active: Option<Active>,
    cancellation: Option<Cancellation>,
    approval_serial: u64,
    cycle: Option<Cycle>,
    background: Background,
    /// The one `_session/steering` request awaiting its reply.
    steer: Option<u64>,
    /// The latest `usage_update` pair of the running prompt (Core #745). It starts empty with
    /// the session, is cleared when a prompt starts and is taken by the prompt's finish.
    context: Option<handler::ContextOccupancy>,
}

/// What to open for one Thread session.
#[derive(Clone, Copy)]
struct SessionRequest<'a> {
    saved: Option<&'a str>,
    /// First-session instructions, offered as an ACP `systemPrompt` append
    /// only when a new session is created and the agent advertises it.
    instructions: Option<&'a str>,
    /// Open a replacement when the saved session is definitely unavailable.
    replace_unavailable: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SessionStartup {
    Loaded,
    /// A new session. `replaced` means the requested saved session was
    /// definitely unavailable: no `loadSession`, or ACP `-32002` naming it.
    /// `system_prompt` means the instructions went in the ACP `systemPrompt`.
    New {
        replaced: bool,
        system_prompt: bool,
    },
}

impl Agent {
    pub async fn open(
        launch: Launch<'_>,
        cwd: &Path,
        saved: Option<&str>,
        policy: PermissionPolicy,
        cancel: impl Future<Output = ()>,
    ) -> io::Result<Self> {
        let request = SessionRequest {
            saved,
            instructions: None,
            replace_unavailable: false,
        };
        Self::open_with_exit(launch, cwd, request, policy, cancel, async { Ok(()) })
            .await
            .map(|(agent, _)| agent)
    }

    async fn open_with_exit(
        launch: Launch<'_>,
        cwd: &Path,
        request: SessionRequest<'_>,
        policy: PermissionPolicy,
        cancel: impl Future<Output = ()>,
        report_exit: impl Future<Output = io::Result<()>> + Send + 'static,
    ) -> io::Result<(Self, SessionStartup)> {
        let session_cwd = cwd
            .to_str()
            .filter(|_| cwd.is_absolute() && !launch.argv.is_empty())
            .ok_or_else(|| {
                StartProblem::new_error(
                    io::ErrorKind::InvalidData,
                    AgentStartStep::Program,
                    AgentStartCause::InvalidSetup,
                )
            })?;
        let mut wire = Wire::spawn_with_exit(launch, Some(cwd), report_exit).map_err(|error| {
            StartProblem::new_error(
                error.kind(),
                AgentStartStep::Program,
                AgentStartCause::OsError {
                    code: error.raw_os_error(),
                },
            )
        })?;
        let startup = tokio::select! {
            biased;
            () = cancel => Err(io::Error::new(io::ErrorKind::Interrupted, "Agent startup cancelled")),
            result = open_session(&mut wire, session_cwd, request) => result,
        };
        let (handshake, session_id, config_options, startup) = match startup {
            Ok(session) => session,
            Err(cause) => {
                let disposition = wire.shutdown().await;
                return Err(io::Error::new(
                    cause.kind(),
                    StartupFailure { cause, disposition },
                ));
            }
        };
        Ok((
            Self {
                wire,
                handshake,
                session_id,
                initial_options: config_options.clone(),
                confirmed_selection: [None, None],
                config_options,
                policy,
                pending: VecDeque::new(),
                active: None,
                cancellation: None,
                approval_serial: 0,
                cycle: None,
                background: Background::default(),
                context: None,
                steer: None,
            },
            startup,
        ))
    }

    /// Reads one frame between Turns and returns what an AIR async-task frame changed.
    pub(crate) async fn read_idle_frame(&mut self) -> io::Result<Option<Autonomous>> {
        let frame = self.wire.receive().await?;
        self.handle_idle_frame(&frame)
    }

    fn handle_idle_frame(&mut self, frame: &Value) -> io::Result<Option<Autonomous>> {
        let draining = matches!(self.cycle_owner(), Some(CycleOwner::Draining));
        if let Some(observed) = self.observe_autonomous(frame) {
            return Ok(observed);
        }
        if draining
            && frame["method"] == "session/request_permission"
            && frame["params"]["sessionId"] == self.session_id
        {
            return self
                .permission_response(frame["id"].clone(), None)
                .map(|()| None);
        }
        if !self.apply_config_update(frame)? {
            self.wire.refuse_request(frame)?;
        }
        Ok(None)
    }

    // Claude's ACP v1 AIR extension has one explicit autonomous turn at a time;
    // `shell` and `monitor` tasks are the agent's background work (Core #713).
    // Keep opaque IDs only for matching terminal states; log no payload.
    // `None`: not an async-task frame. `Some(None)`: one that changed nothing.
    fn observe_autonomous(&mut self, frame: &Value) -> Option<Option<Autonomous>> {
        let params = &frame["params"];
        let update = &params["update"];
        let kind = update["sessionUpdate"].as_str();
        if frame.get("id").is_some()
            || frame["method"] != "session/update"
            || params["sessionId"] != self.session_id
            || !matches!(kind, Some("async_task_spawned" | "async_task_state_update"))
        {
            return None;
        }
        let Some(id) = update["asyncTaskId"].as_str() else {
            return Some(None);
        };
        let state = update["state"].as_str();
        Some(match kind {
            Some("async_task_spawned") => match update["taskType"].as_str() {
                Some("turn") if self.cycle.is_none() => {
                    self.cycle = Some(Cycle {
                        id: id.to_owned(),
                        owner: CycleOwner::Unclaimed,
                    });
                    // Finished tasks present now are the ones this cycle was told about.
                    self.background.consume_finished();
                    eprintln!("ACP autonomous foreground work started");
                    Some(Autonomous::CycleStarted)
                }
                Some("shell" | "monitor") => {
                    self.background.tasks.entry(id.to_owned()).or_insert(false);
                    Some(Autonomous::Background)
                }
                _ => None,
            },
            _ if self.cycle.as_ref().is_some_and(|cycle| cycle.id == id) => match state {
                Some(state @ ("completed" | "failed" | "cancelled")) => {
                    self.cycle = None;
                    self.background.remove_consumed();
                    eprintln!("ACP autonomous foreground work ended");
                    Some(Autonomous::CycleEnded(state.to_owned()))
                }
                _ => None,
            },
            _ => match self.background.tasks.get_mut(id) {
                Some(finished)
                    if !*finished && matches!(state, Some("completed" | "failed" | "stopped")) =>
                {
                    *finished = true;
                    Some(Autonomous::Background)
                }
                _ => None,
            },
        })
    }

    /// The value to report between Turns when it differs from what Core last heard.
    pub(crate) fn background_change(&self) -> Option<bool> {
        let pending = self.background.pending();
        (Some(pending) != self.background.reported).then_some(pending)
    }

    /// The one place a report's answer is recorded: Core's success makes `pending` the
    /// acknowledged value; a failure or no answer makes it unknown.
    pub(crate) fn background_answered(&mut self, pending: bool, acknowledged: bool) {
        self.background.reported = acknowledged.then_some(pending);
    }

    /// Core refused a cycle with no Run to carry it: the work is not carried. Only the
    /// tasks go; what Core acknowledged stays, so a clear that Core did not hear is
    /// offered again.
    pub(crate) fn clear_background(&mut self) {
        self.background.tasks.clear();
        self.background.consumed.clear();
    }

    /// The `background_pending` for a finish without a cycle of its own.
    pub(crate) fn pending_at_finish(&mut self) -> bool {
        let pending = self.background.pending();
        // The finish carries the value; if it fails, the handler's Turn ends with it.
        self.background.reported = Some(pending);
        pending
    }

    /// Finish facts for the cycle that is ending. Tasks that were already
    /// finished when it started were delivered to it, so they are removed first.
    fn finish_observation(&mut self, usage: Option<AttemptUsage>) -> handler::FinishObservation {
        if self.cycle.is_none() {
            self.background.remove_consumed();
        }
        handler::FinishObservation {
            usage,
            reported_selection: self.reported_selection(),
            context: self.context.take(),
            background_pending: self.pending_at_finish(),
        }
    }

    fn cycle_owner(&self) -> Option<CycleOwner> {
        self.cycle.as_ref().map(|cycle| cycle.owner)
    }

    fn claim_cycle(&mut self) {
        if let Some(cycle) = &mut self.cycle
            && matches!(cycle.owner, CycleOwner::Unclaimed | CycleOwner::Handed)
        {
            cycle.owner = CycleOwner::Turn;
        }
    }

    pub(crate) fn hand_cycle(&mut self) {
        if let Some(cycle) = &mut self.cycle {
            cycle.owner = CycleOwner::Handed;
        }
    }

    fn release_cycle(&mut self) {
        if let Some(cycle) = &mut self.cycle
            && cycle.owner == CycleOwner::Handed
        {
            cycle.owner = CycleOwner::Unclaimed;
        }
    }

    fn send_cancel(&mut self) -> io::Result<()> {
        self.wire.send(json!({"jsonrpc":"2.0", "method":"session/cancel", "params":{"sessionId":self.session_id}}))
    }

    pub(crate) fn cancel_cycle(&mut self) -> io::Result<()> {
        match self.cycle_owner() {
            Some(CycleOwner::Draining) | None => Ok(()),
            Some(_) => {
                self.send_cancel()?;
                self.cancellation = Some(Cancellation::new(true));
                self.mark_cycle_draining();
                Ok(())
            }
        }
    }

    fn mark_cycle_draining(&mut self) {
        if let Some(cycle) = &mut self.cycle
            && !matches!(cycle.owner, CycleOwner::Draining)
        {
            cycle.owner = CycleOwner::Draining;
        }
    }

    async fn drain_cycle(&mut self) -> io::Result<()> {
        while self.cycle_owner() == Some(CycleOwner::Draining) {
            let drain = self
                .cancellation
                .as_ref()
                .expect("cycle drain has a deadline");
            let frame = tokio::time::timeout_at(drain.deadline, self.wire.receive())
                .await
                .map_err(|_| {
                    io::Error::new(io::ErrorKind::TimedOut, "ACP cancellation did not settle")
                })??;
            self.handle_idle_frame(&frame)?;
            if self.cycle.is_none() {
                self.cancellation = None;
            }
        }
        Ok(())
    }

    /// Drives the agent-started cycle as a Turn without sending a prompt.
    pub(crate) fn begin_cycle(&mut self) -> io::Result<()> {
        if self.active.is_some()
            || !matches!(
                self.cycle_owner(),
                Some(CycleOwner::Handed | CycleOwner::Turn)
            )
        {
            return Err(invalid("No agent-started cycle to drive"));
        }
        self.claim_cycle();
        // A steer of an earlier prompt is never this cycle's; its late reply is dropped.
        self.steer = None;
        self.active = Some(Active {
            exchange: Exchange::Cycle,
            approval: None,
        });
        Ok(())
    }

    pub async fn shutdown(self) -> io::Result<ChildExit> {
        self.wire.shutdown().await
    }

    fn reported_selection(&self) -> Option<handler::ReportedSelection> {
        let reported = |category: &str| {
            let option = select_option(&self.config_options, category)?;
            handler::AgentOption::fits(option.current)
                .then(|| (option.current.to_owned(), option.name_of(option.current)))
        };
        let model = reported("model");
        let effort = reported("thought_level");
        (model.is_some() || effort.is_some()).then(|| handler::ReportedSelection {
            model_name: model
                .as_ref()
                .and_then(|(_, name)| name.filter(|name| handler::AgentOption::fits(name)))
                .map(str::to_owned),
            model: model.map(|(value, _)| value),
            effort: effort.map(|(value, _)| value),
        })
    }

    fn apply_config_update(&mut self, frame: &Value) -> io::Result<bool> {
        let params = &frame["params"];
        let update = &params["update"];
        if frame.get("id").is_some()
            || frame["method"] != "session/update"
            || params["sessionId"] != self.session_id
            || update["sessionUpdate"] != "config_option_update"
        {
            return Ok(false);
        }
        self.replace_config_options(&update["configOptions"])?;
        Ok(true)
    }

    fn replace_config_options(&mut self, options: &Value) -> io::Result<()> {
        self.config_options = options
            .as_array()
            .ok_or_else(|| invalid("Invalid agent option declaration"))?
            .clone();
        for (category, confirmed) in SELECTION_CATEGORIES
            .into_iter()
            .zip(&mut self.confirmed_selection)
        {
            if confirmed.as_ref().is_some_and(|(_, current)| {
                select_option(&self.config_options, category)
                    .is_none_or(|option| option.current != current)
            }) {
                *confirmed = None;
            }
        }
        Ok(())
    }

    fn selection_target<'a>(
        initial: &'a [Value],
        prompt: &'a HeldPrompt,
        index: usize,
    ) -> Option<&'a str> {
        [&prompt.model, &prompt.effort][index]
            .as_deref()
            .filter(|value| !value.is_empty())
            .or_else(|| {
                select_option(initial, SELECTION_CATEGORIES[index]).map(|option| option.current)
            })
    }

    fn selection_change(
        &self,
        prompt: &HeldPrompt,
        index: usize,
    ) -> io::Result<Option<(String, String)>> {
        let category = SELECTION_CATEGORIES[index];
        let Some(target) = Self::selection_target(&self.initial_options, prompt, index) else {
            return Ok(None);
        };
        let option = select_option(&self.config_options, category)
            .ok_or_else(|| selection_refused(category, &self.config_options))?;
        let confirmed = self.confirmed_selection[index]
            .as_ref()
            .is_some_and(|(asked, current)| asked == target && current == option.current);
        Ok((option.current != target && !confirmed)
            .then(|| (option.id.to_owned(), target.to_owned())))
    }

    fn accept_setter(&mut self, frame: &Value, id: u64) -> Option<io::Result<()>> {
        response(frame, id).map(|reply| self.replace_config_options(&reply?["configOptions"]))
    }

    /// Advance only at the two exchange boundaries: the cycle ends, or the setter replies.
    fn advance_preparation(&mut self) -> io::Result<()> {
        let Some(mut active) = self.active.take() else {
            return Ok(());
        };
        let Exchange::Preparing {
            prompt,
            next_option,
            setter,
            refusal,
        } = &mut active.exchange
        else {
            self.active = Some(active);
            return Ok(());
        };
        if setter.is_some() || self.cycle.is_some() || self.cancellation.is_some() {
            self.active = Some(active);
            return Ok(());
        }
        if let Some(error) = refusal.take() {
            return Err(error);
        }
        while *next_option < 2 {
            let index = *next_option;
            *next_option += 1;
            if let Some((config_id, value)) = self.selection_change(prompt, index)? {
                let id = self
                    .wire
                    .request(
                        "session/set_config_option",
                        json!({"sessionId":self.session_id,"configId":config_id,"value":value}),
                    )
                    .map_err(|error| StartProblem::exchange(AgentStartStep::Option, error))?;
                *setter = Some(PendingSelection {
                    id,
                    index,
                    asked: value,
                });
                self.active = Some(active);
                return Ok(());
            }
        }
        self.reserve_prompt(&prompt.text)?;
        Ok(())
    }

    pub fn hold_prompt(&mut self, text: String) -> io::Result<()> {
        self.hold_selected_prompt(text, None, None)
    }

    fn hold_selected_prompt(
        &mut self,
        text: String,
        model: Option<String>,
        effort: Option<String>,
    ) -> io::Result<()> {
        if self.pending.len() >= MAX_PENDING {
            return Err(invalid("Agent prompt queue is full"));
        }
        if text.len() > MAX_PROMPT_BYTES {
            return Err(StartProblem::new_error(
                io::ErrorKind::InvalidData,
                AgentStartStep::Prompt,
                AgentStartCause::InvalidSetup,
            ));
        }
        self.pending.push_back(HeldPrompt {
            text,
            model,
            effort,
        });
        Ok(())
    }

    /// Reserves a held prompt only once the prior prompt has settled. Wire owns
    /// the distinction between a reservation and a write that has started.
    /// The caller decides when it is ready to dispatch (e.g. after settlement).
    pub async fn start_next(&mut self) -> io::Result<bool> {
        if self.active.is_some() {
            return Ok(false);
        }
        let Some(prompt) = self.pending.pop_front() else {
            return Ok(false);
        };
        for (index, confirmed) in self.confirmed_selection.iter_mut().enumerate() {
            if confirmed.as_ref().is_some_and(|(asked, _)| {
                Self::selection_target(&self.initial_options, &prompt, index)
                    != Some(asked.as_str())
            }) {
                *confirmed = None;
            }
        }
        let changed = self.selection_change(&prompt, 0)?.is_some()
            || self.selection_change(&prompt, 1)?.is_some();
        if changed {
            self.claim_cycle();
            self.context = None;
            self.steer = None;
            self.active = Some(Active {
                exchange: Exchange::Preparing {
                    prompt,
                    next_option: 0,
                    setter: None,
                    refusal: None,
                },
                approval: None,
            });
            self.advance_preparation()?;
        } else {
            self.reserve_prompt(&prompt.text)?;
            self.claim_cycle();
        }
        Ok(true)
    }

    fn reserve_prompt(&mut self, text: &str) -> io::Result<()> {
        // A pair belongs to the prompt that reported it.
        self.context = None;
        let id = self
            .wire
            .request(
                "session/prompt",
                json!({"sessionId":self.session_id, "prompt":[{"type":"text", "text":text}]}),
            )
            .map_err(|error| {
                if error
                    .get_ref()
                    .is_some_and(|cause| cause.is::<wire::FrameTooLarge>())
                {
                    StartProblem::new_error(
                        error.kind(),
                        AgentStartStep::Prompt,
                        AgentStartCause::InvalidSetup,
                    )
                } else {
                    error
                }
            })?;
        // The prompt's cycle is told about every task finished before it.
        self.background.consume_finished();
        // A steer of an earlier prompt is never this one's; its late reply is dropped.
        self.steer = None;
        self.active = Some(Active {
            exchange: Exchange::Prompt(id),
            approval: None,
        });
        Ok(())
    }

    pub fn cancel(&mut self) -> io::Result<()> {
        self.cancel_prompt().map(|_| ())
    }

    /// Sends `text` into the running prompt through `_session/steering`. Every
    /// request opts in to `promptRequired`, so an agent with no running turn
    /// starts nothing and the input stays with Core. One steer at a time; its
    /// reply arrives as [`Event::Steered`].
    pub fn steer(&mut self, text: &str) -> io::Result<()> {
        if !self.handshake.steering {
            return Err(invalid("Agent does not advertise steering"));
        }
        if self.steer.is_some() {
            return Err(invalid("A steer is already outstanding"));
        }
        if !self.active.as_ref().is_some_and(|active| {
            self.cancellation.is_none()
                && matches!(active.exchange, Exchange::Cycle | Exchange::Prompt(_))
        }) {
            return Err(invalid("No running prompt to steer"));
        }
        let id = self.wire.request(
            "_session/steering",
            json!({
                "sessionId": self.session_id,
                "prompt": [{"type":"text", "text":text}],
                "_meta": {"steering": {"idleBehavior": "promptRequired"}},
            }),
        )?;
        self.steer = Some(id);
        Ok(())
    }

    fn cancel_prompt(&mut self) -> io::Result<PromptCancellation> {
        let Some(active) = self.active.as_mut() else {
            return Ok(PromptCancellation::MayHaveRun);
        };
        if self.cancellation.is_some() {
            return Ok(PromptCancellation::MayHaveRun);
        }
        let has_cycle = self.cycle.is_some();
        let (send, disposition) = match &mut active.exchange {
            Exchange::Prompt(id)
                if matches!(self.wire.retire_unsent(*id), SendDisposition::UnsentRetired) =>
            {
                active.exchange = Exchange::PromptEnded(None);
                (has_cycle, PromptCancellation::NotSent)
            }
            Exchange::Preparing { setter, .. } => {
                if setter.as_ref().is_some_and(|pending| {
                    matches!(
                        self.wire.retire_unsent(pending.id),
                        SendDisposition::UnsentRetired
                    )
                }) {
                    *setter = None;
                }
                (has_cycle, PromptCancellation::NotSent)
            }
            Exchange::Prompt(_) | Exchange::Cycle | Exchange::PromptEnded(Some(_)) => (
                has_cycle || matches!(active.exchange, Exchange::Prompt(_)),
                PromptCancellation::MayHaveRun,
            ),
            Exchange::PromptEnded(None) => (has_cycle, PromptCancellation::NotSent),
        };
        self.cancellation = Some(Cancellation::new(
            has_cycle
                || matches!(
                    active.exchange,
                    Exchange::Preparing {
                        setter: Some(_),
                        ..
                    }
                ),
        ));
        let pending = active.approval.take();
        if send {
            self.send_cancel()?;
            self.mark_cycle_draining();
        }
        if let Some(pending) = pending {
            self.permission_response(pending.id, None)?;
        }
        Ok(disposition)
    }

    pub fn answer_permission(&mut self, key: u64, option: Option<&str>) -> io::Result<()> {
        let active = self
            .active
            .as_mut()
            .ok_or_else(|| invalid("No active prompt"))?;
        let pending = active
            .approval
            .as_ref()
            .ok_or_else(|| invalid("No pending approval"))?;
        if pending.key != key {
            return Err(invalid("Stale approval"));
        }
        if option.is_some_and(|choice| !pending.options.iter().any(|value| value == choice)) {
            return Err(invalid("Unknown approval option"));
        }
        let id = active.approval.take().expect("checked approval").id;
        self.permission_response(id, option)
    }

    fn permission_response(&mut self, id: Value, option: Option<&str>) -> io::Result<()> {
        let outcome = match option {
            Some(option) => json!({"outcome":"selected", "optionId":option}),
            None => json!({"outcome":"cancelled"}),
        };
        self.wire
            .send(json!({"jsonrpc":"2.0", "id":id, "result":{"outcome":outcome}}))
    }

    /// Read one event. A human decision can stay pending while the caller
    /// handles cancellation; a cancelled prompt cannot publish late deltas.
    pub async fn next_event(&mut self) -> io::Result<Event> {
        loop {
            match self.next_step().await? {
                Some(Step::Event(event)) => return Ok(event),
                Some(Step::End(ExchangeEnd {
                    outcome,
                    observation,
                    ..
                })) => {
                    return match outcome {
                        PromptEnd::Finished(reason, _) => Ok(Event::Finished {
                            reason,
                            observation,
                        }),
                        PromptEnd::Refused(failure) => Ok(Event::Refused {
                            failure,
                            observation,
                        }),
                        PromptEnd::Preparation(error) => Err(error),
                    };
                }
                None => {}
            }
        }
    }

    // A boundary returns control before another write is reserved.
    async fn next_step(&mut self) -> io::Result<Option<Step<ExchangeEnd>>> {
        let step = match self.cancellation.as_ref() {
            Some(drain) => tokio::time::timeout_at(drain.deadline, self.read_step())
                .await
                .map_err(io::Error::other)
                .and_then(|step| step),
            None => self.read_step().await,
        };
        let (outcome, retire) = match step {
            Ok(Some(Step::End(outcome))) => (outcome, false),
            Ok(Some(Step::Event(event))) => return Ok(Some(Step::Event(event))),
            Ok(None) => return Ok(None),
            Err(_) if self.cancellation.is_some() => {
                (PromptEnd::Finished("cancelled".into(), None), true)
            }
            Err(_)
                if matches!(
                    self.active.as_ref().map(|active| &active.exchange),
                    Some(Exchange::PromptEnded(Some(_)))
                ) =>
            {
                (self.take_prompt_end(), true)
            }
            Err(error) if handler::is_start_refusal(&error) => {
                (PromptEnd::Preparation(error), false)
            }
            Err(error) => return Err(error),
        };
        Ok(Some(Step::End(self.finish_exchange(outcome, retire))))
    }

    async fn read_step(&mut self) -> io::Result<Option<Step<PromptEnd>>> {
        self.advance_preparation()?;
        loop {
            let active = self
                .active
                .as_ref()
                .ok_or_else(|| invalid("No active prompt"))?;
            let (id, preparing, setter) = match &active.exchange {
                Exchange::Cycle | Exchange::PromptEnded(_) => (None, false, None),
                Exchange::Preparing { setter, .. } => {
                    (None, true, setter.as_ref().map(|pending| pending.id))
                }
                Exchange::Prompt(id) => (Some(*id), false, None),
            };
            let running = self.cancellation.is_none();
            if self.cycle.is_none() {
                if !running && id.is_none() && setter.is_none() {
                    return Ok(Some(Step::End(PromptEnd::Finished(
                        "cancelled".into(),
                        None,
                    ))));
                }
                if matches!(active.exchange, Exchange::PromptEnded(Some(_))) {
                    return Ok(Some(Step::End(self.take_prompt_end())));
                }
            }
            let frame = match id {
                Some(id) => self.wire.receive_prompt(id).await,
                None => self.wire.receive().await,
            };
            let frame = match frame {
                Ok(frame) => frame,
                Err(error) if preparing && running && setter.is_some() => {
                    return Err(StartProblem::exchange(AgentStartStep::Option, error));
                }
                Err(error) => return Err(error),
            };
            if let Some(reply) = setter.and_then(|id| self.accept_setter(&frame, id)) {
                if let Some(Active {
                    exchange:
                        Exchange::Preparing {
                            setter, refusal, ..
                        },
                    ..
                }) = &mut self.active
                {
                    let pending = setter.take().expect("matched setter reply");
                    let category = SELECTION_CATEGORIES[pending.index];
                    match reply {
                        Ok(()) if running => {
                            self.confirmed_selection[pending.index] =
                                select_option(&self.config_options, category)
                                    .map(|option| (pending.asked, option.current.to_owned()));
                        }
                        Ok(()) => {}
                        Err(error) => {
                            let error = StartProblem::exchange(AgentStartStep::Option, error);
                            let code =
                                start_problem(&error).and_then(|problem| match problem.reason {
                                    AgentStartCause::AgentError { code } => Some(code),
                                    _ => None,
                                });
                            if running {
                                *refusal = Some(if code == Some(-32602) {
                                    selection_refused(category, &self.config_options)
                                } else {
                                    error
                                });
                            } else if code.is_none() {
                                return Err(error);
                            }
                        }
                    }
                }
                return Ok(None);
            }
            if let Some(steer) = self.steer
                && let Some(reply) = response(&frame, steer)
            {
                self.steer = None;
                // A JSON-RPC error, `promptRequired` or any other result: not joined.
                let injected = reply.is_ok_and(|reply| reply["outcome"] == "injected");
                return Ok(Some(Step::Event(Event::Steered { injected })));
            }
            if let Some(reply) = id.and_then(|id| response(&frame, id)) {
                let end = if frame.get("result").is_none()
                    && let Some(failure) = handler::FailureReason::from_agent_error(&frame["error"])
                    && frame["error"]["message"].is_string()
                {
                    Some(PromptEnd::Refused(failure))
                } else {
                    let reply = reply?;
                    Some(PromptEnd::Finished(
                        text(reply, "stopReason")?.to_owned(),
                        AttemptUsage::from_prompt_reply(reply),
                    ))
                };
                self.active.as_mut().expect("active prompt").exchange = Exchange::PromptEnded(end);
                continue;
            }
            match self.observe_autonomous(&frame) {
                Some(Some(Autonomous::CycleStarted)) => {
                    if running {
                        self.claim_cycle();
                    } else {
                        if preparing {
                            self.send_cancel()?;
                        }
                        self.mark_cycle_draining();
                        self.cancellation.as_mut().expect("active drain").reuse = true;
                        return Ok(None);
                    }
                    continue;
                }
                // The agent-started cycle ends with its task; usage is unknown.
                Some(Some(Autonomous::CycleEnded(_))) if preparing => {
                    return Ok(None);
                }
                Some(Some(Autonomous::CycleEnded(state)))
                    if matches!(
                        self.active.as_ref().map(|active| &active.exchange),
                        Some(Exchange::Cycle)
                    ) =>
                {
                    if !running {
                        continue;
                    }
                    // A cancelled cycle follows a Stop or interrupt: outcome
                    // cancelled, as for an interrupted Turn, never failed.
                    let reason = match state.as_str() {
                        "completed" => "end_turn".to_owned(),
                        "cancelled" => "cancelled".to_owned(),
                        other => format!("cycle_{other}"),
                    };
                    return Ok(Some(Step::End(PromptEnd::Finished(reason, None))));
                }
                Some(_) => continue,
                None => {}
            }
            if self.apply_config_update(&frame)? {
                continue;
            }
            let params = &frame["params"];
            match frame["method"].as_str() {
                Some("session/update")
                    if params["sessionId"] == self.session_id
                        && running
                        && (!preparing || self.cycle_owner() == Some(CycleOwner::Turn)) =>
                {
                    if params["update"]["sessionUpdate"] == "usage_update" {
                        // Only the latest valid pair is kept; the finish carries it.
                        if let Some(pair) =
                            handler::ContextOccupancy::from_update(&params["update"])
                        {
                            self.context = Some(pair);
                        }
                        continue;
                    }
                    if let Some(event) = map_update(&params["update"])? {
                        return Ok(Some(Step::Event(event)));
                    }
                }
                Some("session/request_permission")
                    if params["sessionId"] == self.session_id
                        && (!preparing || self.cycle.is_some()) =>
                {
                    if let Some(event) = self.permission(&frame)? {
                        return Ok(Some(Step::Event(event)));
                    }
                }
                _ => self.wire.refuse_request(&frame)?,
            }
        }
    }

    fn take_prompt_end(&mut self) -> PromptEnd {
        match &mut self.active.as_mut().expect("active prompt").exchange {
            Exchange::PromptEnded(end) => end.take().expect("parsed terminal"),
            _ => unreachable!("parsed terminal"),
        }
    }

    fn finish_exchange(&mut self, outcome: PromptEnd, retire: bool) -> ExchangeEnd {
        let active = self.active.take();
        let drain = self.cancellation.take();
        let usage = match &outcome {
            PromptEnd::Finished(_, usage) => *usage,
            _ => None,
        }
        .or_else(|| match &active.as_ref()?.exchange {
            Exchange::PromptEnded(Some(PromptEnd::Finished(_, usage))) => *usage,
            _ => None,
        });
        let mut observation = self.finish_observation(usage);
        let keep_pipe = !retire
            && self.wire.reusable()
            && match &outcome {
                PromptEnd::Preparation(error) => handler::retains_preparation(error),
                _ => true,
            };
        if !keep_pipe {
            observation.background_pending = false;
            self.background.reported = Some(false);
        }
        if drain.is_some()
            && active.is_some_and(|active| matches!(active.exchange, Exchange::PromptEnded(None)))
        {
            observation.reported_selection = None;
        }
        ExchangeEnd {
            outcome,
            observation,
            keep_pipe,
            drained: drain.is_some_and(|drain| drain.reuse),
        }
    }

    fn permission(&mut self, frame: &Value) -> io::Result<Option<Event>> {
        let id = frame
            .get("id")
            .filter(|id| id.is_string() || id.is_number())
            .ok_or_else(|| invalid("Missing permission request ID"))?
            .clone();
        let active = self.active.as_mut().expect("permission with active prompt");
        if self.cancellation.is_some() {
            self.permission_response(id, None)?;
            return Ok(None);
        }
        if active.approval.is_some() {
            return Err(invalid("Overlapping permission requests are unsupported"));
        }
        let params = &frame["params"];
        let tool = Tool::parse(&params["toolCall"])?;
        let options = params["options"]
            .as_array()
            .ok_or_else(|| invalid("Missing permission choices"))?;
        let choices = options
            .iter()
            .map(|item| {
                Ok(Choice {
                    id: text(item, "optionId")?.to_owned(),
                    label: text(item, "name")?.to_owned(),
                    kind: text(item, "kind")?.to_owned(),
                })
            })
            .collect::<io::Result<Vec<_>>>()?;
        self.approval_serial = self
            .approval_serial
            .checked_add(1)
            .ok_or_else(|| invalid("Approval IDs exhausted"))?;
        let key = self.approval_serial;
        if matches!(self.policy, PermissionPolicy::Allow) {
            let selected = choices
                .iter()
                .find(|choice| choice.kind == "allow_once")
                .or_else(|| choices.iter().find(|choice| choice.kind == "allow_always"));
            let selected = selected.map(|choice| choice.id.clone());
            self.permission_response(id, selected.as_deref())?;
            Ok(Some(Event::Approval {
                id: key,
                tool,
                choices,
                automated: Some(selected),
            }))
        } else {
            active.approval = Some(PendingApproval {
                key,
                id,
                options: choices.iter().map(|choice| choice.id.clone()).collect(),
            });
            Ok(Some(Event::Approval {
                id: key,
                tool,
                choices,
                automated: None,
            }))
        }
    }
}

async fn open_session(
    wire: &mut Wire,
    session_cwd: &str,
    SessionRequest {
        saved,
        instructions,
        replace_unavailable,
    }: SessionRequest<'_>,
) -> io::Result<(Handshake, String, Vec<Value>, SessionStartup)> {
    let handshake = initialize(wire)
        .await
        .map_err(|error| StartProblem::exchange(AgentStartStep::Handshake, error))?;
    if handshake.version != 1 {
        return Err(StartProblem::new_error(
            io::ErrorKind::InvalidData,
            AgentStartStep::Handshake,
            AgentStartCause::UnsupportedVersion,
        ));
    }
    let params = json!({"cwd":session_cwd, "mcpServers":[]});
    let mut replaced = false;
    if let Some(saved) = saved {
        if saved.is_empty() {
            return Err(StartProblem::new_error(
                io::ErrorKind::InvalidData,
                AgentStartStep::LoadSession,
                AgentStartCause::InvalidSetup,
            ));
        }
        if handshake.capabilities["loadSession"] == true {
            let mut load = params.clone();
            load["sessionId"] = json!(saved);
            // The instructions were given when the session was created; the agent
            // keeps them with the session, so they are never sent again on load.
            match open_request(wire, "session/load", load).await {
                Ok(reply) => {
                    let options = config_options(&reply).map_err(|error| {
                        StartProblem::exchange(AgentStartStep::LoadSession, error)
                    })?;
                    return Ok((handshake, saved.to_owned(), options, SessionStartup::Loaded));
                }
                Err(cause)
                    if replace_unavailable
                        && wire::AgentRefusal::session_not_found(&cause, saved) =>
                {
                    replaced = true;
                }
                Err(cause) => {
                    return Err(StartProblem::exchange(AgentStartStep::LoadSession, cause));
                }
            }
        } else if replace_unavailable {
            // The missing capability is the agent's explicit answer: it cannot resume.
            replaced = true;
        } else {
            return Err(StartProblem::new_error(
                io::ErrorKind::InvalidData,
                AgentStartStep::LoadSession,
                AgentStartCause::UnsupportedVersion,
            ));
        }
    }
    let mut params = params;
    // ACP v1 session setup, "System prompt": only when advertised, append mode only.
    let system_prompt = instructions.filter(|text| {
        !text.is_empty()
            && handshake.capabilities["sessionCapabilities"]["systemPrompt"].is_object()
    });
    if let Some(text) = system_prompt {
        params["systemPrompt"] = json!({"mode":"append","content":[{"type":"text","text":text}]});
    }
    let new_session = |error| StartProblem::exchange(AgentStartStep::NewSession, error);
    let reply = open_request(wire, "session/new", params)
        .await
        .map_err(new_session)?;
    let session = text(&reply, "sessionId").map_err(new_session)?.to_owned();
    if session.is_empty() {
        return Err(new_session(invalid("Empty agent session ID")));
    }
    let options = config_options(&reply).map_err(new_session)?;
    Ok((
        handshake,
        session,
        options,
        SessionStartup::New {
            replaced,
            system_prompt: system_prompt.is_some(),
        },
    ))
}

async fn open_request(wire: &mut Wire, method: &str, params: Value) -> io::Result<Value> {
    let id = wire.request(method, params)?;
    loop {
        let frame = wire.receive().await?;
        if let Some(reply) = response(&frame, id) {
            return reply.cloned();
        }
        // Saved transcript replay is not output from a new prompt.
        wire.refuse_request(&frame)?;
    }
}

fn config_options(reply: &Value) -> io::Result<Vec<Value>> {
    match reply.get("configOptions") {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(Value::Array(options)) => Ok(options.clone()),
        _ => Err(invalid("Invalid agent config options")),
    }
}

fn map_update(update: &Value) -> io::Result<Option<Event>> {
    Ok(match update["sessionUpdate"].as_str() {
        Some("agent_message_chunk") if update["content"]["type"] == "text" => Some(
            Event::TextDelta(text(&update["content"], "text")?.to_owned()),
        ),
        Some("tool_call") => Some(Event::ToolCall(Tool::parse(update)?)),
        Some("tool_call_update") => {
            let tool = Tool::parse(update)?;
            if matches!(
                tool.status.as_deref(),
                Some("completed" | "failed" | "cancelled")
            ) {
                Some(Event::ToolResult(tool))
            } else {
                Some(Event::ToolProgress(tool))
            }
        }
        Some("plan") => Some(Event::Plan(update["entries"].clone())),
        _ => None,
    })
}
