//! Adapter for the published Core #612 handler wire.
//!
//! The handler key stays in owner IPC and is never an agent origin.

use std::{
    collections::{HashMap, hash_map::Entry},
    future::Future,
    io,
    path::PathBuf,
};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{Agent, AttemptUsage, Event, Handshake, Launch, PromptCancellation, Tool};

#[derive(Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Work {
    Turn(Box<TurnGrant>),
    Check {
        check_id: String,
        #[serde(flatten)]
        stage: CheckStage,
    },
    Cancelled,
    Timeout,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AttemptObservation {
    Cancelled {
        attempt_id: String,
    },
    Retired {
        attempt_id: String,
    },
    Timeout {
        attempt_id: String,
    },
    /// Messages held for this Thread while the attempt runs, in send order
    /// (Core #730). Offered only to a session that declared `mid_turn_input`.
    Input {
        attempt_id: String,
        messages: Vec<HeldInput>,
    },
}

/// One message Core holds for the running attempt; `input` uses the grant's item shape.
#[derive(Debug, Deserialize)]
pub struct HeldInput {
    pub message_id: String,
    pub input: Vec<Value>,
}

/// One batch the attempt observer hands to the running prompt. `settled`
/// answers `true` once the agent took it and Core acknowledged it, `false` when
/// it stays held (not steered, not injected, or the prompt ended first).
pub struct InputBatch {
    pub messages: Vec<HeldInput>,
    pub settled: tokio::sync::oneshot::Sender<bool>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AttemptEnd {
    Cancelled,
    Retired,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "stage", rename_all = "snake_case")]
pub enum CheckStage {
    Handshake,
    Reply { prompt: String },
}

#[derive(Debug, Deserialize)]
pub struct TurnGrant {
    pub attempt_id: String,
    pub thread_id: String,
    pub run_id: String,
    pub turn_id: String,
    pub cwd: PathBuf,
    pub session: SessionGrant,
    /// Core's rendered first-session instructions (Core #715): delivered as
    /// is, only when a new session is opened, never as prompt input on a
    /// loaded session. The handler does not join, order or wrap layers.
    pub instructions: Option<String>,
    pub input: Vec<Value>,
    pub attachments: Vec<Value>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub max_tokens: Option<u64>,
    /// `agent` for a Turn Core opened from this handler's `agent.turn.start`.
    #[serde(default)]
    pub trigger: Trigger,
}

/// What opened the Turn (Core #713). An `agent` grant carries no prompt.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Trigger {
    #[default]
    Input,
    Agent,
}

/// Core's answer to `agent.turn.start` for a cycle the agent started on its own.
#[derive(Debug, PartialEq, Eq, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TurnStart {
    /// The grant for this Turn arrives on the outstanding `agent.turn.wait`.
    Started {
        run_id: String,
        turn_id: String,
    },
    Refused {
        reason: StartRefusal,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StartRefusal {
    /// The prompt in flight owns the cycle.
    TurnActive,
    NoLiveRun,
    Stopping,
    RecoveryWait,
}

/// Core's session mode for the claim, derived from the Thread's saved reference.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum SessionGrant {
    Continue { id: String },
    Fresh,
    Handoff,
}

#[derive(Debug, PartialEq, Eq, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AppendReply {
    Accepted,
    Cancelled { attempt_id: Option<String> },
}

#[derive(Debug, PartialEq, Eq, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum FinishReply {
    Reported,
    Cancelled { attempt_id: String },
}

#[derive(Debug, PartialEq, Eq, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CheckReply {
    Reported,
}

/// Transport binds the authenticated handler key. Operation IDs belong to the
/// request envelope, not the command arguments or the delegated attempt ID.
#[derive(Deserialize)]
pub struct ProcessOrigin {
    pub instance_id: String,
    pub thread_id: String,
    pub run_id: String,
    pub turn_id: String,
    pub execution_id: String,
    pub token: String,
}

/// A correlated refusal with explicit application evidence from Core.
#[derive(Debug)]
pub struct CoreRefusal {
    pub operation_id: String,
    pub launch_id: Option<String>,
    pub may_have_been_applied: bool,
    pub code: String,
    pub reason: Option<String>,
}

impl std::fmt::Display for CoreRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "Core refused the handler operation ({}, application {})",
            self.code,
            if self.may_have_been_applied {
                "uncertain"
            } else {
                "not applied"
            }
        )
    }
}
impl std::error::Error for CoreRefusal {}

/// Core's definite answer that it did not take one append (for example the
/// attempt's output limit). It fails that Turn only; it says nothing about the relay.
#[derive(Debug)]
pub struct AppendRefused {
    pub code: String,
    pub message: Option<String>,
}

impl std::fmt::Display for AppendRefused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Core refused the Turn append ({})", self.code)?;
        match &self.message {
            Some(message) => write!(f, ": {message}"),
            None => Ok(()),
        }
    }
}
impl std::error::Error for AppendRefused {}

/// One selectable value of an agent option and the agent's own name for it, as
/// Core's wire carries it (Core #739). Both strings are the agent's, never derived
/// here. A name that does not fit Core's bounds is left out; the option stays.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct AgentOption {
    pub value: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

/// At most this many options in one list (Core's bound).
const MAX_AGENT_OPTIONS: usize = 128;

impl AgentOption {
    /// Core's rule for every string of an option: nonblank, at most 256 bytes,
    /// no control characters.
    pub(crate) fn fits(text: &str) -> bool {
        !text.trim().is_empty() && text.len() <= 256 && !text.chars().any(char::is_control)
    }

    /// The options Core accepts from an agent's offered `(value, name)` pairs: values
    /// that fit and are distinct, the first 128, each with its name only if the name
    /// fits. One rule for the connection check's models and a refusal's accepted list,
    /// so neither report is refused for what the agent offered.
    pub(crate) fn list<'a>(
        offered: impl IntoIterator<Item = (&'a str, Option<&'a str>)>,
    ) -> Vec<Self> {
        let mut seen = std::collections::HashSet::new();
        offered
            .into_iter()
            .filter(|(value, _)| Self::fits(value) && seen.insert(*value))
            .take(MAX_AGENT_OPTIONS)
            .map(|(value, name)| Self {
                value: value.to_owned(),
                name: name.filter(|name| Self::fits(name)).map(str::to_owned),
            })
            .collect()
    }
}

/// Which selection the agent did not accept.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SelectionField {
    Model,
    Effort,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FailureReason {
    /// The agent's live session did not offer the selected value (Core #739).
    /// `accepted` is what that session offered for `field`; empty when it offered no list.
    SelectionRefused {
        field: SelectionField,
        #[serde(skip_serializing_if = "Vec::is_empty")]
        accepted: Vec<AgentOption>,
    },
    /// The handler proved this Turn's prompt never reached the agent.
    StartFailed {
        step: AgentStartStep,
        cause: AgentStartCause,
    },
    /// The grant carries input this client cannot give the agent.
    InputUnsupported,
    /// The agent ended the prompt with an ACP stop reason that is not a completion.
    AgentStopped { stop_reason: AgentStopReason },
    /// The agent answered the prompt with a JSON-RPC error; only its code is kept.
    AgentError { code: i64 },
    /// The agent's plan or usage limit stopped the prompt (Core #737). `resets_at` is
    /// Unix seconds UTC; `None` when the agent named no reset. Core validates it
    /// against its own clock.
    UsageLimit {
        #[serde(skip_serializing_if = "Option::is_none")]
        resets_at: Option<i64>,
    },
}

// Mirrors the Core #800 wire contract. Services owns only the sending side.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentStartStep {
    Program,
    Handshake,
    NewSession,
    LoadSession,
    Option,
    Prompt,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentStartCause {
    OsError {
        #[serde(skip_serializing_if = "Option::is_none")]
        code: Option<i32>,
    },
    Exited(AgentStartExit),
    Closed,
    AgentError {
        code: i64,
    },
    InvalidReply,
    UnsupportedVersion,
    InvalidSetup,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum AgentStartExit {
    Code { code: i32 },
    Signal { signal: i32 },
    Unknown {},
}

/// The ACP stop reasons that end a prompt unfinished (`end_turn` and `cancelled` are not failures).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentStopReason {
    MaxTokens,
    MaxTurnRequests,
    Refusal,
}

impl FailureReason {
    /// The one place that reads an agent's JSON-RPC prompt error, from `error.code`
    /// and `error.data` only, never from `error.message` text. Only a limit the
    /// agent says it rejected is a usage limit; everything else keeps its code.
    ///
    /// Adapter versions behind the two shapes (claude-agent-acp):
    /// - 0.119.2 answers a `rejected` limit with `-32003` and `data.resetsAt` (RFC 3339),
    ///   or `data.rateLimit.resetsAt` (Unix seconds) when only the latter is known.
    /// - 0.109.1 only sends `-32603` with `data = {errorKind: "rate_limit", rateLimit:
    ///   {status, resetsAt}}`; `status` is `rejected` only when the limit stopped the
    ///   prompt (a `rate_limit` warning status is not a failure).
    pub(crate) fn from_agent_error(error: &Value) -> Option<Self> {
        let code = error["code"].as_i64()?;
        let data = &error["data"];
        let rate_limit = &data["rateLimit"];
        let seconds = rate_limit["resetsAt"].as_i64();
        let usage_limit = match code {
            // Only the agent's own data claims the limit: a bare -32003 is an unknown shape.
            -32003 if !data["resetsAt"].is_null() || rate_limit.is_object() => Some(
                data["resetsAt"]
                    .as_str()
                    .and_then(|at| chrono::DateTime::parse_from_rfc3339(at).ok())
                    .map(|at| at.timestamp())
                    .or(seconds),
            ),
            -32603 if data["errorKind"] == "rate_limit" && rate_limit["status"] == "rejected" => {
                Some(seconds)
            }
            _ => None,
        };
        Some(match usage_limit {
            Some(resets_at) => Self::UsageLimit { resets_at },
            None => Self::AgentError { code },
        })
    }

    fn from_stop(reason: &str) -> Option<Self> {
        let stop_reason = match reason {
            "max_tokens" => AgentStopReason::MaxTokens,
            "max_turn_requests" => AgentStopReason::MaxTurnRequests,
            "refusal" => AgentStopReason::Refusal,
            _ => return None,
        };
        Some(Self::AgentStopped { stop_reason })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ReportedSelection {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// The agent's own name for `model` when it reported (Core #739); only with `model`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
}

/// The agent's own context occupancy, from its ACP `usage_update` (Core #745): `used` and
/// `size` in tokens, exactly as the agent reported them. Not billed usage.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct ContextOccupancy {
    pub used: u64,
    pub size: u64,
}

impl ContextOccupancy {
    /// The pair a `usage_update` carries; an update without both counters as whole
    /// numbers in Core's signed 64-bit range is not a pair.
    pub(crate) fn from_update(update: &serde_json::Value) -> Option<Self> {
        let count = |key: &str| {
            update[key]
                .as_u64()
                .filter(|count| i64::try_from(*count).is_ok())
        };
        Some(Self {
            used: count("used")?,
            size: count("size")?,
        })
    }
}

#[derive(Clone, Debug, Default)]
pub struct FinishObservation {
    pub usage: Option<AttemptUsage>,
    pub reported_selection: Option<ReportedSelection>,
    /// The latest `usage_update` pair of the prompt this finish ends (Core #745); none when
    /// the prompt reported none. The finish is its only carrier.
    pub context: Option<ContextOccupancy>,
    /// The agent still has background work that can start a cycle (Core #713).
    pub background_pending: bool,
}

pub trait HandlerClient {
    fn wait(&self, operation: Option<&str>) -> impl Future<Output = io::Result<Work>> + Send;
    /// Observes the attempt until it ends. Held input Core offers mid-turn goes
    /// to the running prompt through `inputs`, one batch at a time.
    fn observe_attempt(
        &self,
        attempt: &str,
        stop: tokio::sync::oneshot::Receiver<()>,
        inputs: tokio::sync::mpsc::Sender<InputBatch>,
    ) -> impl Future<Output = io::Result<Option<AttemptEnd>>> + Send;
    fn issue_process(
        &self,
        grant: &TurnGrant,
    ) -> impl Future<Output = io::Result<(String, ProcessOrigin)>> + Send;
    fn retire_process(&self, launch: &str) -> impl Future<Output = io::Result<()>> + Send;
    /// Asks for a Turn for a cycle the agent started with no prompt active.
    fn turn_start(&self) -> impl Future<Output = io::Result<TurnStart>> + Send;
    /// Reports a change of pending background work while no Turn is claimed.
    fn background_report(&self, pending: bool) -> impl Future<Output = io::Result<()>> + Send;
    fn append(
        &self,
        operation: Option<&str>,
        attempt: &str,
        update: Update,
    ) -> impl Future<Output = io::Result<AppendReply>> + Send;
    fn finish(
        &self,
        operation: Option<&str>,
        attempt: &str,
        outcome: Outcome,
        failure_reason: Option<FailureReason>,
        observation: FinishObservation,
    ) -> impl Future<Output = io::Result<FinishReply>> + Send;
    fn finish_check(
        &self,
        operation: Option<&str>,
        check_id: &str,
        report: CheckReport,
    ) -> impl Future<Output = io::Result<CheckReply>> + Send;
}

// These bodies mirror Core's published step-one facts, not a relay envelope.
// The relay transport must translate them once Core publishes its CLI contract.
#[derive(Debug, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Update {
    /// How the handler opened the granted session, before its first prompt.
    Session {
        session: SessionStart,
        /// What the new process's own initialize declared (Core #721).
        capabilities: SessionCapabilities,
    },
    Text {
        delta: String,
    },
    ToolCall {
        call_id: String,
        name: String,
        arguments: String,
    },
    ToolResult {
        call_id: String,
        output: String,
    },
    /// The agent took these held messages into the running prompt (Core #730):
    /// a send-order prefix, sent only after the steer returned `injected`.
    Input {
        message_ids: Vec<String>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "start", rename_all = "snake_case")]
pub enum SessionStart {
    Loaded {
        id: String,
    },
    Fresh {
        id: String,
    },
    Handoff {
        id: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        cause: Option<ResumeUnavailable>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ResumeUnavailable {
    NotFound,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Completed,
    Failed,
    Cancelled,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum LaunchFailure {
    NotFound,
    NotExecutable,
    Exited {
        code: Option<i32>,
        signal: Option<i32>,
    },
}

#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "stage", rename_all = "snake_case")]
pub enum CheckReport {
    Handshake {
        launchable: bool,
        protocol_supported: bool,
        auth: AuthState,
        #[serde(skip_serializing_if = "Option::is_none")]
        auth_label: Option<String>,
        capabilities: Capabilities,
        #[serde(skip_serializing_if = "Option::is_none")]
        launch_failure: Option<LaunchFailure>,
    },
    Reply {
        received_reply: bool,
    },
}

#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AuthState {
    Unknown,
    SignedIn,
    NotSignedIn,
}

/// The initialize facts of the process that opened a session; nothing else.
#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct SessionCapabilities {
    pub load_session: bool,
    /// The agent advertises `_session/steering`, so held input can join the
    /// running prompt (Services #101). Never inferred from the agent's name.
    /// Core's wire omits it when false.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub mid_turn_input: bool,
}

#[derive(Debug, Default, PartialEq, Eq, Serialize)]
pub struct Capabilities {
    pub cwd_change: bool,
    pub resume: bool,
    pub rewind: bool,
    pub branch: bool,
    pub model_options: bool,
    /// Selectable models with the agent's own names, in the agent's order.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub models: Vec<AgentOption>,
}

pub mod runtime;

pub(super) fn classify_launch_error(error: &io::Error) -> Option<LaunchFailure> {
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::{
            ERROR_ACCESS_DENIED, ERROR_BAD_EXE_FORMAT, ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND,
        };
        match error.raw_os_error().map(|code| code as u32) {
            Some(ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND) => Some(LaunchFailure::NotFound),
            Some(ERROR_BAD_EXE_FORMAT | ERROR_ACCESS_DENIED) => Some(LaunchFailure::NotExecutable),
            _ => None,
        }
    }
    #[cfg(unix)]
    match error.kind() {
        io::ErrorKind::NotFound => Some(LaunchFailure::NotFound),
        io::ErrorKind::PermissionDenied => Some(LaunchFailure::NotExecutable),
        _ if error.raw_os_error() == Some(libc::ENOEXEC) => Some(LaunchFailure::NotExecutable),
        _ => None,
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum HandshakeOutcome {
    Reported(CheckReply),
    Cancelled,
    Uncertain,
}

#[derive(Debug)]
pub struct RelayCleanupUnconfirmed;

impl std::fmt::Display for RelayCleanupUnconfirmed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Handler relay retirement could not be confirmed")
    }
}
impl std::error::Error for RelayCleanupUnconfirmed {}

fn relay_cleanup_unconfirmed(error: &io::Error) -> bool {
    error
        .get_ref()
        .is_some_and(|cause| cause.is::<RelayCleanupUnconfirmed>())
}

/// ACP `agentCapabilities.loadSession`, read once for both reports: the
/// connection check's `resume` and every session report's `load_session`.
fn declares_load_session(agent: Option<&serde_json::Value>) -> bool {
    agent.and_then(|caps| caps["loadSession"].as_bool()) == Some(true)
}

/// The connection check's capabilities, with the catalogue session's models.
pub(super) fn handshake_capabilities(
    version_ok: bool,
    agent: Option<&serde_json::Value>,
    models: Vec<AgentOption>,
) -> Capabilities {
    Capabilities {
        resume: version_ok && declares_load_session(agent),
        // Turns apply the Thread's model through the agent's own option.
        model_options: !models.is_empty(),
        models,
        ..Capabilities::default()
    }
}

/// The session report's capabilities: only what this process's own
/// initialize declared, never a placeholder for check-only facts.
pub(super) fn session_capabilities(handshake: &Handshake) -> SessionCapabilities {
    SessionCapabilities {
        load_session: declares_load_session(Some(&handshake.capabilities)),
        mid_turn_input: handshake.steering,
    }
}

/// Stage one opens one disposable catalogue session, never a Thread session
/// or a prompt. The supervisor owns best-effort cleanup.
pub async fn run_check(
    owner: &impl HandlerClient,
    operation: Option<&str>,
    check_id: &str,
    launch: Launch<'_>,
    cutoff: impl Future<Output = super::CheckCutoff>,
) -> io::Result<HandshakeOutcome> {
    let check = super::check(launch, cutoff).await;
    if check.cleanup_ok == Some(false) {
        return Err(io::Error::other(check.message));
    }
    if check.cancelled {
        return Ok(HandshakeOutcome::Cancelled);
    }
    let launch_failure = match check.spawn_error {
        Some(failure) => Some(failure),
        _ if !check.version_ok && check.capabilities.is_none() => check
            .exit
            .filter(|exit| !exit.termination_requested)
            .map(|exit| {
                #[cfg(unix)]
                let signal = std::os::unix::process::ExitStatusExt::signal(&exit.status);
                #[cfg(not(unix))]
                let signal = None;
                LaunchFailure::Exited {
                    code: exit.status.code(),
                    signal,
                }
            }),
        _ => None,
    };
    let capabilities =
        handshake_capabilities(check.version_ok, check.capabilities.as_ref(), check.models);
    let outcome = owner
        .finish_check(
            operation,
            check_id,
            CheckReport::Handshake {
                launchable: check.launchable,
                protocol_supported: check.version_ok,
                auth: match check.auth {
                    super::Auth::Unknown => AuthState::Unknown,
                    super::Auth::SignedIn => AuthState::SignedIn,
                    super::Auth::NotSignedIn => AuthState::NotSignedIn,
                },
                auth_label: check.auth_label,
                capabilities,
                launch_failure,
            },
        )
        .await;
    Ok(match outcome {
        Ok(receipt) => HandshakeOutcome::Reported(receipt),
        Err(error) if relay_cleanup_unconfirmed(&error) => return Err(error),
        Err(_) => HandshakeOutcome::Uncertain,
    })
}

/// The diagnostic owns its child and one report, never a Thread lane.
#[derive(Debug, PartialEq, Eq)]
pub enum ReplyCheckOutcome {
    Reported(CheckReply),
    Uncertain,
}

pub async fn run_reply_check(
    owner: &impl HandlerClient,
    check_id: &str,
    launch: Launch<'_>,
    cwd: io::Result<&std::path::Path>,
    prompt: String,
    cancel: impl Future<Output = ()>,
) -> io::Result<ReplyCheckOutcome> {
    let mut cancel = std::pin::pin!(cancel);
    let opened = match cwd {
        Ok(cwd) => Agent::open(launch, cwd, None, super::PermissionPolicy::Ask, &mut cancel).await,
        Err(error) => Err(error),
    };
    let mut agent = match opened {
        Ok(agent) => agent,
        Err(error) => {
            if error
                .get_ref()
                .and_then(|cause| cause.downcast_ref::<super::StartupFailure>())
                .is_some_and(|failure| failure.disposition.is_err())
            {
                return Err(error);
            }
            return report_reply_check(owner, check_id, false).await;
        }
    };
    // A rejected reservation has not reached ACP. After reservation, a lost
    // terminal response is ambiguous, even if shutdown proves the child exited.
    let result = match agent.hold_prompt(prompt) {
        Err(_) => Some(false),
        Ok(()) => match agent.start_next().await {
            Ok(true) => drive_reply_check(&mut agent, &mut cancel).await.ok(),
            Ok(false) => Some(false),
            Err(_) => None,
        },
    };
    agent.shutdown().await?;
    match result {
        Some(received) => report_reply_check(owner, check_id, received).await,
        None => Ok(ReplyCheckOutcome::Uncertain),
    }
}

async fn drive_reply_check(
    agent: &mut Agent,
    cancel: impl Future<Output = ()>,
) -> io::Result<bool> {
    let mut cancel = std::pin::pin!(cancel);
    let mut received_text = false;
    loop {
        let event = tokio::select! {
            biased;
            () = &mut cancel => {
                return match agent.cancel_prompt()? {
                    PromptCancellation::NotSent => Ok(false),
                    PromptCancellation::MayHaveRun => Err(io::Error::new(io::ErrorKind::TimedOut, "ACP reply check did not settle")),
                };
            }
            event = agent.next_event() => event?,
        };
        match event {
            Event::TextDelta(text) => received_text |= !text.trim().is_empty(),
            Event::Finished { reason, .. } => return Ok(reason == "end_turn" && received_text),
            Event::Refused { .. } => return Ok(false),
            Event::Approval {
                id,
                automated: None,
                ..
            } => agent.answer_permission(id, None)?,
            _ => {}
        }
    }
}

async fn report_reply_check(
    owner: &impl HandlerClient,
    check_id: &str,
    received_reply: bool,
) -> io::Result<ReplyCheckOutcome> {
    match owner
        .finish_check(None, check_id, CheckReport::Reply { received_reply })
        .await
    {
        Ok(receipt) => Ok(ReplyCheckOutcome::Reported(receipt)),
        Err(error) if relay_cleanup_unconfirmed(&error) => Err(error),
        Err(_) => Ok(ReplyCheckOutcome::Uncertain),
    }
}

pub async fn refuse_turn(owner: &impl HandlerClient, attempt: &str) -> io::Result<()> {
    refuse_turn_with_reason(owner, attempt, None, false).await
}

/// `background_pending` is the retained session's, or false with no live agent.
async fn refuse_turn_with_reason(
    owner: &impl HandlerClient,
    attempt: &str,
    reason: Option<FailureReason>,
    background_pending: bool,
) -> io::Result<()> {
    let observation = FinishObservation {
        background_pending,
        ..FinishObservation::default()
    };
    refuse_turn_with_observation(owner, attempt, reason, observation).await
}

async fn refuse_turn_with_observation(
    owner: &impl HandlerClient,
    attempt: &str,
    reason: Option<FailureReason>,
    observation: FinishObservation,
) -> io::Result<()> {
    match owner
        .finish(None, attempt, Outcome::Failed, reason, observation.clone())
        .await?
    {
        FinishReply::Reported => Ok(()),
        FinishReply::Cancelled { attempt_id } if attempt_id == attempt => {
            match owner
                .finish(None, attempt, Outcome::Cancelled, None, observation)
                .await?
            {
                FinishReply::Cancelled { attempt_id } if attempt_id == attempt => Ok(()),
                _ => Err(io::Error::other("Wrong refused Turn settlement")),
            }
        }
        _ => Err(io::Error::other("Wrong refused Turn settlement")),
    }
}

async fn finish_cancelled(
    owner: &impl HandlerClient,
    attempt: &str,
    observation: FinishObservation,
) -> io::Result<()> {
    match owner
        .finish(None, attempt, Outcome::Cancelled, None, observation)
        .await?
    {
        FinishReply::Reported => Ok(()),
        FinishReply::Cancelled { attempt_id } if attempt_id == attempt => Ok(()),
        _ => Err(io::Error::other("Wrong cancelled attempt")),
    }
}

fn is_start_refusal(error: &io::Error) -> bool {
    super::start_problem(error).is_some()
        || error
            .get_ref()
            .is_some_and(|cause| cause.is::<super::SelectionRefused>())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SessionDisposition {
    ByOutcome,
    Reuse,
    Retire,
}

#[derive(Debug)]
struct MissingPromptTerminal;

impl std::fmt::Display for MissingPromptTerminal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ACP prompt exchange ended without a terminal response")
    }
}
impl std::error::Error for MissingPromptTerminal {}

fn prompt_response_error(error: io::Error) -> io::Error {
    if is_start_refusal(&error)
        || error
            .get_ref()
            .is_some_and(|cause| cause.is::<super::wire::UnsentPrompt>())
    {
        error
    } else {
        io::Error::other(MissingPromptTerminal)
    }
}

/// Drive one already-open session. The caller owns process cleanup on error and
/// must not send the same prompt again after an ambiguous result.
pub async fn run_prompt(
    owner: &impl HandlerClient,
    agent: &mut Agent,
    attempt: &str,
    prompt: String,
    inputs: &mut tokio::sync::mpsc::Receiver<InputBatch>,
    cancel: impl Future<Output = ()>,
) -> io::Result<(FinishReply, Outcome)> {
    if !matches!(agent.policy, super::PermissionPolicy::Ask) {
        return Err(io::Error::other(
            "Core step one cannot authorize ACP permissions",
        ));
    }
    if agent.active.is_some() || !agent.pending.is_empty() {
        return Err(io::Error::other("Agent session already has a prompt"));
    }
    agent.hold_prompt(prompt)?;
    if !agent.start_next().await? {
        return Err(io::Error::other("Agent prompt did not start"));
    }
    drive_prompt(owner, agent, attempt, inputs, cancel)
        .await
        .map(|(receipt, outcome, _)| (receipt, outcome))
}

async fn drive_prompt(
    owner: &impl HandlerClient,
    agent: &mut Agent,
    attempt: &str,
    inputs: &mut tokio::sync::mpsc::Receiver<InputBatch>,
    cancel: impl Future<Output = ()>,
) -> io::Result<(FinishReply, Outcome, SessionDisposition)> {
    let mut cancel = std::pin::pin!(cancel);
    let mut tools = ToolProjection::default();
    // The batch whose steer awaits the agent's reply: one at a time, in Core's send order.
    // Dropping it unanswered tells the observer the messages stay held.
    let mut steering: Option<(Vec<String>, tokio::sync::oneshot::Sender<bool>)> = None;
    let mut inputs_open = true;
    let (reason, failure, observation, disposition) = 'prompt: loop {
        let event = tokio::select! {
            biased;
            () = &mut cancel => {
                let (observation, disposition) = cancel_and_settle(agent).await;
                break ("cancelled".into(), None, observation, disposition);
            }
            batch = inputs.recv(), if inputs_open && steering.is_none() => {
                let Some(InputBatch { messages, settled }) = batch else {
                    inputs_open = false;
                    continue;
                };
                let ids = messages.iter().map(|held| held.message_id.clone()).collect();
                // Input the agent cannot take as text, or an agent without steering:
                // not steered, so not acknowledged; Core keeps the messages held.
                match runtime::input_text(messages.iter().flat_map(|held| &held.input)) {
                    Some(text) if agent.handshake.steering && agent.steer(&text).is_ok() => {
                        steering = Some((ids, settled));
                    }
                    _ => {
                        let _ = settled.send(false);
                    }
                }
                continue;
            }
            event = agent.next_step() => match event {
                Ok(None) => continue,
                Ok(Some(event)) => Ok(event),
                Err(error) => Err(error),
            },
        };
        let mut start_refusal = None;
        let mut end = None;
        let mut joined = None;
        let updates: Vec<Update> = match event {
            Err(error) if is_start_refusal(&error) => {
                start_refusal = Some(error);
                tools.flush()
            }
            Err(error) => return Err(prompt_response_error(error)),
            Ok(Event::Steered { injected }) => {
                let (message_ids, settled) = steering
                    .take()
                    .ok_or_else(|| io::Error::other("Steer reply without a steer"))?;
                if !injected {
                    let _ = settled.send(false);
                    continue;
                }
                // Acknowledged only after the steer returned `injected`, in the
                // ordered append lane, so Core records the join after the text before it.
                joined = Some(settled);
                vec![Update::Input { message_ids }]
            }
            Ok(Event::Finished {
                reason,
                observation,
            }) => {
                let failure = FailureReason::from_stop(&reason);
                end = Some((reason, failure, observation, SessionDisposition::ByOutcome));
                tools.flush()
            }
            Ok(Event::Refused {
                failure,
                observation,
            }) => {
                end = Some((
                    "refused".into(),
                    Some(failure),
                    observation,
                    SessionDisposition::ByOutcome,
                ));
                tools.flush()
            }
            Ok(Event::TextDelta(delta)) => vec![Update::Text { delta }],
            Ok(Event::ToolCall(tool) | Event::ToolProgress(tool) | Event::ToolResult(tool)) => {
                tools.observe(tool).into_iter().flatten().collect()
            }
            Ok(Event::Approval {
                id,
                automated: None,
                ..
            }) => {
                // Core has not granted this permission. Deny the exact ACP request.
                agent.answer_permission(id, None)?;
                continue;
            }
            _ => continue,
        };
        for update in updates {
            let mut append = std::pin::pin!(owner.append(None, attempt, update));
            let receipt = tokio::select! {
                biased;
                () = &mut cancel => {
                    // The owner still owns this append, even while ACP is settling.
                    let (receipt, settlement) = tokio::join!(&mut append, cancel_and_settle(agent));
                    check_append_attempt(receipt?, attempt)?;
                    let (observation, disposition) = settlement;
                    break 'prompt ("cancelled".into(), None, observation, disposition);
                }
                receipt = &mut append => receipt,
            };
            let rejected = match receipt.and_then(|reply| check_append_attempt(reply, attempt)) {
                Ok(rejected) => rejected,
                Err(error)
                    if error
                        .get_ref()
                        .is_some_and(|cause| cause.is::<AppendRefused>()) =>
                {
                    // A refused input ack leaves the messages held (Core #730): the
                    // prompt goes on and they start the next Turn. Nothing else follows.
                    if let Some(settled) = joined.take() {
                        let _ = settled.send(false);
                        break;
                    }
                    // Core refused the append, independently of whether ACP can be reused.
                    let (observation, disposition) = cancel_and_settle(agent).await;
                    break 'prompt ("append_refused".into(), None, observation, disposition);
                }
                Err(error) => {
                    // Do not manufacture a terminal Core receipt after an uncertain append.
                    let _ = cancel_and_settle(agent).await;
                    return Err(error);
                }
            };
            if rejected {
                let (observation, disposition) = cancel_and_settle(agent).await;
                break 'prompt ("cancelled".into(), None, observation, disposition);
            }
        }
        if let Some(settled) = joined {
            let _ = settled.send(true);
        }
        if let Some(error) = start_refusal {
            return Err(error);
        }
        if let Some(end) = end {
            break end;
        }
    };
    let outcome = match reason.as_str() {
        "cancelled" => Outcome::Cancelled,
        "end_turn" => Outcome::Completed,
        _ => Outcome::Failed,
    };
    let mut receipt = owner
        .finish(None, attempt, outcome, failure, observation.clone())
        .await?;
    if matches!(&receipt, FinishReply::Cancelled { attempt_id } if attempt_id == attempt)
        && outcome != Outcome::Cancelled
    {
        // The prior receipt explicitly fenced completion, not an ambiguous send.
        receipt = owner
            .finish(None, attempt, Outcome::Cancelled, None, observation)
            .await?;
    }
    if matches!(&receipt, FinishReply::Cancelled { attempt_id } if attempt_id != attempt) {
        return Err(io::Error::other("Wrong cancelled attempt"));
    }
    Ok((receipt, outcome, disposition))
}

fn check_append_attempt(reply: AppendReply, attempt: &str) -> io::Result<bool> {
    match reply {
        AppendReply::Accepted => Ok(false),
        AppendReply::Cancelled {
            attempt_id: Some(id),
        } if id != attempt => Err(io::Error::other("Wrong cancelled attempt")),
        AppendReply::Cancelled { .. } => Ok(true),
    }
}

async fn cancel_and_settle(agent: &mut Agent) -> (FinishObservation, SessionDisposition) {
    let settled = async {
        agent.cancel()?;
        let (deadline, mut reuse) = agent
            .cancellation()
            .ok_or_else(|| io::Error::other("No active cancellation"))?;
        loop {
            match tokio::time::timeout_at(deadline, agent.next_step()).await?? {
                Some(Event::Finished { observation, .. } | Event::Refused { observation, .. }) => {
                    return Ok::<_, io::Error>((
                        observation,
                        if reuse {
                            SessionDisposition::Reuse
                        } else {
                            SessionDisposition::ByOutcome
                        },
                    ));
                }
                None | Some(Event::Steered { .. }) => {
                    reuse = agent.cancellation().is_some_and(|(_, reuse)| reuse);
                }
                _ => return Err(io::Error::other("Unexpected ACP event after cancellation")),
            }
        }
    }
    .await;
    settled.unwrap_or_else(|_| {
        (
            FinishObservation {
                background_pending: false,
                ..agent.finish_observation(None)
            },
            SessionDisposition::Retire,
        )
    })
}

/// The one owner of per-call state, keyed by ACP `toolCallId`. `tool_call`,
/// `tool_call_update` and progress reports for one id merge here; Core gets one
/// declaration and one result per id.
///
/// The client advertises AIR, and under AIR claude-agent-acp sends `rawInput`
/// only once it is complete (it leaves it out of the early `tool_call` and of
/// partial refinements). The call is therefore declared at the first report
/// with a non-null `rawInput`, so a running call is visible while it runs and a
/// declared call stays in History if the Turn is cancelled. A call that never
/// gets an input is declared at its first non-`pending` status, or at turn end.
/// Under AIR the agent also moves the text of Edit and Write out of `rawInput`
/// into ACP `diff` content blocks; they join the declared arguments as `diff`.
/// No timer is used.
#[derive(Default)]
struct ToolProjection {
    calls: HashMap<String, Call>,
    order: Vec<String>,
}

#[derive(Default)]
struct Call {
    name: Option<String>,
    kind: Option<String>,
    input: Option<Value>,
    diff: Vec<Value>,
    declared: bool,
    done: bool,
}

/// Core's History name rule (#298): at most 256 ASCII bytes, no whitespace or
/// control characters.
fn stable_name(name: &str) -> bool {
    !name.is_empty() && name.len() <= 256 && name.bytes().all(|byte| byte.is_ascii_graphic())
}

impl ToolProjection {
    fn observe(&mut self, tool: Tool) -> [Option<Update>; 2] {
        let call = match self.calls.entry(tool.id.clone()) {
            Entry::Occupied(slot) => slot.into_mut(),
            Entry::Vacant(slot) => {
                self.order.push(tool.id.clone());
                slot.insert(Call::default())
            }
        };
        if call.done {
            return [None, None];
        }
        // The agent's own tool name, else ACP `kind`, never the display title.
        if let Some(name) = tool.name.filter(|name| stable_name(name)) {
            call.name = Some(name);
        }
        if let Some(kind) = tool.kind.filter(|kind| stable_name(kind)) {
            call.kind = Some(kind);
        }
        if let Some(input) = tool.input.filter(|input| !input.is_null()) {
            call.input = Some(input);
        }
        if !call.declared {
            let diff = diff_blocks(tool.content.as_ref());
            if !diff.is_empty() {
                call.diff = diff;
            }
        }
        let status = tool.status.as_deref();
        let terminal = matches!(status, Some("completed" | "failed" | "cancelled"));
        let declaration = (!call.declared
            && (call.input.is_some() || status.is_some_and(|status| status != "pending")))
        .then(|| call.declare(&tool.id));
        if !terminal {
            return [declaration, None];
        }
        call.done = true;
        [
            declaration,
            Some(Update::ToolResult {
                call_id: tool.id,
                output: tool.output.or(tool.content).map_or_else(
                    String::new,
                    |value| match value {
                        Value::String(text) => text,
                        other => omit_images(other).to_string(),
                    },
                ),
            }),
        ]
    }

    /// Calls that never left `pending` (the turn ended first) are still declared
    /// once, with the input merged so far.
    fn flush(&mut self) -> Vec<Update> {
        let mut updates = Vec::new();
        for id in &self.order {
            if let Some(call) = self.calls.get_mut(id)
                && !call.declared
            {
                updates.push(call.declare(id));
            }
        }
        updates
    }
}

impl Call {
    fn declare(&mut self, id: &str) -> Update {
        self.declared = true;
        Update::ToolCall {
            call_id: id.to_owned(),
            name: self
                .name
                .take()
                .or_else(|| self.kind.take())
                .unwrap_or_else(|| "other".into()),
            arguments: self.arguments().to_string(),
        }
    }

    fn arguments(&mut self) -> Value {
        let input = self.input.take().unwrap_or(Value::Null);
        if self.diff.is_empty() {
            return input;
        }
        let diff = Value::Array(std::mem::take(&mut self.diff));
        match input {
            Value::Object(mut fields) => {
                fields.insert("diff".into(), diff);
                Value::Object(fields)
            }
            _ => serde_json::json!({ "diff": diff }),
        }
    }
}

/// ACP `diff` content blocks as `{path, oldText, newText}`.
fn diff_blocks(content: Option<&Value>) -> Vec<Value> {
    content
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|block| block["type"] == "diff")
        .map(|block| {
            serde_json::json!({
                "path": block["path"],
                "oldText": block["oldText"],
                "newText": block["newText"],
            })
        })
        .collect()
}

/// Image bytes never travel as tool output: History must not hold image
/// payloads as text. Each image becomes a typed placeholder.
fn omit_images(value: Value) -> Value {
    match value {
        Value::Array(items) => Value::Array(items.into_iter().map(omit_images).collect()),
        Value::Object(fields) => {
            if fields.get("type").and_then(Value::as_str) == Some("image")
                && let Some(placeholder) = image_placeholder(&fields)
            {
                return placeholder;
            }
            Value::Object(
                fields
                    .into_iter()
                    .map(|(key, value)| (key, omit_images(value)))
                    .collect(),
            )
        }
        other => other,
    }
}

/// ACP carries `data` and `mimeType` on the block; the Anthropic shape nests
/// them as `source.data` and `source.media_type`.
fn image_placeholder(block: &serde_json::Map<String, Value>) -> Option<Value> {
    let source = block
        .get("source")
        .and_then(Value::as_object)
        .unwrap_or(block);
    let data = source.get("data")?.as_str()?;
    let media_type = ["mimeType", "media_type", "mime_type"]
        .iter()
        .find_map(|key| source.get(*key).or_else(|| block.get(*key))?.as_str())
        .unwrap_or("unknown");
    let padding = data.bytes().rev().take_while(|byte| *byte == b'=').count();
    Some(serde_json::json!({
        "kind": "image",
        "media_type": media_type,
        "bytes": (data.len() * 3 / 4).saturating_sub(padding),
    }))
}

#[cfg(test)]
mod mid_turn_tests;
#[cfg(test)]
mod tests;
